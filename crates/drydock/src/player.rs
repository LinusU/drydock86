//! Interactive player: a desktop window over the same session runtime.
//!
//! The session runs on its own thread with realtime pacing. The window thread forwards
//! host keyboard/mouse input into the virtual input devices and displays the frames the
//! emulated display presents. A host game controller, when the joystick is attached,
//! drives the joystick from its own thread and plays the guest's force feedback.
//! Closing the window stops the session.

use crate::driver::{Driver, Pacing};
use crate::launch::RunArgs;
use anyhow::Result;
use drydock_joystick::device::{self, Event as StickEvent};
use drydock_joystick::gamepad;
use drydock_joystick::input::JoyState;
use drydock_win32::input::{InputEvent, vk_is_extended, vk_to_scan};
use drydock_win32::session::{RunStop, Session};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, channel, sync_channel};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    input_rect: Option<[i32; 4]>,
}

enum ToSession {
    Input(InputEvent),
    /// Pointer position in guest screen coordinates.
    Pointer(i32, i32),
    Quit,
}

enum ToUi {
    Frame(Frame),
    Stopped(String),
}

/// Map a physical key to (virtual key, set-1 scan code, extended).
pub fn map_key(k: KeyCode) -> Option<u8> {
    use KeyCode::*;
    Some(match k {
        KeyA => b'A',
        KeyB => b'B',
        KeyC => b'C',
        KeyD => b'D',
        KeyE => b'E',
        KeyF => b'F',
        KeyG => b'G',
        KeyH => b'H',
        KeyI => b'I',
        KeyJ => b'J',
        KeyK => b'K',
        KeyL => b'L',
        KeyM => b'M',
        KeyN => b'N',
        KeyO => b'O',
        KeyP => b'P',
        KeyQ => b'Q',
        KeyR => b'R',
        KeyS => b'S',
        KeyT => b'T',
        KeyU => b'U',
        KeyV => b'V',
        KeyW => b'W',
        KeyX => b'X',
        KeyY => b'Y',
        KeyZ => b'Z',
        Digit0 => b'0',
        Digit1 => b'1',
        Digit2 => b'2',
        Digit3 => b'3',
        Digit4 => b'4',
        Digit5 => b'5',
        Digit6 => b'6',
        Digit7 => b'7',
        Digit8 => b'8',
        Digit9 => b'9',
        Escape => 0x1b,
        Enter => 0x0d,
        NumpadEnter => 0x0d,
        Space => 0x20,
        Tab => 0x09,
        Backspace => 0x08,
        ShiftLeft => 0xa0,
        ShiftRight => 0xa1,
        ControlLeft => 0xa2,
        ControlRight => 0xa3,
        AltLeft => 0xa4,
        AltRight => 0xa5,
        ArrowLeft => 0x25,
        ArrowUp => 0x26,
        ArrowRight => 0x27,
        ArrowDown => 0x28,
        PageUp => 0x21,
        PageDown => 0x22,
        End => 0x23,
        Home => 0x24,
        Insert => 0x2d,
        Delete => 0x2e,
        F1 => 0x70,
        F2 => 0x71,
        F3 => 0x72,
        F4 => 0x73,
        F5 => 0x74,
        F6 => 0x75,
        F7 => 0x76,
        F8 => 0x77,
        F9 => 0x78,
        F10 => 0x79,
        F11 => 0x7a,
        F12 => 0x7b,
        Minus => 0xbd,
        Equal => 0xbb,
        BracketLeft => 0xdb,
        BracketRight => 0xdd,
        Backslash => 0xdc,
        Semicolon => 0xba,
        Quote => 0xde,
        Comma => 0xbc,
        Period => 0xbe,
        Slash => 0xbf,
        Backquote => 0xc0,
        CapsLock => 0x14,
        Numpad0 => 0x60,
        Numpad1 => 0x61,
        Numpad2 => 0x62,
        Numpad3 => 0x63,
        Numpad4 => 0x64,
        Numpad5 => 0x65,
        Numpad6 => 0x66,
        Numpad7 => 0x67,
        Numpad8 => 0x68,
        Numpad9 => 0x69,
        NumpadAdd => 0x6b,
        NumpadSubtract => 0x6d,
        NumpadMultiply => 0x6a,
        NumpadDivide => 0x6f,
        NumpadDecimal => 0x6e,
        _ => return None,
    })
}

