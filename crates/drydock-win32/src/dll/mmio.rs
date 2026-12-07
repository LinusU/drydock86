//! winmm: multimedia file I/O (mmio) on disk files, with RIFF chunk navigation.
//!
//! An HMMIO is the handle of an ordinary kernel file object, so reads and writes go
//! through the virtual file system like ReadFile and WriteFile. I/O is unbuffered:
//! mmioSetBuffer is accepted, and mmioGetInfo reports no buffer, which tells callers
//! that use the buffer directly that the file is unbuffered. Memory files and custom
//! I/O procedures are not supported.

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

/// An open mmio file: the open flags, keyed by its handle.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MmioFile {
    pub flags: u32,
}

fn is_mmio(s: &Session, h: u32) -> bool {
    s.winmm.mmio.contains_key(&h)
}

fn file_pos(s: &mut Session, h: u32) -> Option<u64> {
    super::kernel32_file::with_file(s, h, |_, f| f.pos)
}

fn seek_to(s: &mut Session, h: u32, pos: u64) -> Option<()> {
    super::kernel32_file::with_file(s, h, |_, f| f.pos = pos)
}

fn read_bytes(s: &mut Session, h: u32, n: usize) -> Option<Vec<u8>> {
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
            s.mem.write_u16(info + 12, e as u16)?; // wErrorRet
        }
        Ok(())
    };
    if info != 0 {
        let (fcc, proc_) = (s.mem.read_u32(info + 4)?, s.mem.read_u32(info + 8)?);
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
                s.mem.write_u16(info + 12, 0)?;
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
    if !is_mmio(s, h) {
        return Ok(ApiRet::Ret(u32::MAX));
    }
    let Some(data) = read_bytes(s, h, n as i32 as usize) else {
        return Ok(ApiRet::Ret(u32::MAX));
    };
    s.mem.write(buf, &data)?;
    Ok(ApiRet::Ret(data.len() as u32))
}

fn mmio_write(s: &mut Session) -> ApiResult {
    let [h, buf, n] = s.args::<3>()?;
    if !is_mmio(s, h) {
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
    let size = super::kernel32_file::with_file(s, h, |s, f| s.vfs.file_size(f)).unwrap_or(0) as i64;
    let base = match origin {
        0 => 0,
        1 => cur,
        2 => size,
        _ => return Ok(ApiRet::Ret(u32::MAX)),
    };
    let new = base + off as i32 as i64;
    if new < 0 {
        return Ok(ApiRet::Ret(u32::MAX));
    }
    seek_to(s, h, new as u64);
    Ok(ApiRet::Ret(new as u32))
}

fn mmio_set_buffer(s: &mut Session) -> ApiResult {
    let [h, _buf, _cch, _flags] = s.args::<4>()?;
    Ok(ApiRet::Ret(if is_mmio(s, h) { 0 } else { MMSYSERR_INVALHANDLE }))
}

/// MMIOINFO of an unbuffered file: no buffer, the disk offset is the file position.
fn mmio_get_info(s: &mut Session) -> ApiResult {
    let [h, info, _flags] = s.args::<3>()?;
    let Some(f) = s.winmm.mmio.get(&h).cloned() else {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    };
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
    let [h, _info, _flags] = s.args::<3>()?;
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
        seek_to(s, h, pos);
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
