//! Asynchronous D3D9 GPU queries.

mod timestamp;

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
    Timestamp(timestamp::TimestampQuery),
}

impl Query {
    fn kind(&self) -> u32 {
        match self {
            Self::Event(_) => EVENT,
            Self::Occlusion(_) => OCCLUSION,
            Self::Timestamp(query) => query.kind as u32,
        }
    }

    fn data_size(&self) -> u32 {
        match self {
            Self::Event(_) | Self::Occlusion(_) => DATA_SIZE,
            Self::Timestamp(query) => query.kind.data_size(),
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
        10..=12 => {
            let Some(renderer) = &s.host.renderer else {
                return ret(DEVICE_LOST);
            };
            if !timestamp::TimestampQuery::supported(&renderer.gpu.device, &renderer.gpu.queue) {
                return ret(NOT_AVAILABLE);
            }
            let kind = match kind {
                10 => timestamp::Kind::Counter,
                11 => timestamp::Kind::Disjoint,
                _ => timestamp::Kind::Frequency,
            };
            Query::Timestamp(timestamp::TimestampQuery::new(kind))
        }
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

fn get_data_size(s: &mut Session) -> ApiResult {
    let (device, id) = this_query(s)?;
    ret(s.host.d3d9_devices[&device].queries[&id].data_size())
}

fn issue(s: &mut Session) -> ApiResult {
    let [_, flags] = s.args::<2>()?;
    let (device, id) = this_query(s)?;
    let Some(renderer) = &s.host.renderer else {
        return ret(DEVICE_LOST);
    };
    let d = s.host.d3d9_devices.get_mut(&device).unwrap();
    match (d.queries.get_mut(&id).unwrap(), flags) {
        (Query::Occlusion(query), ISSUE_BEGIN) => return status(d.renderer.begin_occlusion_query(query)),
        (Query::Occlusion(query), ISSUE_END) => return status(d.renderer.end_occlusion_query(query)),
        (Query::Event(event), ISSUE_END) => event.pending = Some(PendingEvent::submit(&renderer.gpu.queue)),
        (Query::Timestamp(query), ISSUE_BEGIN) => query.begin(d.query_generation),
        (Query::Timestamp(query), ISSUE_END) => query.end(&renderer.gpu.device, &renderer.gpu.queue, d.query_generation),
        _ => return ret(INVALID_CALL),
    };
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
    let Some(renderer) = &s.host.renderer else {
        return ret(DEVICE_LOST);
    };
    let gpu = &renderer.gpu.device;
    let flush = flags == GETDATA_FLUSH;
    let query = &d.queries[&id];
    let (value, limit) = match query {
        Query::Event(event) => {
            if let Some(event) = &event.pending {
                match event.ready(gpu, flush) {
                    Ok(true) => (),
                    Ok(false) => return ret(S_FALSE),
                    Err(code) => return ret(code),
                }
            }
            (1, DATA_SIZE)
        }
        Query::Occlusion(query) => match d.renderer.occlusion_query_result(query, flush) {
            Ok(Some(samples)) if size > DATA_SIZE => (samples, 8),
            Ok(Some(samples)) => (samples.min(u64::from(u32::MAX)), DATA_SIZE),
            Ok(None) => return ret(S_FALSE),
            Err(_) => return ret(DEVICE_LOST),
        },
        Query::Timestamp(timestamp) => match timestamp.result(gpu, flush) {
            Ok(Some(value)) => (value, query.data_size()),
            Ok(None) => return ret(S_FALSE),
            Err(code) => return ret(code),
        },
    };
    if size != 0 {
        s.mem.write(out, &value.to_le_bytes()[..size.min(limit) as usize])?;
    }
    ret(S_OK)
}

impl PendingEvent {
    fn submit(queue: &wgpu::Queue) -> Self {
        let finished = Arc::new(AtomicBool::new(false));
        let callback = finished.clone();
        // Seal pending queue writes so that they also precede the event.
        let submission = queue.submit([]);
        queue.on_submitted_work_done(move || callback.store(true, Ordering::Release));
        Self { submission, finished }
    }

    fn ready(&self, device: &wgpu::Device, flush: bool) -> Result<bool, u32> {
        if !self.finished.load(Ordering::Acquire) {
            poll_submission(device, &self.submission, flush)?;
        }
        Ok(self.finished.load(Ordering::Acquire))
    }
}

fn poll_submission(device: &wgpu::Device, submission: &wgpu::SubmissionIndex, flush: bool) -> Result<(), u32> {
    // Guest timers can advance much faster than the GPU in headless mode.
    let poll = if flush {
        wgpu::PollType::Wait {
            submission_index: Some(submission.clone()),
            timeout: Some(Duration::from_millis(1)),
        }
    } else {
        wgpu::PollType::Poll
    };
    match device.poll(poll) {
        Ok(_) | Err(wgpu::PollError::Timeout) => Ok(()),
        Err(_) => Err(DEVICE_LOST),
    }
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
        export!("GetDataSize", 1, get_data_size),
        export!("Issue", 2, issue),
        export!("GetData", 4, get_data),
    ],
};
