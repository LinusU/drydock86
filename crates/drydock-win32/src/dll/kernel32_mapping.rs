//! kernel32: file-mapping (section) objects.
//!
//! Sections are named kernel objects in the same namespace as events, mutexes and
//! semaphores. Programs create one to detect a second running instance (a named
//! section that already exists sets `ERROR_ALREADY_EXISTS`).
//!
//! A view is a copy of the section's contents in its own region of the address
//! space. A writable view of a file-backed section is written back to the file when
//! it is flushed or unmapped. Two views of one section do not see each other's
//! changes.

use super::kernel32::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::api::*;
use crate::export;
use crate::objects::{KObj, ObjId};
use crate::session::Session;
use drydock_core::mem::{ALLOC_GRANULARITY, PAGE_SIZE, RegionKind};
use serde::{Deserialize, Serialize};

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

const FILE_MAP_COPY: u32 = 0x1;
const FILE_MAP_WRITE: u32 = 0x2;
const FILE_MAP_READ: u32 = 0x4;
const FILE_MAP_EXECUTE: u32 = 0x20;
const ERROR_MAPPED_ALIGNMENT: u32 = 1132;
const ERROR_INVALID_ADDRESS: u32 = 487;

/// A mapped view of a section.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct View {
    /// The section; the view holds a reference to it.
    section: ObjId,
    /// Offset of the view in the section.
    offset: u32,
    size: u32,
    /// Changes go back to the section's file.
    write_back: bool,
}

/// Map `size` bytes of a section from `offset` (0: to the end) at `want` (0: anywhere).
/// Returns the base address or the error.
fn map_view(s: &mut Session, h: u32, access: u32, offset: u64, size: u32, want: u32) -> Result<u32, u32> {
    let id = s.objects.lookup(h).ok_or(ERROR_INVALID_HANDLE)?;
    let Some(KObj::FileMapping { file, size: msize }) = s.objects.get(id) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let (file, msize) = (*file, *msize);
    if !offset.is_multiple_of(ALLOC_GRANULARITY as u64) {
        return Err(ERROR_MAPPED_ALIGNMENT);
    }
    if offset >= msize as u64 || access & (FILE_MAP_COPY | FILE_MAP_WRITE | FILE_MAP_READ | FILE_MAP_EXECUTE) == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let offset = offset as u32;
    let size = if size == 0 { msize - offset } else { size };
    if size > msize - offset {
        return Err(ERROR_ACCESS_DENIED);
    }
    let writable = access & (FILE_MAP_WRITE | FILE_MAP_COPY) != 0;
    let protect = match (writable, access & FILE_MAP_EXECUTE != 0) {
        (false, false) => 0x02, // PAGE_READONLY
        (true, false) => 0x04,  // PAGE_READWRITE
        (false, true) => 0x20,  // PAGE_EXECUTE_READ
        (true, true) => 0x40,   // PAGE_EXECUTE_READWRITE
    };
    let base = s
        .mem
        .reserve((want != 0).then_some(want), size, RegionKind::Private, protect, "MapViewOfFile")
        .map_err(|_| if want != 0 { ERROR_INVALID_ADDRESS } else { super::kernel32::ERROR_NOT_ENOUGH_MEMORY })?;
    s.mem.commit(base, size, protect).map_err(|_| super::kernel32::ERROR_NOT_ENOUGH_MEMORY)?;
    if let Some(fid) = file
        && let Some(KObj::File(f)) = s.objects.get(fid)
    {
        let mut f = f.clone();
        f.pos = offset as u64;
        let mut data = vec![0u8; size as usize];
        let n = s.vfs.read(&mut f, &mut data).unwrap_or(0);
        s.mem.write_force(base, &data[..n]).map_err(|_| ERROR_ACCESS_DENIED)?;
    }
    s.objects.add_ref(id);
    let write_back = file.is_some() && access & FILE_MAP_WRITE != 0;
    s.process.views.insert(
        base,
        View {
            section: id,
            offset,
            size,
            write_back,
        },
    );
    Ok(base)
}

/// The base address of the view containing `addr`.
fn view_at(s: &Session, addr: u32) -> Option<u32> {
    let (&base, v) = s.process.views.range(..=addr).next_back()?;
    (addr - base < v.size.div_ceil(PAGE_SIZE) * PAGE_SIZE).then_some(base)
}

