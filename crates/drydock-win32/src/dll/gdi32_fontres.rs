//! gdi32: font resources added at run time.
//!
//! AddFontResource makes the TrueType fonts in a .ttf file, or the one a .fot font
//! resource file refers to, available to the font mapper for the rest of the
//! session. CreateScalableFontResource writes such a .fot file: a 16-bit NE module
//! holding a FONTDIR resource that describes the face and a resource naming the
//! TrueType file, laid out as Windows writes it.

use crate::api::*;
use crate::export;
use crate::session::Session;
use crate::vfs::{Disposition, GuestPath};
use serde::{Deserialize, Serialize};

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_FILE_EXISTS: u32 = 80;
const ERROR_INVALID_PARAMETER: u32 = 87;

/// The resource type of a .fot file's FONTDIR and of its TrueType file name.
const RT_FONTDIR: u16 = 0x8007;
const RT_SCALABLE_NAME: u16 = 0x80cc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivateFont {
    /// The resource as AddFontResource was given it (upper case), for RemoveFontResource.
    pub resource: String,
    /// Guest path of the TrueType file.
    pub file: String,
    pub refs: u32,
}

fn read_file(s: &mut Session, p: &GuestPath) -> Option<Vec<u8>> {
    crate::dll::kernel32_misc::read_guest_file(s, p)
}

/// The fonts directory, where a .fot file's bare TrueType name is looked up.
fn fonts_dir(s: &Session) -> String {
    format!("{}\\Fonts", s.config.windows.windows_dir)
}

/// The TrueType file name stored in a .fot file, and whether the font is hidden.
pub fn fot_target(data: &[u8]) -> Option<(String, bool)> {
    let u16_at = |o: usize| data.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    if u16_at(0)? != 0x5a4d {
        return None;
    }
    let ne = u32::from_le_bytes(data.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if u16_at(ne)? != 0x454e {
        return None;
    }
    let rsrc = ne + u16_at(ne + 0x24)? as usize;
    let shift = u16_at(rsrc)?;
    let mut p = rsrc + 2;
    let (mut name, mut hidden) = (None, false);
    loop {
        let ty = u16_at(p)?;
        if ty == 0 {
            break;
        }
        let count = u16_at(p + 2)? as usize;
        for i in 0..count {
            let e = p + 8 + i * 12;
            let off = (u16_at(e)? as usize) << shift;
            let len = (u16_at(e + 2)? as usize) << shift;
            let res = data.get(off..off + len)?;
            match ty {
                RT_SCALABLE_NAME => {
                    let end = res.iter().position(|&b| b == 0).unwrap_or(res.len());
                    name = Some(crate::strings::decode_ansi(&res[..end]));
                }
                // FONTDIR: count, then entries of an ordinal and FONTINFO16 (dfType at 66).
                RT_FONTDIR => hidden = res.get(2 + 2 + 66).is_some_and(|t| t & 0x80 != 0),
                _ => {}
            }
        }
        p += 8 + count * 12;
    }
    Some((name?, hidden))
}

/// FONTINFO16 (without its strings) for a TrueType face, as the FONTDIR entry of a
/// .fot file describes it: metrics at the 1000-unit "point size" Windows uses.
fn font_info(face: &ttf_parser::Face, hidden: bool) -> Vec<u8> {
    let upem = face.units_per_em().max(1) as i32;
    let scale = |v: i32| (v * 1000 / upem) as i16;
    let (asc, desc) = match face.tables().os2 {
        Some(os2) => (
            os2.windows_ascender() as i32,
            os2.windows_descender().unsigned_abs() as i32,
        ),
        None => (face.ascender() as i32, -(face.descender() as i32)),
    };
    let height = scale(asc + desc);
    // OS/2 xAvgCharWidth and hhea advanceWidthMax, read from the raw tables.
    let raw16 = |tag: &[u8; 4], off: usize| {
        face.raw_face()
            .table(ttf_parser::Tag::from_bytes(tag))
            .and_then(|d| d.get(off..off + 2))
            .map(|b| u16::from_be_bytes([b[0], b[1]]) as i32)
    };
    let avg = raw16(b"OS/2", 2).unwrap_or(upem / 2);
    let max = raw16(b"hhea", 10).unwrap_or(upem);
    let mut b = Vec::with_capacity(113);
    b.extend(0x200u16.to_le_bytes()); // dfVersion
    b.extend(0u32.to_le_bytes()); // dfSize
    b.extend([0u8; 60]); // dfCopyright
    b.extend((0x3u16 | if hidden { 0x80 } else { 0 }).to_le_bytes()); // dfType: scalable
    b.extend(((height as i32) * 72 / 96).max(0).to_le_bytes()[..2].iter()); // dfPoints
    b.extend(96u16.to_le_bytes()); // dfVertRes
    b.extend(96u16.to_le_bytes()); // dfHorizRes
    b.extend(scale(asc).to_le_bytes()); // dfAscent
    b.extend((scale(asc + desc) - 1000).max(0).to_le_bytes()); // dfInternalLeading
    b.extend(0u16.to_le_bytes()); // dfExternalLeading
    b.push(face.is_italic() as u8);
    b.push(0); // dfUnderline
    b.push(0); // dfStrikeOut
    b.extend(face.weight().to_number().to_le_bytes());
    b.push(0); // dfCharSet: ANSI
    b.extend(0u16.to_le_bytes()); // dfPixWidth
    b.extend(height.to_le_bytes()); // dfPixHeight
    let fixed = face.is_monospaced();
    b.push(if fixed { 0x00 } else { 0x01 } | 0x06); // dfPitchAndFamily: TrueType
    b.extend(scale(avg).to_le_bytes());
    b.extend(scale(max).to_le_bytes());
    b.extend([0x20, 0xff, 0x1f, 0x00]); // dfFirstChar, dfLastChar, dfDefaultChar, dfBreakChar
    b.extend(0u16.to_le_bytes()); // dfWidthBytes
    b.extend(0u32.to_le_bytes()); // dfDevice
    b.extend(0u32.to_le_bytes()); // dfFace
    b.extend(0u32.to_le_bytes()); // dfReserved
    b
}

fn family_name(face: &ttf_parser::Face) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|n| n.name_id == ttf_parser::name_id::FAMILY && n.is_unicode())
        .min_by_key(|n| n.language_id != 0x409)
        .and_then(|n| n.to_string())
}

