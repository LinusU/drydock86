//! winmm: waveOut, and waveIn for a machine without a recording device. Buffers are timed on the virtual clock, mixed into the shared
//! output timeline, and reported back through the device's callback when they finish.

use crate::api::*;
use crate::dll::user32::Msg;
use crate::export;
use crate::objects::KObj;
use crate::session::Session;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

const MM_WOM_OPEN: u32 = 0x3bb;
const MM_WOM_CLOSE: u32 = 0x3bc;
const MM_WOM_DONE: u32 = 0x3bd;

const WHDR_DONE: u32 = 0x1;
const WHDR_PREPARED: u32 = 0x2;
const WHDR_INQUEUE: u32 = 0x10;

const CALLBACK_TYPEMASK: u32 = 0x7_0000;
const CALLBACK_WINDOW: u32 = 0x1_0000;
const CALLBACK_THREAD: u32 = 0x2_0000;
const CALLBACK_FUNCTION: u32 = 0x3_0000;
const CALLBACK_EVENT: u32 = 0x5_0000;
const WAVE_FORMAT_QUERY: u32 = 1;
const WAVECAPS_SAMPLEACCURATE: u32 = 0x20;

const WAVERR_BADFORMAT: u32 = 32;
const WAVERR_STILLPLAYING: u32 = 33;
const WAVERR_UNPREPARED: u32 = 34;
const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_INVALHANDLE: u32 = 5;
const MMSYSERR_NODRIVER: u32 = 6;
const MMSYSERR_INVALPARAM: u32 = 11;