fn key_event(vk: u8, down: bool) -> InputEvent {
    let extended = vk_is_extended(vk);
    InputEvent::Key {
        vk,
        scan: vk_to_scan(vk),
        extended,
        down,
    }
}

/// Which kind of host controller drives the joystick.
enum Backend {
    /// A real joystick through HID, with force feedback.
    Hid,
    /// An Xbox-style gamepad through gilrs.
    Gamepad,
}

/// Joysticks go through HID; a gamepad (which HID would also list, with a guessed
/// layout) goes through gilrs. With `--joystick-device` the match decides, and without it
/// a real joystick wins over a gamepad. None when nothing is to be attached.
fn choose_backend(args: &RunArgs) -> Option<Backend> {
    let filter = args.joystick_device.as_deref();
    if filter == Some("none") {
        return None;
    }
    let pads = gamepad::connected();
    let is_pad = |c: &device::Candidate| pads.iter().any(|p| (p.vid, p.pid) == (c.vid, c.pid));
    let joysticks: Vec<device::Candidate> = device::api()
        .map(|api| device::candidates(&api))
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !is_pad(c) && filter.is_none_or(|f| c.matches(f)))
        .collect();
    if args.joystick && !joysticks.is_empty() {
        return Some(Backend::Hid);
    }
    if pads.iter().any(|p| filter.is_none_or(|f| p.matches(f))) {
        return Some(Backend::Gamepad);
    }
    // Nothing found yet: `--joystick` waits for a joystick to be plugged in.
    args.joystick.then_some(Backend::Hid)
}

/// A host game controller driving the joystick.
struct HostStick {
    events: Receiver<StickEvent>,
    /// State the guest has been given.
    sent: JoyState,
    /// Latest state, and when axes were last forwarded.
    latest: JoyState,
    axes_at: Option<Instant>,
    _thread: Box<dyn std::any::Any>,
}

impl HostStick {
    /// Axis changes are forwarded at most this often (the guest reads once a frame;
    /// every forwarded event is also recorded in the input timeline).
    const AXIS_INTERVAL: Duration = Duration::from_millis(8);

    /// A connected gamepad attaches the joystick without `--joystick`; a real joystick
    /// (which also gets force feedback) needs the flag.
    fn attach(s: &mut Session, args: &RunArgs) -> Option<HostStick> {
        let backend = choose_backend(args)?;
        let (tx, events) = channel();
        let sink = Box::new(move |e| tx.send(e).is_ok());
        let thread: Box<dyn std::any::Any> = match backend {
            Backend::Gamepad => {
                s.user.input.joy_present = true;
                Box::new(gamepad::spawn(args.joystick_device.clone(), sink))
            }
            Backend::Hid => {
                let running = device::spawn(
                    device::Options {
                        filter: args.joystick_device.clone(),
                        force_feedback: (!args.no_force_feedback).then_some(args.force_feedback_strength),
                    },
                    sink,
                );
                if !args.no_force_feedback {
                    let host = Box::new(drydock_joystick::ff::ChannelSink(running.commands.clone()));
                    s.host.ff = Some(match s.host.ff.take() {
                        Some(log) => Box::new(drydock_joystick::ff::Tee(vec![log, host])),
                        None => host,
                    });
                    // A restored checkpoint already has effects on the device.
                    drydock_win32::com::dinput_ff::resync(s);
                }
                Box::new(running)
            }
        };
        Some(HostStick {
            events,
            sent: JoyState::default(),
            latest: JoyState::default(),
            axes_at: None,
            _thread: thread,
        })
    }

