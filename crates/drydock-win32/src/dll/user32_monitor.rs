//! user32: the multiple-monitor API, for the machine's one display.

use crate::api::*;
use crate::dll::user32::{HWND_DESKTOP, Rect};
use crate::export;
use crate::session::Session;

/// The handle of the primary (and only) monitor.
pub const HMONITOR_PRIMARY: u32 = 0x0001_0001;
const MONITOR_DEFAULTTONULL: u32 = 0;
const MONITORINFOF_PRIMARY: u32 = 1;
const DEVICE_NAME: &str = "\\\\.\\DISPLAY1";

fn screen(s: &Session) -> Rect {
    Rect::new(0, 0, s.user.mode.width as i32, s.user.mode.height as i32)
}

/// The work area: the screen without the taskbar along its bottom edge (as
/// SystemParametersInfo(SPI_GETWORKAREA) reports it).
pub fn work_area(s: &Session) -> Rect {
    let r = screen(s);
    Rect::new(r.left, r.top, r.right, r.bottom - 28)
}

/// The monitor a screen rectangle is on: the primary one when they intersect, else
/// whatever the flags ask for (every other default resolves to the only monitor).
fn monitor_for(s: &Session, r: &Rect, flags: u32) -> u32 {
    if !r.intersect(&screen(s)).is_empty() || flags != MONITOR_DEFAULTTONULL {
        HMONITOR_PRIMARY
    } else {
        0
    }
}

fn monitor_from_window(s: &mut Session) -> ApiResult {
    let [hwnd, flags] = s.args::<2>()?;
    let r = if hwnd == HWND_DESKTOP {
        screen(s)
    } else {
        match s.window(hwnd) {
            Some(w) => w.rect,
            None => {
                s.set_last_error(1400); // ERROR_INVALID_WINDOW_HANDLE
                return Ok(ApiRet::Ret(0));
            }
        }
    };
    // A window with no area (such as a hidden helper window) counts as its corner.
    let r = if r.is_empty() {
        Rect::new(r.left, r.top, r.left + 1, r.top + 1)
    } else {
        r
    };
    Ok(ApiRet::Ret(monitor_for(s, &r, flags)))
}

fn monitor_from_point(s: &mut Session) -> ApiResult {
    // POINT is passed by value: x, y.
    let [x, y, flags] = s.args::<3>()?;
    let (x, y) = (x as i32, y as i32);
    Ok(ApiRet::Ret(monitor_for(s, &Rect::new(x, y, x + 1, y + 1), flags)))
}

fn monitor_from_rect(s: &mut Session) -> ApiResult {
    let [p, flags] = s.args::<2>()?;
    let r = s.read_rect(p)?;
    let r = if r.is_empty() {
        Rect::new(r.left, r.top, r.left + 1, r.top + 1)
    } else {
        r
    };
    Ok(ApiRet::Ret(monitor_for(s, &r, flags)))
}

fn get_monitor_info(s: &mut Session, wide: bool) -> ApiResult {
    let [hmon, p] = s.args::<2>()?;
    if hmon != HMONITOR_PRIMARY {
        s.set_last_error(1461); // ERROR_INVALID_MONITOR_HANDLE
        return Ok(ApiRet::Ret(0));
    }
    let cb = s.mem.read_u32(p)?;
    let ex = if wide { 40 + 64 } else { 40 + 32 };
    if cb != 40 && cb != ex {
        s.set_last_error(87);
        return Ok(ApiRet::Ret(0));
    }
    let mut b = Vec::with_capacity(ex as usize);
    b.extend(cb.to_le_bytes());
    b.extend(screen(s).bytes());
    b.extend(work_area(s).bytes());
    b.extend(MONITORINFOF_PRIMARY.to_le_bytes());
    if cb == ex {
        let mut name: Vec<u8> = if wide {
            DEVICE_NAME.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
        } else {
            DEVICE_NAME.as_bytes().to_vec()
        };
        name.resize(ex as usize - 40, 0);
        b.extend(name);
    }
    s.mem.write(p, &b)?;
    Ok(ApiRet::Ret(1))
}

fn get_monitor_info_a(s: &mut Session) -> ApiResult {
    get_monitor_info(s, false)
}

fn get_monitor_info_w(s: &mut Session) -> ApiResult {
    get_monitor_info(s, true)
}