/// Build a .fot file for the TrueType file `ttf` (stored as `stored_name`).
pub fn build_fot(ttf: &[u8], stored_name: &str, hidden: bool) -> Option<Vec<u8>> {
    let face = ttf_parser::Face::parse(ttf, 0).ok()?;
    let family = family_name(&face)?;
    let enc = |t: &str| crate::strings::encode_ansi(t);
    // FONTDIR: one entry (ordinal 1), FONTINFO16, empty device name, face name.
    let mut fontdir = vec![1, 0, 1, 0];
    fontdir.extend(font_info(&face, hidden));
    fontdir.push(0);
    fontdir.extend(enc(&family));
    fontdir.push(0);
    let mut scalable = enc(stored_name);
    scalable.push(0);

    // Layout: DOS header, NE header, resource table, resident and non-resident name
    // tables, then the two resources at 16-byte alignment (shift 4).
    let ne_off = 0x40usize;
    let module = {
        let base = stored_name.rsplit(['\\', '/']).next().unwrap_or(stored_name);
        base.split('.').next().unwrap_or(base).to_uppercase()
    };
    let mut rsrc = Vec::new();
    rsrc.extend(4u16.to_le_bytes());
    let rsrc_len = 2 + 2 * (8 + 12) + 2;
    let mut resident = vec![module.len() as u8];
    resident.extend(module.as_bytes());
    resident.extend([0, 0, 0]);
    let description = format!("FONTRES 100,96,96 : {family}");
    let mut nonres = vec![description.len().min(255) as u8];
    nonres.extend(&enc(&description)[..description.len().min(255)]);
    nonres.extend([0, 0, 0]);
    let tables_end = ne_off + 0x40 + rsrc_len + resident.len();
    let nonres_off = tables_end;
    let align = |v: usize| v.div_ceil(16) * 16;
    let dir_off = align(nonres_off + nonres.len());
    let name_off = align(dir_off + fontdir.len());
    let end = align(name_off + scalable.len());
    for (ty, off, len, id) in [
        (RT_FONTDIR, dir_off, fontdir.len(), 0x802c_u16),
        (RT_SCALABLE_NAME, name_off, scalable.len(), 0x8001),
    ] {
        rsrc.extend(ty.to_le_bytes());
        rsrc.extend(1u16.to_le_bytes());
        rsrc.extend(0u32.to_le_bytes());
        rsrc.extend(((off >> 4) as u16).to_le_bytes());
        rsrc.extend((len.div_ceil(16) as u16).to_le_bytes());
        rsrc.extend(0x0c50u16.to_le_bytes()); // moveable, pure, preload
        rsrc.extend(id.to_le_bytes());
        rsrc.extend(0u32.to_le_bytes());
    }
    rsrc.extend(0u16.to_le_bytes());

    let mut out = vec![0u8; end];
    out[0..2].copy_from_slice(b"MZ");
    out[0x3c..0x40].copy_from_slice(&(ne_off as u32).to_le_bytes());
    let w16 = |o: &mut Vec<u8>, at: usize, v: u16| o[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let ne = ne_off;
    out[ne..ne + 2].copy_from_slice(b"NE");
    out[ne + 2] = 5; // linker version
    out[ne + 3] = 1;
    w16(&mut out, ne + 0x0c, 0x8000); // ne_flags: library module
    w16(&mut out, ne + 0x24, 0x40); // ne_rsrctab
    w16(&mut out, ne + 0x26, (0x40 + rsrc_len) as u16); // ne_restab
    let after_res = (0x40 + rsrc_len + resident.len()) as u16;
    w16(&mut out, ne + 0x04, after_res); // ne_enttab
    w16(&mut out, ne + 0x28, after_res); // ne_modtab
    w16(&mut out, ne + 0x2a, after_res); // ne_imptab
    out[ne + 0x2c..ne + 0x30].copy_from_slice(&(nonres_off as u32).to_le_bytes()); // ne_nrestab
    w16(&mut out, ne + 0x20, nonres.len() as u16); // ne_cbnrestab
    w16(&mut out, ne + 0x32, 4); // ne_align
    out[ne + 0x36] = 2; // ne_exetyp: Windows
    w16(&mut out, ne + 0x3e, 0x300); // ne_expver
    let r = ne + 0x40;
    out[r..r + rsrc.len()].copy_from_slice(&rsrc);
    out[r + rsrc_len..r + rsrc_len + resident.len()].copy_from_slice(&resident);
    out[nonres_off..nonres_off + nonres.len()].copy_from_slice(&nonres);
    out[dir_off..dir_off + fontdir.len()].copy_from_slice(&fontdir);
    out[name_off..name_off + scalable.len()].copy_from_slice(&scalable);
    Some(out)
}

fn create_scalable_font_resource_a(s: &mut Session) -> ApiResult {
    let [hidden, fot, file, current] = s.args::<4>()?;
    let fot = s.read_str(fot)?;
    let file = s.read_str(file)?;
    let current = s.read_str_opt(current)?;
    // With a current path the .fot names the file alone, to be found in that
    // directory or the fonts directory when added.
    let (ttf_path, stored) = match &current {
        Some(dir) if !dir.is_empty() => (format!("{}\\{file}", dir.trim_end_matches('\\')), file.clone()),
        _ => (file.clone(), file.clone()),
    };
    let Some(ttf_gp) = s.guest_path(&ttf_path) else {
        s.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(ApiRet::Ret(0));
    };
    let Some(ttf) = read_file(s, &ttf_gp) else {
        s.set_last_error(ERROR_FILE_NOT_FOUND);
        return Ok(ApiRet::Ret(0));
    };
    let stored = if current.is_some() { stored } else { ttf_gp.display() };
    let Some(data) = build_fot(&ttf, &stored, hidden != 0) else {
        s.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(ApiRet::Ret(0));
    };
    let Some(fot_gp) = s.guest_path(&fot) else {
        s.set_last_error(ERROR_INVALID_PARAMETER);
        return Ok(ApiRet::Ret(0));
    };
    let now = s.filetime_now();
    match s.vfs.open(&fot_gp, false, true, Disposition::CreateNew, now) {
        Ok((mut f, _)) => match s.vfs.write(&mut f, &data, now) {
            Ok(_) => Ok(ApiRet::Ret(1)),
            Err(e) => {
                s.set_last_error(e.win32());
                Ok(ApiRet::Ret(0))
            }
        },
        Err(crate::vfs::VfsError::Exists) => {
            s.set_last_error(ERROR_FILE_EXISTS);
            Ok(ApiRet::Ret(0))
        }
        Err(e) => {
            s.set_last_error(e.win32());
            Ok(ApiRet::Ret(0))
        }
    }
}

/// Resolve the TrueType file a font resource name stands for.
fn resolve_font_file(s: &mut Session, name: &str) -> Option<GuestPath> {
    let gp = s.guest_path(name).filter(|p| s.vfs.attributes(p).is_ok()).or_else(|| {
        let in_fonts = format!("{}\\{name}", fonts_dir(s));
        s.guest_path(&in_fonts).filter(|p| s.vfs.attributes(p).is_ok())
    })?;
    let data = read_file(s, &gp)?;
    if data.starts_with(b"MZ") {
        let (target, _hidden) = fot_target(&data)?;
        let t = s
            .guest_path(&target)
            .filter(|p| s.vfs.attributes(p).is_ok())
            .or_else(|| {
                let in_fonts = format!("{}\\{target}", fonts_dir(s));
                s.guest_path(&in_fonts).filter(|p| s.vfs.attributes(p).is_ok())
            })?;
        let ttf = read_file(s, &t)?;
        return ttf_parser::Face::parse(&ttf, 0).is_ok().then_some(t);
    }
    ttf_parser::Face::parse(&data, 0).is_ok().then_some(gp)
}

fn add_font_resource_a(s: &mut Session) -> ApiResult {
    let [p] = s.args::<1>()?;
    let name = s.read_str(p)?;
    let key = name.to_uppercase();
    if let Some(f) = s.gdi.private_fonts.iter_mut().find(|f| f.resource == key) {
        f.refs += 1;
        return Ok(ApiRet::Ret(1));
    }
    let Some(file) = resolve_font_file(s, &name) else {
        if name.to_lowercase().ends_with(".fon") || name.to_lowercase().ends_with(".fnt") {
            s.missing("AddFontResource", format!("bitmap font resource {name}"));
        }
        return Ok(ApiRet::Ret(0));
    };
    s.gdi.private_fonts.push(PrivateFont {
        resource: key,
        file: file.display(),
        refs: 1,
    });
    Ok(ApiRet::Ret(1))
}

fn remove_font_resource_a(s: &mut Session) -> ApiResult {
    let [p] = s.args::<1>()?;
    let key = s.read_str(p)?.to_uppercase();
    let Some(i) = s.gdi.private_fonts.iter().position(|f| f.resource == key) else {
        return Ok(ApiRet::Ret(0));
    };
    let f = &mut s.gdi.private_fonts[i];
    f.refs -= 1;
    if f.refs == 0 {
        s.gdi.private_fonts.remove(i);
    }
    Ok(ApiRet::Ret(1))
}

pub static GDI32_FONTRES_EXPORTS: &[ExportDef] = &[
    export!("AddFontResourceA", 1, add_font_resource_a),
    export!("CreateScalableFontResourceA", 4, create_scalable_font_resource_a),
    export!("RemoveFontResourceA", 1, remove_font_resource_a),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fot_round_trip() {
        let ttf = drydock_gfx_fonts_sample();
        let fot = build_fot(&ttf, "C:\\WINNT\\Fonts\\SAMPLE.TTF", true).unwrap();
        assert_eq!(
            fot_target(&fot),
            Some(("C:\\WINNT\\Fonts\\SAMPLE.TTF".to_string(), true))
        );
        let fot = build_fot(&ttf, "SAMPLE.TTF", false).unwrap();
        assert_eq!(fot_target(&fot), Some(("SAMPLE.TTF".to_string(), false)));
        assert!(build_fot(b"not a font", "X.TTF", false).is_none());
    }

    fn drydock_gfx_fonts_sample() -> Vec<u8> {
        include_bytes!("../../../../assets/fonts/LiberationSans-Regular.ttf").to_vec()
    }
}
