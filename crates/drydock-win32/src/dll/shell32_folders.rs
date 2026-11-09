//! shell32: special folders.
//!
//! The emulated machine has the Windows 2000 folder layout: the Windows and system
//! directories, `Program Files`, and a profile for the one user under
//! `Documents and Settings` (with the `All Users` profile beside it). Folders are
//! created at process start, so programs find them as they would on a fresh
//! installation; they live in the overlay like any other written directory.

use crate::api::*;
use crate::export;
use crate::session::Session;
use crate::vfs::{self, GuestPath};

const CSIDL_FLAG_CREATE: u32 = 0x8000;
const CSIDL_FLAG_DONT_VERIFY: u32 = 0x4000;
const CSIDL_FLAG_MASK: u32 = 0xff00;
const MAX_PATH: u32 = 260;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_FAIL: u32 = 0x8000_4005;
/// HRESULT_FROM_WIN32(ERROR_PATH_NOT_FOUND)
const E_PATH_NOT_FOUND: u32 = 0x8007_0003;

/// The profile directory of the emulated user.
pub fn user_profile(s: &Session) -> String {
    format!("C:\\Documents and Settings\\{}", s.config.windows.user_name)
}

pub fn all_users_profile() -> String {
    "C:\\Documents and Settings\\All Users".into()
}

pub fn program_files() -> String {
    "C:\\Program Files".into()
}

/// The path of a CSIDL folder, or None for folders without a file-system path
/// (virtual folders such as the Control Panel) and unknown ones.
pub fn folder_path(s: &Session, csidl: u32) -> Option<String> {
    let user = user_profile(s);
    let all = all_users_profile();
    let w = &s.config.windows;
    let p = |base: &str, rel: &str| format!("{base}\\{rel}");
    Some(match csidl {
        0x00 | 0x10 => p(&user, "Desktop"),                   // DESKTOP, DESKTOPDIRECTORY
        0x02 => p(&user, "Start Menu\\Programs"),             // PROGRAMS
        0x05 => p(&user, "My Documents"),                     // PERSONAL
        0x06 => p(&user, "Favorites"),                        // FAVORITES
        0x07 => p(&user, "Start Menu\\Programs\\Startup"),    // STARTUP
        0x08 => p(&user, "Recent"),                           // RECENT
        0x09 => p(&user, "SendTo"),                           // SENDTO
        0x0b => p(&user, "Start Menu"),                       // STARTMENU
        0x0d => p(&user, "My Documents\\My Music"),           // MYMUSIC
        0x13 => p(&user, "NetHood"),                          // NETHOOD
        0x14 => format!("{}\\Fonts", w.windows_dir),          // FONTS
        0x15 => p(&user, "Templates"),                        // TEMPLATES
        0x16 => p(&all, "Start Menu"),                        // COMMON_STARTMENU
        0x17 => p(&all, "Start Menu\\Programs"),              // COMMON_PROGRAMS
        0x18 => p(&all, "Start Menu\\Programs\\Startup"),     // COMMON_STARTUP
        0x19 => p(&all, "Desktop"),                           // COMMON_DESKTOPDIRECTORY
        0x1a => p(&user, "Application Data"),                 // APPDATA
        0x1b => p(&user, "PrintHood"),                        // PRINTHOOD
        0x1c => p(&user, "Local Settings\\Application Data"), // LOCAL_APPDATA
        0x1f => p(&all, "Favorites"),                         // COMMON_FAVORITES
        0x20 => p(&user, "Local Settings\\Temporary Internet Files"), // INTERNET_CACHE
        0x21 => p(&user, "Cookies"),                          // COOKIES
        0x22 => p(&user, "Local Settings\\History"),          // HISTORY
        0x23 => p(&all, "Application Data"),                  // COMMON_APPDATA
        0x24 => w.windows_dir.clone(),                        // WINDOWS
        0x25 => w.system_dir.clone(),                         // SYSTEM
        0x26 => program_files(),                              // PROGRAM_FILES
        0x27 => p(&user, "My Documents\\My Pictures"),        // MYPICTURES
        0x28 => user,                                         // PROFILE
        0x2b => p(&program_files(), "Common Files"),          // PROGRAM_FILES_COMMON
        0x2d => p(&all, "Templates"),                         // COMMON_TEMPLATES
        0x2e => p(&all, "Documents"),                         // COMMON_DOCUMENTS
        0x2f => p(&all, "Start Menu\\Programs\\Administrative Tools"), // COMMON_ADMINTOOLS
        0x30 => p(&user, "Start Menu\\Programs\\Administrative Tools"), // ADMINTOOLS
        _ => return None,
    })
}

