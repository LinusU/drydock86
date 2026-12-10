use anyhow::{Context, Result, bail};
use drydock_win32::reg::Registry;
use drydock_win32::session::{RunStop, Session, SessionConfig, WindowsProfile};
use drydock_win32::vfs::{self, GuestPath, Vfs};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    /// Desktop window, realtime pacing, host input and audio.
    Play,
    /// No window; scenario or fixed-duration run.
    Headless,
}

#[derive(clap::Args, Clone)]
pub struct RunArgs {
    /// play (window) or headless.
    #[arg(long, value_enum, default_value_t = Mode::Headless)]
    pub mode: Mode,
    /// Executable: a path relative to --root, or a host path. An executable outside
    /// --root is mounted read-only in the application directory under its file name.
    #[arg(long)]
    pub exe: PathBuf,
    /// Host directory mounted read-only as the application directory.
    #[arg(long)]
    pub root: PathBuf,
    /// Guest path where --root is mounted.
    #[arg(long, default_value = "C:\\GAME")]
    pub mount: String,
    /// Extra read-only mount, as GUEST=HOST (a guest path and a host file or directory),
    /// for example `--map 'C:\WINNT\Fonts=/path/to/Fonts'`. Repeatable.
    #[arg(long = "map")]
    pub map: Vec<String>,
    /// Extra command-line arguments passed to the program.
    #[arg(long, default_value = "")]
    pub args: String,
    /// Registry files (.reg) to import before start.
    #[arg(long = "reg")]
    pub reg: Vec<PathBuf>,
    /// Load the overlay but do not write changes back at the end of the run.
    #[arg(long)]
    pub no_persist: bool,
    /// Directory holding the persistent writable overlay (saves, settings).
    #[arg(long)]
    pub overlay: Option<PathBuf>,
    /// Enable IPv4 Winsock using this host interface address. The guest is offline by default.
    #[arg(long)]
    pub network_address: Option<std::net::Ipv4Addr>,
    /// Guest computer name. Use distinct names for peers on a LAN.
    #[arg(long, value_parser = parse_computer_name)]
    pub computer_name: Option<String>,
    /// Guest video memory budget in MiB for a new session.
    #[arg(long, default_value_t = 32, value_parser = clap::value_parser!(u32).range(32..=256))]
    pub video_memory_mib: u32,
    /// Display refresh rate in Hz (default 60). A game that renders once per vertical
    /// blank draws this many frames a second; lower it to spend less emulation on
    /// frames nobody looks at. Also applies to a restored checkpoint.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=240))]
    pub refresh_hz: Option<u32>,
    /// Stop after this much virtual time (seconds).
    #[arg(long, default_value_t = 30.0)]
    pub seconds: f64,
    /// Print a JSON report at the end.
    #[arg(long)]
    pub json: bool,
    /// Record API calls whose "MODULE!Name" contains one of these substrings.
    #[arg(long = "trace")]
    pub trace: Vec<String>,
    /// Size of the API trace ring.
    #[arg(long, default_value_t = 2000)]
    pub trace_cap: usize,
    /// Answer message boxes with their default button.
    #[arg(long)]
    pub auto_dismiss_dialogs: bool,
    /// Scenario file (JSON) to execute.
    #[arg(long)]
    pub scenario: Option<PathBuf>,
    /// Directory for reports, screenshots and captures.
    #[arg(long)]
    pub artifacts: Option<PathBuf>,
    /// Skip capture files, including the input timeline and screenshot.
    #[arg(long, conflicts_with = "scenario")]
    pub no_artifacts: bool,
    /// Audio output: none (virtual device only), discard (mix and drop), device, or
    /// wav:<path> (capture). Several may be combined with '+'. Default: device in play
    /// mode, none headless.
    #[arg(long)]
    pub audio: Option<String>,
    /// Request the graphics backend's software (fallback) adapter.
    #[arg(long)]
    pub software_gpu: bool,
    /// Restrict graphics backends (vulkan, metal, gl, dx12).
    #[arg(long = "gpu-backend")]
    pub gpu_backend: Vec<String>,
    /// In play mode, stop after --seconds of virtual time.
    #[arg(long)]
    pub play_limit: bool,
    /// Attach a joystick (a SideWinder Force Feedback 2 with force feedback). In play
    /// mode a host game controller drives it.
    #[arg(long)]
    pub joystick: bool,
    /// Host controller for --joystick in play mode: "045e:001b" (vendor:product) or
    /// part of its name; "none" leaves the joystick to scripted input. Defaults to the
    /// first controller found (one connected later is picked up).
    #[arg(long)]
    pub joystick_device: Option<String>,
    /// Do not play force-feedback effects on the host controller.
    #[arg(long)]
    pub no_force_feedback: bool,
    /// Strength of force feedback on the host controller, in percent.
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(0..=100))]
    pub force_feedback_strength: u32,
    /// Write the joystick's force-feedback commands to this file (JSON lines).
    #[arg(long)]
    pub force_feedback_log: Option<PathBuf>,
    /// Host pacing of the virtual clock.
    #[arg(long, value_enum, default_value_t = crate::driver::Pacing::Unthrottled)]
    pub pacing: crate::driver::Pacing,
    /// Start from a checkpoint file instead of process start (same executable required).
    #[arg(long)]
    pub restore: Option<PathBuf>,
    /// Guest CPU clock in MHz (time-stamp counter rate).
    #[arg(long, default_value_t = 800)]
    pub cpu_mhz: u32,
    /// Guest instruction rate in millions per second (defaults to --cpu-mhz).
    #[arg(long)]
    pub cpu_mips: Option<u32>,
    /// Replay a recorded input timeline (a timeline file, or a run's provenance.json).
    #[arg(long)]
    pub replay_input: Option<PathBuf>,
}