    /// Input events for what changed since the guest was last told.
    fn poll(&mut self) -> Vec<InputEvent> {
        while let Ok(e) = self.events.try_recv() {
            match e {
                StickEvent::State(st) => self.latest = st,
                StickEvent::Status(msg) => eprintln!("{msg}"),
            }
        }
        let (prev, st) = (self.sent, self.latest);
        let mut out = Vec::new();
        for b in 0..32u8 {
            if (prev.buttons ^ st.buttons) >> b & 1 != 0 {
                out.push(InputEvent::JoyButton {
                    button: b,
                    down: st.buttons >> b & 1 != 0,
                });
            }
        }
        if prev.pov != st.pov {
            out.push(InputEvent::JoyPov { pov: st.pov });
        }
        self.sent.buttons = st.buttons;
        self.sent.pov = st.pov;
        let now = Instant::now();
        if prev.axes != st.axes
            && self
                .axes_at
                .is_none_or(|t| now.duration_since(t) >= Self::AXIS_INTERVAL)
        {
            let [x, y, z, r] = st.axes;
            out.push(InputEvent::JoyAxes { x, y, z, r });
            self.sent.axes = st.axes;
            self.axes_at = Some(now);
        }
        out
    }
}

fn session_thread(args: RunArgs, rx: Receiver<ToSession>, tx: SyncSender<ToUi>, proxy: EventLoopProxy<()>) {
    // The emulation thread must run on performance cores like the UI does; macOS
    // otherwise schedules a spawned thread at a lower quality-of-service class.
    #[cfg(target_os = "macos")]
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
    let mut s = match crate::launch::build_session(&args) {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(ToUi::Stopped(format!("{e:#}")));
            let _ = proxy.send_event(());
            return;
        }
    };
    if let Err(e) = crate::launch::configure_host(&mut s, &args) {
        let _ = tx.send(ToUi::Stopped(format!("{e:#}")));
        let _ = proxy.send_event(());
        return;
    }
    s.user.auto_dismiss_dialogs = args.auto_dismiss_dialogs;
    let mut stick = HostStick::attach(&mut s, &args);
    if let Some(p) = &args.replay_input
        && let Err(e) = crate::launch::schedule_replay(&mut s, p)
    {
        let _ = tx.send(ToUi::Stopped(format!("{e:#}")));
        let _ = proxy.send_event(());
        return;
    }
    let mut d = Driver::new(s, Pacing::Realtime);
    // --seconds counts from the start of this run (a restored checkpoint's time onwards),
    // as in headless runs.
    let limit_ns = d.s.clock.now_ns() + (args.seconds * 1e9) as u64;
    let mut redraw = RedrawTracker::default();
    let mut inflight: Option<(drydock_win32::observe::PresentJob, Option<[i32; 4]>)> = None;
    loop {
        loop {
            match rx.try_recv() {
                Ok(ToSession::Input(ev)) => {
                    let now = d.s.clock.now_ns();
                    d.s.user.input.schedule(now, ev);
                }
                Ok(ToSession::Pointer(x, y)) => {
                    let now = d.s.clock.now_ns();
                    d.s.user.input.schedule(now, InputEvent::MouseMove { x, y });
                }
                Ok(ToSession::Quit) | Err(TryRecvError::Disconnected) => {
                    let now = d.s.clock.now_ns();
                    d.s.user.input.release_all(now);
                    write_artifacts(&mut d, &args, &RunStop::Cancelled);
                    return;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if let Some(st) = stick.as_mut() {
            let now = d.s.clock.now_ns();
            for ev in st.poll() {
                d.s.user.input.schedule(now, ev);
            }
        }
        let stop = d.advance(4_000_000, false);
        if args.seconds > 0.0 && d.s.clock.now_ns() >= limit_ns && args.play_limit {
            write_artifacts(&mut d, &args, &stop);
            let _ = tx.send(ToUi::Stopped("time limit reached".into()));
            let _ = proxy.send_event(());
            return;
        }
        // Presentation is pipelined: a frame is read back while emulation continues,
        // and a new readback starts only once the previous one has been delivered.
        d.s.present_poll();
        if let Some((job, input_rect)) = inflight.as_mut()
            && let Some((w, h, rgba)) = job.try_finish()
        {
            let frame = Frame { w, h, rgba, input_rect: *input_rect };
            inflight = None;
            let _ = tx.try_send(ToUi::Frame(frame));
            let _ = proxy.send_event(());
        }
        if inflight.is_none() {
            let stamp = d.s.present_stamp();
            if redraw.wants(d.s.frames_presented, stamp, std::time::Instant::now()) {
                inflight = d.s.present_begin().map(|job| (job, d.s.presented_client_rect()));
            }
        }
        match stop {
            RunStop::TimeReached | RunStop::Presented { .. } => {}
            RunStop::Idle { .. } => std::thread::sleep(Duration::from_millis(1)),
            other => {
                let detail = match &d.s.diag.halt {
                    Some(h) => format!("{other:?}: {} {}", h.reason, h.detail),
                    None => format!("{other:?}"),
                };
                write_artifacts(&mut d, &args, &other);
                let _ = tx.send(ToUi::Stopped(detail));
                let _ = proxy.send_event(());
                return;
            }
        }
    }
}

/// Decides when the player starts a new readback: on every presented frame, and
/// (rate limited) when the front surface changed without one, as with GDI-only drawing.
struct RedrawTracker {
    frame: u64,
    stamp: Option<(u32, u64)>,
    last: Option<std::time::Instant>,
}

impl Default for RedrawTracker {
    fn default() -> Self {
        RedrawTracker {
            frame: u64::MAX,
            stamp: None,
            last: None,
        }
    }
}

impl RedrawTracker {
    const MIN_INTERVAL: Duration = Duration::from_millis(16);

    fn wants(&mut self, frames: u64, stamp: (u32, u64), now: std::time::Instant) -> bool {
        let presented = frames != self.frame;
        let changed =
            self.stamp != Some(stamp) && self.last.is_none_or(|t| now.duration_since(t) >= Self::MIN_INTERVAL);
        if !presented && !changed {
            return false;
        }
        self.frame = frames;
        self.stamp = Some(stamp);
        self.last = Some(now);
        true
    }
}

/// Report, provenance (including the recorded input timeline) and the last frame.
fn write_artifacts(d: &mut Driver, args: &RunArgs, stop: &RunStop) {
    if !args.no_persist {
        let _ = d.s.persist();
    }
    if args.no_artifacts && !args.json {
        return;
    }
    let rep = crate::launch::report(d, stop);
    if args.json
        && let Ok(json) = serde_json::to_string_pretty(&rep)
    {
        println!("{json}");
    }
    if args.no_artifacts {
        return;
    }
    let dir = args.artifacts.clone().unwrap_or_else(|| "local/artifacts/play".into());
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join("report.json"),
        serde_json::to_vec_pretty(&rep).unwrap_or_default(),
    );
    let prov = crate::launch::provenance(&d.s, args);
    let _ = std::fs::write(
        dir.join("provenance.json"),
        serde_json::to_vec_pretty(&prov).unwrap_or_default(),
    );
    if let Some((w, h, px)) = d.s.present_rgba() {
        let _ = std::fs::write(dir.join("final.png"), drydock_win32::observe::encode_png(w, h, &px));
    }
}

struct Gfx {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    tex: Option<(wgpu::Texture, wgpu::BindGroup, u32, u32)>,
}

const BLIT: &str = r#"
@group(0) @binding(0) var t: texture_2d<f32>;
@group(0) @binding(1) var s: sampler;
struct V { @builtin(position) p: vec4<f32>, @location(0) uv: vec2<f32> };
struct R { scale: vec2<f32> };
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    var pos = array<vec2<f32>, 3>(vec2(-1.0, -3.0), vec2(-1.0, 1.0), vec2(3.0, 1.0));
    var o: V;
    o.p = vec4(pos[i], 0.0, 1.0);
    o.uv = vec2((pos[i].x + 1.0) * 0.5, (1.0 - pos[i].y) * 0.5);
    return o;
}
@fragment fn fs(v: V) -> @location(0) vec4<f32> { return textureSample(t, s, v.uv); }
"#;

