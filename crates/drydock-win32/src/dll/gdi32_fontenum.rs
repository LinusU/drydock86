//! gdi32: font enumeration.
//!
//! The fonts a program can enumerate are the TrueType faces of the emulated Windows
//! installation (drawn with the bundled Liberation fonts), the fonts in the guest's
//! Fonts folder, and fonts added with AddFontResource. Each is reported with the
//! LOGFONT and NEWTEXTMETRIC its face gets at the default enumeration size.

use super::gdi32::{LogFont, WINDOWS_FACES, text_metrics};
use crate::api::*;
use crate::export;
use crate::session::Session;

const TRUETYPE_FONTTYPE: u32 = 4;
const ANSI_CHARSET: u8 = 0;
const DEFAULT_CHARSET: u8 = 1;
const OUT_STROKE_PRECIS: u8 = 3;
const CLIP_STROKE_PRECIS: u8 = 2;
const PROOF_QUALITY: u8 = 2;
const NTM_REGULAR: u32 = 0x40;
const NTM_BOLD: u32 = 0x20;
const NTM_ITALIC: u32 = 0x1;
/// Cell height of the LOGFONT and metrics fonts are enumerated with.
const ENUM_HEIGHT: i32 = 16;

/// One enumerable face style.
#[derive(Debug, Clone, PartialEq)]
struct FaceStyle {
    family: String,
    style: String,
    full: String,
    weight: i32,
    italic: bool,
    /// LOGFONT lfPitchAndFamily.
    pitch_family: u8,
}

/// Pitch and family of the Windows faces: (name, pitch and family).
fn windows_face(name: &str) -> FaceStyle {
    let (family, pf): (&str, u8) = match name {
        "ARIAL BLACK" => ("Arial Black", 0x22),
        "ARIAL" => ("Arial", 0x22),
        "COMIC SANS MS" => ("Comic Sans MS", 0x42),
        "COURIER NEW" => ("Courier New", 0x31),
        "GEORGIA" => ("Georgia", 0x12),
        "IMPACT" => ("Impact", 0x22),
        "LUCIDA CONSOLE" => ("Lucida Console", 0x31),
        "MICROSOFT SANS SERIF" => ("Microsoft Sans Serif", 0x22),
        "TAHOMA" => ("Tahoma", 0x22),
        "TIMES NEW ROMAN" => ("Times New Roman", 0x12),
        "TREBUCHET MS" => ("Trebuchet MS", 0x22),
        "VERDANA" => ("Verdana", 0x22),
        other => (other, 0x22),
    };
    FaceStyle {
        family: family.into(),
        style: "Regular".into(),
        full: family.into(),
        weight: 400,
        italic: false,
        pitch_family: pf,
    }
}

/// Every enumerable style: the Windows faces first, then installed and added fonts
/// (a font file of a Windows face's family replaces it).
fn all_styles(s: &mut Session) -> Vec<FaceStyle> {
    let mut files = s.guest_fonts().to_vec();
    files.extend(s.added_fonts());
    let mut out: Vec<FaceStyle> = WINDOWS_FACES
        .iter()
        .filter(|(n, _, _)| !files.iter().any(|f| f.families.iter().any(|x| x == n)))
        .map(|(n, _, _)| windows_face(n))
        .collect();
    for f in files {
        let style = FaceStyle {
            family: f.family.clone(),
            style: f.style.clone(),
            full: f.full.clone(),
            weight: f.weight as i32,
            italic: f.italic,
            // TrueType files: proportional unless the font is fixed-pitch; family unknown.
            pitch_family: if f.font.metrics('i', 12.0).advance_width == f.font.metrics('W', 12.0).advance_width {
                0x01
            } else {
                0x02
            },
        };
        if !out.contains(&style) {
            out.push(style);
        }
    }
    out
}

fn put_str(b: &mut [u8], s: &str) {
    let enc = crate::strings::encode_ansi(s);
    let n = enc.len().min(b.len() - 1);
    b[..n].copy_from_slice(&enc[..n]);
}

/// ENUMLOGFONTEXA (LOGFONT, full name, style, script) and NEWTEXTMETRICEXA for a style.
fn describe(s: &mut Session, f: &FaceStyle) -> (Vec<u8>, Vec<u8>) {
    let lf = LogFont {
        height: ENUM_HEIGHT,
        width: 0,
        weight: f.weight,
        italic: f.italic,
        underline: false,
        strikeout: false,
        charset: ANSI_CHARSET,
        quality: PROOF_QUALITY,
        pitch_family: f.pitch_family,
        face: f.family.clone(),
    };
    let tm = text_metrics(s, &lf);
    let i32_at = |o: usize| i32::from_le_bytes(tm[o..o + 4].try_into().unwrap());
    let mut elf = vec![0u8; 188];
    elf[0..4].copy_from_slice(&i32_at(0).to_le_bytes()); // lfHeight = tmHeight
    elf[4..8].copy_from_slice(&i32_at(20).to_le_bytes()); // lfWidth = tmAveCharWidth
    elf[16..20].copy_from_slice(&f.weight.to_le_bytes());
    elf[20] = f.italic as u8;
    elf[23] = ANSI_CHARSET;
    elf[24] = OUT_STROKE_PRECIS;
    elf[25] = CLIP_STROKE_PRECIS;
    elf[26] = PROOF_QUALITY;
    elf[27] = f.pitch_family;
    put_str(&mut elf[28..60], &f.family);
    put_str(&mut elf[60..124], &f.full);
    put_str(&mut elf[124..156], &f.style);
    put_str(&mut elf[156..188], "Western");
    let mut ntm = vec![0u8; 96];
    ntm[..56].copy_from_slice(&tm);
    // tmPitchAndFamily: TMPF_FIXED_PITCH means variable pitch; TrueType and vector.
    ntm[51] = (f.pitch_family & 0xf0) | 0x04 | 0x02 | if f.pitch_family & 3 == 1 { 0 } else { 1 };
    let mut flags = 0;
    if f.italic {
        flags |= NTM_ITALIC;
    }
    if f.weight >= 700 {
        flags |= NTM_BOLD;
    }
    if flags == 0 {
        flags = NTM_REGULAR;
    }
    ntm[56..60].copy_from_slice(&flags.to_le_bytes());
    ntm[60..64].copy_from_slice(&2048u32.to_le_bytes()); // ntmSizeEM
    ntm[64..68].copy_from_slice(&(i32_at(0) as u32 * 2048 / ENUM_HEIGHT as u32).to_le_bytes());
    ntm[68..72].copy_from_slice(&(i32_at(20) as u32 * 2048 / ENUM_HEIGHT as u32).to_le_bytes());
    // FONTSIGNATURE: Latin 1 code page.
    ntm[72..76].copy_from_slice(&3u32.to_le_bytes());
    ntm[88..92].copy_from_slice(&1u32.to_le_bytes());
    (elf, ntm)
}

