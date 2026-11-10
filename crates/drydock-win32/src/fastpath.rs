//! User-mode fast paths of system DLL functions.
//!
//! Windows implements many small functions entirely in user mode: TlsGetValue reads
//! the thread environment block, an uncontended EnterCriticalSection is one locked
//! compare-exchange, GetTickCount reads the shared user data page. Calling into Rust
//! for these costs far more host time than the guest instructions they replace, and
//! some programs call them millions of times per second.
//!
//! A builtin export listed here gets x86 code in its image, in front of its thunk:
//! the code handles the common case itself and jumps to the thunk (the Rust handler)
//! for everything else, with the stack and registers as on entry. Behaviour is the
//! same either way. Fast-path calls do not reach the Rust dispatcher, so they are
//! missing from API counts and traces; while API tracing or API breakpoints are
//! active the run loop sets [`SLOW_FLAG`] and every fast path takes the slow path.

use iced_x86::IcedError;
use iced_x86::code_asm::*;

/// Byte in the shared user data page (in space Windows leaves unused): nonzero sends
/// every fast path to its Rust handler.
pub const SLOW_FLAG: u32 = crate::shared_data::ADDR + 0xf00;

/// Space reserved in a builtin image for its fast-path code.
pub const REGION_SIZE: u32 = 0x1000;

/// TEB fields.
const TEB_PROCESS_ID: i32 = 0x20;
const TEB_THREAD_ID: i32 = 0x24;
const TEB_LAST_ERROR: i32 = 0x34;
const TEB_TLS_SLOTS: i32 = 0xe10;
const TLS_MINIMUM_AVAILABLE: i32 = 64;

/// Emits the fast path; `slow` is the address of the function's thunk.
type Gen = fn(&mut CodeAssembler, slow: u64) -> Result<(), IcedError>;

/// The fast path of `dll!name`, if it has one.
fn generator(dll: &str, name: &str) -> Option<Gen> {
    Some(match (dll, name) {
        ("KERNEL32.DLL", "GetCurrentProcess") => |a, _| {
            a.mov(eax, 0xffff_ffffu32)?;
            a.ret()
        },
        ("KERNEL32.DLL", "GetCurrentThread") => |a, _| {
            a.mov(eax, 0xffff_fffeu32)?;
            a.ret()
        },
        ("KERNEL32.DLL", "GetCurrentProcessId") => |a, _| {
            a.mov(eax, dword_ptr(TEB_PROCESS_ID).fs())?;
            a.ret()
        },
        ("KERNEL32.DLL", "GetCurrentThreadId") => |a, _| {
            a.mov(eax, dword_ptr(TEB_THREAD_ID).fs())?;
            a.ret()
        },
        ("KERNEL32.DLL", "GetLastError") => |a, _| {
            a.mov(eax, dword_ptr(TEB_LAST_ERROR).fs())?;
            a.ret()
        },
        ("KERNEL32.DLL", "SetLastError") => |a, _| {
            a.mov(eax, dword_ptr(esp + 4))?;
            a.mov(dword_ptr(TEB_LAST_ERROR).fs(), eax)?;
            a.ret_1(4)
        },
        // Out-of-range indexes take the slow path, which sets the error.
        ("KERNEL32.DLL", "TlsGetValue") => |a, slow| {
            a.mov(ecx, dword_ptr(esp + 4))?;
            a.cmp(ecx, TLS_MINIMUM_AVAILABLE)?;
            a.jae(slow)?;
            a.mov(dword_ptr(TEB_LAST_ERROR).fs(), 0)?;
            a.mov(eax, dword_ptr(ecx * 4 + TEB_TLS_SLOTS).fs())?;
            a.ret_1(4)
        },
        ("KERNEL32.DLL", "TlsSetValue") => |a, slow| {
            a.mov(ecx, dword_ptr(esp + 4))?;
            a.cmp(ecx, TLS_MINIMUM_AVAILABLE)?;
            a.jae(slow)?;
            a.mov(edx, dword_ptr(esp + 8))?;
            a.mov(dword_ptr(ecx * 4 + TEB_TLS_SLOTS).fs(), edx)?;
            a.mov(eax, 1)?;
            a.ret_1(4 * 2)
        },
        _ => return None,
    })
}

