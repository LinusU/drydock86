//! winmm: multimedia file I/O (mmio) with RIFF chunk navigation.
//!
//! Disk files use the virtual file system with unbuffered I/O. Memory files use
//! caller-provided guest buffers. Custom I/O procedures are unsupported.

use crate::api::*;
use crate::export;
use crate::objects::KObj;
use crate::session::Session;
use crate::vfs::{Disposition, GuestPath};
use serde::{Deserialize, Serialize};

const MMIO_RWMODE: u32 = 0x3;
const MMIO_CREATE: u32 = 0x1000;
const MMIO_PARSE: u32 = 0x100;
const MMIO_DELETE: u32 = 0x200;
const MMIO_EXIST: u32 = 0x4000;
const MMIO_FINDCHUNK: u32 = 0x10;
const MMIO_FINDRIFF: u32 = 0x20;
const MMIO_FINDLIST: u32 = 0x40;
const MMIO_CREATERIFF: u32 = 0x20;
const MMIO_CREATELIST: u32 = 0x40;
const MMIO_DIRTY: u32 = 0x1000_0000;

const MMIOERR_FILENOTFOUND: u32 = 257;
const MMIOERR_CANNOTOPEN: u32 = 259;
const MMIOERR_CANNOTREAD: u32 = 261;
const MMIOERR_CANNOTWRITE: u32 = 262;
const MMIOERR_CANNOTSEEK: u32 = 263;
const MMIOERR_CHUNKNOTFOUND: u32 = 265;
const MMIOERR_UNBUFFERED: u32 = 270;
const MMSYSERR_INVALHANDLE: u32 = 5;

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*s)
}
const FOURCC_RIFF: u32 = fourcc(b"RIFF");
const FOURCC_LIST: u32 = fourcc(b"LIST");
const FOURCC_MEM: u32 = fourcc(b"MEM ");

/// An open mmio file: the open flags, keyed by its handle.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MmioFile {
    pub flags: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MmioMemory {
    base: u32,
    capacity: u32,
    len: u32,
    pos: u32,
}

fn memory_file(s: &Session, h: u32) -> Option<MmioMemory> {
    match s.objects.by_handle(h)? {
        KObj::MmioMemory(m) => Some(*m),
        _ => None,
    }
}

fn memory_file_mut(s: &mut Session, h: u32) -> Option<&mut MmioMemory> {
    let id = s.objects.lookup(h)?;
    match s.objects.get_mut(id)? {
        KObj::MmioMemory(m) => Some(m),
        _ => None,
    }
}

fn is_mmio(s: &Session, h: u32) -> bool {
    s.winmm.mmio.contains_key(&h)
}

fn file_pos(s: &mut Session, h: u32) -> Option<u64> {
    if let Some(m) = memory_file(s, h) {
        return Some(m.pos.into());
    }
    super::kernel32_file::with_file(s, h, |_, f| f.pos)
}

fn seek_to(s: &mut Session, h: u32, pos: u64) -> Option<()> {
    if let Some(m) = memory_file_mut(s, h) {
        if pos > u64::from(m.capacity) {
            return None;
        }
        m.pos = pos as u32;
        return Some(());
    }
    super::kernel32_file::with_file(s, h, |_, f| f.pos = pos)
}

