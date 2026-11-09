//! kernel32: file-mapping (section) objects.
//!
//! Sections are named kernel objects in the same namespace as events, mutexes and
//! semaphores. Programs create one to detect a second running instance (a named
//! section that already exists sets `ERROR_ALREADY_EXISTS`). Mapping views of a
//! section into the address space is not implemented.

use super::kernel32::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::api::*;
use crate::export;
use crate::objects::{KObj, ObjId};
use crate::session::Session;

const INVALID_HANDLE_VALUE: u32 = 0xffff_ffff;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_FILE_INVALID: u32 = 1006;

const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
/// SEC_* attributes that may be combined with the page protection.
const SEC_FLAGS: u32 = 0x0800_0000 | 0x1000_0000 | 0x0100_0000 | 0x0400_0000 | 0x0200_0000;

/// Create a section, or open the existing one of the same name. Returns the handle
/// and the last-error value to set, or the error.
fn create_mapping(
    s: &mut Session,
    file: u32,
    protect: u32,
    size: u64,
    name: Option<String>,
) -> Result<(u32, u32), u32> {
    let page = protect & !SEC_FLAGS;
    let writable = match page {
        PAGE_READONLY | PAGE_EXECUTE_READ | PAGE_WRITECOPY => false,
        PAGE_READWRITE | PAGE_EXECUTE_READWRITE => true,
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    if let Some(n) = &name
        && let Some(id) = s.objects.find_named(n)
    {
        return match s.objects.get(id) {
            Some(KObj::FileMapping { .. }) => Ok((s.objects.open(id), ERROR_ALREADY_EXISTS)),
            // The name belongs to an object of another type.
            _ => Err(ERROR_INVALID_HANDLE),
        };
    }
    let (file_id, size): (Option<ObjId>, u64) = if file == INVALID_HANDLE_VALUE {
        // Backed by the paging file: the size must be given.
        if size == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        (None, size)
    } else {
        let id = s.objects.lookup(file).ok_or(ERROR_INVALID_HANDLE)?;
        let Some(KObj::File(f)) = s.objects.get(id) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        if !f.read || (writable && !f.write) {
            return Err(ERROR_ACCESS_DENIED);
        }
        let f = f.clone();
        let len = s.vfs.file_size(&f);
        if size == 0 && len == 0 {
            return Err(ERROR_FILE_INVALID);
        }
        // A larger maximum size than the file grows a writable file to that size.
        if size > len {
            if !writable {
                return Err(ERROR_ACCESS_DENIED);
            }
            s.vfs.set_len(&f, size).map_err(|e| e.win32())?;
        }
        (Some(id), if size == 0 { len } else { size })
    };
    if size > u32::MAX as u64 {
        return Err(super::kernel32::ERROR_NOT_ENOUGH_MEMORY);
    }
    if let Some(id) = file_id {
        // The section keeps the file open until the section is closed.
        s.objects.add_ref(id);
    }
    let (h, _) = s.objects.create_handle(
        KObj::FileMapping {
            file: file_id,
            size: size as u32,
        },
        name,
    );
    Ok((h, 0))
}

fn create_file_mapping(s: &mut Session, name: Option<String>, file: u32, protect: u32, hi: u32, lo: u32) -> ApiResult {
    match create_mapping(s, file, protect, ((hi as u64) << 32) | lo as u64, name) {
        Ok((h, err)) => {
            s.set_last_error(err);
            Ok(ApiRet::Ret(h))
        }
        Err(e) => {
            s.set_last_error(e);
            Ok(ApiRet::Ret(0))
        }
    }
}

fn create_file_mapping_a(s: &mut Session) -> ApiResult {
    let [file, _sa, protect, hi, lo, name] = s.args::<6>()?;
    let name = s.read_str_opt(name)?;
    create_file_mapping(s, name, file, protect, hi, lo)
}

fn create_file_mapping_w(s: &mut Session) -> ApiResult {
    let [file, _sa, protect, hi, lo, name] = s.args::<6>()?;
    let name = s.read_wstr_opt(name)?;
    create_file_mapping(s, name, file, protect, hi, lo)
}

fn open_file_mapping(s: &mut Session, name: Option<String>) -> ApiResult {
    let Some(name) = name else {
        s.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(ApiRet::Ret(0));
    };
    match s.objects.find_named(&name) {
        Some(id) if matches!(s.objects.get(id), Some(KObj::FileMapping { .. })) => Ok(ApiRet::Ret(s.objects.open(id))),
        Some(_) => {
            s.set_last_error(ERROR_INVALID_HANDLE);
            Ok(ApiRet::Ret(0))
        }
        None => {
            s.set_last_error(ERROR_FILE_NOT_FOUND);
            Ok(ApiRet::Ret(0))
        }
    }
}

fn open_file_mapping_a(s: &mut Session) -> ApiResult {
    let [_access, _inherit, name] = s.args::<3>()?;
    let name = s.read_str_opt(name)?;
    open_file_mapping(s, name)
}

fn open_file_mapping_w(s: &mut Session) -> ApiResult {
    let [_access, _inherit, name] = s.args::<3>()?;
    let name = s.read_wstr_opt(name)?;
    open_file_mapping(s, name)
}

pub static KERNEL32_MAPPING_EXPORTS: &[ExportDef] = &[
    export!("CreateFileMappingA", 6, create_file_mapping_a),
    export!("CreateFileMappingW", 6, create_file_mapping_w),
    export!("OpenFileMappingA", 3, open_file_mapping_a),
    export!("OpenFileMappingW", 3, open_file_mapping_w),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_sections() {
        let mut s = crate::testutil::session_with(&drydock_fixtures::exit_with(0));
        let name = || Some("Lock".to_string());
        let (h1, e1) = create_mapping(&mut s, INVALID_HANDLE_VALUE, PAGE_READONLY, 32, name()).unwrap();
        assert_eq!(e1, 0);
        let (h2, e2) = create_mapping(&mut s, INVALID_HANDLE_VALUE, PAGE_READWRITE, 64, name()).unwrap();
        assert_eq!(e2, ERROR_ALREADY_EXISTS);
        assert_ne!(h1, h2);
        assert_eq!(s.objects.lookup(h1), s.objects.lookup(h2));
        // Anonymous paging-file sections need a size.
        assert_eq!(
            create_mapping(&mut s, INVALID_HANDLE_VALUE, PAGE_READWRITE, 0, None),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            create_mapping(&mut s, INVALID_HANDLE_VALUE, 0x01, 16, None),
            Err(ERROR_INVALID_PARAMETER)
        );
        // Closing every handle destroys the named section.
        s.objects.close(h1).unwrap();
        s.objects.close(h2).unwrap();
        assert_eq!(s.objects.find_named("Lock"), None);
    }

    #[test]
    fn name_of_another_type() {
        let mut s = crate::testutil::session_with(&drydock_fixtures::exit_with(0));
        s.objects.create_handle(
            KObj::Event {
                manual: true,
                signaled: false,
            },
            Some("Shared".into()),
        );
        assert_eq!(
            create_mapping(&mut s, INVALID_HANDLE_VALUE, PAGE_READWRITE, 16, Some("Shared".into())),
            Err(ERROR_INVALID_HANDLE)
        );
    }
}
