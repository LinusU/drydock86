//! user32: the clipboard and the clipboard viewer chain.
//!
//! The clipboard lives in the guest only: it starts empty and the host's clipboard is
//! neither read nor written, so runs stay reproducible. Data handles are the global
//! memory (or GDI) handles the program hands over; the clipboard owns them until it
//! is emptied.

use crate::api::*;
use crate::dll::user32::{Check, LParam, Step, run_seq, send};
use crate::export;
use crate::session::Session;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

const WM_DESTROYCLIPBOARD: u32 = 0x307;
const WM_DRAWCLIPBOARD: u32 = 0x308;
const WM_CHANGECBCHAIN: u32 = 0x30d;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_CLIPBOARD_NOT_OPEN: u32 = 1418;

const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;
const CF_DSPBITMAP: u32 = 0x82;
const CF_DSPENHMETAFILE: u32 = 0x8e;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Clipboard {
    /// Thread and window that have the clipboard open.
    open: Option<(u32, u32)>,
    owner: u32,
    viewer: u32,
    /// Formats in the order they were set, with their data handles (0 = delayed).
    data: Vec<(u32, u32)>,
    changed: bool,
    sequence: u32,
}

fn is_open_by_caller(s: &Session) -> bool {
    s.user.clipboard.open.is_some_and(|(tid, _)| tid == s.tid())
}

fn not_open(s: &mut Session) -> ApiResult {
    s.set_last_error(ERROR_CLIPBOARD_NOT_OPEN);
    Ok(ApiRet::Ret(0))
}

/// Release a data handle the clipboard owns.
fn free_data(s: &mut Session, format: u32, h: u32) {
    if h == 0 {
        return;
    }
    match format {
        CF_BITMAP | CF_DSPBITMAP | CF_PALETTE | CF_ENHMETAFILE | CF_DSPENHMETAFILE => {
            crate::dll::gdi32::delete_gdi_object(s, h);
        }
        CF_METAFILEPICT => {}
        _ => {
            let ph = s.heaps.process_heap;
            s.heaps.free(ph, h);
        }
    }
}

fn open_clipboard(s: &mut Session) -> ApiResult {
    let [hwnd] = s.args::<1>()?;
    let tid = s.tid();
    match s.user.clipboard.open {
        Some((t, _)) if t != tid => {
            s.set_last_error(ERROR_ACCESS_DENIED);
            Ok(ApiRet::Ret(0))
        }
        _ => {
            s.user.clipboard.open = Some((tid, hwnd));
            Ok(ApiRet::Ret(1))
        }
    }
}

fn close_clipboard(s: &mut Session) -> ApiResult {
    if !is_open_by_caller(s) {
        return not_open(s);
    }
    let c = &mut s.user.clipboard;
    c.open = None;
    let changed = std::mem::take(&mut c.changed);
    let viewer = c.viewer;
    if changed && viewer != 0 {
        return run_seq(s, VecDeque::from([send(viewer, WM_DRAWCLIPBOARD, 0, 0)]), 1);
    }
    Ok(ApiRet::Ret(1))
}

fn empty_clipboard(s: &mut Session) -> ApiResult {
    if !is_open_by_caller(s) {
        return not_open(s);
    }
    let old_owner = s.user.clipboard.owner;
    for (f, h) in std::mem::take(&mut s.user.clipboard.data) {
        free_data(s, f, h);
    }
    let c = &mut s.user.clipboard;
    c.owner = c.open.map(|(_, w)| w).unwrap_or(0);
    c.changed = true;
    c.sequence += 1;
    if old_owner != 0 && s.window(old_owner).is_some() {
        return run_seq(s, VecDeque::from([send(old_owner, WM_DESTROYCLIPBOARD, 0, 0)]), 1);
    }
    Ok(ApiRet::Ret(1))
}

fn set_clipboard_data(s: &mut Session) -> ApiResult {
    let [format, h] = s.args::<2>()?;
    if !is_open_by_caller(s) {
        return not_open(s);
    }
    if format == 0 {
        s.set_last_error(87);
        return Ok(ApiRet::Ret(0));
    }
    let old = match s.user.clipboard.data.iter_mut().find(|(f, _)| *f == format) {
        Some(slot) => Some(std::mem::replace(&mut slot.1, h)),
        None => {
            s.user.clipboard.data.push((format, h));
            None
        }
    };
    if let Some(old) = old
        && old != h
    {
        free_data(s, format, old);
    }
    let c = &mut s.user.clipboard;
    c.changed = true;
    c.sequence += 1;
    Ok(ApiRet::Ret(h))
}