const HWAVEOUT_BASE: u32 = 0x0007_a000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WaveBuf {
    hdr: u32,
    pcm: Vec<u8>,
    start_ns: u64,
    end_ns: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WaveDev {
    channels: u16,
    rate: u32,
    bits: u16,
    block: u16,
    callback: u32,
    instance: u32,
    flags: u32,
    queue: VecDeque<WaveBuf>,
    /// Finished buffers kept until the mixer has rendered past them.
    finished: Vec<WaveBuf>,
    done_bytes: u64,
    paused_at: Option<u64>,
}

impl WaveDev {
    fn bytes_per_sec(&self) -> u64 {
        self.rate as u64 * self.block as u64
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaveState {
    devs: BTreeMap<u32, WaveDev>,
    next: u32,
}

fn notify(s: &mut Session, dev: &WaveDev, hwo: u32, msg: u32, p1: u32) {
    match dev.flags & CALLBACK_TYPEMASK {
        CALLBACK_WINDOW => {
            if let Some(tid) = s.window(dev.callback).map(|w| w.tid) {
                let time = s.msg_time();
                s.queue(tid).posted.push_back(Msg {
                    hwnd: dev.callback,
                    message: msg,
                    wparam: hwo,
                    lparam: p1,
                    time,
                    pt: (0, 0),
                });
            }
        }
        CALLBACK_EVENT => {
            if let Some(KObj::Event { signaled, .. }) = s.objects.by_handle_mut(dev.callback) {
                *signaled = true;
            }
        }
        CALLBACK_THREAD => {
            let time = s.msg_time();
            s.queue(dev.callback).posted.push_back(Msg {
                hwnd: 0,
                message: msg,
                wparam: hwo,
                lparam: p1,
                time,
                pt: (0, 0),
            });
        }
        CALLBACK_FUNCTION => {
            s.missing("waveOutOpen", "CALLBACK_FUNCTION completion callbacks".into());
        }
        _ => {}
    }
}

fn mark_done(s: &mut Session, hdr: u32) {
    if let Ok(f) = s.mem.read_u32(hdr + 16) {
        let _ = s.mem.write_u32(hdr + 16, (f & !WHDR_INQUEUE) | WHDR_DONE);
    }
}

fn wave_out_get_num_devs(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(1))
}

/// WAVEOUTCAPS of the one output device: every standard PCM format, stereo,
/// positions accurate to the sample. Volume control is not offered.
fn wave_out_caps(s: &mut Session, id: u32, out: u32, cb: u32, wide: bool) -> ApiResult {
    // The device is named by its index, WAVE_MAPPER, or an open handle.
    if id != 0 && id != 0xffff_ffff && !s.winmm.wave.devs.contains_key(&id) {
        return Ok(ApiRet::Ret(if id < HWAVEOUT_BASE {
            MMSYSERR_BADDEVICEID
        } else {
            MMSYSERR_INVALHANDLE
        }));
    }
    if out == 0 {
        return Ok(ApiRet::Ret(MMSYSERR_INVALPARAM));
    }
    let name = "Drydock Audio";
    let mut caps = Vec::new();
    caps.extend(1u16.to_le_bytes()); // MM_MICROSOFT
    caps.extend(2u16.to_le_bytes()); // MM_WAVE_MAPPER
    caps.extend(0x0500u32.to_le_bytes());
    if wide {
        let mut n: Vec<u16> = name.encode_utf16().collect();
        n.resize(32, 0);
        caps.extend(n.iter().flat_map(|c| c.to_le_bytes()));
    } else {
        let mut n = name.as_bytes().to_vec();
        n.resize(32, 0);
        caps.extend(n);
    }
    caps.extend(0x0fffu32.to_le_bytes()); // WAVE_FORMAT_1M08 … WAVE_FORMAT_4S16
    caps.extend(2u16.to_le_bytes());
    caps.extend(0u16.to_le_bytes());
    caps.extend(WAVECAPS_SAMPLEACCURATE.to_le_bytes());
    caps.truncate(cb as usize);
    s.mem.write(out, &caps)?;
    Ok(ApiRet::Ret(0))
}

fn wave_out_get_dev_caps_a(s: &mut Session) -> ApiResult {
    let [id, out, cb] = s.args::<3>()?;
    wave_out_caps(s, id, out, cb, false)
}

fn wave_out_get_dev_caps_w(s: &mut Session) -> ApiResult {
    let [id, out, cb] = s.args::<3>()?;
    wave_out_caps(s, id, out, cb, true)
}

// The machine has no recording device: waveIn reports none and opens nothing.

fn wave_in_get_num_devs(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(0))
}

fn wave_in_get_dev_caps(s: &mut Session) -> ApiResult {
    let [_id, _out, _cb] = s.args::<3>()?;
    Ok(ApiRet::Ret(MMSYSERR_BADDEVICEID))
}

fn wave_in_open(s: &mut Session) -> ApiResult {
    let [phwi, id, _pwfx, _cb, _inst, _flags] = s.args::<6>()?;
    if phwi != 0 {
        s.mem.write_u32(phwi, 0)?;
    }
    Ok(ApiRet::Ret(if id == 0xffff_ffff {
        MMSYSERR_NODRIVER
    } else {
        MMSYSERR_BADDEVICEID
    }))
}

fn wave_out_open(s: &mut Session) -> ApiResult {
    let [phwo, id, pwfx, callback, instance, flags] = s.args::<6>()?;
    if id != 0 && id != 0xffff_ffff {
        return Ok(ApiRet::Ret(MMSYSERR_NODRIVER));
    }
    if pwfx == 0 {
        return Ok(ApiRet::Ret(MMSYSERR_INVALPARAM));
    }
    let tag = s.mem.read_u16(pwfx)?;
    let channels = s.mem.read_u16(pwfx + 2)?;
    let rate = s.mem.read_u32(pwfx + 4)?;
    let block = s.mem.read_u16(pwfx + 12)?;
    let bits = s.mem.read_u16(pwfx + 14)?;
    let valid = tag == 1
        && (1..=2).contains(&channels)
        && (bits == 8 || bits == 16)
        && (100..=200_000).contains(&rate)
        && block == channels * bits / 8;
    if !valid {
        return Ok(ApiRet::Ret(WAVERR_BADFORMAT));
    }
    if flags & WAVE_FORMAT_QUERY != 0 {
        return Ok(ApiRet::Ret(0));
    }
    if phwo == 0 {
        return Ok(ApiRet::Ret(MMSYSERR_INVALPARAM));
    }
    let w = &mut s.winmm.wave;
    w.next += 1;
    let hwo = HWAVEOUT_BASE + w.next;
    let dev = WaveDev {
        channels,
        rate,
        bits,
        block,
        callback,
        instance,
        flags,
        queue: VecDeque::new(),
        finished: Vec::new(),
        done_bytes: 0,
        paused_at: None,
    };
    w.devs.insert(hwo, dev.clone());
    s.mem.write_u32(phwo, hwo)?;
    notify(s, &dev, hwo, MM_WOM_OPEN, 0);
    Ok(ApiRet::Ret(0))
}

fn wave_out_close(s: &mut Session) -> ApiResult {
    let [hwo] = s.args::<1>()?;
    let Some(dev) = s.winmm.wave.devs.get(&hwo) else {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    };
    if !dev.queue.is_empty() {
        return Ok(ApiRet::Ret(WAVERR_STILLPLAYING));
    }
    let dev = s.winmm.wave.devs.remove(&hwo).unwrap();
    notify(s, &dev, hwo, MM_WOM_CLOSE, 0);
    Ok(ApiRet::Ret(0))
}

fn wave_out_prepare_header(s: &mut Session) -> ApiResult {
    let [hwo, hdr, _cb] = s.args::<3>()?;
    if !s.winmm.wave.devs.contains_key(&hwo) {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    let f = s.mem.read_u32(hdr + 16)?;
    s.mem.write_u32(hdr + 16, (f | WHDR_PREPARED) & !WHDR_DONE)?;
    Ok(ApiRet::Ret(0))
}

fn wave_out_unprepare_header(s: &mut Session) -> ApiResult {
    let [hwo, hdr, _cb] = s.args::<3>()?;
    if !s.winmm.wave.devs.contains_key(&hwo) {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    let f = s.mem.read_u32(hdr + 16)?;
    if f & WHDR_INQUEUE != 0 {
        return Ok(ApiRet::Ret(WAVERR_STILLPLAYING));
    }
    s.mem.write_u32(hdr + 16, f & !WHDR_PREPARED)?;
    Ok(ApiRet::Ret(0))
}

fn wave_out_write(s: &mut Session) -> ApiResult {
    let [hwo, hdr, _cb] = s.args::<3>()?;
    if !s.winmm.wave.devs.contains_key(&hwo) {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    let f = s.mem.read_u32(hdr + 16)?;
    if f & WHDR_PREPARED == 0 {
        return Ok(ApiRet::Ret(WAVERR_UNPREPARED));
    }
    if f & WHDR_INQUEUE != 0 {
        return Ok(ApiRet::Ret(WAVERR_STILLPLAYING));
    }
    let data = s.mem.read_u32(hdr)?;
    let len = s.mem.read_u32(hdr + 4)?;
    let pcm = s.mem.read_vec(data, len)?;
    s.mem.write_u32(hdr + 16, (f | WHDR_INQUEUE) & !WHDR_DONE)?;
    // Render what is due before the new source joins the timeline.
    crate::com::dsound::mix_now(s);
    crate::com::dsound::start_mixer(s);
    let now = s.clock.now_ns();
    let dev = s.winmm.wave.devs.get_mut(&hwo).unwrap();
    let start = dev.queue.back().map_or(now, |b| b.end_ns.max(now));
    let dur = (len as u64 * 1_000_000_000)
        .checked_div(dev.bytes_per_sec())
        .unwrap_or(0);
    dev.queue.push_back(WaveBuf {
        hdr,
        pcm,
        start_ns: start,
        end_ns: start + dur,
    });
    Ok(ApiRet::Ret(0))
}

fn wave_out_reset(s: &mut Session) -> ApiResult {
    let [hwo] = s.args::<1>()?;
    if !s.winmm.wave.devs.contains_key(&hwo) {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    }
    crate::com::dsound::mix_now(s);
    let dev = s.winmm.wave.devs.get_mut(&hwo).unwrap();
    dev.paused_at = None;
    let bufs: Vec<WaveBuf> = dev.queue.drain(..).collect();
    let dev = dev.clone();
    for b in bufs {
        mark_done(s, b.hdr);
        notify(s, &dev, hwo, MM_WOM_DONE, b.hdr);
    }
    Ok(ApiRet::Ret(0))
}

fn wave_out_pause(s: &mut Session) -> ApiResult {
    let [hwo] = s.args::<1>()?;
    let now = s.clock.now_ns();
    crate::com::dsound::mix_now(s);
    let Some(dev) = s.winmm.wave.devs.get_mut(&hwo) else {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    };
    dev.paused_at.get_or_insert(now);
    Ok(ApiRet::Ret(0))
}

fn wave_out_restart(s: &mut Session) -> ApiResult {
    let [hwo] = s.args::<1>()?;
    let now = s.clock.now_ns();
    crate::com::dsound::mix_now(s);
    let Some(dev) = s.winmm.wave.devs.get_mut(&hwo) else {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    };
    if let Some(p) = dev.paused_at.take() {
        let shift = now.saturating_sub(p);
        for b in dev.queue.iter_mut() {
            b.start_ns += shift;
            b.end_ns += shift;
        }
    }
    Ok(ApiRet::Ret(0))
}

fn wave_out_get_position(s: &mut Session) -> ApiResult {
    const TIME_SAMPLES: u32 = 2;
    const TIME_BYTES: u32 = 4;
    let [hwo, mmt, _cb] = s.args::<3>()?;
    let now = s.clock.now_ns();
    let Some(dev) = s.winmm.wave.devs.get(&hwo) else {
        return Ok(ApiRet::Ret(MMSYSERR_INVALHANDLE));
    };
    let at = dev.paused_at.unwrap_or(now);
    let partial = dev.queue.front().map_or(0, |b| {
        let played = at.saturating_sub(b.start_ns).min(b.end_ns - b.start_ns);
        (played as u128 * dev.bytes_per_sec() as u128 / 1_000_000_000) as u64
    });
    let bytes = dev.done_bytes + partial;
    let (ty, v) = if s.mem.read_u32(mmt)? == TIME_SAMPLES {
        (TIME_SAMPLES, bytes / dev.block.max(1) as u64)
    } else {
        (TIME_BYTES, bytes)
    };
    s.mem.write_u32(mmt, ty)?;
    s.mem.write_u32(mmt + 4, v as u32)?;
    Ok(ApiRet::Ret(0))
}

fn wave_out_get_volume(s: &mut Session) -> ApiResult {
    let [_hwo, pvol] = s.args::<2>()?;
    if pvol != 0 {
        s.mem.write_u32(pvol, 0xffff_ffff)?;
    }
    Ok(ApiRet::Ret(0))
}

fn wave_out_set_volume(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(0))
}

pub fn next_event(s: &Session) -> Option<u64> {
    s.winmm
        .wave
        .devs
        .values()
        .filter(|d| d.paused_at.is_none())
        .filter_map(|d| d.queue.front().map(|b| b.end_ns))
        .min()
}

/// Complete the buffers whose playback has ended.
pub fn service(s: &mut Session) {
    let now = s.clock.now_ns();
    let hwos: Vec<u32> = s.winmm.wave.devs.keys().copied().collect();
    for hwo in hwos {
        loop {
            let dev = s.winmm.wave.devs.get_mut(&hwo).unwrap();
            if dev.paused_at.is_some() || dev.queue.front().is_none_or(|b| b.end_ns > now) {
                break;
            }
            let b = dev.queue.pop_front().unwrap();
            dev.done_bytes += b.pcm.len() as u64;
            let hdr = b.hdr;
            dev.finished.push(b);
            let dev = dev.clone();
            mark_done(s, hdr);
            notify(s, &dev, hwo, MM_WOM_DONE, hdr);
        }
    }
}

/// Adds the sound of playing buffers to `out` (stereo frames at `out_rate`), which starts
/// at virtual time `t0`.
pub fn mix_into(s: &mut Session, t0: u64, out_rate: u32, out: &mut [f32]) {
    let t_end = t0 + (out.len() as u128 / 2 * 1_000_000_000 / out_rate as u128) as u64;
    for dev in s.winmm.wave.devs.values_mut() {
        dev.finished.retain(|b| b.end_ns > t0);
        if dev.paused_at.is_some() {
            continue;
        }
        let (block, bits, stereo, rate) = (dev.block.max(1) as usize, dev.bits, dev.channels == 2, dev.rate as f64);
        for b in dev.finished.iter().chain(dev.queue.iter()) {
            if b.start_ns >= t_end || b.end_ns <= t0 {
                continue;
            }
            let frames = b.pcm.len() / block;
            let read = |i: usize, c: usize| -> f32 {
                let o = i * block + if stereo { c * (bits as usize / 8) } else { 0 };
                if bits == 8 {
                    (b.pcm.get(o).copied().unwrap_or(128) as f32 - 128.0) / 128.0
                } else {
                    match b.pcm.get(o..o + 2) {
                        Some(x) => i16::from_le_bytes([x[0], x[1]]) as f32 / 32768.0,
                        None => 0.0,
                    }
                }
            };
            for k in 0..out.len() / 2 {
                let t = t0 + (k as u128 * 1_000_000_000 / out_rate as u128) as u64;
                if t < b.start_ns || t >= b.end_ns {
                    continue;
                }
                let i = ((t - b.start_ns) as f64 * rate / 1e9) as usize;
                if i >= frames {
                    continue;
                }
                let l = read(i, 0);
                out[k * 2] += l;
                out[k * 2 + 1] += if stereo { read(i, 1) } else { l };
            }
        }
    }
}

pub static WAVEOUT_EXPORTS: &[ExportDef] = &[
    export!("waveInGetDevCapsA", 3, wave_in_get_dev_caps),
    export!("waveInGetDevCapsW", 3, wave_in_get_dev_caps),
    export!("waveInGetNumDevs", 0, wave_in_get_num_devs),
    export!("waveInOpen", 6, wave_in_open),
    export!("waveOutClose", 1, wave_out_close),
    export!("waveOutGetDevCapsA", 3, wave_out_get_dev_caps_a),
    export!("waveOutGetDevCapsW", 3, wave_out_get_dev_caps_w),
    export!("waveOutGetNumDevs", 0, wave_out_get_num_devs),
    export!("waveOutGetPosition", 3, wave_out_get_position),
    export!("waveOutGetVolume", 2, wave_out_get_volume),
    export!("waveOutOpen", 6, wave_out_open),
    export!("waveOutPause", 1, wave_out_pause),
    export!("waveOutPrepareHeader", 3, wave_out_prepare_header),
    export!("waveOutReset", 1, wave_out_reset),
    export!("waveOutRestart", 1, wave_out_restart),
    export!("waveOutSetVolume", 2, wave_out_set_volume),
    export!("waveOutUnprepareHeader", 3, wave_out_unprepare_header),
    export!("waveOutWrite", 3, wave_out_write),
];