impl Gfx {
    fn new(window: Arc<Window>) -> Result<Gfx, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|e| e.to_string())?;
        let size = window.inner_size();
        let config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("surface not supported")?;
        surface.configure(&device, &config);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(config.format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Gfx {
            window,
            surface,
            device,
            queue,
            config,
            pipeline,
            layout,
            sampler,
            tex: None,
        })
    }

    fn resize(&mut self, w: u32, h: u32) {
        self.config.width = w.max(1);
        self.config.height = h.max(1);
        self.surface.configure(&self.device, &self.config);
    }

    fn upload(&mut self, f: &Frame) {
        let need = !matches!(&self.tex, Some((_, _, w, h)) if *w == f.w && *h == f.h);
        if need {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("frame"),
                size: wgpu::Extent3d {
                    width: f.w,
                    height: f.h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.tex = Some((tex, bg, f.w, f.h));
        }
        let (tex, _, _, _) = self.tex.as_ref().unwrap();
        self.queue.write_texture(
            tex.as_image_copy(),
            &f.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(f.w * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: f.w,
                height: f.h,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Letterboxed viewport of the guest image inside the window.
    fn viewport(&self) -> (f32, f32, f32, f32) {
        let (gw, gh) = self
            .tex
            .as_ref()
            .map(|t| (t.2 as f32, t.3 as f32))
            .unwrap_or((640.0, 480.0));
        let (ww, wh) = (self.config.width as f32, self.config.height as f32);
        let scale = (ww / gw).min(wh / gh);
        let (vw, vh) = (gw * scale, gh * scale);
        ((ww - vw) / 2.0, (wh - vh) / 2.0, vw, vh)
    }

    fn draw(&mut self) {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some((_, bg, _, _)) = &self.tex {
                let (x, y, w, h) = self.viewport();
                rp.set_viewport(x, y, w.max(1.0), h.max(1.0), 0.0, 1.0);
                rp.set_pipeline(&self.pipeline);
                rp.set_bind_group(0, bg, &[]);
                rp.draw(0..3, 0..1);
            }
        }
        self.queue.submit([enc.finish()]);
        frame.present();
    }
}

struct App {
    args: RunArgs,
    session: Option<std::thread::JoinHandle<()>>,
    gfx: Option<Gfx>,
    to_session: Option<SyncSender<ToSession>>,
    from_session: Option<Receiver<ToUi>>,
    proxy: EventLoopProxy<()>,
    status: Option<String>,
    guest_input_rect: [i32; 4],
}

fn guest_pointer(
    (vx, vy, vw, vh): (f32, f32, f32, f32),
    [left, top, right, bottom]: [i32; 4],
    (x, y): (f32, f32),
) -> (i32, i32) {
    let w = (right - left).max(1) as f32;
    let h = (bottom - top).max(1) as f32;
    (
        left + ((x - vx) / vw * w).clamp(0.0, w - 1.0) as i32,
        top + ((y - vy) / vh * h).clamp(0.0, h - 1.0) as i32,
    )
}

impl App {
    fn send(&self, m: ToSession) {
        if let Some(tx) = &self.to_session {
            let _ = tx.send(m);
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Drydock")
            .with_inner_size(winit::dpi::LogicalSize::new(1024.0, 768.0));
        let window = Arc::new(el.create_window(attrs).expect("window"));
        match Gfx::new(window.clone()) {
            Ok(g) => self.gfx = Some(g),
            Err(e) => {
                eprintln!("presentation unavailable: {e}");
                el.exit();
                return;
            }
        }
        let (tx, rx) = sync_channel::<ToSession>(1024);
        let (utx, urx) = sync_channel::<ToUi>(2);
        let args = self.args.clone();
        let proxy = self.proxy.clone();
        let session = std::thread::Builder::new()
            .name("drydock-session".into())
            .stack_size(64 << 20)
            .spawn(move || session_thread(args, rx, utx, proxy))
            .expect("session thread");
        self.session = Some(session);
        self.to_session = Some(tx);
        self.from_session = Some(urx);
        // The emulated application starts with focus.
        self.send(ToSession::Input(InputEvent::Focus { active: true }));
    }

    /// Also reached when the application is quit from its menu (Cmd-Q), after which
    /// the process exits without returning from the event loop.
    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.send(ToSession::Quit);
        self.to_session = None;
        if let Some(t) = self.session.take() {
            let _ = t.join();
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, _e: ()) {
        let Some(rx) = &self.from_session else { return };
        let mut latest = None;
        while let Ok(m) = rx.try_recv() {
            match m {
                ToUi::Frame(f) => latest = Some(f),
                ToUi::Stopped(why) => {
                    eprintln!("session stopped: {why}");
                    self.status = Some(why);
                    el.exit();
                }
            }
        }
        if let (Some(f), Some(g)) = (latest, self.gfx.as_mut()) {
            self.guest_input_rect = f.input_rect.unwrap_or([0, 0, f.w as i32, f.h as i32]);
            g.upload(&f);
            g.window.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => {
                self.send(ToSession::Quit);
                el.exit();
            }
            WindowEvent::Resized(sz) => {
                if let Some(g) = self.gfx.as_mut() {
                    g.resize(sz.width, sz.height);
                    g.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(g) = self.gfx.as_mut() {
                    g.draw();
                }
            }
            WindowEvent::Focused(f) => self.send(ToSession::Input(InputEvent::Focus { active: f })),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.repeat {
                    return;
                }
                if let PhysicalKey::Code(c) = event.physical_key
                    && let Some(vk) = map_key(c)
                {
                    self.send(ToSession::Input(key_event(vk, event.state == ElementState::Pressed)));
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(g) = &self.gfx {
                    let (x, y) = guest_pointer(
                        g.viewport(),
                        self.guest_input_rect,
                        (position.x as f32, position.y as f32),
                    );
                    self.send(ToSession::Pointer(x, y));
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    _ => return,
                };
                self.send(ToSession::Input(InputEvent::MouseButton {
                    button: b,
                    down: state == ElementState::Pressed,
                }));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let d = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (y * 120.0) as i32,
                    MouseScrollDelta::PixelDelta(p) => p.y as i32,
                };
                self.send(ToSession::Input(InputEvent::Wheel { delta: d }));
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _el: &ActiveEventLoop, _id: winit::event::DeviceId, ev: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = ev {
            let _ = delta;
        }
    }
}

pub fn run(args: RunArgs) -> Result<()> {
    if args.joystick {
        // Interrupted or terminated: leave no force playing on the controller.
        let _ = ctrlc::set_handler(|| {
            device::shutdown_all(Duration::from_millis(500));
            std::process::exit(130);
        });
    }
    let el = EventLoop::new()?;
    el.set_control_flow(ControlFlow::Wait);
    let proxy = el.create_proxy();
    let mut app = App {
        args,
        session: None,
        gfx: None,
        to_session: None,
        from_session: None,
        proxy,
        status: None,
        guest_input_rect: [0, 0, 640, 480],
    };
    el.run_app(&mut app)?;
    // Let the session finish its artifacts and release the joystick.
    app.to_session = None;
    if let Some(t) = app.session.take() {
        let _ = t.join();
    }
    if let Some(s) = app.status {
        eprintln!("{s}");
    }
    Ok(())
}

#[cfg(test)]
mod redraw_tests {
    use super::*;

    #[test]
    fn gdi_only_changes_trigger_rate_limited_redraws() {
        let t0 = std::time::Instant::now();
        let mut r = RedrawTracker::default();
        assert!(r.wants(0, (1, 0), t0), "first frame");
        assert!(!r.wants(0, (1, 0), t0 + Duration::from_secs(1)), "nothing changed");
        assert!(!r.wants(0, (1, 1), t0 + Duration::from_millis(5)), "too soon");
        assert!(r.wants(0, (1, 1), t0 + Duration::from_millis(20)), "version bumped");
        assert!(
            r.wants(0, (2, 1), t0 + Duration::from_millis(40)),
            "front surface replaced"
        );
        assert!(
            r.wants(1, (2, 1), t0 + Duration::from_millis(41)),
            "presented frame is not rate limited"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::guest_pointer;

    #[test]
    fn map_letterboxed_pointer_into_windowed_client() {
        let viewport = (20.0, 40.0, 1200.0, 800.0);
        let client = [230, 160, 830, 560];
        assert_eq!(guest_pointer(viewport, client, (620.0, 440.0)), (530, 360));
        assert_eq!(guest_pointer(viewport, client, (0.0, 880.0)), (230, 559));
    }
}