/// Write a view's contents from `from` for `len` bytes back to its section's file.
fn write_back(s: &mut Session, base: u32, from: u32, len: u32) -> Result<(), u32> {
    let v = s.process.views[&base].clone();
    if !v.write_back {
        return Ok(());
    }
    let Some(KObj::FileMapping { file: Some(fid), .. }) = s.objects.get(v.section) else {
        return Ok(());
    };
    let Some(KObj::File(f)) = s.objects.get(*fid) else {
        return Ok(());
    };
    let mut f = f.clone();
    let len = len.min(v.size - from);
    let data = s.mem.read_vec(base + from, len).map_err(|_| ERROR_INVALID_ADDRESS)?;
    f.pos = (v.offset + from) as u64;
    let now = s.filetime_now();
    s.vfs.write(&mut f, &data, now).map_err(|e| e.win32())?;
    Ok(())
}

fn finish(s: &mut Session, r: Result<u32, u32>) -> ApiResult {
    match r {
        Ok(v) => Ok(ApiRet::Ret(v)),
        Err(e) => {
            s.set_last_error(e);
            Ok(ApiRet::Ret(0))
        }
    }
}

fn map_view_of_file(s: &mut Session) -> ApiResult {
    let [h, access, hi, lo, size] = s.args::<5>()?;
    let r = map_view(s, h, access, ((hi as u64) << 32) | lo as u64, size, 0);
    finish(s, r)
}

fn map_view_of_file_ex(s: &mut Session) -> ApiResult {
    let [h, access, hi, lo, size, want] = s.args::<6>()?;
    let r = map_view(s, h, access, ((hi as u64) << 32) | lo as u64, size, want);
    finish(s, r)
}

fn flush_view_of_file(s: &mut Session) -> ApiResult {
    let [addr, len] = s.args::<2>()?;
    let r = match view_at(s, addr) {
        Some(base) => {
            let from = addr - base;
            let len = if len == 0 { u32::MAX } else { len };
            write_back(s, base, from.min(s.process.views[&base].size), len).map(|_| 1)
        }
        None => Err(ERROR_INVALID_ADDRESS),
    };
    finish(s, r)
}

fn unmap_view_of_file(s: &mut Session) -> ApiResult {
    let [addr] = s.args::<1>()?;
    let Some(base) = view_at(s, addr) else {
        s.set_last_error(ERROR_INVALID_ADDRESS);
        return Ok(ApiRet::Ret(0));
    };
    let size = s.process.views[&base].size;
    if let Err(e) = write_back(s, base, 0, size) {
        s.set_last_error(e);
        return Ok(ApiRet::Ret(0));
    }
    let v = s.process.views.remove(&base).unwrap();
    let _ = s.mem.release(base);
    if let Some(obj) = s.objects.release(v.section) {
        super::kernel32::destroy_object(s, obj);
    }
    Ok(ApiRet::Ret(1))
}

pub static KERNEL32_MAPPING_EXPORTS: &[ExportDef] = &[
    export!("CreateFileMappingA", 6, create_file_mapping_a),
    export!("CreateFileMappingW", 6, create_file_mapping_w),
    export!("FlushViewOfFile", 2, flush_view_of_file),
    export!("MapViewOfFile", 5, map_view_of_file),
    export!("MapViewOfFileEx", 6, map_view_of_file_ex),
    export!("OpenFileMappingA", 3, open_file_mapping_a),
    export!("OpenFileMappingW", 3, open_file_mapping_w),
    export!("UnmapViewOfFile", 1, unmap_view_of_file),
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

    /// A writable view sees the file's contents, and its changes reach the file when
    /// it is unmapped.
    #[test]
    fn file_views_write_back() {
        use crate::vfs::Disposition;
        let mut s = crate::testutil::session_with(&drydock_fixtures::exit_with(0));
        let p = s.guest_path("C:\\VIEW.DAT").unwrap();
        let (mut f, _) = s.vfs.open(&p, true, true, Disposition::CreateAlways, 0).unwrap();
        s.vfs.write(&mut f, b"hello world", 0).unwrap();
        let (fh, _) = s.objects.create_handle(KObj::File(f.clone()), None);
        let (mh, _) = create_mapping(&mut s, fh, PAGE_READWRITE, 0, None).unwrap();
        // Unaligned offsets are rejected.
        assert_eq!(map_view(&mut s, mh, FILE_MAP_WRITE, 3, 0, 0), Err(ERROR_MAPPED_ALIGNMENT));
        let base = map_view(&mut s, mh, FILE_MAP_WRITE, 0, 0, 0).unwrap();
        assert_eq!(s.mem.read_vec(base, 11).unwrap(), b"hello world");
        s.mem.write(base, b"J").unwrap();
        // The view keeps the section alive after its handle is closed.
        s.objects.close(mh).unwrap();
        s.objects.close(fh).unwrap();
        assert!(view_at(&s, base + 5).is_some());
        let size = s.process.views[&base].size;
        write_back(&mut s, base, 0, size).unwrap();
        let mut out = [0u8; 11];
        f.pos = 0;
        s.vfs.read(&mut f, &mut out).unwrap();
        assert_eq!(&out, b"Jello world");
    }
}