/// Schedule every event of a recorded input timeline at its original virtual time.
fn parse_computer_name(name: &str) -> Result<String, String> {
    if (1..=15).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        Ok(name.to_owned())
    } else {
        Err("use 1 to 15 ASCII letters, digits or hyphens".into())
    }
}

pub fn schedule_replay(s: &mut Session, path: &std::path::Path) -> Result<usize> {
    let events = read_timeline(path)?;
    let now = s.clock.now_ns();
    let mut n = 0;
    for e in events {
        if e.at_ns >= now {
            s.user.input.schedule(e.at_ns, e.ev);
            n += 1;
        }
    }
    Ok(n)
}

pub fn build_session(a: &RunArgs) -> Result<Session> {
    let root = a
        .root
        .canonicalize()
        .with_context(|| format!("root {}", a.root.display()))?;
    let base = GuestPath {
        drive: 'C',
        comps: vec![],
    };
    let mount = vfs::normalize(&a.mount, &base).context("bad --mount")?;
    let exe_host = if a.exe.is_absolute() {
        a.exe.clone()
    } else {
        root.join(&a.exe)
    };
    let exe_host = exe_host
        .canonicalize()
        .with_context(|| format!("exe {}", exe_host.display()))?;
    let mut vfs = Vfs::new();
    let guest_exe = match exe_host.strip_prefix(&root) {
        Ok(rel) => {
            let mut guest_exe = mount.clone();
            for c in rel.components() {
                guest_exe = guest_exe.join(&c.as_os_str().to_string_lossy());
            }
            guest_exe
        }
        Err(_) => {
            let name = exe_host.file_name().context("--exe has no file name")?;
            let guest_exe = mount.join(&name.to_string_lossy());
            vfs.mount(guest_exe.clone(), exe_host.clone());
            guest_exe
        }
    };
    vfs.mount(mount, root);
    for m in &a.map {
        let (guest, host) = m
            .split_once('=')
            .with_context(|| format!("--map {m:?} is not GUEST=HOST"))?;
        let guest = vfs::normalize(guest, &base).with_context(|| format!("bad guest path in --map {m:?}"))?;
        let host = PathBuf::from(host)
            .canonicalize()
            .with_context(|| format!("--map host path {host}"))?;
        vfs.mount(guest, host);
    }
    if let Some(o) = &a.overlay {
        if !a.no_persist {
            std::fs::create_dir_all(o)?;
        }
        vfs.load_persisted(o)?;
        if a.no_persist {
            vfs.persist_dir = None;
        }
    }
    let mut registry = Registry::new();
    for r in &a.reg {
        registry.import_reg(&std::fs::read(r)?).map_err(anyhow::Error::msg)?;
    }
    if let Some(o) = &a.overlay {
        let p = o.join("registry.reg");
        if p.exists() {
            registry.import_reg(&std::fs::read(p)?).map_err(anyhow::Error::msg)?;
        }
    }
    let mut windows = WindowsProfile::default();
    if let Some(name) = &a.computer_name {
        windows.computer_name.clone_from(name);
    }
    let config = SessionConfig {
        exe: guest_exe.display(),
        args: a.args.clone(),
        cwd: None,
        windows,
        cpu: if a.cpu_mhz == 800 && a.cpu_mips.is_none_or(|m| m == 800) {
            Default::default()
        } else {
            drydock_core::clock::CpuProfile::with_rates(a.cpu_mhz, a.cpu_mips.unwrap_or(a.cpu_mhz))
        },
        env: Vec::new(),
    };
    let mut s = Session::new(config, vfs, registry).map_err(anyhow::Error::msg)?;
    s.display.vram_size = a.video_memory_mib << 20;
    if let Some(p) = &a.restore {
        let cp = drydock_win32::checkpoint::Checkpoint::read_from(p).map_err(anyhow::Error::msg)?;
        let sha = s.modules.get(s.process.exe_module).and_then(|m| m.sha256.clone());
        if cp.info.exe_sha256 != sha {
            bail!(
                "{} was taken with a different executable ({:?}, this one is {:?})",
                p.display(),
                cp.info.exe_sha256,
                sha
            );
        }
        s.restore(&cp, true).map_err(anyhow::Error::msg)?;
    }
    // After the restore, which brings back the checkpoint's display mode.
    if let Some(hz) = a.refresh_hz {
        s.set_refresh_hz(hz);
    }
    if !a.trace.is_empty() {
        s.diag.trace = Some(Default::default());
        s.diag.trace_cap = a.trace_cap;
        s.diag.trace_filter.include = a.trace.iter().filter(|t| *t != "*").cloned().collect();
    }
    Ok(s)
}

