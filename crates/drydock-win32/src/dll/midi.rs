//! winmm: MIDI output. There are no MIDI devices, so applications that look for
//! a synthesiser find none and fall back to their own audio, and handles they
//! might pass are never valid.

use crate::api::*;
use crate::export;
use crate::session::Session;

const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_INVALHANDLE: u32 = 5;
const MIDIERR_NODEVICE: u32 = 68;
const MIDI_MAPPER: u32 = 0xffff_ffff;

fn midi_out_get_num_devs(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(0))
}

fn midi_out_get_dev_caps(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(MMSYSERR_BADDEVICEID))
}

fn midi_out_open(s: &mut Session) -> ApiResult {
    let [phmo, id] = s.args::<2>()?;
    if phmo != 0 {
        s.mem.write_u32(phmo, 0)?;
    }
    // The mapper exists but has no device to map to.
    Ok(ApiRet::Ret(if id == MIDI_MAPPER {
        MIDIERR_NODEVICE
    } else {
        MMSYSERR_BADDEVICEID
    }))
}

fn invalid_handle(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE))
}

pub static MIDI_EXPORTS: &[ExportDef] = &[
    export!("midiOutClose", 1, invalid_handle),
    export!("midiOutGetDevCapsA", 3, midi_out_get_dev_caps),
    export!("midiOutGetDevCapsW", 3, midi_out_get_dev_caps),
    export!("midiOutGetNumDevs", 0, midi_out_get_num_devs),
    export!("midiOutGetVolume", 2, invalid_handle),
    export!("midiOutLongMsg", 3, invalid_handle),
    export!("midiOutOpen", 5, midi_out_open),
    export!("midiOutPrepareHeader", 3, invalid_handle),
    export!("midiOutReset", 1, invalid_handle),
    export!("midiOutSetVolume", 2, invalid_handle),
    export!("midiOutShortMsg", 2, invalid_handle),
    export!("midiOutUnprepareHeader", 3, invalid_handle),
];
