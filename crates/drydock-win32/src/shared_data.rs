//! KUSER_SHARED_DATA: the read-only page at 0x7ffe0000 that the kernel shares with
//! every process.
//!
//! Windows keeps the clock fields current from its clock interrupt, so user-mode code
//! (kernel32's GetTickCount, and programs that read the page directly) gets the time
//! without a system call. Here the clock interrupt is the timer period set with
//! `timeBeginPeriod` (10 ms by default): the run loop rewrites the clock fields
//! before each slice and ends slices at the next tick, so the page is never more than
//! one translated block behind virtual time.

use crate::session::Session;
use drydock_core::mem::{PAGE_READONLY, PAGE_SIZE, RegionKind};

pub const ADDR: u32 = 0x7ffe_0000;

pub const TICK_COUNT_LOW: u32 = 0x000;
pub const TICK_COUNT_MULTIPLIER: u32 = 0x004;
const INTERRUPT_TIME: u32 = 0x008;
const SYSTEM_TIME: u32 = 0x014;
const TIME_ZONE_BIAS: u32 = 0x020;
const IMAGE_NUMBER_LOW: u32 = 0x02c;
const IMAGE_NUMBER_HIGH: u32 = 0x02e;
const NT_SYSTEM_ROOT: u32 = 0x030;
const NT_PRODUCT_TYPE: u32 = 0x264;
const PRODUCT_TYPE_IS_VALID: u32 = 0x268;
const NT_MAJOR_VERSION: u32 = 0x26c;
const NT_MINOR_VERSION: u32 = 0x270;

/// The tick count is `TickCountLow * TickCountMultiplier >> 24`; TickCountLow
/// counts milliseconds here, so the multiplier is 1.0 in 8.24 fixed point.
const MULTIPLIER_ONE: u32 = 1 << 24;
const NT_PRODUCT_WIN_NT: u32 = 1;
const IMAGE_FILE_MACHINE_I386: u16 = 0x14c;

/// Map the page and fill its constant fields (process start).
pub fn create(s: &mut Session) -> Result<(), String> {
    s.mem
        .alloc(
            Some(ADDR),
            PAGE_SIZE,
            RegionKind::System,
            PAGE_READONLY,
            "shared user data",
        )
        .map_err(|e| e.to_string())?;
    let mut b = vec![0u8; PAGE_SIZE as usize];
    let put = |b: &mut [u8], o: u32, v: &[u8]| b[o as usize..o as usize + v.len()].copy_from_slice(v);
    put(&mut b, TICK_COUNT_MULTIPLIER, &MULTIPLIER_ONE.to_le_bytes());
    let bias = s.config.windows.timezone_bias_min as i64 * 60 * 10_000_000;
    put(&mut b, TIME_ZONE_BIAS, &ksystem_time(bias as u64));
    put(&mut b, IMAGE_NUMBER_LOW, &IMAGE_FILE_MACHINE_I386.to_le_bytes());
    put(&mut b, IMAGE_NUMBER_HIGH, &IMAGE_FILE_MACHINE_I386.to_le_bytes());
    let root: Vec<u8> = s
        .config
        .windows
        .windows_dir
        .encode_utf16()
        .take(259)
        .flat_map(|c| c.to_le_bytes())
        .collect();
    put(&mut b, NT_SYSTEM_ROOT, &root);
    put(&mut b, NT_PRODUCT_TYPE, &NT_PRODUCT_WIN_NT.to_le_bytes());
    put(&mut b, PRODUCT_TYPE_IS_VALID, &[1]);
    put(&mut b, NT_MAJOR_VERSION, &s.config.windows.major.to_le_bytes());
    put(&mut b, NT_MINOR_VERSION, &s.config.windows.minor.to_le_bytes());
    s.mem.write_force(ADDR, &b).map_err(|e| e.to_string())?;
    s.host.shared_tick = None;
    update(s);
    Ok(())
}

/// KSYSTEM_TIME: LowPart, High1Time, High2Time.
fn ksystem_time(v: u64) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0..4].copy_from_slice(&(v as u32).to_le_bytes());
    b[4..8].copy_from_slice(&((v >> 32) as u32).to_le_bytes());
    b[8..12].copy_from_slice(&((v >> 32) as u32).to_le_bytes());
    b
}

/// Bring the clock fields up to the current tick. Returns the virtual time of the
/// next tick, or None when the page is not mapped (a checkpoint from before it was).
pub fn update(s: &mut Session) -> Option<u64> {
    let period = s.winmm.timer_resolution_ns();
    let up = s.uptime_ns();
    let tick = up / period * period;
    if s.host.shared_tick != Some(tick) {
        // The clock fields: TickCountLow up to the end of SystemTime.
        let mut b = [0u8; (SYSTEM_TIME + 12) as usize];
        let put = |b: &mut [u8], o: u32, v: &[u8]| b[o as usize..o as usize + v.len()].copy_from_slice(v);
        put(&mut b, TICK_COUNT_LOW, &((tick / 1_000_000) as u32).to_le_bytes());
        put(&mut b, TICK_COUNT_MULTIPLIER, &MULTIPLIER_ONE.to_le_bytes());
        put(&mut b, INTERRUPT_TIME, &ksystem_time(tick / 100));
        let since_start = tick.saturating_sub(crate::dll::kernel32::UPTIME_AT_START_NS);
        let now = s.config.windows.epoch_filetime + since_start / 100;
        put(&mut b, SYSTEM_TIME, &ksystem_time(now));
        s.mem.write_force(ADDR + TICK_COUNT_LOW, &b).ok()?;
        s.host.shared_tick = Some(tick);
    }
    Some((tick + period).saturating_sub(crate::dll::kernel32::UPTIME_AT_START_NS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_fields_follow_virtual_time() {
        let mut s = crate::testutil::session_with(&drydock_fixtures::exit_with(0));
        let tick = |s: &Session| s.mem.read_u32(ADDR).unwrap();
        assert_eq!(tick(&s), (crate::dll::kernel32::UPTIME_AT_START_NS / 1_000_000) as u32);
        assert_eq!(s.mem.read_u32(ADDR + NT_MAJOR_VERSION).unwrap(), s.config.windows.major);
        assert_eq!(s.mem.read_u16(ADDR + IMAGE_NUMBER_LOW).unwrap(), 0x14c);
        // The next tick is one timer period (10 ms by default) after the last.
        let next = update(&mut s).unwrap();
        assert_eq!(next, 10_000_000);
        s.clock.advance_to(next + 1);
        update(&mut s);
        assert_eq!(
            tick(&s),
            (crate::dll::kernel32::UPTIME_AT_START_NS / 1_000_000) as u32 + 10
        );
        let it = s.mem.read_u32(ADDR + INTERRUPT_TIME).unwrap() as u64
            | (s.mem.read_u32(ADDR + INTERRUPT_TIME + 4).unwrap() as u64) << 32;
        assert_eq!(it, (crate::dll::kernel32::UPTIME_AT_START_NS + 10_000_000) / 100);
    }
}