fn get_clipboard_data(s: &mut Session) -> ApiResult {
    let [format] = s.args::<1>()?;
    if !is_open_by_caller(s) {
        return not_open(s);
    }
    let h = s
        .user
        .clipboard
        .data
        .iter()
        .find(|(f, _)| *f == format)
        .map(|(_, h)| *h);
    match h {
        Some(0) => {
            // Delayed rendering (WM_RENDERFORMAT to the owner) is not offered.
            s.missing("GetClipboardData", format!("delayed rendering of format {format:#x}"));
            Ok(ApiRet::Ret(0))
        }
        Some(h) => Ok(ApiRet::Ret(h)),
        None => Ok(ApiRet::Ret(0)),
    }
}

fn enum_clipboard_formats(s: &mut Session) -> ApiResult {
    let [format] = s.args::<1>()?;
    if !is_open_by_caller(s) {
        return not_open(s);
    }
    let data = &s.user.clipboard.data;
    let next = if format == 0 {
        data.first()
    } else {
        data.iter()
            .position(|(f, _)| *f == format)
            .and_then(|i| data.get(i + 1))
    };
    let r = next.map(|(f, _)| *f).unwrap_or(0);
    s.set_last_error(0);
    Ok(ApiRet::Ret(r))
}

fn count_clipboard_formats(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(s.user.clipboard.data.len() as u32))
}

fn is_clipboard_format_available(s: &mut Session) -> ApiResult {
    let [format] = s.args::<1>()?;
    Ok(ApiRet::Ret(
        s.user.clipboard.data.iter().any(|(f, _)| *f == format) as u32
    ))
}

fn get_clipboard_owner(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(s.user.clipboard.owner))
}

fn get_open_clipboard_window(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(s.user.clipboard.open.map(|(_, w)| w).unwrap_or(0)))
}

fn get_clipboard_sequence_number(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(s.user.clipboard.sequence))
}

fn register_clipboard_format_a(s: &mut Session) -> ApiResult {
    let [p] = s.args::<1>()?;
    let name = s.read_str(p)?;
    if name.is_empty() {
        s.set_last_error(87);
        return Ok(ApiRet::Ret(0));
    }
    Ok(ApiRet::Ret(super::user32_misc::add_atom(s, &name)))
}

fn get_clipboard_viewer(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(s.user.clipboard.viewer))
}

/// Make `hwnd` the head of the viewer chain; it receives WM_DRAWCLIPBOARD and must
/// pass clipboard notifications on to the previous head, which is returned.
fn set_clipboard_viewer(s: &mut Session) -> ApiResult {
    let [hwnd] = s.args::<1>()?;
    if s.window(hwnd).is_none() {
        s.set_last_error(1400);
        return Ok(ApiRet::Ret(0));
    }
    let prev = std::mem::replace(&mut s.user.clipboard.viewer, hwnd);
    run_seq(s, VecDeque::from([send(hwnd, WM_DRAWCLIPBOARD, 0, 0)]), prev)
}

/// Remove `remove` from the viewer chain. The head of the chain is told with
/// WM_CHANGECBCHAIN (and passes it on); the result is that message's result.
fn change_clipboard_chain(s: &mut Session) -> ApiResult {
    let [remove, next] = s.args::<2>()?;
    let head = s.user.clipboard.viewer;
    if head == 0 {
        return Ok(ApiRet::Ret(0));
    }
    if head == remove {
        s.user.clipboard.viewer = next;
        return Ok(ApiRet::Ret(1));
    }
    run_seq(
        s,
        VecDeque::from([Step::Send {
            hwnd: head,
            msg: WM_CHANGECBCHAIN,
            wp: remove,
            lp: LParam::Val(next),
            check: Check::Store,
        }]),
        0,
    )
}

pub static USER32_CLIP_EXPORTS: &[ExportDef] = &[
    export!("ChangeClipboardChain", 2, change_clipboard_chain),
    export!("CloseClipboard", 0, close_clipboard),
    export!("CountClipboardFormats", 0, count_clipboard_formats),
    export!("EmptyClipboard", 0, empty_clipboard),
    export!("EnumClipboardFormats", 1, enum_clipboard_formats),
    export!("GetClipboardData", 1, get_clipboard_data),
    export!("GetClipboardOwner", 0, get_clipboard_owner),
    export!("GetClipboardSequenceNumber", 0, get_clipboard_sequence_number),
    export!("GetClipboardViewer", 0, get_clipboard_viewer),
    export!("GetOpenClipboardWindow", 0, get_open_clipboard_window),
    export!("IsClipboardFormatAvailable", 1, is_clipboard_format_available),
    export!("OpenClipboard", 1, open_clipboard),
    export!("RegisterClipboardFormatA", 1, register_clipboard_format_a),
    export!("SetClipboardData", 2, set_clipboard_data),
    export!("SetClipboardViewer", 1, set_clipboard_viewer),
];