impl RunArgs {
    /// The audio output, defaulting to the host device when playing.
    pub fn audio_spec(&self) -> &str {
        match (&self.audio, self.mode) {
            (Some(a), _) => a,
            (None, Mode::Play) => "device",
            (None, Mode::Headless) => "none",
        }
    }
}

pub fn audio_sink(spec: &str) -> Result<Option<Box<dyn drydock_audio::AudioSink>>> {
    let mut sinks: Vec<Box<dyn drydock_audio::AudioSink>> = Vec::new();
    for part in spec.split('+') {
        match part {
            "none" | "" => {}
            "discard" => sinks.push(Box::new(drydock_audio::NullSink { frames: 0 })),
            "device" => sinks.push(Box::new(drydock_audio::DeviceSink::open().map_err(anyhow::Error::msg)?)),
            p if p.starts_with("wav:") => {
                let path = std::path::Path::new(&p[4..]);
                if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    std::fs::create_dir_all(dir)?;
                }
                sinks.push(Box::new(drydock_audio::WavSink::create(path)?))
            }
            other => bail!("unknown audio output {other:?}"),
        }
    }
    Ok(match sinks.len() {
        0 => None,
        1 => sinks.pop(),
        _ => Some(Box::new(drydock_audio::Tee(sinks))),
    })
}

pub fn configure_host(s: &mut Session, a: &RunArgs) -> Result<()> {
    if let Some(address) = a.network_address {
        drydock_win32::dll::winsock::enable_network(s, address).map_err(anyhow::Error::msg)?;
    }
    s.host.gpu_options = drydock_gfx::GpuOptions {
        software: a.software_gpu,
        backends: a.gpu_backend.clone(),
    };
    s.host.audio = audio_sink(a.audio_spec())?;
    s.user.input.joy_present = a.joystick;
    if let Some(p) = &a.force_feedback_log {
        let f = std::fs::File::create(p).with_context(|| format!("--force-feedback-log {}", p.display()))?;
        s.host.ff = Some(Box::new(drydock_joystick::ff::LogSink(std::io::BufWriter::new(f))));
    }
    Ok(())
}

pub fn provenance(s: &Session, a: &RunArgs) -> serde_json::Value {
    let modules: Vec<_> = s
        .modules
        .list
        .values()
        .map(|m| {
            serde_json::json!({
                "name": m.name, "path": m.path, "base": m.base, "builtin": m.builtin, "sha256": m.sha256,
            })
        })
        .collect();
    serde_json::json!({
        "drydock_version": env!("CARGO_PKG_VERSION"),
        "unicorn": "unicorn-engine 2.1.5",
        "host": { "os": std::env::consts::OS, "arch": std::env::consts::ARCH },
        "exe": s.config.exe,
        "args": s.config.args,
        "windows_profile": s.config.windows,
        "cpu_profile": s.config.cpu,
        "pacing": a.pacing,
        "network_address": a.network_address,
        "video_memory_mib": s.vram_capacity() >> 20,
        "audio": a.audio_spec(),
        "gpu": s.host.renderer.as_ref().map(|r| serde_json::to_value(&r.gpu.report).unwrap()),
        "gpu_error": s.host.gpu_error,
        "modules": modules,
        "input_timeline": s.user.input.recorded,
        "debugger_mutations": s.diag.mutations,
        "scenario": a.scenario,
    })
}

/// Where translated code lives (writes to these pages are slow in the JIT).
fn code_pages_by_region(s: &Session) -> Vec<serde_json::Value> {
    let mut by: std::collections::BTreeMap<(u32, String), u32> = Default::default();
    for p in s.cpu.code_pages() {
        let addr = p << 12;
        let key = match s.mem.region_at(addr) {
            Some(r) => (r.base, r.tag.clone()),
            None => (addr, "unmapped".into()),
        };
        *by.entry(key).or_default() += 1;
    }
    by.into_iter()
        .map(|((base, tag), n)| serde_json::json!({ "base": base, "tag": tag, "pages": n }))
        .collect()
}