fn enum_display_monitors(s: &mut Session) -> ApiResult {
    let [hdc, pclip, cb, lparam] = s.args::<4>()?;
    // Without a DC the rectangle is in screen coordinates; with one, in the DC's.
    let mut r = screen(s);
    if hdc != 0 {
        let Some((_, (ox, oy), visible)) = crate::dll::gdi32::dc_target(s, hdc) else {
            return Ok(ApiRet::Ret(0));
        };
        let v = r.intersect(&visible);
        r = Rect::new(v.left - ox, v.top - oy, v.right - ox, v.bottom - oy);
    }
    if pclip != 0 {
        r = r.intersect(&s.read_rect(pclip)?);
    }
    if r.is_empty() {
        return Ok(ApiRet::Ret(1));
    }
    let items = vec![vec![
        CallArg::Val(HMONITOR_PRIMARY),
        CallArg::Val(hdc),
        CallArg::Buf(r.bytes().to_vec()),
        CallArg::Val(lparam),
    ]];
    crate::com::enum_callbacks(cb, items, 0, 1)
}

const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x1;
const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x4;
const DISPLAY_DEVICE_ACTIVE: u32 = 0x1;
const DISPLAY_DEVICE_ATTACHED: u32 = 0x2;

/// DISPLAY_DEVICE fields: device name, description, state flags, device id and
/// registry key; the adapter when `device` is None, else its monitor.
fn display_device(device: Option<&str>, n: u32) -> Option<(String, String, u32, String, String)> {
    match device {
        None if n == 0 => Some((
            DEVICE_NAME.into(),
            "Drydock Virtual Display Adapter".into(),
            DISPLAY_DEVICE_ATTACHED_TO_DESKTOP | DISPLAY_DEVICE_PRIMARY_DEVICE,
            String::new(),
            "\\Registry\\Machine\\System\\CurrentControlSet\\Services\\drydock\\Device0".into(),
        )),
        Some(d) if d.eq_ignore_ascii_case(DEVICE_NAME) && n == 0 => Some((
            format!("{DEVICE_NAME}\\Monitor0"),
            "Default Monitor".into(),
            DISPLAY_DEVICE_ACTIVE | DISPLAY_DEVICE_ATTACHED,
            "Monitor\\Default_Monitor".into(),
            String::new(),
        )),
        _ => None,
    }
}

fn enum_display_devices(s: &mut Session, wide: bool) -> ApiResult {
    let [pdev, n, out, _flags] = s.args::<4>()?;
    let device = if pdev == 0 {
        None
    } else if wide {
        Some(s.read_wstr(pdev)?)
    } else {
        Some(s.read_str(pdev)?)
    };
    let Some((name, desc, state, id, key)) = display_device(device.as_deref(), n) else {
        return Ok(ApiRet::Ret(0));
    };
    let cb = s.mem.read_u32(out)?;
    let unit = if wide { 2 } else { 1 };
    let full = 4 + (32 + 128) * unit + 4 + (128 + 128) * unit;
    if cb < 4 + (32 + 128) * unit + 4 {
        s.set_last_error(87);
        return Ok(ApiRet::Ret(0));
    }
    let field = |t: &str, chars: usize| -> Vec<u8> {
        let mut v: Vec<u8> = if wide {
            t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
        } else {
            crate::strings::encode_ansi(t)
        };
        v.resize(chars * unit as usize, 0);
        v
    };
    let mut b = Vec::with_capacity(full as usize);
    b.extend(cb.to_le_bytes());
    b.extend(field(&name, 32));
    b.extend(field(&desc, 128));
    b.extend(state.to_le_bytes());
    b.extend(field(&id, 128));
    b.extend(field(&key, 128));
    // Older callers pass the smaller structure without DeviceID and DeviceKey.
    b.truncate(cb.min(full) as usize);
    s.mem.write(out, &b)?;
    Ok(ApiRet::Ret(1))
}

fn enum_display_devices_a(s: &mut Session) -> ApiResult {
    enum_display_devices(s, false)
}

fn enum_display_devices_w(s: &mut Session) -> ApiResult {
    enum_display_devices(s, true)
}

pub static USER32_MONITOR_EXPORTS: &[ExportDef] = &[
    export!("EnumDisplayDevicesA", 4, enum_display_devices_a),
    export!("EnumDisplayDevicesW", 4, enum_display_devices_w),
    export!("EnumDisplayMonitors", 4, enum_display_monitors),
    export!("GetMonitorInfoA", 2, get_monitor_info_a),
    export!("GetMonitorInfoW", 2, get_monitor_info_w),
    export!("MonitorFromPoint", 3, monitor_from_point),
    export!("MonitorFromRect", 2, monitor_from_rect),
    export!("MonitorFromWindow", 2, monitor_from_window),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices() {
        let a = display_device(None, 0).unwrap();
        assert_eq!(a.0, "\\\\.\\DISPLAY1");
        assert_eq!(a.2, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP | DISPLAY_DEVICE_PRIMARY_DEVICE);
        assert!(display_device(None, 1).is_none());
        let m = display_device(Some("\\\\.\\display1"), 0).unwrap();
        assert_eq!(m.0, "\\\\.\\DISPLAY1\\Monitor0");
        assert!(display_device(Some("\\\\.\\DISPLAY2"), 0).is_none());
    }
}