/// The folders that exist on a fresh installation.
const SKELETON: &[u32] = &[
    0x10, 0x02, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0b, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1f,
    0x20, 0x21, 0x22, 0x23, 0x26, 0x27, 0x2b, 0x2d, 0x2e,
];

fn mkdirs(s: &mut Session, path: &str) -> bool {
    let root = GuestPath {
        drive: 'C',
        comps: vec![],
    };
    let Some(p) = vfs::normalize(path, &root) else {
        return false;
    };
    let now = s.filetime_now();
    let mut cur = GuestPath {
        drive: p.drive,
        comps: vec![],
    };
    for c in p.comps {
        cur = cur.join(&c);
        if !s.vfs.exists_dir(&cur) && s.vfs.mkdir(&cur, now).is_err() {
            return false;
        }
    }
    true
}

/// Create the profile and Program Files folders at process start.
pub fn create_skeleton(s: &mut Session) {
    for &c in SKELETON {
        if let Some(p) = folder_path(s, c) {
            mkdirs(s, &p);
        }
    }
}

/// The environment variables of the profile layout.
pub fn profile_env(s: &Session) -> Vec<(String, String)> {
    let user = user_profile(s);
    vec![
        ("ALLUSERSPROFILE".into(), all_users_profile()),
        ("APPDATA".into(), format!("{user}\\Application Data")),
        (
            "CommonProgramFiles".into(),
            format!("{}\\Common Files", program_files()),
        ),
        ("HOMEDRIVE".into(), "C:".into()),
        ("HOMEPATH".into(), user.trim_start_matches("C:").to_string()),
        ("ProgramFiles".into(), program_files()),
        ("USERPROFILE".into(), user),
    ]
}

/// Resolve a CSIDL (with flags) to a path, creating it when asked.
fn resolve(s: &mut Session, csidl: u32) -> Result<String, u32> {
    let Some(path) = folder_path(s, csidl & !CSIDL_FLAG_MASK) else {
        return Err(E_INVALIDARG);
    };
    let gp = s.guest_path(&path).ok_or(E_FAIL)?;
    if !s.vfs.exists_dir(&gp) {
        if csidl & CSIDL_FLAG_CREATE != 0 {
            if !mkdirs(s, &path) {
                return Err(E_FAIL);
            }
        } else if csidl & CSIDL_FLAG_DONT_VERIFY == 0 {
            return Err(E_PATH_NOT_FOUND);
        }
    }
    Ok(path)
}

fn sh_get_folder_path_a(s: &mut Session) -> ApiResult {
    let [_hwnd, csidl, _token, _flags, out] = s.args::<5>()?;
    match resolve(s, csidl) {
        Ok(path) => {
            s.write_str_trunc(out, MAX_PATH, &path)?;
            Ok(ApiRet::Ret(0))
        }
        Err(e) => {
            if out != 0 {
                s.mem.write_u8(out, 0)?;
            }
            Ok(ApiRet::Ret(e))
        }
    }
}

fn sh_get_special_folder_path_a(s: &mut Session) -> ApiResult {
    let [_hwnd, out, csidl, create] = s.args::<4>()?;
    let flags = if create != 0 { CSIDL_FLAG_CREATE } else { 0 };
    match resolve(s, (csidl & !CSIDL_FLAG_MASK) | flags) {
        Ok(path) => {
            s.write_str_trunc(out, MAX_PATH, &path)?;
            Ok(ApiRet::Ret(1))
        }
        Err(_) => Ok(ApiRet::Ret(0)),
    }
}

pub static SHELL32_FOLDER_EXPORTS: &[ExportDef] = &[
    export!("SHGetFolderPathA", 5, sh_get_folder_path_a),
    export!("SHGetSpecialFolderPathA", 4, sh_get_special_folder_path_a),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders() {
        let mut s = crate::testutil::session_with(&drydock_fixtures::exit_with(0));
        assert_eq!(
            folder_path(&s, 0x1a).as_deref(),
            Some("C:\\Documents and Settings\\Player\\Application Data")
        );
        assert_eq!(folder_path(&s, 0x24).as_deref(), Some("C:\\WINNT"));
        assert_eq!(folder_path(&s, 0x03), None); // Control Panel: no path
        create_skeleton(&mut s);
        assert_eq!(
            resolve(&mut s, 0x1c).as_deref(),
            Ok("C:\\Documents and Settings\\Player\\Local Settings\\Application Data")
        );
        assert_eq!(resolve(&mut s, 0x0d), Err(E_PATH_NOT_FOUND));
        assert!(resolve(&mut s, 0x0d | CSIDL_FLAG_CREATE).is_ok());
        assert!(resolve(&mut s, 0x0d).is_ok());
        assert_eq!(resolve(&mut s, 0xfe), Err(E_INVALIDARG));
    }
}
