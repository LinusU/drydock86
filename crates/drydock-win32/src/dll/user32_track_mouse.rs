//! One-shot mouse leave and hover notifications.

use super::kernel32::ERROR_INVALID_PARAMETER;
use super::user32::{Msg, mouse_keys, window_at};
use crate::api::*;
use crate::session::Session;
use serde::{Deserialize, Serialize};

const TME_HOVER: u32 = 1;
const TME_LEAVE: u32 = 2;
const TME_NONCLIENT: u32 = 0x10;
const TME_QUERY: u32 = 0x4000_0000;
const TME_CANCEL: u32 = 0x8000_0000;
const DEFAULT_HOVER_MS: u32 = 400;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub(super) struct MouseTracking {
    hwnd: u32,
    flags: u32,
    hover_ms: u32,
    anchor: (i32, i32),
    hover_at: u64,
}

fn pointer(s: &Session) -> (i32, i32) {
    (s.user.input.mouse_x, s.user.input.mouse_y)
}

fn hit(s: &Session, hwnd: u32, pt: (i32, i32)) -> u32 {
    if window_at(s, pt.0, pt.1) != hwnd {
        return 0;
    }
    let w = &s.user.windows[&hwnd];
    if w.client.contains(pt.0, pt.1) {
        1 // HTCLIENT
    } else if pt.1 < w.client.top && w.style & super::user32::WS_CAPTION == super::user32::WS_CAPTION {
        2 // HTCAPTION
    } else {
        18 // HTBORDER
    }
}

fn inside(hit: u32, flags: u32) -> bool {
    hit != 0 && (hit != 1) == (flags & TME_NONCLIENT != 0)
}

pub(super) fn track_mouse_event(s: &mut Session) -> ApiResult {
    let [p] = s.args::<1>()?;
    if p == 0 || s.mem.read_u32(p)? != 16 {
        s.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(ApiRet::Ret(0));
    }
    let flags = s.mem.read_u32(p + 4)?;
    let tid = s.tid();
    if flags & TME_QUERY != 0 {
        let track = s.user.mouse_tracking.get(&tid).copied().unwrap_or_default();
        s.mem.write_u32(p + 4, track.flags)?;
        s.mem.write_u32(p + 8, track.hwnd)?;
        s.mem.write_u32(p + 12, track.hover_ms)?;
        return Ok(ApiRet::Ret(1));
    }
    let hwnd = s.mem.read_u32(p + 8)?;
    if s.window(hwnd).is_none() {
        s.set_last_error(1400); // ERROR_INVALID_WINDOW_HANDLE
        return Ok(ApiRet::Ret(0));
    }
    let kinds = flags & (TME_HOVER | TME_LEAVE);
    let current = s.user.mouse_tracking.get_mut(&tid);
    if flags & TME_CANCEL != 0 {
        if let Some(track) = current
            && track.hwnd == hwnd
            && (track.flags ^ flags) & TME_NONCLIENT == 0
        {
            track.flags &= !kinds;
            if track.flags & (TME_HOVER | TME_LEAVE) == 0 {
                s.user.mouse_tracking.remove(&tid);
            }
        }
        return Ok(ApiRet::Ret(1));
    }

    let pt = pointer(s);
    let hover_ms = match s.mem.read_u32(p + 12)? {
        0 | u32::MAX => DEFAULT_HOVER_MS,
        time => time,
    };
    let mut track = MouseTracking {
        hwnd,
        flags: kinds | (flags & TME_NONCLIENT),
        hover_ms,
        anchor: pt,
        hover_at: s.now_ns().saturating_add(u64::from(hover_ms) * 1_000_000),
    };
    if kinds != 0 && inside(hit(s, hwnd, pt), flags) {
        if let Some(previous) = s.user.mouse_tracking.get(&tid)
            && previous.hwnd == hwnd
            && (previous.flags ^ flags) & TME_NONCLIENT == 0
        {
            if kinds & TME_HOVER == 0 {
                track = *previous;
            }
            track.flags |= previous.flags | kinds;
        }
        s.user.mouse_tracking.insert(tid, track);
    } else if kinds & TME_LEAVE != 0 {
        notify(s, hwnd, flags, 0, pt, false);
    }
    Ok(ApiRet::Ret(1))
}

pub(super) fn next_event(s: &Session) -> Option<u64> {
    s.user
        .mouse_tracking
        .values()
        .filter(|t| t.flags & TME_HOVER != 0)
        .map(|t| t.hover_at)
        .min()
}

pub(super) fn service(s: &mut Session, now: u64) {
    if s.user.mouse_tracking.is_empty() {
        return;
    }
    let pt = pointer(s);
    let mut tracking = std::mem::take(&mut s.user.mouse_tracking);
    tracking.retain(|_, track| {
        let hit = hit(s, track.hwnd, pt);
        if !inside(hit, track.flags) || !s.user.input.host_focus {
            if track.flags & TME_LEAVE != 0 {
                notify(s, track.hwnd, track.flags, hit, pt, false);
            }
            return false;
        }
        if track.flags & TME_HOVER != 0 {
            if pt.0.abs_diff(track.anchor.0) > 2 || pt.1.abs_diff(track.anchor.1) > 2 {
                track.anchor = pt;
                track.hover_at = now.saturating_add(u64::from(track.hover_ms) * 1_000_000);
            } else if now >= track.hover_at {
                notify(s, track.hwnd, track.flags, hit, pt, true);
                track.flags &= !TME_HOVER;
            }
        }
        track.flags & (TME_HOVER | TME_LEAVE) != 0
    });
    s.user.mouse_tracking = tracking;
}

fn notify(s: &mut Session, hwnd: u32, flags: u32, hit: u32, pt: (i32, i32), hover: bool) {
    let Some(w) = s.window(hwnd) else { return };
    let tid = w.tid;
    let nonclient = flags & TME_NONCLIENT != 0;
    let (message, wparam, lparam) = if hover {
        let (x, y) = if nonclient {
            pt
        } else {
            (pt.0 - w.client.left, pt.1 - w.client.top)
        };
        let lparam = (x as u32 & 0xffff) | ((y as u32) << 16);
        if nonclient {
            (0x02a0, hit, lparam)
        } else {
            (0x02a1, mouse_keys(s), lparam)
        }
    } else {
        (if nonclient { 0x02a2 } else { 0x02a3 }, 0, 0)
    };
    let time = s.msg_time();
    s.queue(tid).posted.push_back(Msg {
        hwnd,
        message,
        wparam,
        lparam,
        time,
        pt,
    });
}