fn read_bytes(s: &mut Session, h: u32, n: usize) -> Option<Vec<u8>> {
    if let Some(m) = memory_file(s, h) {
        let count = n.min(m.len.saturating_sub(m.pos) as usize) as u32;
        if count == 0 {
            return Some(Vec::new());
        }
        let data = s.mem.read_vec(m.base + m.pos, count).ok()?;
        memory_file_mut(s, h)?.pos += count;
        return Some(data);
    }
    super::kernel32_file::with_file(s, h, |s, f| {
        let mut b = vec![0u8; n];
        let mut done = 0;
        while done < n {
            match s.vfs.read(f, &mut b[done..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => done += k,
            }
        }
        b.truncate(done);
        b
    })
}

fn write_bytes(s: &mut Session, h: u32, data: &[u8]) -> Option<bool> {
    if let Some(m) = memory_file(s, h) {
        if s.winmm.mmio.get(&h)?.flags & MMIO_RWMODE == 0 || data.len() > (m.capacity - m.pos) as usize {
            return Some(false);
        }
        s.mem.write(m.base + m.pos, data).ok()?;
        let file = memory_file_mut(s, h)?;
        file.pos += data.len() as u32;
        file.len = file.len.max(file.pos);
        return Some(true);
    }
    let now = s.filetime_now();
    super::kernel32_file::with_file(s, h, |s, f| s.vfs.write(f, data, now).is_ok_and(|n| n == data.len()))
}

fn mmio_open_a(s: &mut Session) -> ApiResult {
    mmio_open(s, false)
}

fn mmio_open_w(s: &mut Session) -> ApiResult {
    mmio_open(s, true)
}

fn mmio_open(s: &mut Session, wide: bool) -> ApiResult {
    let [name_p, info, flags] = s.args::<3>()?;
    let set_err = |s: &mut Session, e: u32| -> Result<(), ApiError> {
        if info != 0 {
            s.mem.write_u32(info + 12, e)?; // wErrorRet
        }
        Ok(())
    };
    if info != 0 {
        let (fcc, proc_) = (s.mem.read_u32(info + 4)?, s.mem.read_u32(info + 8)?);
        if proc_ == 0 && fcc == FOURCC_MEM {
            let capacity = s.mem.read_u32(info + 20)?;
            let base = s.mem.read_u32(info + 24)?;
            let valid = base != 0 && (capacity as i32) > 0 && base.checked_add(capacity).is_some();
            let accessible = valid
                && (flags & MMIO_RWMODE == 1 || s.mem.is_readable(base, capacity))
                && (flags & MMIO_RWMODE == 0 || s.mem.is_writable(base, capacity));
            if name_p != 0 || !accessible || flags & (MMIO_DELETE | MMIO_EXIST | MMIO_PARSE) != 0 {
                set_err(s, MMIOERR_CANNOTOPEN)?;
                return Ok(ApiRet::Ret(0));
            }
            let len = if flags & MMIO_CREATE != 0 { 0 } else { capacity };
            let memory = MmioMemory {
                base,
                capacity,
                len,
                pos: 0,
            };
            let (h, _) = s.objects.create_handle(KObj::MmioMemory(memory), None);
            s.winmm.mmio.insert(h, MmioFile { flags });
            write_memory_info(s, info, h, flags, memory)?;
            return Ok(ApiRet::Ret(h));
        }
        if proc_ != 0 || (fcc != 0 && fcc != fourcc(b"DOS ")) {
            s.missing("mmioOpen", format!("I/O procedure {fcc:#x} / {proc_:#x}"));
            set_err(s, MMIOERR_CANNOTOPEN)?;
            return Ok(ApiRet::Ret(0));
        }
    }
    let name = if wide {
        s.read_wstr_opt(name_p)?
    } else {
        s.read_str_opt(name_p)?
    }
    .unwrap_or_default();
    let Some(p): Option<GuestPath> = s.guest_path(&name) else {
        set_err(s, MMIOERR_FILENOTFOUND)?;
        return Ok(ApiRet::Ret(0));
    };
    if flags & MMIO_PARSE != 0 {
        let path = p.display();
        if wide {
            if s.write_wstr_buf(name_p, 128, &path)?.is_err() {
                set_err(s, MMIOERR_CANNOTOPEN)?;
                return Ok(ApiRet::Ret(0));
            }
        } else {
            s.write_str_trunc(name_p, 128, &path)?;
        }
        return Ok(ApiRet::Ret(1));
    }
    if flags & MMIO_DELETE != 0 {
        return Ok(ApiRet::Ret(s.vfs.delete(&p).is_ok() as u32));
    }
    let (read, write) = match flags & MMIO_RWMODE {
        1 => (false, true),
        2 => (true, true),
        _ => (true, false),
    };
    let disp = if flags & MMIO_CREATE != 0 {
        Disposition::CreateAlways
    } else {
        Disposition::OpenExisting
    };
    let now = s.filetime_now();
    match s.vfs.open(&p, read || flags & MMIO_EXIST != 0, write, disp, now) {
        Ok((f, _)) => {
            if flags & MMIO_EXIST != 0 {
                return Ok(ApiRet::Ret(1));
            }
            let (h, _) = s.objects.create_handle(KObj::File(f), None);
            s.winmm.mmio.insert(h, MmioFile { flags });
            if info != 0 {
                s.mem.write_u32(info + 12, 0)?;
                s.mem.write_u32(info + 68, h)?; // hmmio
            }
            Ok(ApiRet::Ret(h))
        }
        Err(e) => {
            let code = match e {
                crate::vfs::VfsError::NotFound | crate::vfs::VfsError::PathNotFound => MMIOERR_FILENOTFOUND,
                _ => MMIOERR_CANNOTOPEN,
            };
            set_err(s, code)?;
            Ok(ApiRet::Ret(0))
        }
    }
}

fn mmio_close(s: &mut Session) -> ApiResult {
    let [h, _flags] = s.args::<2>()?;
    if s.winmm.mmio.remove(&h).is_none() {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    if let Ok(Some(obj)) = s.objects.close(h) {
        super::kernel32::destroy_object(s, obj);
    }
    Ok(ApiRet::Ret(0))
}

fn mmio_read(s: &mut Session) -> ApiResult {
    let [h, buf, n] = s.args::<3>()?;
    if !is_mmio(s, h) || (n as i32) < 0 {
        return Ok(ApiRet::Ret(u32::MAX));
    }
    let Some(data) = read_bytes(s, h, n as usize) else {
        return Ok(ApiRet::Ret(u32::MAX));
    };
    s.mem.write(buf, &data)?;
    Ok(ApiRet::Ret(data.len() as u32))
}

fn mmio_write(s: &mut Session) -> ApiResult {
    let [h, buf, n] = s.args::<3>()?;
    if !is_mmio(s, h) || (n as i32) < 0 {
        return Ok(ApiRet::Ret(u32::MAX));
    }
    let data = s.mem.read_vec(buf, n)?;
    match write_bytes(s, h, &data) {
        Some(true) => Ok(ApiRet::Ret(n)),
        _ => Ok(ApiRet::Ret(u32::MAX)),
    }
}

fn mmio_seek(s: &mut Session) -> ApiResult {
    let [h, off, origin] = s.args::<3>()?;
    if !is_mmio(s, h) {
        return Ok(ApiRet::Ret(u32::MAX));
    }
    let cur = file_pos(s, h).unwrap_or(0) as i64;
    let size = if let Some(m) = memory_file(s, h) {
        i64::from(m.len)
    } else {
        super::kernel32_file::with_file(s, h, |s, f| s.vfs.file_size(f)).unwrap_or(0) as i64
    };
    let base = match origin {
        0 => 0,
        1 => cur,
        2 => size,
        _ => return Ok(ApiRet::Ret(u32::MAX)),
    };
    let new = base + off as i32 as i64;
    if new < 0 || seek_to(s, h, new as u64).is_none() {
        return Ok(ApiRet::Ret(u32::MAX));
    }
    Ok(ApiRet::Ret(new as u32))
}

fn mmio_set_buffer(s: &mut Session) -> ApiResult {
    let [h, _buf, _cch, _flags] = s.args::<4>()?;
    Ok(ApiRet::Ret(if is_mmio(s, h) { 0 } else { MMSYSERR_INVALHANDLE }))
}

fn write_memory_info(s: &mut Session, info: u32, h: u32, flags: u32, m: MmioMemory) -> Result<(), ApiError> {
    let mut b = [0; 72];
    for (offset, value) in [
        (0, flags),
        (4, FOURCC_MEM),
        (20, m.capacity),
        (24, m.base),
        (28, m.base + m.pos),
        (32, m.base + m.len),
        (36, m.base + m.capacity),
        (68, h),
    ] {
        b[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    Ok(s.mem.write(info, &b)?)
}

fn mmio_get_info(s: &mut Session) -> ApiResult {
    let [h, info, _flags] = s.args::<3>()?;
    let Some(f) = s.winmm.mmio.get(&h).cloned() else {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    };
    if let Some(m) = memory_file(s, h) {
        write_memory_info(s, info, h, f.flags, m)?;
        return Ok(ApiRet::Ret(0));
    }
    // Unbuffered disk file: there is no buffer and the disk offset is the file position.
    let pos = file_pos(s, h).unwrap_or(0) as u32;
    let mut b = vec![0u8; 72];
    b[0..4].copy_from_slice(&f.flags.to_le_bytes());
    b[4..8].copy_from_slice(&fourcc(b"DOS ").to_le_bytes());
    b[44..48].copy_from_slice(&pos.to_le_bytes()); // lDiskOffset
    b[68..72].copy_from_slice(&h.to_le_bytes());
    s.mem.write(info, &b)?;
    Ok(ApiRet::Ret(0))
}

fn mmio_set_info(s: &mut Session) -> ApiResult {
    let [h, info, _flags] = s.args::<3>()?;
    if let Some(m) = memory_file(s, h) {
        let next = s.mem.read_u32(info + 28)?;
        let Some(pos) = next.checked_sub(m.base).filter(|&p| p <= m.capacity) else {
            return Ok(ApiRet::Ret(MMIOERR_CANNOTSEEK));
        };
        if let Some(file) = memory_file_mut(s, h) {
            file.pos = pos;
        }
    }
    Ok(ApiRet::Ret(if is_mmio(s, h) { 0 } else { MMSYSERR_INVALHANDLE }))
}

/// MMCKINFO: ckid, cksize, fccType, dwDataOffset, dwFlags.
fn read_ck(s: &Session, p: u32) -> Result<[u32; 5], ApiError> {
    let mut v = [0u32; 5];
    for (i, x) in v.iter_mut().enumerate() {
        *x = s.mem.read_u32(p + 4 * i as u32)?;
    }
    Ok(v)
}

fn write_ck(s: &mut Session, p: u32, v: [u32; 5]) -> Result<(), ApiError> {
    for (i, x) in v.iter().enumerate() {
        s.mem.write_u32(p + 4 * i as u32, *x)?;
    }
    Ok(())
}

fn mmio_descend(s: &mut Session) -> ApiResult {
    let [h, ck_p, parent_p, flags] = s.args::<4>()?;
    if !is_mmio(s, h) {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    let want = read_ck(s, ck_p)?;
    let end = if parent_p != 0 {
        let p = read_ck(s, parent_p)?;
        Some(p[3] as u64 + p[1] as u64)
    } else {
        None
    };
    let mut pos = file_pos(s, h).unwrap_or(0);
    loop {
        if end.is_some_and(|e| pos + 8 > e) {
            return Ok(ApiRet::Ret(MMIOERR_CHUNKNOTFOUND));
        }
        if seek_to(s, h, pos).is_none() {
            return Ok(ApiRet::Ret(MMIOERR_CHUNKNOTFOUND));
        }
        let hdr = read_bytes(s, h, 8).unwrap_or_default();
        if hdr.len() < 8 {
            return Ok(ApiRet::Ret(MMIOERR_CHUNKNOTFOUND));
        }
        let id = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let size = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
        let data = pos + 8;
        let container = id == FOURCC_RIFF || id == FOURCC_LIST;
        let ty = if container {
            match read_bytes(s, h, 4) {
                Some(t) if t.len() == 4 => u32::from_le_bytes(t[..4].try_into().unwrap()),
                _ => return Ok(ApiRet::Ret(MMIOERR_CANNOTREAD)),
            }
        } else {
            0
        };
        let found = if flags & MMIO_FINDCHUNK != 0 {
            id == want[0]
        } else if flags & MMIO_FINDRIFF != 0 {
            id == FOURCC_RIFF && ty == want[2]
        } else if flags & MMIO_FINDLIST != 0 {
            id == FOURCC_LIST && ty == want[2]
        } else {
            true
        };
        if found {
            write_ck(s, ck_p, [id, size, ty, data as u32, 0])?;
            seek_to(s, h, if container { data + 4 } else { data });
            return Ok(ApiRet::Ret(0));
        }
        pos = data + ((size as u64 + 1) & !1);
    }
}

fn mmio_ascend(s: &mut Session) -> ApiResult {
    let [h, ck_p, _flags] = s.args::<3>()?;
    if !is_mmio(s, h) {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    let mut ck = read_ck(s, ck_p)?;
    let data = ck[3] as u64;
    if ck[4] & MMIO_DIRTY != 0 {
        // A chunk being written: its size is what was written since its header.
        let pos = file_pos(s, h).unwrap_or(0);
        let size = pos.saturating_sub(data) as u32;
        if size & 1 != 0 && write_bytes(s, h, &[0]) != Some(true) {
            return Ok(ApiRet::Ret(MMIOERR_CANNOTWRITE));
        }
        if size != ck[1] {
            seek_to(s, h, data - 4);
            if write_bytes(s, h, &size.to_le_bytes()) != Some(true) {
                return Ok(ApiRet::Ret(MMIOERR_CANNOTWRITE));
            }
            ck[1] = size;
        }
        ck[4] &= !MMIO_DIRTY;
        write_ck(s, ck_p, ck)?;
    }
    if seek_to(s, h, data + ((ck[1] as u64 + 1) & !1)).is_none() {
        return Ok(ApiRet::Ret(MMIOERR_CANNOTSEEK));
    }
    Ok(ApiRet::Ret(0))
}

fn mmio_create_chunk(s: &mut Session) -> ApiResult {
    let [h, ck_p, flags] = s.args::<3>()?;
    if !is_mmio(s, h) {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    let mut ck = read_ck(s, ck_p)?;
    if flags & MMIO_CREATERIFF != 0 {
        ck[0] = FOURCC_RIFF;
    } else if flags & MMIO_CREATELIST != 0 {
        ck[0] = FOURCC_LIST;
    }
    let container = ck[0] == FOURCC_RIFF || ck[0] == FOURCC_LIST;
    let pos = file_pos(s, h).unwrap_or(0);
    let mut hdr = Vec::with_capacity(12);
    hdr.extend_from_slice(&ck[0].to_le_bytes());
    hdr.extend_from_slice(&ck[1].to_le_bytes());
    if container {
        hdr.extend_from_slice(&ck[2].to_le_bytes());
    }
    if write_bytes(s, h, &hdr) != Some(true) {
        return Ok(ApiRet::Ret(MMIOERR_CANNOTWRITE));
    }
    ck[3] = (pos + 8) as u32;
    ck[4] = MMIO_DIRTY;
    write_ck(s, ck_p, ck)?;
    Ok(ApiRet::Ret(0))
}

fn mmio_string_to_fourcc_a(s: &mut Session) -> ApiResult {
    let [p, flags] = s.args::<2>()?;
    let mut b = [b' '; 4];
    let text = s.mem.read_cstr(p, 4)?;
    for (d, c) in b.iter_mut().zip(text.iter()) {
        *d = if flags & 0x10 != 0 { c.to_ascii_uppercase() } else { *c }; // MMIO_TOUPPER
    }
    Ok(ApiRet::Ret(u32::from_le_bytes(b)))
}

fn mmio_advance(s: &mut Session) -> ApiResult {
    let [h, _info, _flags] = s.args::<3>()?;
    s.missing("mmioAdvance", "direct access to mmio buffers".into());
    Ok(ApiRet::Ret(if is_mmio(s, h) {
        MMIOERR_UNBUFFERED
    } else {
        MMSYSERR_INVALHANDLE
    }))
}

pub static MMIO_EXPORTS: &[ExportDef] = &[
    export!("mmioAdvance", 3, mmio_advance),
    export!("mmioAscend", 3, mmio_ascend),
    export!("mmioClose", 2, mmio_close),
    export!("mmioCreateChunk", 3, mmio_create_chunk),
    export!("mmioDescend", 4, mmio_descend),
    export!("mmioGetInfo", 3, mmio_get_info),
    export!("mmioOpenA", 3, mmio_open_a),
    export!("mmioOpenW", 3, mmio_open_w),
    export!("mmioRead", 3, mmio_read),
    export!("mmioSeek", 3, mmio_seek),
    export!("mmioSetBuffer", 4, mmio_set_buffer),
    export!("mmioSetInfo", 3, mmio_set_info),
    export!("mmioStringToFOURCCA", 2, mmio_string_to_fourcc_a),
    export!("mmioWrite", 3, mmio_write),
];

#[cfg(test)]
mod tests {
    use crate::session::{RunLimit, RunStop};
    use drydock_fixtures::PeBuilder;
    use iced_x86::code_asm::*;

    #[test]
    fn reads_riff_chunks_from_guest_memory() {
        let wave = b"RIFF\x0e\0\0\0WAVEdata\x02\0\0\0\x34\x12";
        let pe = PeBuilder::new()
            .import("WINMM.DLL", &["mmioOpenA", "mmioDescend", "mmioRead", "mmioClose"])
            .import("KERNEL32.DLL", &["ExitProcess"])
            .data(wave)
            .bss(144)
            .build(|a, l| {
                let info = l.data + 32;
                let chunk = l.data + 104;
                let out = l.data + 124;
                a.mov(dword_ptr(info + 4), super::FOURCC_MEM)?;
                a.mov(dword_ptr(info + 20), wave.len() as u32)?;
                a.mov(dword_ptr(info + 24), l.data)?;
                for arg in [0, info, 0] {
                    a.push(arg as i32)?;
                }
                a.call(dword_ptr(l.import("WINMM.DLL", "mmioOpenA")))?;
                a.mov(ebx, eax)?;
                // Enter the RIFF container, then locate its first child.
                for _ in 0..2 {
                    for arg in [0, 0, chunk] {
                        a.push(arg as i32)?;
                    }
                    a.push(ebx)?;
                    a.call(dword_ptr(l.import("WINMM.DLL", "mmioDescend")))?;
                }
                a.push(2)?;
                a.push(out as i32)?;
                a.push(ebx)?;
                a.call(dword_ptr(l.import("WINMM.DLL", "mmioRead")))?;
                a.push(0)?;
                a.push(ebx)?;
                a.call(dword_ptr(l.import("WINMM.DLL", "mmioClose")))?;
                a.push(dword_ptr(out))?;
                a.call(dword_ptr(l.import("KERNEL32.DLL", "ExitProcess")))
            });
        let mut s = crate::testutil::session_with(&pe);
        assert_eq!(
            s.run(RunLimit {
                until_ns: 1_000_000_000,
                max_insns: None,
                stop_on_present: false,
                jump_idle: true,
            }),
            RunStop::Exited { code: 0x1234 }
        );
    }

    /// A RIFF file written with mmioCreateChunk/mmioAscend is found again with
    /// mmioDescend; the sizes are patched in and the odd chunk is padded.
    #[test]
    fn riff_chunks_round_trip() {
        riff_round_trip("mmioOpenA", b"C:\\TEST\\A.WAV\0".to_vec());
    }

    #[test]
    fn riff_chunks_round_trip_unicode() {
        let filename = "C:\\TEST\\Ω.WAV\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        riff_round_trip("mmioOpenW", filename);
    }

    fn riff_round_trip(open: &str, mut data: Vec<u8>) {
        const W: &str = "WINMM.DLL";
        data.resize(32, 0);
        // RIFF MMCKINFO at +32 (fccType WAVE), chunk MMCKINFO at +64 (ckid "fmt "),
        // payload at +96.
        data.resize(128, 0);
        data[40..44].copy_from_slice(b"WAVE");
        data[64..68].copy_from_slice(b"fmt ");
        data[96..99].copy_from_slice(b"abc");
        let pe = PeBuilder::new()
            .import("KERNEL32.DLL", &["ExitProcess"])
            .import(
                W,
                &[
                    open,
                    "mmioClose",
                    "mmioCreateChunk",
                    "mmioAscend",
                    "mmioDescend",
                    "mmioWrite",
                ],
            )
            .data(&data)
            .build(|a, l| {
                let f = |n: &str| dword_ptr(l.import(W, n));
                // Write.
                a.push(0x1001)?; // MMIO_CREATE | MMIO_WRITE
                a.push(0)?;
                a.push(l.data)?;
                a.call(f(open))?;
                a.mov(esi, eax)?;
                a.push(0x20)?; // MMIO_CREATERIFF
                a.push(l.data + 32)?;
                a.push(esi)?;
                a.call(f("mmioCreateChunk"))?;
                a.push(0)?;
                a.push(l.data + 64)?;
                a.push(esi)?;
                a.call(f("mmioCreateChunk"))?;
                a.push(3)?;
                a.push(l.data + 96)?;
                a.push(esi)?;
                a.call(f("mmioWrite"))?;
                a.push(0)?;
                a.push(l.data + 64)?;
                a.push(esi)?;
                a.call(f("mmioAscend"))?;
                a.push(0)?;
                a.push(l.data + 32)?;
                a.push(esi)?;
                a.call(f("mmioAscend"))?;
                a.push(0)?;
                a.push(esi)?;
                a.call(f("mmioClose"))?;
                // Clear the sizes and read back.
                a.mov(dword_ptr(l.data + 36), 0)?;
                a.mov(dword_ptr(l.data + 68), 0)?;
                a.push(0)?; // MMIO_READ
                a.push(0)?;
                a.push(l.data)?;
                a.call(f(open))?;
                a.mov(esi, eax)?;
                a.push(0x20)?; // MMIO_FINDRIFF
                a.push(0)?;
                a.push(l.data + 32)?;
                a.push(esi)?;
                a.call(f("mmioDescend"))?;
                a.mov(edi, eax)?;
                a.push(0x10)?; // MMIO_FINDCHUNK
                a.push(l.data + 32)?;
                a.push(l.data + 64)?;
                a.push(esi)?;
                a.call(f("mmioDescend"))?;
                a.add(edi, eax)?;
                // Exit code: fmt size + 256 × RIFF size, or 1 on a descend error.
                a.mov(eax, dword_ptr(l.data + 36))?;
                a.shl(eax, 8)?;
                a.add(eax, dword_ptr(l.data + 68))?;
                a.test(edi, edi)?;
                a.mov(edi, 1)?;
                a.cmovnz(eax, edi)?;
                a.push(eax)?;
                a.call(dword_ptr(l.import("KERNEL32.DLL", "ExitProcess")))?;
                a.int3()
            });
        let mut s = crate::testutil::session_with(&pe);
        let stop = s.run(RunLimit {
            until_ns: 1_000_000_000,
            max_insns: None,
            stop_on_present: false,
            jump_idle: true,
        });
        // RIFF: "WAVE" + "fmt " header + 3 bytes + 1 pad byte.
        assert_eq!(stop, RunStop::Exited { code: 16 * 256 + 3 }, "halt: {:?}", s.diag.halt);
    }
}
