//! D3D9 timestamps on the host GPU queue.

use super::{PendingEvent, poll_submission};
use drydock_gfx::wgpu;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Counter = 10,
    Disjoint = 11,
    Frequency = 12,
}

impl Kind {
    pub(super) fn data_size(self) -> u32 {
        match self {
            Self::Disjoint => 4,
            Self::Counter | Self::Frequency => 8,
        }
    }
}

pub(in super::super) struct TimestampQuery {
    pub(super) kind: Kind,
    state: State,
    marker: Option<CounterMarker>,
}

enum State {
    Initial,
    Building { generation: u64 },
    Pending(TimestampReadback),
    Marker { event: PendingEvent, value: u64 },
}

impl TimestampQuery {
    pub(super) fn new(kind: Kind) -> Self {
        Self {
            kind,
            state: State::Initial,
            marker: None,
        }
    }

    pub(super) fn supported(device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        let features = device.features();
        let period = queue.get_timestamp_period();
        period.is_finite()
            && period > 0.0
            && features.contains(wgpu::Features::TIMESTAMP_QUERY)
            && device.limits().max_compute_workgroups_per_dimension != 0
    }

    pub(super) fn begin(&mut self, generation: u64) {
        if matches!(self.kind, Kind::Disjoint) {
            self.state = State::Building { generation };
        }
    }

    pub(super) fn end(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, generation: u64) {
        self.state = match self.kind {
            Kind::Counter => {
                let marker = self.marker.get_or_insert_with(|| CounterMarker::new(device));
                State::Pending(TimestampReadback::submit(device, queue, marker))
            }
            Kind::Disjoint => {
                let disjoint = matches!(self.state, State::Building { generation: begin } if begin != generation);
                State::Marker {
                    event: PendingEvent::submit(queue),
                    value: u64::from(disjoint),
                }
            }
            Kind::Frequency => {
                let value = (1_000_000_000.0 / f64::from(queue.get_timestamp_period())).round() as u64;
                State::Marker {
                    event: PendingEvent::submit(queue),
                    value,
                }
            }
        };
    }

    pub(super) fn result(&self, device: &wgpu::Device, flush: bool) -> Result<Option<u64>, u32> {
        match &self.state {
            State::Initial => Ok(Some(0xdddd_dddd_dddd_dddd)),
            State::Building { .. } => Ok(None),
            State::Pending(timestamp) => timestamp.result(device, flush),
            State::Marker { event, value } => Ok(event.ready(device, flush)?.then_some(*value)),
        }
    }
}

struct CounterMarker {
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
}

impl CounterMarker {
    fn new(device: &wgpu::Device) -> Self {
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("D3D9 timestamp"),
            ty: wgpu::QueryType::Timestamp,
            count: 1,
        });
        let resolved = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("D3D9 timestamp resolve"),
            size: 8,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Use a nonempty pass to provide a GPU execution boundary.
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("D3D9 timestamp marker"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    "@group(0) @binding(0) var<storage, read_write> scratch: u32;",
                    "@compute @workgroup_size(1) fn marker() { scratch = 0u; }",
                )
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("D3D9 timestamp marker"),
            layout: None,
            module: &module,
            entry_point: Some("marker"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("D3D9 timestamp marker"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: resolved.as_entire_binding(),
            }],
        });
        Self {
            queries,
            resolved,
            pipeline,
            group,
        }
    }
}

type TimestampResult = Result<u64, wgpu::BufferAsyncError>;

struct TimestampReadback {
    submission: wgpu::SubmissionIndex,
    result: Arc<Mutex<Option<TimestampResult>>>,
}

impl TimestampReadback {
    fn submit(device: &wgpu::Device, queue: &wgpu::Queue, marker: &CounterMarker) -> Self {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("D3D9 timestamp readback"),
            size: 8,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("D3D9 timestamp marker"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &marker.queries,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: Some(0),
                }),
            });
            pass.set_pipeline(&marker.pipeline);
            pass.set_bind_group(0, &marker.group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.resolve_query_set(&marker.queries, 0..1, &marker.resolved, 0);
        encoder.copy_buffer_to_buffer(&marker.resolved, 0, &staging, 0, 8);
        let submission = queue.submit([encoder.finish()]);
        let result = Arc::new(Mutex::new(None));
        let callback = result.clone();
        let mapped_buffer = staging.clone();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |mapped| {
            let value = mapped.map(|()| {
                let bytes = mapped_buffer.slice(..).get_mapped_range();
                let ticks = u64::from_le_bytes(bytes[..8].try_into().unwrap());
                drop(bytes);
                mapped_buffer.unmap();
                ticks
            });
            *callback.lock().unwrap() = Some(value);
        });
        Self { submission, result }
    }

    fn result(&self, device: &wgpu::Device, flush: bool) -> Result<Option<u64>, u32> {
        if self.result.lock().unwrap().is_none() {
            poll_submission(device, &self.submission, flush)?;
        }
        match *self.result.lock().unwrap() {
            Some(Ok(ticks)) => Ok(Some(ticks)),
            Some(Err(_)) => Err(super::DEVICE_LOST),
            None => Ok(None),
        }
    }
}