/// User plus system CPU time of this process (steadier than wall time on a busy host).
fn host_cpu_seconds() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } != 0 {
        return 0.0;
    }
    let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
    t(u.ru_utime) + t(u.ru_stime)
}

fn top_apis(s: &Session) -> Vec<serde_json::Value> {
    let mut v: Vec<_> = s.diag.api_counts.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    v.into_iter().take(25).map(|(k, n)| serde_json::json!([k, n])).collect()
}

pub fn report(d: &crate::driver::Driver, stop: &RunStop) -> serde_json::Value {
    let s = &d.s;
    let wall = d.wall_start.elapsed().as_secs_f64();
    let virt = s.clock.now_ns() as f64 / 1e9;
    serde_json::json!({
        "stop": stop,
        "virtual_s": virt,
        "wall_s": wall,
        "speed": if wall > 0.0 { virt / wall } else { 0.0 },
        "pacing": d.stats,
        "host_cpu_s": host_cpu_seconds(),
        "insns": s.cpu.state().insns,
        "mips": s.cpu.state().insns as f64 / wall.max(1e-9) / 1e6,
        "frames_presented": s.frames_presented,
        "display_mode": s.user.mode,
        "halt": s.diag.halt,
        "missing": s.diag.missing,
        "events": s.diag.events.iter().rev().take(60).collect::<Vec<_>>(),
        "debug_output": s.diag.debug_output.iter().rev().take(40).collect::<Vec<_>>(),
        "windows": s.windows_info(),
        "api_top": top_apis(s),
        "api_calls": s.diag.api_counts.values().sum::<u64>(),
        "run_stats": s.stats,
        "renderer": s.host.renderer.as_ref().map(|r| r.stats),
        "jit": {
            "blocks": s.cpu.state().blocks,
            "map_ops": s.cpu.state().map_ops,
            "invalidations": s.cpu.state().invalidations,
        },
        "threads": d.s.threads_info_static(),
        "audio": d.s.audio_info(),
        "code_pages_by_region": code_pages_by_region(s),
        "trace": s.diag.trace,
    })
}

pub fn run(a: RunArgs) -> Result<()> {
    let mut s = build_session(&a)?;
    s.user.auto_dismiss_dialogs = a.auto_dismiss_dialogs;
    configure_host(&mut s, &a)?;
    if let Some(p) = &a.replay_input {
        schedule_replay(&mut s, p)?;
    }
    let artifacts = a
        .artifacts
        .clone()
        .unwrap_or_else(|| PathBuf::from("local/artifacts/last"));
    if !a.no_artifacts {
        std::fs::create_dir_all(&artifacts)?;
    }
    let mut d = crate::driver::Driver::new(s, a.pacing);
    let (stop, scenario_log, ok) = if let Some(sp) = &a.scenario {
        let sc: crate::scenario::Scenario = serde_json::from_slice(&std::fs::read(sp)?)?;
        let out = crate::scenario::run(&mut d, &sc, &artifacts)?;
        (out.stop.unwrap_or(RunStop::TimeReached), Some(out.log), out.ok)
    } else {
        let stop = d.advance((a.seconds * 1e9) as u64, false);
        (stop, None, true)
    };
    if !a.no_persist {
        d.s.persist().context("writing the overlay")?;
    }
    let mut rep = report(&d, &stop);
    rep["scenario_ok"] = serde_json::json!(ok);
    rep["scenario_log"] = serde_json::json!(scenario_log);
    if !a.no_artifacts {
        let prov = provenance(&d.s, &a);
        std::fs::write(artifacts.join("report.json"), serde_json::to_vec_pretty(&rep)?)?;
        std::fs::write(artifacts.join("provenance.json"), serde_json::to_vec_pretty(&prov)?)?;
        if let Some((w, h, px)) = d.s.capture_front() {
            std::fs::write(
                artifacts.join("final.png"),
                drydock_win32::observe::encode_png(w, h, &px),
            )?;
        }
    }
    println!("{}", serde_json::to_string_pretty(&rep)?);
    if d.s.diag.halt.is_some() {
        bail!("session halted");
    }
    if !ok {
        bail!("scenario failed");
    }
    Ok(())
}

/// Input timeline file contents (also accepted: a `provenance.json` with `input_timeline`).
pub fn read_timeline(path: &std::path::Path) -> Result<Vec<drydock_win32::input::TimedInput>> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let list = v
        .get("input_timeline")
        .or_else(|| v.get("events"))
        .cloned()
        .unwrap_or(v);
    Ok(serde_json::from_value(list)?)
}
