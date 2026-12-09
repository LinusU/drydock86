//! Asynchronous D3D9 event and occlusion queries.

use super::*;
use drydock_gfx::wgpu;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

const EVENT: u32 = 8;
const OCCLUSION: u32 = 9;
const ISSUE_END: u32 = 1;
const ISSUE_BEGIN: u32 = 2;
const GETDATA_FLUSH: u32 = 1;
const DATA_SIZE: u32 = 4;
const S_FALSE: u32 = 1;

pub(super) enum Query {
    Event(EventQuery),
    Occlusion(d3d9_wgpu::OcclusionQuery),
}

impl Query {
    fn kind(&self) -> u32 {
        match self {
            Self::Event(_) => EVENT,
            Self::Occlusion(_) => OCCLUSION,
        }
    }
}

#[derive(Default)]
pub(super) struct EventQuery {
    pending: Option<PendingEvent>,
}

#[derive(Clone)]
struct PendingEvent {
    submission: wgpu::SubmissionIndex,
    finished: Arc<AtomicBool>,
}

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [_, kind, out] = s.args::<3>()?;
    let device = s.this_obj()?;
    let query = match kind {
        EVENT => Query::Event(EventQuery::default()),
        OCCLUSION => match s.host.d3d9_devices[&device].renderer.create_occlusion_query() {
            Ok(query) => Query::Occlusion(query),
            Err(_) => return ret(NOT_AVAILABLE),
        },
        _ => return ret(NOT_AVAILABLE),
    };
    if out == 0 {
        return ret(S_OK);
    }
    let id = s.com_new(ComKind::D3D9Query { device });
    s.com_addref(device);
    s.host.d3d9_devices.get_mut(&device).unwrap().queries.insert(id, query);
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DQUERY9) {
        s.com_release(id);
        return Err(err);
    }
    ret(S_OK)
}

pub(crate) fn destroy(s: &mut Session, id: u32, device: u32) {
    s.host.d3d9_devices.get_mut(&device).unwrap().queries.remove(&id);
    s.com_release(device);
}

fn this_query(s: &Session) -> Result<(u32, u32), ApiError> {
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Query { device }) = s.com_obj(id).map(|obj| &obj.kind) else {
        return Err(ApiError::Fatal("missing D3D9 query".into()));
    };
    Ok((*device, id))
}

fn get_device(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    let (device, _) = this_query(s)?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    out_resource(s, out, device, &IDIRECT3DDEVICE9)
}

fn get_type(s: &mut Session) -> ApiResult {
    let (device, id) = this_query(s)?;
    ret(s.host.d3d9_devices[&device].queries[&id].kind())
}

fn issue(s: &mut Session) -> ApiResult {
    let [_, flags] = s.args::<2>()?;
    let (device, id) = this_query(s)?;
    let d = s.host.d3d9_devices.get_mut(&device).unwrap();
    if let Query::Occlusion(query) = d.queries.get_mut(&id).unwrap() {
        return match flags {
            ISSUE_BEGIN => status(d.renderer.begin_occlusion_query(query)),
            ISSUE_END => status(d.renderer.end_occlusion_query(query)),
            _ => ret(INVALID_CALL),
        };
    }
    if flags != ISSUE_END {
        return ret(INVALID_CALL);
    }
    let Ok(renderer) = s.renderer() else {
        return ret(DEVICE_LOST);
    };
    let finished = Arc::new(AtomicBool::new(false));
    let callback = finished.clone();
    // Seal pending queue writes so that they also precede the event.
    let submission = renderer.gpu.queue.submit([]);
    renderer
        .gpu
        .queue
        .on_submitted_work_done(move || callback.store(true, Ordering::Release));
    // Give each issue its own flag so an earlier callback cannot signal a reissued query.
    s.host.d3d9_devices.get_mut(&device).unwrap().queries.insert(
        id,
        Query::Event(EventQuery {
            pending: Some(PendingEvent { submission, finished }),
        }),
    );
    ret(S_OK)
}

fn get_data(s: &mut Session) -> ApiResult {
    let [_, out, size, flags] = s.args::<4>()?;
    if flags & !GETDATA_FLUSH != 0 || (out == 0 && size != 0) {
        return ret(INVALID_CALL);
    }
    let (device, id) = this_query(s)?;
    let d = &s.host.d3d9_devices[&device];
    if d.reset_required && flags == GETDATA_FLUSH {
        return ret(DEVICE_LOST);
    }
    let value = match &d.queries[&id] {
        Query::Event(event) => match poll_event(s, event, flags == GETDATA_FLUSH) {
            Ok(true) => 1,
            Ok(false) => return ret(S_FALSE),
            Err(code) => return ret(code),
        },
        Query::Occlusion(query) => match d.renderer.occlusion_query_result(query, flags == GETDATA_FLUSH) {
            Ok(Some(samples)) => samples,
            Ok(None) => return ret(S_FALSE),
            Err(_) => return ret(DEVICE_LOST),
        },
    };
    if size != 0 {
        if size > DATA_SIZE && matches!(d.queries[&id], Query::Occlusion(_)) {
            s.mem.write(out, &value.to_le_bytes()[..size.min(8) as usize])?;
        } else {
            let value = u32::try_from(value).unwrap_or(u32::MAX);
            s.mem.write(out, &value.to_le_bytes()[..size.min(DATA_SIZE) as usize])?;
        }
    }
    ret(S_OK)
}

fn poll_event(s: &Session, query: &EventQuery, flush: bool) -> Result<bool, u32> {
    if let Some(event) = &query.pending
        && !event.finished.load(Ordering::Acquire)
    {
        let Some(renderer) = &s.host.renderer else {
            return Err(DEVICE_LOST);
        };
        // Guest timers can advance much faster than the GPU in headless mode.
        // A flush gives this submission a bounded chance to complete.
        let poll = if flush {
            wgpu::PollType::Wait {
                submission_index: Some(event.submission.clone()),
                timeout: Some(Duration::from_millis(1)),
            }
        } else {
            wgpu::PollType::Poll
        };
        match renderer.gpu.device.poll(poll) {
            Ok(_) | Err(wgpu::PollError::Timeout) => (),
            Err(_) => return Err(DEVICE_LOST),
        }
        return Ok(event.finished.load(Ordering::Acquire));
    }
    Ok(true)
}

pub static IDIRECT3DQUERY9: IfaceDef = IfaceDef {
    name: "IDirect3DQuery9",
    iid: guid("d9771460-a695-4f26-bbd3-27b840b541cc"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, get_device),
        export!("GetType", 1, get_type),
        export!("GetDataSize", 1, |_: &mut Session| ret(DATA_SIZE)),
        export!("Issue", 2, issue),
        export!("GetData", 4, get_data),
    ],
};
