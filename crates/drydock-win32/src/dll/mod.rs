//! Rust-provided system DLLs.

pub mod advapi32;
pub mod advapi32_crypt;
pub mod dialog;
pub mod fonts;
pub mod gdi32;
pub mod gdi32_bitmap;
pub mod gdi32_fontenum;
pub mod gdi32_fontres;
pub mod gdi32_region;
pub mod imagehlp;
mod imm32;
pub mod kernel32;
pub mod kernel32_file;
pub mod kernel32_mapping;
pub mod kernel32_misc;
pub mod kernel32_nls;
pub mod menu;
pub mod misc;
pub mod midi;
pub mod mmio;
pub mod rpcrt4;
pub mod msacm32;
pub mod msvfw32;
pub mod shell32_folders;
pub mod user32;
pub mod user32_clip;
pub mod user32_misc;
pub mod user32_monitor;
mod user32_track_mouse;
pub mod version;
pub mod waveout;
pub mod winmm;
pub mod winspool;
pub mod winsock;
#[cfg(unix)]
pub(crate) mod winsock_net;

use crate::api::ExportDef;

pub struct BuiltinDll {
    /// Canonical upper-case file name.
    pub name: &'static str,
    pub parts: &'static [&'static [ExportDef]],
    /// Process-attach behaviour of the system DLL (e.g. registering window classes).
    pub on_load: Option<fn(&mut crate::session::Session)>,
}

macro_rules! dll {
    ($name:literal, $($part:expr),+) => {
        BuiltinDll { name: $name, parts: &[$($part),+], on_load: None }
    };
}

pub static BUILTINS: &[BuiltinDll] = &[
    dll!("DRYDOCK.DLL", kernel32::DRYDOCK_EXPORTS),
    dll!(
        "KERNEL32.DLL",
        kernel32::KERNEL32_EXPORTS,
        kernel32_misc::KERNEL32_MISC_EXPORTS,
        kernel32_mapping::KERNEL32_MAPPING_EXPORTS
    ),
    dll!("NTDLL.DLL", misc::NTDLL_EXPORTS),
    dll!(
        "USER32.DLL",
        user32::USER32_EXPORTS,
        dialog::DIALOG_EXPORTS,
        user32_misc::USER32_MISC_EXPORTS,
        menu::MENU_EXPORTS,
        user32_clip::USER32_CLIP_EXPORTS,
        user32_monitor::USER32_MONITOR_EXPORTS
    ),
    dll!(
        "GDI32.DLL",
        gdi32::GDI32_EXPORTS,
        gdi32_bitmap::GDI32_BITMAP_EXPORTS,
        gdi32_region::GDI32_REGION_EXPORTS,
        gdi32_fontres::GDI32_FONTRES_EXPORTS,
        gdi32_fontenum::GDI32_FONTENUM_EXPORTS
    ),
    dll!(
        "ADVAPI32.DLL",
        advapi32::ADVAPI32_EXPORTS,
        advapi32_crypt::ADVAPI32_CRYPT_EXPORTS
    ),
    dll!(
        "WINMM.DLL",
        winmm::WINMM_EXPORTS,
        waveout::WAVEOUT_EXPORTS,
        mmio::MMIO_EXPORTS,
        midi::MIDI_EXPORTS
    ),
    dll!(
        "SHELL32.DLL",
        misc::SHELL32_EXPORTS,
        shell32_folders::SHELL32_FOLDER_EXPORTS
    ),
    dll!("IMM32.DLL", imm32::IMM32_EXPORTS),
    dll!("COMDLG32.DLL", misc::COMDLG32_EXPORTS),
    BuiltinDll {
        name: "RICHED32.DLL",
        parts: &[dialog::RICHED32_EXPORTS],
        on_load: Some(dialog::register_richedit),
    },
    BuiltinDll {
        name: "MSVFW32.DLL",
        parts: &[msvfw32::MSVFW32_EXPORTS],
        on_load: Some(msvfw32::on_load),
    },
    dll!("OLE32.DLL", crate::com::OLE32_EXPORTS),
    dll!("DDRAW.DLL", crate::com::DDRAW_EXPORTS),
    dll!("D3D9.DLL", crate::com::d3d9::D3D9_EXPORTS),
    dll!("DINPUT.DLL", crate::com::DINPUT_EXPORTS),
    dll!("DINPUT8.DLL", crate::com::dinput::DINPUT8_EXPORTS),
    dll!("DSOUND.DLL", crate::com::DSOUND_EXPORTS),
    dll!(
        "DPLAYX.DLL",
        crate::com::DPLAYX_EXPORTS,
        crate::com::dplay::DPLAYX_LOBBY_EXPORTS
    ),
    dll!("DMUSIC.DLL", crate::com::dmusic::DMUSIC_EXPORTS),
    dll!("VERSION.DLL", version::VERSION_EXPORTS),
    dll!("AVIFIL32.DLL", &[]),
    dll!("IMAGEHLP.DLL", imagehlp::IMAGEHLP_EXPORTS),
    dll!("MSACM32.DLL", msacm32::MSACM32_EXPORTS),
    dll!("AMSTREAM.DLL", &[]),
    dll!("OPENGL32.DLL", &[]),
    dll!("WSOCK32.DLL", winsock::WSOCK32_EXPORTS),
    dll!("WS2_32.DLL", winsock::WS2_32_EXPORTS),
    dll!("URL.DLL", winsock::URL_EXPORTS),
    dll!("WININET.DLL", winsock::WININET_EXPORTS),
    dll!("WINSPOOL.DRV", winspool::WINSPOOL_EXPORTS),
    dll!("RPCRT4.DLL", rpcrt4::RPCRT4_EXPORTS),
    BuiltinDll {
        name: "COMCTL32.DLL",
        parts: &[misc::COMCTL32_EXPORTS, dialog::COMCTL32_CLASS_EXPORTS],
        on_load: Some(dialog::register_common_controls),
    },
    dll!("OLEAUT32.DLL", crate::com::OLEAUT32_EXPORTS),
    dll!("OLEPRO32.DLL", crate::com::OLEPRO32_EXPORTS),
];