pub fn has_fast_path(dll: &str, name: &str) -> bool {
    generator(dll, name).is_some()
}

/// Assemble the fast path of `dll!name` at `at`, falling back to the thunk at `slow`.
pub fn assemble(dll: &str, name: &str, at: u32, slow: u32) -> Option<Vec<u8>> {
    let g = generator(dll, name)?;
    let mut a = CodeAssembler::new(32).ok()?;
    a.cmp(byte_ptr(SLOW_FLAG), 0).ok()?;
    a.jne(slow as u64).ok()?;
    g(&mut a, slow as u64).ok()?;
    a.assemble(at as u64).ok()
}

#[cfg(test)]
mod tests {
    use crate::session::{RunLimit, RunStop, Session};
    use drydock_fixtures::PeBuilder;
    use iced_x86::code_asm::*;

    fn run(s: &mut Session) -> RunStop {
        s.run(RunLimit {
            until_ns: 1_000_000_000,
            max_insns: None,
            stop_on_present: false,
            jump_idle: true,
        })
    }

    /// Run `pe` with the fast paths on and off: the results must match, and only the
    /// slow run may reach the Rust handlers of `apis`.
    pub fn both_paths(pe: &[u8], apis: &[&str]) -> (Vec<u32>, Session) {
        let mut out = Vec::new();
        let mut fast = None;
        for slow in [false, true] {
            let mut s = crate::testutil::session_with(pe);
            if slow {
                s.host.api_breaks.push("NoSuchFunction".into());
            }
            let stop = run(&mut s);
            assert!(matches!(stop, RunStop::Exited { .. }), "{stop:?} {:?}", s.diag.halt);
            let RunStop::Exited { code } = stop else { unreachable!() };
            out.push(code);
            for api in apis {
                let n = s.diag.api_counts.get(*api).copied().unwrap_or(0);
                assert_eq!(n > 0, slow, "{api} called {n} times (slow paths: {slow})");
            }
            if !slow {
                fast = Some(s);
            }
        }
        assert_eq!(out[0], out[1], "fast and slow paths disagree");
        (out, fast.unwrap())
    }

    #[test]
    fn thread_environment_functions() {
        let k = "KERNEL32.DLL";
        let pe = PeBuilder::new()
            .import(
                k,
                &[
                    "ExitProcess",
                    "TlsAlloc",
                    "TlsGetValue",
                    "TlsSetValue",
                    "GetCurrentThreadId",
                    "GetLastError",
                    "SetLastError",
                ],
            )
            .build(|a, l| {
                let imp = |f| dword_ptr(l.import(k, f));
                // ebx = TlsAlloc(); TlsSetValue(ebx, 0x1234); SetLastError(77)
                a.call(imp("TlsAlloc"))?;
                a.mov(ebx, eax)?;
                a.push(0x1234)?;
                a.push(ebx)?;
                a.call(imp("TlsSetValue"))?;
                a.mov(esi, eax)?; // 1
                a.push(77)?;
                a.call(imp("SetLastError"))?;
                // TlsGetValue clears the error on success.
                a.push(ebx)?;
                a.call(imp("TlsGetValue"))?;
                a.add(esi, eax)?; // 0x1235
                a.call(imp("GetLastError"))?;
                a.add(esi, eax)?; // + 0
                // Out of range: 0 with ERROR_INVALID_PARAMETER (87).
                a.push(64)?;
                a.call(imp("TlsGetValue"))?;
                a.add(esi, eax)?;
                a.call(imp("GetLastError"))?;
                a.add(esi, eax)?; // + 87
                a.call(imp("GetCurrentThreadId"))?;
                a.shl(eax, 16)?;
                a.add(esi, eax)?;
                a.push(esi)?;
                a.call(imp("ExitProcess"))?;
                a.int3()
            });
        let (codes, _) = both_paths(&pe, &["KERNEL32!TlsSetValue", "KERNEL32!GetCurrentThreadId"]);
        assert_eq!(codes[0] & 0xffff, 0x1235 + 87);
        assert_ne!(codes[0] >> 16, 0);
    }
}