/// The styles to report: one per family for an empty face name, else every style of
/// the named family.
fn select(s: &mut Session, family: Option<&str>) -> Vec<FaceStyle> {
    let all = all_styles(s);
    match family {
        Some(name) if !name.is_empty() => all
            .into_iter()
            .filter(|f| f.family.eq_ignore_ascii_case(name))
            .collect(),
        _ => {
            let mut seen: Vec<String> = Vec::new();
            all.into_iter()
                .filter(|f| {
                    let k = f.family.to_uppercase();
                    let new = !seen.contains(&k);
                    if new {
                        seen.push(k);
                    }
                    new
                })
                .collect()
        }
    }
}

fn items(s: &mut Session, styles: &[FaceStyle], lparam: u32, ex: bool) -> Vec<Vec<CallArg>> {
    styles
        .iter()
        .map(|f| {
            let (mut elf, mut ntm) = describe(s, f);
            if !ex {
                // ENUMLOGFONTA and NEWTEXTMETRICA.
                elf.truncate(156);
                ntm.truncate(72);
            }
            vec![
                CallArg::Buf(elf),
                CallArg::Buf(ntm),
                CallArg::Val(TRUETYPE_FONTTYPE),
                CallArg::Val(lparam),
            ]
        })
        .collect()
}

fn enum_font_families_a(s: &mut Session) -> ApiResult {
    let [hdc, family, cb, lparam] = s.args::<4>()?;
    if s.gdi.dc(hdc).is_none() {
        return Ok(ApiRet::Ret(0));
    }
    let family = s.read_str_opt(family)?;
    let styles = select(s, family.as_deref());
    let items = items(s, &styles, lparam, false);
    crate::com::enum_callbacks_last(cb, items, 0, 1)
}

fn enum_font_families_ex_a(s: &mut Session) -> ApiResult {
    let [hdc, plf, cb, lparam, _flags] = s.args::<5>()?;
    if s.gdi.dc(hdc).is_none() || plf == 0 {
        return Ok(ApiRet::Ret(0));
    }
    let lf = s.mem.read_vec(plf, 60)?;
    let charset = lf[23];
    let end = lf[28..60].iter().position(|&c| c == 0).unwrap_or(32);
    let face = crate::strings::decode_ansi(&lf[28..28 + end]);
    // Every face is in the ANSI character set only.
    let styles = if charset == DEFAULT_CHARSET || charset == ANSI_CHARSET {
        select(s, Some(&face))
    } else {
        Vec::new()
    };
    let items = items(s, &styles, lparam, true);
    crate::com::enum_callbacks_last(cb, items, 0, 1)
}

fn enum_fonts_a(s: &mut Session) -> ApiResult {
    let [hdc, face, cb, lparam] = s.args::<4>()?;
    if s.gdi.dc(hdc).is_none() {
        return Ok(ApiRet::Ret(0));
    }
    let face = s.read_str_opt(face)?;
    let styles = select(s, face.as_deref());
    let items = items(s, &styles, lparam, false);
    crate::com::enum_callbacks_last(cb, items, 0, 1)
}

pub static GDI32_FONTENUM_EXPORTS: &[ExportDef] = &[
    export!("EnumFontFamiliesA", 4, enum_font_families_a),
    export!("EnumFontFamiliesExA", 5, enum_font_families_ex_a),
    export!("EnumFontsA", 4, enum_fonts_a),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_and_styles() {
        let mut s = crate::testutil::session_with(&drydock_fixtures::exit_with(0));
        let fams = select(&mut s, None);
        assert_eq!(fams.len(), WINDOWS_FACES.len());
        assert!(fams.iter().any(|f| f.family == "Times New Roman"));
        let arial = select(&mut s, Some("arial"));
        assert_eq!(arial.len(), 1);
        let (elf, ntm) = describe(&mut s, &arial[0]);
        assert_eq!(&elf[28..33], b"Arial");
        assert_eq!(i32::from_le_bytes(elf[0..4].try_into().unwrap()), ENUM_HEIGHT);
        assert_eq!(u32::from_le_bytes(ntm[56..60].try_into().unwrap()), NTM_REGULAR);
        assert!(select(&mut s, Some("No Such Face")).is_empty());
    }
}
