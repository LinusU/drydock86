//! Win32 ABI adapter for the standalone D3D9 renderer.
pub(super) mod declaration;
pub(super) mod shader;
mod fragment_state;
pub(super) mod state_block;
pub(super) mod query;
mod surface_readback;
mod texture_transfer;
mod vertex_state;
pub(super) mod volume_texture;
pub(super) mod cube_texture;
mod residency;

use std::{collections::BTreeMap, ops::Range};

use crate::api::*;
use crate::dll::user32::{self, HWND_DESKTOP};
use crate::export;
use crate::session::Session;
use crate::surface::Fmt;
use drydock_core::mem::AddressSpace;

use d3d9_wgpu::{
    Color, ColorFormat, CompareFunc, CullMode, DepthFormat, DepthSurface, DepthSurfaceDesc, Direct3D9, Fvf,
    IndexBuffer, IndexFormat, Matrix, PlanarYuvFormat, PrimitiveType, Rect, RenderTarget, RenderTargetDesc, Texture, TextureDesc, TextureFormat,
    Transform, VertexBuffer, Viewport, MAX_BACK_BUFFERS, MAX_RENDER_TARGETS, MAX_SHADER_SAMPLERS, MAX_TEXTURE_SAMPLERS, MAX_TEXTURE_STAGES,
    MAX_VERTEX_TEXTURE_SAMPLERS,
};

use super::{
    ComKind, E_NOINTERFACE, E_OUTOFMEMORY, Guid, IID_IUNKNOWN, IfaceDef, S_OK, add_ref, guid, query_interface, release,
};

const INVALID_CALL: u32 = 0x8876_086c;
const NOT_AVAILABLE: u32 = 0x8876_086a;
const DEVICE_LOST: u32 = 0x8876_0868;
const DEVICE_NOT_RESET: u32 = 0x8876_0869;
const MAX_VERTEX_STREAMS: usize = 16;
const SOFTWARE_VERTEX_PROCESSING: u32 = 0x20;
const HARDWARE_VERTEX_PROCESSING: u32 = 0x40;
const MIXED_VERTEX_PROCESSING: u32 = 0x80;
const SOFTWARE_PROCESSING_USAGE: u32 = 0x10;
const FILL_MODE: u32 = 8;
const FILL_SOLID: u32 = 3;
const CLIPPING: u32 = 136;
const CLIP_PLANE_ENABLE: u32 = 152;
const POINT_SIZE: u32 = 154;
const POINT_SIZE_MIN: u32 = 155;
const POINT_SPRITE_ENABLE: u32 = 156;
const POINT_SCALE_ENABLE: u32 = 157;
const POINT_SCALE_A: u32 = 158;
const POINT_SCALE_C: u32 = 160;
const POINT_SIZE_MAX: u32 = 166;
const RESZ_FORMAT: u32 = u32::from_le_bytes(*b"RESZ");
const RESZ_TRIGGER: u32 = 0x7fa0_5000;
const MULTISAMPLE_MASK: u32 = 162;
const SCISSOR_ENABLE: u32 = 174;
const ADAPTIVE_TESS_X: u32 = 180;
const ADAPTIVE_TESS_Y: u32 = 181;
const ATOC_FORMAT: u32 = u32::from_le_bytes(*b"ATOC");
const ADAPTIVE_TESS_Z: u32 = 182;
const ADAPTIVE_TESS_W: u32 = 183;
const QUERY_VERTEX_TEXTURE: u32 = 0x0010_0000;
const VERTEX_TEXTURE_SAMPLER0: u32 = 257;
const NVDB_FORMAT: u32 = u32::from_le_bytes(*b"NVDB");
const DEFAULT_NVDB_STATES: [u32; 3] = [0, 1.0f32.to_bits(), 0];
const SRGB_WRITE: u32 = 194;

pub struct Device {
    renderer: d3d9_wgpu::Device,
    front: Option<u32>,
    saved_display_mode: Option<user32::DisplayMode>,
    swap_chain: Option<u32>,
    presentation_parameters: [u32; 14],
    presentation_window: u32,
    focus_window: u32,
    creator_thread: u32,
    reset_required: bool,
    auto_depth: Option<DepthSurface>,
    in_scene: bool,
    software_vertex_processing: bool,
    mixed_vertex_processing: bool,
    clipping: u32,
    nvdb_states: [u32; 3],
    adaptive_tess_y: u32,
    textures: BTreeMap<u32, TextureResource>,
    texture_bindings: [Option<u32>; MAX_SHADER_SAMPLERS],
    managed_bindings_evicted: bool,
    surfaces: BTreeMap<u32, Surface>,
    target_locks: BTreeMap<u32, surface_readback::TargetLock>,
    buffers: BTreeMap<u32, Buffer>,
    streams: [Option<StreamBinding>; MAX_VERTEX_STREAMS],
    index_id: Option<u32>,
    declaration: Option<declaration::Binding>,
    shaders: BTreeMap<u32, shader::Program>,
    shader_bindings: [Option<shader::Binding>; 2],
    fragment_state: fragment_state::State,
    queries: BTreeMap<u32, query::Query>,
    query_generation: u64,
    state_blocks: BTreeMap<u32, state_block::StateBlock>,
}

#[derive(Clone, Copy)]
struct StreamBinding {
    id: u32,
    offset: u32,
    stride: u32,
}

struct Buffer {
    raw: BufferType,
    guest: u32,
    size: u32,
    usage: u32,
    pool: u32,
    lock: Option<BufferLock>,
    initial_upload_done: bool,
}

enum BufferType {
    Vertex { buffer: Option<VertexBuffer>, fvf: u32 },
    Index { buffer: Option<IndexBuffer>, format: IndexFormat },
}

#[derive(Clone)]
struct BufferLock {
    range: Range<u32>,
    read_only: bool,
}

struct TextureResource {
    usage: u32,
    storage: TextureStorage,
    sampling_copy: Option<Texture>,
    target: Option<RenderTarget>,
    depth_target: Option<DepthSurface>,
    pool: u32,
    guest: Option<u32>,
    locks: BTreeMap<u32, texture_transfer::TextureLock>,
    level_offsets: Vec<u32>,
    guest_bytes: u32,
    autogen_filter: u32,
    lod: u32,
    dirty: Vec<Rect>,
    volume: Option<volume_texture::Volume>,
    cube_dirty: Option<[Vec<Rect>; 6]>,
    cube_priority: u32,
}

enum TextureStorage {
    Gpu(Texture),
    Managed { desc: TextureDesc<TextureFormat>, resident: Option<Texture> },
    SystemMemory(TextureDesc<TextureFormat>),
}

impl TextureResource {
    fn desc(&self) -> TextureDesc<TextureFormat> {
        match &self.storage {
            TextureStorage::Gpu(texture) => texture.desc(),
            TextureStorage::Managed { desc, .. } | TextureStorage::SystemMemory(desc) => *desc,
        }
    }

    fn level_count(&self) -> u32 {
        self.subresource_count() / self.faces()
    }

    fn faces(&self) -> u32 {
        if self.cube_dirty.is_some() { 6 } else { 1 }
    }

    fn subresource_count(&self) -> u32 {
        self.level_offsets.len() as u32
    }

    fn subresource_desc(&self, subresource: u32) -> TextureDesc<TextureFormat> {
        self.desc().mip_level(subresource % self.level_count())
    }

    fn texture_level(&self, texture: &Texture, subresource: u32) -> d3d9_wgpu::Result<Texture> {
        let levels = self.level_count();
        if self.cube_dirty.is_some() {
            texture.cube_face(subresource / levels)?.level(subresource % levels)
        } else {
            texture.level(subresource)
        }
    }

    fn dirty_face(&self, face: u32) -> &[Rect] {
        self.cube_dirty.as_ref().map_or(&self.dirty, |faces| &faces[face as usize])
    }

    fn dirty_face_mut(&mut self, face: u32) -> &mut Vec<Rect> {
        self.cube_dirty.as_mut().map_or(&mut self.dirty, |faces| &mut faces[face as usize])
    }

    fn clear_dirty(&mut self) {
        for face in 0..self.faces() {
            self.dirty_face_mut(face).clear();
        }
    }

    fn guest_level(&self, level: u32) -> Option<u32> {
        Some(self.guest? + *self.level_offsets.get(level as usize)?)
    }

    fn gpu(&self) -> Option<&Texture> {
        match &self.storage {
            TextureStorage::Gpu(texture) => Some(texture),
            TextureStorage::Managed { resident, .. } => resident.as_ref(),
            TextureStorage::SystemMemory(_) => None,
        }
    }
}

enum Surface {
    Color(RenderTarget),
    Depth(DepthSurface),
    TextureLevel(u32, u32),
    Plain(surface_readback::PlainSurface),
    PlanarYuv(surface_readback::PlanarSurface),
}

impl Surface {
    fn same_surface(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Color(a), Self::Color(b)) => {
                a.same_surface(b)
            }
            (Self::Depth(a), Self::Depth(b)) => a.same_surface(b),
            (Self::TextureLevel(a, la), Self::TextureLevel(b, lb)) => a == b && la == lb,
            _ => false,
        }
    }
}

fn ret(code: u32) -> ApiResult {
    Ok(ApiRet::Ret(code))
}

fn status(result: d3d9_wgpu::Result<()>) -> ApiResult {
    ret(match result {
        Ok(()) => S_OK,
        Err(d3d9_wgpu::Error::InvalidCall(_)) => INVALID_CALL,
        Err(_) => NOT_AVAILABLE,
    })
}

fn unsupported(_s: &mut Session) -> ApiResult {
    ret(NOT_AVAILABLE)
}

fn direct3d_create9(s: &mut Session) -> ApiResult {
    if s.arg(0)? & 0x7fff_ffff != 32 {
        return ret(0);
    }
    let id = s.com_new(ComKind::D3D9);
    ret(s.iface(id, &IDIRECT3D9)?)
}

fn adapter_count(_s: &mut Session) -> ApiResult {
    ret(1)
}

fn adapter_identifier(s: &mut Session) -> ApiResult {
    let [_, adapter, flags, out] = s.args::<4>()?;
    if adapter != 0 || flags & !2 != 0 || out == 0 {
        return ret(INVALID_CALL);
    }
    // The Win32 structure is 1100 bytes. Win64 adds four tail padding bytes.
    let mut data = [0; 1100];
    data[..11].copy_from_slice(b"drydock.dll");
    data[512..523].copy_from_slice(b"Drydock GPU");
    data[1024..1036].copy_from_slice(b"\\\\.\\DISPLAY1");
    s.mem.write(out, &data)?;
    ret(S_OK)
}

fn adapter_modes(s: &Session, adapter: u32, format: u32) -> Vec<crate::dll::user32::DisplayMode> {
    if adapter != 0 || format != ColorFormat::X8R8G8B8 as u32 {
        return Vec::new();
    }
    crate::dll::user32::supported_modes(s.config.windows.refresh_hz)
        .into_iter()
        .filter(|mode| mode.bpp == 32)
        .collect()
}

fn adapter_mode_count(s: &mut Session) -> ApiResult {
    let [_, adapter, format] = s.args::<3>()?;
    ret(adapter_modes(s, adapter, format).len() as u32)
}

fn enum_adapter_modes(s: &mut Session) -> ApiResult {
    let [_, adapter, format, index, out] = s.args::<5>()?;
    let Some(mode) = adapter_modes(s, adapter, format).get(index as usize).copied() else {
        return ret(INVALID_CALL);
    };
    write_display_mode(s, out, mode)
}

fn adapter_display_mode(s: &mut Session) -> ApiResult {
    let [_, adapter, out] = s.args::<3>()?;
    if adapter != 0 {
        return ret(INVALID_CALL);
    }
    write_display_mode(s, out, s.user.mode)
}

fn write_display_mode(s: &mut Session, out: u32, mode: crate::dll::user32::DisplayMode) -> ApiResult {
    if out == 0 {
        return ret(INVALID_CALL);
    }
    for (i, value) in [mode.width, mode.height, mode.refresh, ColorFormat::X8R8G8B8 as u32]
        .into_iter()
        .enumerate()
    {
        s.mem.write_u32(out + i as u32 * 4, value)?;
    }
    ret(S_OK)
}

fn display_format(format: u32) -> Option<ColorFormat> {
    match ColorFormat::try_from(format).ok()? {
        format @ (ColorFormat::A8R8G8B8 | ColorFormat::X8R8G8B8) => Some(format),
        _ => None,
    }
}

fn check_device_type(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, display, back, windowed] = s.args::<6>()?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    if display_format(display).is_none()
        || (back == 0 && windowed == 0)
        || (back != 0 && display_format(back).is_none())
    {
        return ret(NOT_AVAILABLE);
    }
    ret(S_OK)
}

fn sample_count(kind: u32) -> Option<u32> {
    match kind {
        0 => Some(1),
        2 | 4 | 8 | 16 => Some(kind),
        _ => None,
    }
}

fn check_device_multisample_type(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, format, _, samples, quality_levels] = s.args::<7>()?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    let Some(count) = sample_count(samples) else {
        return ret(NOT_AVAILABLE);
    };
    let Ok(renderer) = s.renderer() else {
        return ret(NOT_AVAILABLE);
    };
    let gpu = &renderer.gpu;
    let factory = Direct3D9::new_on_adapter(gpu.device.clone(), gpu.queue.clone(), gpu.adapter.clone());
    let supported = if let Ok(format) = ColorFormat::try_from(format) {
        factory.supports_color_sample_count(format, count)
    } else if let Ok(format) = DepthFormat::try_from(format) {
        factory.supports_depth_sample_count(format, count)
    } else {
        false
    };
    if !supported {
        return ret(NOT_AVAILABLE);
    }
    if quality_levels != 0 {
        s.mem.write_u32(quality_levels, 1)?;
    }
    ret(S_OK)
}

const RENDER_TARGET: u32 = 1;
const DEPTH_STENCIL: u32 = 2;
const TEXTURE: u32 = 3;
const SURFACE: u32 = 1;
const MANAGED_POOL: u32 = 1;
const SYSTEM_MEMORY_POOL: u32 = 2;
const SCRATCH_POOL: u32 = 3;
const DYNAMIC_TEXTURE: u32 = 0x200;
const AUTOGEN_MIPMAP: u32 = 0x400;
const NO_AUTOGEN: u32 = 0x0876_086f;

fn check_device_format(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, display, usage, resource, format] = s.args::<7>()?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    let autogen = usage & AUTOGEN_MIPMAP != 0;
    let base_usage = usage & !AUTOGEN_MIPMAP;
    if autogen && (!matches!(resource, TEXTURE | cube_texture::CUBE_TEXTURE) || !matches!(base_usage, 0 | RENDER_TARGET | DYNAMIC_TEXTURE)) {
        return ret(NOT_AVAILABLE);
    }
    let features = s.renderer().map(|renderer| renderer.gpu.device.features()).unwrap_or_default();
    let supported = match (base_usage, resource) {
        (RENDER_TARGET, SURFACE) if format == RESZ_FORMAT => s.renderer().is_ok(),
        (RENDER_TARGET, TEXTURE) if format == ColorFormat::Null as u32 => false,
        (RENDER_TARGET | 0x80000, TEXTURE | SURFACE) => ColorFormat::try_from(format).is_ok_and(|format| {
            let Ok(renderer) = s.renderer() else { return false; };
            let gpu = &renderer.gpu;
            let factory = Direct3D9::new_on_adapter(gpu.device.clone(), gpu.queue.clone(), gpu.adapter.clone());
            if base_usage == RENDER_TARGET {
                factory.supports_render_target(format)
            } else {
                factory.supports_render_target_blending(format)
            }
        }),
        (0, SURFACE) if format == ATOC_FORMAT => s.renderer().is_ok_and(|renderer| {
            let gpu = &renderer.gpu;
            let factory = Direct3D9::new_on_adapter(gpu.device.clone(), gpu.queue.clone(), gpu.adapter.clone());
            [2, 4, 8, 16].into_iter().any(|count| factory.supports_color_sample_count(ColorFormat::A8R8G8B8, count))
        }),
        (0, SURFACE) if format == NVDB_FORMAT => s.renderer().is_ok(),
        (0, SURFACE) => {
            surface_readback::plain_format(format).is_some() || PlanarYuvFormat::try_from(format).is_ok()
        }
        (0x40000, TEXTURE | SURFACE) => ColorFormat::try_from(format)
            .is_ok_and(ColorFormat::supports_srgb_write),
        (0 | DYNAMIC_TEXTURE | QUERY_VERTEX_TEXTURE, TEXTURE) => TextureFormat::try_from(format).is_ok_and(|format| {
            !format.is_depth() && !matches!(format, TextureFormat::P8 | TextureFormat::Null)
                && (format != TextureFormat::A16B16G16R16
                    || features.contains(drydock_gfx::wgpu::Features::TEXTURE_FORMAT_16BIT_NORM))
        }),
        (0x20000, TEXTURE) => TextureFormat::try_from(format)
            .is_ok_and(|format| format.supports_linear_sampling(features)),
        (RENDER_TARGET, cube_texture::CUBE_TEXTURE) if format != ColorFormat::Null as u32 =>
            ColorFormat::try_from(format).is_ok_and(|format| {
                let Ok(renderer) = s.renderer() else { return false; };
                let gpu = &renderer.gpu;
                Direct3D9::new_on_adapter(gpu.device.clone(), gpu.queue.clone(), gpu.adapter.clone())
                    .supports_render_target(format)
            }),
        (0 | DYNAMIC_TEXTURE | 0x20000 | 0x10000, volume_texture::VOLUME_TEXTURE | cube_texture::CUBE_TEXTURE) =>
            TextureFormat::try_from(format).is_ok_and(|format| volume_texture::supports(format, features)
                && match base_usage {
                    0x20000 => format.supports_linear_sampling(features),
                    0x10000 => format.supports_srgb_sampling(),
                    _ => true,
                }),
        (0x08000, TEXTURE) => TextureFormat::try_from(format).is_ok_and(TextureFormat::is_bump_map),
        (0x10000, TEXTURE) => TextureFormat::try_from(format).is_ok_and(TextureFormat::supports_srgb_sampling),
        (DEPTH_STENCIL, SURFACE) => DepthFormat::try_from(format)
            .is_ok_and(|format| format.supported_by(features)),
        (DEPTH_STENCIL, TEXTURE) => DepthFormat::try_from(format)
            .is_ok_and(|format| format.supported_by(features) && format.texture_format().is_some()),
        _ => false,
    };
    if !supported || display_format(display).is_none() {
        return ret(NOT_AVAILABLE);
    }
    let can_autogen = ColorFormat::try_from(format).is_ok_and(ColorFormat::supports_srgb_write);
    ret(if autogen && !can_autogen { NO_AUTOGEN } else { S_OK })
}

fn check_device_format_conversion(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, source, destination] = s.args::<5>()?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    // A same-format request involves no conversion or capability check.
    if source == destination {
        return ret(S_OK);
    }
    if PlanarYuvFormat::try_from(source).is_ok() {
        return ret(if display_format(destination).is_some() { S_OK } else { NOT_AVAILABLE });
    }
    let (Ok(source), Ok(destination)) = (TextureFormat::try_from(source), TextureFormat::try_from(destination)) else {
        return ret(NOT_AVAILABLE);
    };
    use TextureFormat::*;
    let supported = matches!((source, destination),
        (A8R8G8B8 | X8R8G8B8 | R5G6B5 | Yuy2 | Uyvy, A8R8G8B8 | X8R8G8B8) | (Yuy2 | Uyvy, R5G6B5)
    );
    ret(if supported { S_OK } else { NOT_AVAILABLE })
}

fn check_depth_stencil_match(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, display, color, depth] = s.args::<6>()?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    let features = s.renderer().map(|renderer| renderer.gpu.device.features()).unwrap_or_default();
    if display_format(display).is_none()
        || ColorFormat::try_from(color).is_err()
        || !DepthFormat::try_from(depth).is_ok_and(|format| format.supported_by(features))
    {
        return ret(NOT_AVAILABLE);
    }
    ret(S_OK)
}

fn write_caps(s: &mut Session, out: u32) -> ApiResult {
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let mut caps = [0u32; 76];
    caps[0] = 1; // D3DDEVTYPE_HAL
    caps[3] = 0x4000_0000; // D3DCAPS2_CANAUTOGENMIPMAP
    caps[5] = 0x8000_0000; // D3DPRESENT_INTERVAL_IMMEDIATE
    caps[8] = 0x8600; // Clip transformed vertices, texture-stage temp and constants.
    caps[9] = 0x0731_0180; // Scissor, fog, constant and slope-scaled depth bias.
    caps[10] = 0xff; // All eight depth comparison functions.
    caps[11] = 0x7ff; // Source factors from ZERO through SRCALPHASAT.
    caps[12] = 0x3ff; // Destination factors from ZERO through INVDESTCOLOR.
    caps[13] = 0xff; // All eight alpha comparison functions.
    caps[15] = 0x4005; // Perspective, texture alpha, and 2D mipmaps.
    caps[16] = 0x0303_0300; // Point and linear minification, magnification and mip filtering.
    caps[19] = 0x17; // Wrap, mirror, clamp and independent U/V addressing.
    caps[34] = 0x1ff; // All eight stencil operations and two-sided stencil.
    caps[60] = 1; // NumSimultaneousRTs
    if let Ok(renderer) = s.renderer() {
        let limits = renderer.gpu.device.limits();
        let texture_size = limits.max_texture_dimension_2d;
        let buffer_size = limits.max_buffer_size.min(u64::from(u32::MAX));
        let xyz_stride = u64::from(Fvf::XYZ.vertex_size().unwrap());
        caps[22] = texture_size; // MaxTextureWidth
        caps[23] = texture_size; // MaxTextureHeight
        caps[15] |= 0x10800; // Cube textures and cube mipmaps.
        caps[17] = caps[16]; // CubeTextureFilterCaps
        caps[24] = limits.max_texture_dimension_3d; // MaxVolumeExtent
        if caps[24] > 0 {
            caps[15] |= 0xa000; // Volume textures and volume mipmaps.
            caps[18] = caps[16]; // VolumeTextureFilterCaps
            caps[20] = caps[19]; // VolumeTextureAddressCaps
        }
        if limits.max_vertex_attributes >= (MAX_TEXTURE_STAGES + 5) as u32 {
            caps[42] = 4; // MaxVertexBlendMatrices
        }
        caps[26] = texture_size; // MaxTextureAspectRatio
        // Conservative bounds based on the capacity of an unindexed XYZ triangle list.
        caps[45] = (buffer_size / (3 * xyz_stride)) as u32; // MaxPrimitiveCount
        caps[46] = (buffer_size / xyz_stride).saturating_sub(1) as u32; // MaxVertexIndex
        caps[47] = limits.max_vertex_buffers.min(MAX_VERTEX_STREAMS as u32); // MaxStreams
        caps[48] = limits.max_vertex_buffer_array_stride; // MaxStreamStride
        caps[60] = limits.max_color_attachments.min(MAX_RENDER_TARGETS as u32);
        if caps[60] > 1 {
            caps[8] |= 0x000c_4000; // Independent color masks and bit depths, MRT blending.
        }
        caps[71] = 0x0303_0300; // VertexTextureFilterCaps
    }
    caps[36] = d3d9_wgpu::StageOp::supported_caps(); // TextureOpCaps
    caps[37] = MAX_TEXTURE_STAGES as u32; // MaxTextureBlendStages
    caps[38] = MAX_TEXTURE_STAGES as u32; // MaxSimultaneousTextures
    caps[39] = 0x3a; // Material sources, directional and positional lights, local viewer.
    caps[40] = d3d9_wgpu::MAX_ACTIVE_LIGHTS as u32;
    caps[41] = d3d9_wgpu::MAX_CLIP_PLANES as u32; // MaxUserClipPlanes
    caps[44] = d3d9_wgpu::MAX_POINT_SIZE.to_bits(); // MaxPointSize
    caps[49] = 0xfffe_0300; // VertexShaderVersion
    caps[50] = d3d9_wgpu::VERTEX_SHADER_CONSTANTS as u32; // MaxVertexShaderConst
    caps[51] = 0xffff_0300; // PixelShaderVersion
    caps[52] = 8.0f32.to_bits(); // PixelShader1xMaxValue
    caps[53] = 0x10; // D3DDEVCAPS2_CAN_STRETCHRECT_FROM_TEXTURES
    caps[58] = 1; // NumberOfAdaptersInGroup
    caps[59] = 0x323; // UBYTE4, UBYTE4N, USHORT4N, FLOAT16_2 and FLOAT16_4.
    caps[61] = 0x0300_0300; // Point and linear StretchRect filtering.
    caps[64] = 12; // VS20Caps.NumTemps
    caps[65] = 4; // VS20Caps.StaticFlowControlDepth
    caps[68] = 32; // PS20Caps.NumTemps
    caps[70] = 96; // PS20Caps.NumInstructionSlots
    caps[72] = 65535; // MaxVShaderInstructionsExecuted
    caps[73] = 65535; // MaxPShaderInstructionsExecuted
    caps[74] = 512; // MaxVertexShader30InstructionSlots
    caps[75] = 512; // MaxPixelShader30InstructionSlots
    for (i, value) in caps.into_iter().enumerate() {
        s.mem.write_u32(out + i as u32 * 4, value)?;
    }
    ret(S_OK)
}

fn adapter_caps(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, out] = s.args::<4>()?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    write_caps(s, out)
}

fn device_caps(s: &mut Session) -> ApiResult {
    write_caps(s, s.arg(1)?)
}

struct Presentation {
    color: RenderTargetDesc,
    fullscreen_mode: Option<user32::DisplayMode>,
    lockable: bool,
    auto_depth: Option<DepthFormat>,
    sample_count: u32,
    parameters: [u32; 14],
    window: u32,
}

fn read_presentation(s: &Session, params: u32, focus: u32) -> Result<Result<Presentation, u32>, ApiError> {
    if params == 0 || !s.mem.is_readable(params, 56) || !s.mem.is_writable(params, 16) {
        return Ok(Err(INVALID_CALL));
    }
    let mut p = [0; 14];
    for (i, value) in p.iter_mut().enumerate() {
        *value = s.mem.read_u32(params + i as u32 * 4)?;
    }
    let [
        mut width,
        mut height,
        format,
        buffers,
        samples,
        quality,
        swap,
        hwnd,
        windowed,
        auto_depth,
        depth_format,
        flags,
        refresh,
        interval,
    ] = p;
    // DISCARD_DEPTHSTENCIL makes contents undefined after presenting or switching
    // depth surfaces. Keeping the GPU allocation and its contents is permitted.
    const LOCKABLE_BACKBUFFER: u32 = 1;
    const DISCARD_DEPTHSTENCIL: u32 = 2;
    let lockable = flags & LOCKABLE_BACKBUFFER != 0;
    if buffers > MAX_BACK_BUFFERS
        || sample_count(samples).is_none()
        || quality != 0
        || swap != 1
        || flags & !(DISCARD_DEPTHSTENCIL | LOCKABLE_BACKBUFFER) != 0
        || (windowed != 0 && refresh != 0)
        || !matches!(interval, 0 | 0x8000_0000)
    {
        return Ok(Err(NOT_AVAILABLE));
    }
    if lockable && samples != 0 {
        return Ok(Err(INVALID_CALL));
    }
    let fullscreen_mode = if windowed == 0 {
        if width == 0 || height == 0 || format == 0 || focus == 0 || s.window(focus).is_none() {
            return Ok(Err(INVALID_CALL));
        }
        let Some(mode) = adapter_modes(s, 0, ColorFormat::X8R8G8B8 as u32).into_iter().find(|mode| {
            mode.width == width && mode.height == height && (refresh == 0 || refresh == mode.refresh)
        }) else {
            return Ok(Err(NOT_AVAILABLE));
        };
        Some(mode)
    } else {
        None
    };
    let hwnd = match (hwnd, focus) {
        (0, 0) => HWND_DESKTOP,
        (0, focus) => focus,
        (hwnd, _) => hwnd,
    };
    let client = if hwnd == HWND_DESKTOP {
        user32::desktop_rect(s)
    } else {
        let Some(window) = s.window(hwnd) else {
            return Ok(Err(INVALID_CALL));
        };
        user32::client_from_window(window)
    };
    if width == 0 {
        width = (client.right - client.left).max(1) as u32;
    }
    if height == 0 {
        height = (client.bottom - client.top).max(1) as u32;
    }
    let format = if format == 0 {
        ColorFormat::X8R8G8B8
    } else if let Some(format) = display_format(format) {
        format
    } else {
        return Ok(Err(NOT_AVAILABLE));
    };
    let auto_depth = if auto_depth != 0 {
        let Ok(format) = DepthFormat::try_from(depth_format) else {
            return Ok(Err(NOT_AVAILABLE));
        };
        if format.lockable_bytes().is_some() && flags & DISCARD_DEPTHSTENCIL != 0 {
            return Ok(Err(INVALID_CALL));
        }
        Some(format)
    } else {
        None
    };
    p[0..4].copy_from_slice(&[width, height, format as u32, buffers.max(1)]);
    p[7] = hwnd;
    Ok(Ok(Presentation {
        color: RenderTargetDesc { width, height, format },
        fullscreen_mode,
        lockable,
        auto_depth,
        sample_count: sample_count(samples).unwrap(),
        parameters: p,
        window: hwnd,
    }))
}

fn write_presentation(s: &mut Session, params: u32, presentation: &Presentation) -> Result<(), ApiError> {
    for (i, &value) in presentation.parameters[..4].iter().enumerate() {
        s.mem.write_u32(params + i as u32 * 4, value)?;
    }
    Ok(())
}

fn fullscreen_available(s: &Session, owner: Option<u32>) -> bool {
    !s.host.d3d9_devices.iter().any(|(&id, device)| {
        Some(id) != owner && device.saved_display_mode.is_some()
    })
}

fn update_fullscreen_mode(s: &mut Session, owner: u32, mode: Option<user32::DisplayMode>) {
    let saved = &mut s.host.d3d9_devices.get_mut(&owner).unwrap().saved_display_mode;
    if let Some(mode) = mode {
        saved.get_or_insert(s.user.mode);
        s.user.mode = mode;
    } else if let Some(previous) = saved.take() {
        s.user.mode = previous;
    }
}

fn create_device(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, focus, behavior, params, out] = s.args::<7>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    let vertex_processing = behavior & 0xe0;
    if !matches!(vertex_processing, SOFTWARE_VERTEX_PROCESSING | HARDWARE_VERTEX_PROCESSING | MIXED_VERTEX_PROCESSING) {
        return ret(NOT_AVAILABLE);
    }
    let presentation = match read_presentation(s, params, focus)? {
        Ok(presentation) => presentation,
        Err(hr) => return ret(hr),
    };
    if presentation.fullscreen_mode.is_some() && !fullscreen_available(s, None) {
        return ret(NOT_AVAILABLE);
    }
    let Ok(gpu) = s.renderer().map(|r| r.gpu.clone()) else {
        return ret(NOT_AVAILABLE);
    };
    let factory = Direct3D9::new_on_adapter(gpu.device.clone(), gpu.queue.clone(), gpu.adapter.clone());
    let mut device = match factory.create_device_with_back_buffers(
        presentation.color, presentation.sample_count, presentation.parameters[3], presentation.lockable,
    ) {
        Ok(device) => device,
        Err(err) => return status(Err(err)),
    };
    if let Some(format) = presentation.auto_depth {
        let result = device
            .create_depth_surface_with_samples(
                DepthSurfaceDesc {
                    width: presentation.color.width,
                    height: presentation.color.height,
                    format,
                },
                presentation.sample_count,
            )
            .and_then(|surface| device.set_depth_surface(Some(&surface)));
        if let Err(err) = result {
            return status(Err(err));
        }
        device.set_depth_enable(true);
    }
    if vertex_processing != HARDWARE_VERTEX_PROCESSING {
        match device.enable_software_vertex_constants() {
            Ok(()) if vertex_processing == SOFTWARE_VERTEX_PROCESSING => {
                if let Err(err) = device.set_software_vertex_processing(true) {
                    return status(Err(err));
                }
            }
            Ok(()) => (),
            Err(err) if vertex_processing == MIXED_VERTEX_PROCESSING => return status(Err(err)),
            Err(_) => (), // Keep the basic software-mode path on adapters without vertex storage.
        }
    }
    let auto_depth = device.depth_surface();
    let creator_thread = s.tid();
    let parent = s.this_obj()?;
    let id = s.com_new(ComKind::D3D9Device { parent });
    s.com_addref(parent);
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DDEVICE9) {
        s.com_release(id);
        return Err(err);
    }
    s.host.d3d9_devices.insert(
        id,
        Device {
            renderer: device,
            in_scene: false,
            software_vertex_processing: vertex_processing == SOFTWARE_VERTEX_PROCESSING,
            mixed_vertex_processing: vertex_processing == MIXED_VERTEX_PROCESSING,
            clipping: 1,
            nvdb_states: DEFAULT_NVDB_STATES,
            adaptive_tess_y: 0,
            front: None,
            saved_display_mode: None,
            swap_chain: None,
            presentation_parameters: presentation.parameters,
            presentation_window: presentation.window,
            focus_window: focus,
            creator_thread,
            reset_required: false,
            auto_depth,
            textures: BTreeMap::new(),
            texture_bindings: [None; MAX_SHADER_SAMPLERS],
            managed_bindings_evicted: false,
            surfaces: BTreeMap::new(),
            target_locks: BTreeMap::new(),
            buffers: BTreeMap::new(),
            streams: [None; MAX_VERTEX_STREAMS],
            index_id: None,
            declaration: None,
            shaders: BTreeMap::new(),
            shader_bindings: [None, None],
            fragment_state: fragment_state::State::default(),
            queries: BTreeMap::new(),
            query_generation: 0,
            state_blocks: BTreeMap::new(),
        },
    );
    update_fullscreen_mode(s, id, presentation.fullscreen_mode);
    write_presentation(s, params, &presentation)?;
    ret(S_OK)
}

fn reset(s: &mut Session) -> ApiResult {
    let [_, params] = s.args::<2>()?;
    let owner = s.this_obj()?;
    let d = &s.host.d3d9_devices[&owner];
    if d.in_scene || d.creator_thread != s.tid() {
        return ret(INVALID_CALL);
    }
    let presentation = match read_presentation(s, params, d.focus_window)? {
        Ok(presentation) => presentation,
        Err(hr) => return ret(hr),
    };
    if presentation.fullscreen_mode.is_some() && !fullscreen_available(s, Some(owner)) {
        return ret(NOT_AVAILABLE);
    }
    if has_default_pool_references(s, d) {
        device(s)?.reset_required = true;
        return ret(INVALID_CALL);
    }
    let retired_surfaces = implicit_surfaces(s, d);
    let d = device(s)?;
    if let Err(err) = d.renderer.reset_back_buffers(
        presentation.color, presentation.auto_depth, presentation.sample_count,
        presentation.parameters[3], presentation.lockable,
    ) {
        d.reset_required = true;
        return status(Err(err));
    }

    let front = d.front.take();
    let streams = std::mem::take(&mut d.streams);
    let textures = std::mem::take(&mut d.texture_bindings);
    d.managed_bindings_evicted = false;
    let indices = d.index_id.take();
    d.presentation_window = presentation.window;
    d.presentation_parameters = presentation.parameters;
    d.auto_depth = d.renderer.depth_surface();
    d.reset_required = false;
    d.query_generation = d.query_generation.wrapping_add(1);
    d.clipping = 1;
    d.nvdb_states = DEFAULT_NVDB_STATES;
    d.adaptive_tess_y = 0;
    d.declaration = None;
    d.shader_bindings = [None, None];
    d.fragment_state = fragment_state::State::default();

    for id in retired_surfaces {
        s.com_destroy(id);
    }
    for stream in streams.into_iter().flatten() {
        reap_unbound_buffer(s, owner, Some(stream.id));
    }
    reap_unbound_buffer(s, owner, indices);
    for id in textures.into_iter().flatten() {
        reap_unbound_texture(s, owner, Some(id));
    }
    free_front(s, front);
    update_fullscreen_mode(s, owner, presentation.fullscreen_mode);
    write_presentation(s, params, &presentation)?;
    ret(S_OK)
}

fn has_default_pool_references(s: &Session, d: &Device) -> bool {
    let referenced = |id| s.com_obj(id).is_some_and(|obj| obj.refs != 0);
    d.textures.iter().any(|(&id, texture)| texture.pool == 0 && referenced(id))
        || d.buffers.iter().any(|(&id, buffer)| buffer.pool == 0 && referenced(id))
        || d.surfaces.iter().any(|(&id, surface)| {
            let pool = match surface {
                Surface::Color(_) | Surface::Depth(_) => 0,
                Surface::TextureLevel(texture, _) => d.textures[texture].pool,
                Surface::Plain(surface) => surface.pool,
                Surface::PlanarYuv(surface) => surface.pool,
            };
            pool == 0 && referenced(id)
        })
}

fn implicit_surfaces(s: &Session, d: &Device) -> Vec<u32> {
    d.surfaces.keys().copied().filter(|&id| {
        s.com_obj(id).is_some_and(|obj| matches!(obj.kind, ComKind::D3D9Surface { implicit: true, .. }))
    }).collect()
}

fn free_front(s: &mut Session, front: Option<u32>) {
    if let Some(front) = front {
        if s.display.front == front {
            s.display.front = 0;
        }
        s.free_surface(front);
    }
}

pub fn destroy_device(s: &mut Session, id: u32, parent: u32) {
    if let Some(d) = s.host.d3d9_devices.get(&id) {
        let mut retained = implicit_surfaces(s, d);
        retained.extend(d.buffers.keys().copied());
        retained.extend(d.textures.keys().copied());
        for buffer in retained {
            debug_assert!(s.com_obj(buffer).is_some_and(|object| object.refs == 0));
            s.com_destroy(buffer);
        }
    }
    if let Some(device) = s.host.d3d9_devices.remove(&id) {
        if let Some(mode) = device.saved_display_mode {
            s.user.mode = mode;
        }
        free_front(s, device.front);
    }
    s.com_release(parent);
}

fn device(s: &mut Session) -> Result<&mut Device, ApiError> {
    let id = s.this_obj()?;
    s.host
        .d3d9_devices
        .get_mut(&id)
        .ok_or_else(|| ApiError::Fatal("missing host D3D9 device".into()))
}

pub(crate) fn presented_client_rect(s: &Session) -> Option<[i32; 4]> {
    let device = s.host.d3d9_devices.values().find(|d| d.front == Some(s.display.front))?;
    let rect = if device.saved_display_mode.is_some() || device.presentation_window == HWND_DESKTOP {
        user32::desktop_rect(s)
    } else {
        s.window(device.presentation_window)?.client
    };
    (rect.left < rect.right && rect.top < rect.bottom)
        .then_some([rect.left, rect.top, rect.right, rect.bottom])
}

pub fn destroy_texture(s: &mut Session, id: u32, device: u32) {
    if let Some(texture) = s
        .host
        .d3d9_devices
        .get_mut(&device)
        .and_then(|d| d.textures.remove(&id))
        && let Some(ptr) = texture.guest
    {
        s.heaps.free(s.process.sys_heap, ptr);
    }
}

pub(super) fn texture_is_bound(s: &Session, owner: u32, id: u32) -> bool {
    s.host.d3d9_devices.get(&owner).is_some_and(|d| d.texture_bindings.contains(&Some(id)))
}

fn reap_unbound_texture(s: &mut Session, owner: u32, id: Option<u32>) {
    if let Some(id) = id
        && s.com_obj(id).is_some_and(|object| object.refs == 0)
        && !texture_is_bound(s, owner, id)
    {
        s.com_destroy(id);
    }
}

pub fn destroy_surface(s: &mut Session, id: u32, device: u32, texture: Option<u32>, implicit: bool) {
    texture_transfer::close_surface_dc(s, device, id);
    if let Some(d) = s.host.d3d9_devices.get_mut(&device) {
        let guest = match d.surfaces.remove(&id) {
            Some(Surface::Plain(surface)) => Some(surface.guest),
            Some(Surface::PlanarYuv(surface)) => Some(surface.guest),
            _ => None,
        };
        if let Some(guest) = guest {
            s.heaps.free(s.process.sys_heap, guest);
        }
        if let Some(lock) = d.target_locks.remove(&id) {
            s.heaps.free(s.process.sys_heap, lock.guest);
        }
    }
    if !implicit {
        s.com_release(texture.unwrap_or(device));
    }
}

fn create_texture(s: &mut Session) -> ApiResult {
    let [_, width, height, levels, usage, format, pool, out, shared] = s.args::<9>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let autogen = usage & AUTOGEN_MIPMAP != 0;
    let base_usage = usage & !AUTOGEN_MIPMAP;
    if autogen && (pool >= SYSTEM_MEMORY_POOL || levels > 1) {
        return ret(INVALID_CALL);
    }
    if shared != 0
        || !matches!((base_usage, pool), (RENDER_TARGET | DYNAMIC_TEXTURE | DEPTH_STENCIL, 0) | (0, 0..=SCRATCH_POOL))
    {
        return ret(NOT_AVAILABLE);
    }
    let sampled_depth = DepthFormat::try_from(format).ok()
        .filter(|format| format.texture_format().is_some());
    if format == TextureFormat::P8 as u32 || format == TextureFormat::Null as u32
        || sampled_depth.is_some() != (base_usage == DEPTH_STENCIL)
    {
        return ret(NOT_AVAILABLE);
    }
    if base_usage == DEPTH_STENCIL && (levels != 1 || autogen) {
        return ret(INVALID_CALL);
    }
    let renderer = &device(s)?.renderer;
    if width == 0 || height == 0 {
        return ret(INVALID_CALL);
    }
    let full = u32::BITS - width.max(height).leading_zeros();
    let levels = if autogen { 1 } else if levels == 0 { full } else { levels };
    if levels > full {
        return ret(INVALID_CALL);
    }
    let mut depth_target = None;
    let (storage, target) = if let Some(format) = sampled_depth {
        let surface = match renderer.create_depth_surface(DepthSurfaceDesc { width, height, format }) {
            Ok(surface) => surface,
            Err(err) => return status(Err(err)),
        };
        let texture = match renderer.depth_texture(&surface) {
            Ok(texture) => texture,
            Err(err) => return status(Err(err)),
        };
        depth_target = Some(surface);
        (TextureStorage::Gpu(texture), None)
    } else if autogen && let Ok(format) = ColorFormat::try_from(format)
        && format.supports_srgb_write()
    {
        let desc = TextureDesc { width, height, format };
        let texture = match renderer.create_autogen_texture(desc) {
            Ok(texture) => texture,
            Err(err) => return status(Err(err)),
        };
        let target = (base_usage == RENDER_TARGET).then(|| texture.render_target_level(0).unwrap());
        (TextureStorage::Gpu(texture), target)
    } else if base_usage == RENDER_TARGET {
        let Ok(format) = ColorFormat::try_from(format) else {
            return ret(NOT_AVAILABLE);
        };
        let desc = TextureDesc { width, height, format };
        match renderer.create_mip_render_target(desc, levels).and_then(|texture| {
            let target = texture.render_target_level(0)?;
            Ok((texture, target))
        }) {
            Ok((texture, target)) => (TextureStorage::Gpu(texture), Some(target)),
            Err(err) => return status(Err(err)),
        }
    } else {
        let Ok(format) = TextureFormat::try_from(format) else {
            return ret(NOT_AVAILABLE);
        };
        let desc = TextureDesc { width, height, format };
        if matches!(pool, SYSTEM_MEMORY_POOL | SCRATCH_POOL) {
            if width.max(height) > renderer.capabilities().max_texture_dimension_2d {
                return ret(NOT_AVAILABLE);
            }
            (TextureStorage::SystemMemory(desc), None)
        } else {
            match renderer.create_mip_texture(desc, levels) {
                Ok(texture) => (TextureStorage::Gpu(texture), None),
                Err(err) => return status(Err(err)),
            }
        }
    };
    let (storage, desc) = match storage {
        TextureStorage::Gpu(texture) if pool == MANAGED_POOL => {
            let desc = texture.desc();
            (TextureStorage::Managed { desc, resident: Some(texture) }, desc)
        }
        TextureStorage::Gpu(texture) => {
            let desc = texture.desc();
            (TextureStorage::Gpu(texture), desc)
        }
        TextureStorage::SystemMemory(desc) => (TextureStorage::SystemMemory(desc), desc),
        TextureStorage::Managed { .. } => unreachable!("only GPU textures become managed at creation"),
    };
    let Some((level_offsets, guest_bytes)) = texture_transfer::mip_layout(desc, levels) else {
        return ret(E_OUTOFMEMORY);
    };
    let mut guest = None;
    let mut dirty = Vec::new();
    if matches!(storage, TextureStorage::SystemMemory(_)) {
        let Some(ptr) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, guest_bytes, true) else {
            return ret(E_OUTOFMEMORY);
        };
        guest = Some(ptr);
        if pool == SYSTEM_MEMORY_POOL {
            dirty.push(texture_transfer::full_rect(desc));
        }
    }
    let owner = s.this_obj()?;
    let id = s.com_new(ComKind::D3D9Texture { device: owner, volume: false, cube: false });
    s.com_addref(owner);
    device(s)?.textures.insert(
        id,
        TextureResource {
            usage,
            storage,
            sampling_copy: None,
            target,
            depth_target,
            pool,
            guest,
            locks: BTreeMap::new(),
            level_offsets,
            guest_bytes,
            autogen_filter: 2,
            lod: 0,
            dirty,
            volume: None,
            cube_dirty: None,
            cube_priority: 0,
        },
    );
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DTEXTURE9) {
        s.com_release(id);
        return Err(err);
    }
    ret(S_OK)
}

fn out_resource(s: &mut Session, out: u32, id: u32, iface: &'static IfaceDef) -> ApiResult {
    s.out_iface(out, id, iface)?;
    s.com_addref(id);
    ret(S_OK)
}

fn out_surface(s: &mut Session, out: u32, owner: u32, surface: Surface) -> ApiResult {
    let d = &s.host.d3d9_devices[&owner];
    if let Some((&id, _)) = d.surfaces.iter().find(|(_, bound)| bound.same_surface(&surface)) {
        return out_resource(s, out, id, &IDIRECT3DSURFACE9);
    }
    let texture = match &surface {
        Surface::Color(color) => d
            .textures
            .iter()
            .find(|(_, texture)| {
                texture
                    .target
                    .as_ref()
                    .is_some_and(|rt| rt.as_wgpu_texture() == color.as_wgpu_texture())
            })
            .map(|(&id, _)| id),
        Surface::Depth(depth) => d.textures.iter()
            .find(|(_, texture)| texture.depth_target.as_ref().is_some_and(|target| target.same_surface(depth)))
            .map(|(&id, _)| id),
        Surface::Plain(_) | Surface::PlanarYuv(_) => None,
        Surface::TextureLevel(texture, _) => Some(*texture),
    };
    let implicit = match &surface {
        Surface::Color(color) => d.renderer.is_back_buffer(color),
        Surface::Depth(depth) => d.auto_depth.as_ref().is_some_and(|auto| auto.same_surface(depth)),
        _ => false,
    };
    let id = s.com_new(ComKind::D3D9Surface { device: owner, texture, implicit });
    s.com_addref(texture.unwrap_or(owner));
    s.host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .surfaces
        .insert(id, surface);
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DSURFACE9) {
        s.com_release(id);
        return Err(err);
    }
    ret(S_OK)
}

fn this_texture(s: &Session) -> Result<(u32, u32), ApiError> {
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Texture { device, .. }) = s.com_obj(id).map(|obj| &obj.kind) else {
        return Err(ApiError::Fatal("missing D3D9 texture".into()));
    };
    Ok((*device, id))
}

fn get_surface_level(s: &mut Session) -> ApiResult {
    let [_, level, out] = s.args::<3>()?;
    let (owner, id) = this_texture(s)?;
    let texture = &s.host.d3d9_devices[&owner].textures[&id];
    if out == 0 || level >= texture.level_count() {
        return ret(INVALID_CALL);
    }
    let surface = if let Some(depth) = &texture.depth_target {
        Surface::Depth(depth.clone())
    } else if let Some(target) = &texture.target {
        if level == 0 {
            Surface::Color(target.clone())
        } else {
            match texture.gpu().unwrap().render_target_level(level) {
                Ok(target) => Surface::Color(target),
                Err(err) => return status(Err(err)),
            }
        }
    } else {
        Surface::TextureLevel(id, level)
    };
    out_surface(s, out, owner, surface)
}

fn lock_texture(s: &mut Session) -> ApiResult {
    let [_, level, out, rect, flags] = s.args::<5>()?;
    let (owner, id) = this_texture(s)?;
    texture_transfer::lock_texture_level(s, owner, id, level, out, rect, flags)
}

fn unlock_texture(s: &mut Session) -> ApiResult {
    let level = s.arg(1)?;
    let (owner, id) = this_texture(s)?;
    texture_transfer::unlock_texture_level(s, owner, id, level)
}

fn lock_surface(s: &mut Session) -> ApiResult {
    let [_, out, rect, flags] = s.args::<4>()?;
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Surface { device, .. }) = s.com_obj(id).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    let owner = *device;
    if let Some(&Surface::TextureLevel(texture, level)) = s.host.d3d9_devices[&owner].surfaces.get(&id) {
        texture_transfer::lock_texture_level(s, owner, texture, level, out, rect, flags)
    } else {
        surface_readback::lock(s, owner, id, out, rect, flags)
    }
}

fn unlock_surface(s: &mut Session) -> ApiResult {
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Surface { device, .. }) = s.com_obj(id).map(|obj| &obj.kind) else {
        return ret(INVALID_CALL);
    };
    let owner = *device;
    if let Some(&Surface::TextureLevel(texture, level)) = s.host.d3d9_devices[&owner].surfaces.get(&id) {
        texture_transfer::unlock_texture_level(s, owner, texture, level)
    } else {
        surface_readback::unlock(s, owner, id)
    }
}

fn create_render_target(s: &mut Session) -> ApiResult {
    let [_, width, height, format, samples, quality, lockable, out, shared] = s.args::<9>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let Some(count) = sample_count(samples) else {
        return ret(NOT_AVAILABLE);
    };
    if quality != 0 || shared != 0 {
        return ret(NOT_AVAILABLE);
    }
    if lockable != 0 && count != 1 {
        return ret(INVALID_CALL);
    }
    let Ok(format) = ColorFormat::try_from(format) else {
        return ret(NOT_AVAILABLE);
    };
    let desc = RenderTargetDesc { width, height, format };
    let renderer = &device(s)?.renderer;
    let surface = match if lockable != 0 {
        renderer.create_lockable_render_target(desc)
    } else {
        renderer.create_render_target_with_samples(desc, count)
    } {
        Ok(surface) => surface,
        Err(err) => return status(Err(err)),
    };
    out_surface(s, out, s.this_obj()?, Surface::Color(surface))
}

fn get_swap_chain(s: &mut Session) -> ApiResult {
    let [_, index, out] = s.args::<3>()?;
    if out == 0 || index != 0 {
        return ret(INVALID_CALL);
    }
    let owner = s.this_obj()?;
    if let Some(id) = s.host.d3d9_devices[&owner].swap_chain {
        return out_resource(s, out, id, &IDIRECT3DSWAPCHAIN9);
    }
    let id = s.com_new(ComKind::D3D9SwapChain { device: owner });
    s.com_addref(owner);
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DSWAPCHAIN9) {
        s.com_release(id);
        return Err(err);
    }
    device(s)?.swap_chain = Some(id);
    ret(S_OK)
}

pub fn destroy_swap_chain(s: &mut Session, id: u32, owner: u32) {
    if let Some(device) = s.host.d3d9_devices.get_mut(&owner)
        && device.swap_chain == Some(id)
    {
        device.swap_chain = None;
    }
    s.com_release(owner);
}

fn swap_chain_owner(s: &Session) -> Result<u32, ApiError> {
    match s.com_obj(s.this_obj()?).map(|object| &object.kind) {
        Some(ComKind::D3D9SwapChain { device }) => Ok(*device),
        _ => Err(ApiError::Fatal("invalid D3D9 swap chain".into())),
    }
}

fn swap_chain_parameters(s: &mut Session) -> ApiResult {
    let out = s.arg(1)?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let owner = swap_chain_owner(s)?;
    let parameters = s.host.d3d9_devices[&owner].presentation_parameters;
    s.mem.write(out, parameters.map(u32::to_le_bytes).as_flattened())?;
    ret(S_OK)
}

fn swap_chain_device(s: &mut Session) -> ApiResult {
    let out = s.arg(1)?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let owner = swap_chain_owner(s)?;
    out_resource(s, out, owner, &IDIRECT3DDEVICE9)
}

fn swap_chain_back_buffer(s: &mut Session) -> ApiResult {
    let [_, index, kind, out] = s.args::<4>()?;
    if out == 0 || kind != 0 {
        return ret(INVALID_CALL);
    }
    let owner = swap_chain_owner(s)?;
    let Some(surface) = s.host.d3d9_devices[&owner].renderer.back_buffer_at(index) else {
        return ret(INVALID_CALL);
    };
    out_surface(s, out, owner, Surface::Color(surface))
}

fn swap_chain_display_mode(s: &mut Session) -> ApiResult {
    let out = s.arg(1)?;
    write_display_mode(s, out, s.user.mode)
}

fn swap_chain_present(s: &mut Session) -> ApiResult {
    let [_, src, dst, window, dirty, flags] = s.args::<6>()?;
    if src != 0 || dst != 0 || window != 0 || dirty != 0 || flags != 0 {
        return ret(NOT_AVAILABLE);
    }
    let owner = swap_chain_owner(s)?;
    present_device(s, owner)
}

fn swap_chain_front_buffer_data(s: &mut Session) -> ApiResult {
    let out = s.arg(1)?;
    let owner = swap_chain_owner(s)?;
    surface_readback::front_buffer_data(s, owner, out)
}

fn get_front_buffer_data(s: &mut Session) -> ApiResult {
    let [_, chain, out] = s.args::<3>()?;
    if chain != 0 {
        return ret(INVALID_CALL);
    }
    let owner = s.this_obj()?;
    surface_readback::front_buffer_data(s, owner, out)
}

fn get_back_buffer(s: &mut Session) -> ApiResult {
    let [_, chain, index, kind, out] = s.args::<5>()?;
    if out == 0 || chain != 0 || kind != 0 {
        return ret(INVALID_CALL);
    }
    let Some(surface) = device(s)?.renderer.back_buffer_at(index) else {
        return ret(INVALID_CALL);
    };
    out_surface(s, out, s.this_obj()?, Surface::Color(surface))
}

fn get_render_target(s: &mut Session) -> ApiResult {
    let [_, index, out] = s.args::<3>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let surface = match device(s)?.renderer.render_target_at(index) {
        Ok(Some(surface)) => surface,
        Ok(None) => {
            s.mem.write_u32(out, 0)?;
            return ret(0x8876_0866); // D3DERR_NOTFOUND
        }
        Err(err) => return status(Err(err)),
    };
    out_surface(s, out, s.this_obj()?, Surface::Color(surface))
}

fn set_render_target(s: &mut Session) -> ApiResult {
    let [_, index, ptr] = s.args::<3>()?;
    if ptr == 0 {
        return status(device(s)?.renderer.clear_render_target(index));
    }
    let id = s.obj_of(ptr);
    let d = device(s)?;
    let Some(Surface::Color(surface)) = id.and_then(|id| d.surfaces.get(&id)) else {
        return ret(INVALID_CALL);
    };
    status(d.renderer.set_render_target(index, surface))
}

fn create_depth_surface(s: &mut Session) -> ApiResult {
    let [_, width, height, format, samples, quality, discard, out, shared] = s.args::<9>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let Some(count) = sample_count(samples) else {
        return ret(NOT_AVAILABLE);
    };
    if (count != 1 && quality != 0) || shared != 0 {
        return ret(NOT_AVAILABLE);
    }
    let Ok(format) = DepthFormat::try_from(format) else {
        return ret(NOT_AVAILABLE);
    };
    if format.lockable_bytes().is_some() && discard != 0 {
        return ret(INVALID_CALL);
    }
    let desc = DepthSurfaceDesc { width, height, format };
    let surface = match device(s)?.renderer.create_depth_surface_with_samples(desc, count) {
        Ok(surface) => surface,
        Err(err) => return status(Err(err)),
    };
    out_surface(s, out, s.this_obj()?, Surface::Depth(surface))
}

fn get_depth_surface(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let Some(surface) = device(s)?.renderer.depth_surface() else {
        s.mem.write_u32(out, 0)?;
        return ret(0x8876_0866); // D3DERR_NOTFOUND
    };
    out_surface(s, out, s.this_obj()?, Surface::Depth(surface))
}

fn set_depth_surface(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    let id = s.obj_of(ptr);
    let d = device(s)?;
    let surface = match id.and_then(|id| d.surfaces.get(&id)) {
        Some(Surface::Depth(surface)) => Some(surface),
        _ if ptr == 0 => None,
        _ => return ret(INVALID_CALL),
    };
    status(d.renderer.set_depth_surface(surface))
}

fn sampler_index(sampler: u32) -> Option<u32> {
    if sampler < MAX_TEXTURE_SAMPLERS as u32 {
        return Some(sampler);
    }
    let stage = sampler.checked_sub(VERTEX_TEXTURE_SAMPLER0)?;
    (stage < MAX_VERTEX_TEXTURE_SAMPLERS as u32).then_some(MAX_TEXTURE_SAMPLERS as u32 + stage)
}

fn set_texture(s: &mut Session) -> ApiResult {
    let [_, index, ptr] = s.args::<3>()?;
    let owner = s.this_obj()?;
    let Some(index) = sampler_index(index) else {
        return ret(NOT_AVAILABLE);
    };
    let id = s.obj_of(ptr);
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let texture = if let Some(id) = id {
        let Some(resource) = d.textures.get_mut(&id) else {
            return ret(INVALID_CALL);
        };
        match residency::ensure_texture(&s.mem, &d.renderer, resource)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        let Some(texture) = resource.gpu().or(resource.sampling_copy.as_ref()) else {
            return ret(INVALID_CALL);
        };
        Some(texture)
    } else if ptr == 0 {
        None
    } else {
        return ret(INVALID_CALL);
    };
    let result = d.renderer.set_texture(index, texture);
    if result.is_ok() {
        let previous = std::mem::replace(&mut d.texture_bindings[index as usize], id);
        reap_unbound_texture(s, owner, previous);
    }
    status(result)
}

fn get_texture(s: &mut Session) -> ApiResult {
    let [_, index, out] = s.args::<3>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let Some(index) = sampler_index(index) else {
        return ret(INVALID_CALL);
    };
    if let Some(id) = device(s)?.texture_bindings[index as usize] {
        let iface = texture_iface_for(s, id);
        out_resource(s, out, id, iface)
    } else {
        s.mem.write_u32(out, 0)?;
        ret(S_OK)
    }
}

fn resource_get_device(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    let id = s.this_obj()?;
    let Some(
        ComKind::D3D9Texture { device, .. } | ComKind::D3D9Surface { device, .. } | ComKind::D3D9Buffer { device, .. },
    ) = s.com_obj(id).map(|obj| &obj.kind)
    else {
        return ret(INVALID_CALL);
    };
    if out == 0 {
        return ret(INVALID_CALL);
    }
    out_resource(s, out, *device, &IDIRECT3DDEVICE9)
}

fn surface_desc(s: &mut Session, out: u32, format: u32, usage: u32, pool: u32, width: u32, height: u32, samples: u32) -> ApiResult {
    if out == 0 {
        return ret(INVALID_CALL);
    }
    for (i, value) in [format, SURFACE, usage, pool, if samples == 1 { 0 } else { samples }, 0, width, height]
        .into_iter()
        .enumerate()
    {
        s.mem.write_u32(out + i as u32 * 4, value)?;
    }
    ret(S_OK)
}

fn get_level_desc(s: &mut Session) -> ApiResult {
    let [_, level, out] = s.args::<3>()?;
    let (owner, id) = this_texture(s)?;
    if level >= s.host.d3d9_devices[&owner].textures[&id].level_count() {
        return ret(INVALID_CALL);
    }
    write_texture_desc(s, owner, id, level, out)
}

fn write_texture_desc(s: &mut Session, owner: u32, id: u32, level: u32, out: u32) -> ApiResult {
    let t = &s.host.d3d9_devices[&owner].textures[&id];
    if level >= t.subresource_count() {
        return ret(INVALID_CALL);
    }
    let desc = t.subresource_desc(level);
    surface_desc(s, out, desc.format as u32, t.usage, t.pool, desc.width, desc.height, 1)
}

fn get_surface_desc(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Surface { device, .. }) = s.com_obj(id).map(|obj| &obj.kind) else {
        return ret(INVALID_CALL);
    };
    let owner = *device;
    let Some(surface) = s.host.d3d9_devices.get(&owner).and_then(|d| d.surfaces.get(&id)) else {
        return Err(ApiError::Fatal("missing host D3D9 surface".into()));
    };
    let (format, usage, width, height, samples) = match surface {
        Surface::Color(surface) => {
            let desc = surface.desc();
            (desc.format as u32, RENDER_TARGET, desc.width, desc.height, surface.sample_count())
        }
        Surface::Depth(surface) => {
            let desc = surface.desc();
            (desc.format as u32, DEPTH_STENCIL, desc.width, desc.height, surface.sample_count())
        }
        Surface::TextureLevel(texture, level) => return write_texture_desc(s, owner, *texture, *level, out),
        Surface::PlanarYuv(surface) => {
            let desc = surface.desc;
            return surface_desc(s, out, desc.format as u32, 0, surface.pool, desc.width, desc.height, 1);
        }
        Surface::Plain(surface) => {
            let desc = surface.desc;
            return surface_desc(
                s,
                out,
                desc.format as u32,
                0,
                surface.pool,
                desc.width,
                desc.height,
                1,
            );
        }
    };
    surface_desc(s, out, format, usage, 0, width, height, samples)
}

const RESOURCE_IID: Guid = guid("05eec05d-8f7d-4362-b999-d1baf357c704");
const BASE_TEXTURE_IID: Guid = guid("580ca87e-1d3c-4d54-991d-b7d3e3c298ce");

pub fn resource_query_interface(
    s: &mut Session,
    id: u32,
    kind: &ComKind,
    iid: &Guid,
    out: u32,
) -> Result<Option<u32>, ApiError> {
    let resource = match kind {
        ComKind::D3D9Texture { volume, cube, .. } if *iid == RESOURCE_IID || *iid == BASE_TEXTURE_IID =>
            texture_iface(*volume, *cube),
        ComKind::D3D9Surface { .. } if *iid == RESOURCE_IID => &IDIRECT3DSURFACE9,
        ComKind::D3D9Buffer { index, .. } if *iid == RESOURCE_IID => buffer_interface(*index),
        _ => return Ok(None),
    };
    s.out_iface(out, id, resource)?;
    s.com_addref(id);
    Ok(Some(S_OK))
}

fn surface_get_container(s: &mut Session) -> ApiResult {
    let [_, iid, out] = s.args::<3>()?;
    if out == 0 || iid == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let iid = s.read_guid(iid)?;
    let id = s.this_obj()?;
    if let Some(ComKind::D3D9Surface {
        texture: Some(texture), ..
    }) = s.com_obj(id).map(|obj| &obj.kind)
    {
        let texture = *texture;
        let iface = texture_iface_for(s, texture);
        if [IID_IUNKNOWN, iface.iid, RESOURCE_IID, BASE_TEXTURE_IID].contains(&iid) {
            return out_resource(s, out, texture, iface);
        }
    }
    ret(E_NOINTERFACE)
}

fn texture_type(_: &mut Session) -> ApiResult {
    ret(TEXTURE)
}
fn surface_type(_: &mut Session) -> ApiResult {
    ret(SURFACE)
}
fn set_texture_lod(s: &mut Session) -> ApiResult {
    let level = s.arg(1)?;
    let (owner, id) = this_texture(s)?;
    let resource = s.host.d3d9_devices.get_mut(&owner).unwrap().textures.get_mut(&id).unwrap();
    if resource.pool != MANAGED_POOL {
        return ret(0);
    }
    let previous = resource.lod;
    resource.lod = level.min(resource.level_count() - 1);
    if let Some(texture) = resource.gpu() {
        texture.set_lod(resource.lod);
    }
    ret(previous)
}

fn get_texture_lod(s: &mut Session) -> ApiResult {
    let (owner, id) = this_texture(s)?;
    let resource = &s.host.d3d9_devices[&owner].textures[&id];
    ret(resource.lod)
}

fn level_count(s: &mut Session) -> ApiResult {
    let (owner, id) = this_texture(s)?;
    ret(s.host.d3d9_devices[&owner].textures[&id].level_count())
}

fn set_autogen_filter(s: &mut Session) -> ApiResult {
    let filter = s.arg(1)?;
    if !matches!(filter, 1 | 2) {
        return ret(INVALID_CALL);
    }
    let (owner, id) = this_texture(s)?;
    let resource = s.host.d3d9_devices.get_mut(&owner).unwrap().textures.get_mut(&id).unwrap();
    resource.autogen_filter = filter;
    if let Some(texture) = resource.gpu() {
        texture.set_autogen_filter(if filter == 1 { d3d9_wgpu::Filter::Point } else { d3d9_wgpu::Filter::Linear });
    }
    ret(S_OK)
}

fn generate_mip_sublevels(s: &mut Session) -> ApiResult {
    let (owner, id) = this_texture(s)?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let resource = &d.textures[&id];
    if let Some(texture) = resource.gpu() {
        return status(d.renderer.generate_mip_sublevels(texture));
    }
    ret(S_OK)
}

fn get_autogen_filter(s: &mut Session) -> ApiResult {
    let (owner, id) = this_texture(s)?;
    ret(s.host.d3d9_devices[&owner].textures[&id].autogen_filter)
}
fn resource_noop(_: &mut Session) -> ApiResult {
    ret(0)
}

const BUFFER_DYNAMIC: u32 = 0x200;
const WRITE_ONLY: u32 = 0x08;
const LOCK_READ_ONLY: u32 = 0x10;
const LOCK_NO_OVERWRITE: u32 = 0x1000;
const LOCK_DISCARD: u32 = 0x2000;
const LOCK_NO_DIRTY_UPDATE: u32 = 0x8000;

fn create_vertex_buffer(s: &mut Session) -> ApiResult {
    let [_, size, usage, fvf, pool, out, shared] = s.args::<7>()?;
    if let Some(result) = buffer_creation_error(s, out, pool, shared, usage)? {
        return ret(result);
    }
    if size == 0 {
        return ret(INVALID_CALL);
    }
    let buffer = match device(s)?
        .renderer
        .create_vertex_buffer(u64::from(size).next_multiple_of(4))
    {
        Ok(buffer) => buffer,
        Err(err) => return status(Err(err)),
    };
    create_buffer(s, out, size, usage, pool, BufferType::Vertex { buffer: Some(buffer), fvf })
}

fn create_index_buffer(s: &mut Session) -> ApiResult {
    let [_, size, usage, format, pool, out, shared] = s.args::<7>()?;
    if let Some(result) = buffer_creation_error(s, out, pool, shared, usage)? {
        return ret(result);
    }
    let Ok(format) = IndexFormat::try_from(format) else {
        return ret(INVALID_CALL);
    };
    let buffer = match device(s)?.renderer.create_index_buffer(size, format) {
        Ok(buffer) => buffer,
        Err(err) => return status(Err(err)),
    };
    create_buffer(s, out, size, usage, pool, BufferType::Index { buffer: Some(buffer), format })
}

fn buffer_creation_error(
    s: &mut Session,
    out: u32,
    pool: u32,
    shared: u32,
    usage: u32,
) -> Result<Option<u32>, ApiError> {
    const BUFFER_USAGE: u32 = BUFFER_DYNAMIC | WRITE_ONLY | 0x10 | 0x20 | 0x40;
    if out == 0 {
        return Ok(Some(INVALID_CALL));
    }
    s.mem.write_u32(out, 0)?;
    if pool == 1 && usage & BUFFER_DYNAMIC != 0 {
        return Ok(Some(INVALID_CALL));
    }
    if !matches!(pool, 0 | 1 | SYSTEM_MEMORY_POOL) || shared != 0 || usage & !BUFFER_USAGE != 0 {
        return Ok(Some(NOT_AVAILABLE));
    }
    Ok(None)
}

fn create_buffer(s: &mut Session, out: u32, size: u32, usage: u32, pool: u32, raw: BufferType) -> ApiResult {
    let Some(aligned) = size.checked_next_multiple_of(4) else {
        return ret(INVALID_CALL);
    };
    let Some(guest) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, aligned, true) else {
        return ret(E_OUTOFMEMORY);
    };
    let owner = s.this_obj()?;
    let index = matches!(raw, BufferType::Index { .. });
    let id = s.com_new(ComKind::D3D9Buffer { device: owner, index });
    s.com_addref(owner);
    device(s)?.buffers.insert(
        id,
        Buffer {
            raw,
            guest,
            size,
            usage,
            pool,
            lock: None,
            initial_upload_done: false,
        },
    );
    if let Err(err) = s.out_iface(out, id, buffer_interface(index)) {
        s.com_release(id);
        return Err(err);
    }
    ret(S_OK)
}

pub fn destroy_buffer(s: &mut Session, id: u32, owner: u32) {
    if let Some(buffer) = s.host.d3d9_devices.get_mut(&owner).and_then(|d| d.buffers.remove(&id)) {
        s.heaps.free(s.process.sys_heap, buffer.guest);
    }
}

pub(super) fn buffer_is_bound(s: &Session, owner: u32, id: u32) -> bool {
    s.host.d3d9_devices.get(&owner).is_some_and(|d| {
        d.index_id == Some(id) || d.streams.iter().flatten().any(|binding| binding.id == id)
    })
}

fn reap_unbound_buffer(s: &mut Session, owner: u32, id: Option<u32>) {
    if let Some(id) = id
        && s.com_obj(id).is_some_and(|object| object.refs == 0)
        && !buffer_is_bound(s, owner, id)
    {
        s.com_destroy(id);
    }
}

fn this_buffer(s: &Session) -> Result<(u32, u32), ApiError> {
    let id = s.this_obj()?;
    match s.com_obj(id).map(|o| &o.kind) {
        Some(ComKind::D3D9Buffer { device, .. }) => Ok((*device, id)),
        _ => Err(ApiError::Fatal("missing D3D9 buffer".into())),
    }
}

fn buffer_lock(s: &mut Session) -> ApiResult {
    let [_, offset, size, out, flags] = s.args::<5>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let (owner, id) = this_buffer(s)?;
    let b = &mut s
        .host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .buffers
        .get_mut(&id)
        .unwrap();
    let end = if size == 0 { b.size } else { offset.saturating_add(size) };
    let read_only = flags & LOCK_READ_ONLY != 0;
    let streaming = flags & (LOCK_NO_OVERWRITE | LOCK_DISCARD);
    if b.lock.is_some()
        || offset >= end
        || end > b.size
        || flags & !(LOCK_READ_ONLY | LOCK_NO_OVERWRITE | LOCK_DISCARD | LOCK_NO_DIRTY_UPDATE | 0x800) != 0
        || (streaming != 0 && read_only)
        || (read_only && b.usage & WRITE_ONLY != 0)
        || streaming == (LOCK_NO_OVERWRITE | LOCK_DISCARD)
    {
        return ret(INVALID_CALL);
    }
    if let BufferType::Index { format, .. } = b.raw {
        let element = format.element_size() as u32;
        if !offset.is_multiple_of(element) || !end.is_multiple_of(element) {
            return ret(INVALID_CALL);
        }
    }
    s.mem.write_u32(out, b.guest + offset)?;
    b.lock = Some(BufferLock {
        range: offset..end,
        read_only,
    });
    ret(S_OK)
}

fn upload_buffer_range(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    buffer: &Buffer,
    range: Range<u32>,
) -> ApiResult {
    if range.is_empty() {
        return ret(S_OK);
    }
    let result = match &buffer.raw {
        BufferType::Vertex { buffer: Some(raw), .. } => {
            let start = range.start & !3;
            let end = range.end.next_multiple_of(4);
            renderer.write_vertex_buffer(raw, u64::from(start), mem.slice(buffer.guest + start, end - start)?)
        }
        BufferType::Index { buffer: Some(raw), .. } => renderer.write_index_buffer(
            raw,
            range.start,
            mem.slice(buffer.guest + range.start, range.end - range.start)?,
        ),
        _ => return ret(S_OK),
    };
    status(result)
}

fn buffer_unlock(s: &mut Session) -> ApiResult {
    let (owner, id) = this_buffer(s)?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let b = d.buffers.get_mut(&id).unwrap();
    let Some(lock) = b.lock.as_ref() else {
        return ret(INVALID_CALL);
    };
    if !lock.read_only {
        // The first upload makes the entire managed allocation resident.
        let range = if b.pool == MANAGED_POOL && !b.initial_upload_done {
            0..b.size
        } else {
            lock.range.clone()
        };
        match upload_buffer_range(&s.mem, &d.renderer, b, range)? {
            ApiRet::Ret(S_OK) => b.initial_upload_done = true,
            failure => return Ok(failure),
        }
    }
    b.lock = None;
    ret(S_OK)
}

fn buffer_desc(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let (owner, id) = this_buffer(s)?;
    let b = &s.host.d3d9_devices[&owner].buffers[&id];
    let (format, kind) = match &b.raw {
        BufferType::Vertex { .. } => (100, 6), // D3DFMT_VERTEXDATA, D3DRTYPE_VERTEXBUFFER
        BufferType::Index { format, .. } => (*format as u32, 7),
    };
    for (i, value) in [format, kind, b.usage, b.pool, b.size].into_iter().enumerate() {
        s.mem.write_u32(out + i as u32 * 4, value)?;
    }
    if let BufferType::Vertex { fvf, .. } = &b.raw {
        s.mem.write_u32(out + 20, *fvf)?;
    }
    ret(S_OK)
}

fn set_stream_source(s: &mut Session) -> ApiResult {
    let [_, stream, ptr, offset, stride] = s.args::<5>()?;
    let owner = s.this_obj()?;
    let id = s.obj_of(ptr);
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let buffer = if let Some(id) = id {
        let Some(buffer) = d.buffers.get_mut(&id) else {
            return ret(INVALID_CALL);
        };
        if !matches!(buffer.raw, BufferType::Vertex { .. }) {
            return ret(INVALID_CALL);
        }
        match residency::ensure_buffer(&s.mem, &d.renderer, buffer)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        let BufferType::Vertex { buffer, .. } = &buffer.raw else { unreachable!() };
        buffer.as_ref()
    } else if ptr == 0 {
        None
    } else {
        return ret(INVALID_CALL);
    };
    let result = d.renderer.set_stream_source(stream, buffer, u64::from(offset), stride);
    if result.is_ok() {
        let previous = std::mem::replace(&mut d.streams[stream as usize], id.map(|id| StreamBinding { id, offset, stride }));
        reap_unbound_buffer(s, owner, previous.map(|binding| binding.id));
    }
    status(result)
}

fn get_stream_source(s: &mut Session) -> ApiResult {
    let [_, stream, out, offset, stride] = s.args::<5>()?;
    let d = device(s)?;
    if out == 0 || stride == 0 || stream >= d.renderer.capabilities().vertex_streams {
        return ret(INVALID_CALL);
    }
    let binding = d.streams[stream as usize].filter(|binding| d.buffers.contains_key(&binding.id));
    if offset != 0 {
        s.mem.write_u32(offset, binding.map_or(0, |binding| binding.offset))?;
    }
    s.mem.write_u32(stride, binding.map_or(0, |binding| binding.stride))?;
    if let Some(binding) = binding {
        out_resource(s, out, binding.id, &IDIRECT3DVERTEXBUFFER9)
    } else {
        s.mem.write_u32(out, 0)?;
        ret(S_OK)
    }
}

fn set_stream_source_frequency(s: &mut Session) -> ApiResult {
    let [_, stream, setting] = s.args::<3>()?;
    status(device(s)?.renderer.set_stream_source_frequency(stream, setting))
}

fn get_stream_source_frequency(s: &mut Session) -> ApiResult {
    let [_, stream, out] = s.args::<3>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let frequency = match device(s)?.renderer.stream_source_frequency(stream) {
        Ok(frequency) => frequency,
        Err(error) => return status(Err(error)),
    };
    s.mem.write_u32(out, frequency)?;
    ret(S_OK)
}

fn set_indices(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    let owner = s.this_obj()?;
    let id = s.obj_of(ptr);
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let buffer = if let Some(id) = id {
        let Some(buffer) = d.buffers.get_mut(&id) else {
            return ret(INVALID_CALL);
        };
        if !matches!(buffer.raw, BufferType::Index { .. }) {
            return ret(INVALID_CALL);
        }
        match residency::ensure_buffer(&s.mem, &d.renderer, buffer)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        let BufferType::Index { buffer, .. } = &buffer.raw else { unreachable!() };
        buffer.as_ref()
    } else if ptr == 0 {
        None
    } else {
        return ret(INVALID_CALL);
    };
    let result = d.renderer.set_indices(buffer);
    if result.is_ok() {
        let previous = std::mem::replace(&mut d.index_id, id);
        reap_unbound_buffer(s, owner, previous);
    }
    status(result)
}

fn get_indices(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let d = device(s)?;
    if let Some(id) = d.index_id.filter(|id| d.buffers.contains_key(id)) {
        out_resource(s, out, id, &IDIRECT3DINDEXBUFFER9)
    } else {
        s.mem.write_u32(out, 0)?;
        ret(S_OK)
    }
}

fn upload_mapped_range(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    buffer: &Buffer,
    range: Range<u64>,
) -> ApiResult {
    let Some(lock) = buffer.lock.as_ref().filter(|lock| !lock.read_only) else {
        return ret(S_OK);
    };
    let start = range.start.max(u64::from(lock.range.start));
    let end = range.end.min(u64::from(lock.range.end));
    if start >= end {
        return ret(S_OK);
    }
    upload_buffer_range(mem, renderer, buffer, start as u32..end as u32)
}

fn upload_mapped_streams(
    mem: &AddressSpace, d: &Device, vertices: Range<u32>, indexed: bool,
) -> ApiResult {
    for (stream, binding) in d.streams.iter().enumerate() {
        let Some(binding) = binding else {
            continue;
        };
        let Some(buffer) = d.buffers.get(&binding.id) else {
            continue;
        };
        let Some(range) = d.renderer.vertex_stream_byte_range(stream as u32, vertices.clone(), indexed) else {
            continue;
        };
        match upload_mapped_range(mem, &d.renderer, buffer, range)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
    }
    ret(S_OK)
}

fn mixed_software_streams_valid(d: &Device, indexed: bool) -> bool {
    if !d.mixed_vertex_processing || !d.software_vertex_processing {
        return true;
    }
    let valid_buffer = |id| d.buffers.get(&id).is_some_and(|buffer| buffer.usage & SOFTWARE_PROCESSING_USAGE != 0);
    (!indexed || d.index_id.is_some_and(valid_buffer))
        && d.streams.iter().enumerate().all(|(index, stream)| {
            !d.renderer.uses_vertex_stream(index as u32) || stream.is_none_or(|stream| valid_buffer(stream.id))
        })
}

fn draw_primitive(s: &mut Session) -> ApiResult {
    let [_, kind, start, count] = s.args::<4>()?;
    let Ok(kind) = PrimitiveType::try_from(kind) else {
        return ret(INVALID_CALL);
    };
    let owner = s.this_obj()?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    if d.in_scene && count != 0 {
        if !mixed_software_streams_valid(d, false) {
            return ret(INVALID_CALL);
        }
        match residency::prepare_draw(&s.mem, d)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        let Some(end) = kind.vertex_count(count).ok().and_then(|length| start.checked_add(length)) else {
            return ret(INVALID_CALL);
        };
        match upload_mapped_streams(&s.mem, d, start..end, false)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
    }
    let result = d.renderer.draw_primitive(kind, start, count);
    draw_status(s, "DrawPrimitive", result)
}

fn draw_indexed_primitive(s: &mut Session) -> ApiResult {
    let [_, kind, base, min, vertices, start, count] = s.args::<7>()?;
    let (Ok(kind), Some(end)) = (PrimitiveType::try_from(kind), min.checked_add(vertices)) else {
        return ret(INVALID_CALL);
    };
    let base = base as i32;
    let owner = s.this_obj()?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    if d.in_scene && count != 0 {
        if !mixed_software_streams_valid(d, true) {
            return ret(INVALID_CALL);
        }
        match residency::prepare_draw(&s.mem, d)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        // A declared range may extend past the actual indexed vertices.
        // Clip the upload hint and let the renderer validate actual indices.
        let first_vertex = min.saturating_add_signed(base);
        let end_vertex = end.saturating_add_signed(base);
        if let Some(buffer) = d.index_id.and_then(|id| d.buffers.get(&id))
            && let BufferType::Index { format, .. } = buffer.raw
        {
            let Some(end_index) = kind.vertex_count(count).ok().and_then(|length| start.checked_add(length)) else {
                return ret(INVALID_CALL);
            };
            let element = format.element_size() as u64;
            let range = u64::from(start) * element..u64::from(end_index) * element;
            match upload_mapped_range(&s.mem, &d.renderer, buffer, range)? {
                ApiRet::Ret(S_OK) => (),
                failure => return Ok(failure),
            }
        }
        match upload_mapped_streams(&s.mem, d, first_vertex..end_vertex, true)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
    }
    let result = d.renderer.draw_indexed_primitive(kind, base, min..end, start, count);
    draw_status(s, "DrawIndexedPrimitive", result)
}

fn draw_status(s: &mut Session, api: &str, result: d3d9_wgpu::Result<()>) -> ApiResult {
    match &result {
        Err(d3d9_wgpu::Error::Unsupported(feature)) => s.missing(api, feature.to_string()),
        Err(d3d9_wgpu::Error::InvalidCall(reason))
            if s.diag.trace.is_some()
                && s.diag.recent.back().is_some_and(|call| s.diag.trace_filter.matches(&call.api)) =>
        {
            s.event(crate::diag::Severity::Warning, api, reason.to_string());
        }
        _ => {}
    }
    status(result)
}

fn vertex_buffer_type(_: &mut Session) -> ApiResult {
    ret(6)
}
fn index_buffer_type(_: &mut Session) -> ApiResult {
    ret(7)
}

pub fn buffer_interface(index: bool) -> &'static IfaceDef {
    if index {
        &IDIRECT3DINDEXBUFFER9
    } else {
        &IDIRECT3DVERTEXBUFFER9
    }
}

fn get_d3d(s: &mut Session) -> ApiResult {
    let out = s.arg(1)?;
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Device { parent }) = s.com_obj(id).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    let parent = *parent;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.out_iface(out, parent, &IDIRECT3D9)?;
    s.com_addref(parent);
    ret(S_OK)
}

fn available_texture_memory(s: &mut Session) -> ApiResult {
    const MIB: u64 = 1 << 20;
    // Use the virtual adapter's budget. wgpu does not expose a portable VRAM budget.
    let free = if s.display.vram_heap == 0 {
        crate::surface::VRAM_SIZE
    } else {
        s.vram_free()
    };
    let d = device(s)?;
    let color_bytes = |target: &RenderTarget| {
        let desc = target.desc();
        u64::from(desc.width) * u64::from(desc.height) * 4
    };
    let depth_bytes = |surface: &DepthSurface| {
        let desc = surface.desc();
        let bytes = if matches!(desc.format, DepthFormat::D16 | DepthFormat::D16Lockable) { 2 } else { 4 };
        u64::from(desc.width) * u64::from(desc.height) * bytes
    };
    let back = d.renderer.back_buffer();
    let depth = d.renderer.depth_surface();
    let mut used = color_bytes(&back) + depth.as_ref().filter(|surface| {
        !d.textures.values().any(|t| t.depth_target.as_ref().is_some_and(|target| target.same_surface(surface)))
    }).map_or(0, depth_bytes);
    used += d.buffers.values().filter(|b| residency::buffer_is_resident(b)).map(|b| u64::from(b.size)).sum::<u64>();
    used += d
        .textures
        .values()
        .filter(|t| t.gpu().is_some())
        .map(|t| {
            let desc = t.desc();
            u64::from(desc.width) * u64::from(desc.height) * 4
        })
        .sum::<u64>();
    for surface in d.surfaces.values() {
        used += match surface {
            Surface::Color(rt)
                if rt.as_wgpu_texture() != back.as_wgpu_texture()
                    && !d.textures.values().any(|t| {
                        t.target
                            .as_ref()
                            .is_some_and(|target| target.as_wgpu_texture() == rt.as_wgpu_texture())
                    }) =>
            {
                color_bytes(rt)
            }
            Surface::Depth(surface)
                if depth.as_ref().is_none_or(|bound| !bound.same_surface(surface))
                    && !d.textures.values().any(|t| t.depth_target.as_ref().is_some_and(|target| target.same_surface(surface))) =>
            {
                depth_bytes(surface)
            }
            _ => 0,
        };
    }
    let estimated = u64::from(free).saturating_sub(used);
    ret(((estimated + MIB / 2) / MIB * MIB) as u32)
}

fn cooperative_level(s: &mut Session) -> ApiResult {
    ret(if device(s)?.reset_required { DEVICE_NOT_RESET } else { S_OK })
}

fn begin_scene(s: &mut Session) -> ApiResult {
    let d = device(s)?;
    let result = d.renderer.begin_scene();
    if result.is_ok() {
        d.in_scene = true;
    }
    status(result)
}

fn end_scene(s: &mut Session) -> ApiResult {
    let d = device(s)?;
    let result = d.renderer.end_scene();
    if result.is_ok() {
        d.in_scene = false;
    }
    status(result)
}

fn clear(s: &mut Session) -> ApiResult {
    let [_, count, ptr, flags, color, depth, stencil] = s.args::<7>()?;
    if flags == 0 || flags & !7 != 0 {
        return ret(INVALID_CALL);
    }
    if count == 0 && ptr != 0 {
        return ret(S_OK);
    }
    let mut rects = Vec::new();
    if ptr != 0 {
        let Some(len) = count.checked_mul(16) else {
            return ret(INVALID_CALL);
        };
        for rect in s.mem.slice(ptr, len)?.chunks_exact(16) {
            let at = |i| i32::from_le_bytes(rect[i..i + 4].try_into().unwrap());
            rects.push(Rect {
                left: at(0),
                top: at(4),
                right: at(8),
                bottom: at(12),
            });
        }
    }
    let rects = (ptr != 0).then_some(rects.as_slice());
    let d = device(s)?;
    if flags & 6 != 0 && surface_readback::bound_depth_locked(d) {
        return ret(INVALID_CALL);
    }
    let renderer = &mut d.renderer;
    let depth = (flags & 2 != 0).then(|| f32::from_bits(depth));
    let stencil = (flags & 4 != 0).then_some(stencil as u8);
    if flags & 6 != 0
        && let Err(err) = renderer.clear_depth_stencil(depth, stencil, rects)
    {
        return status(Err(err));
    }
    if flags & 1 != 0 {
        return status(renderer.clear(Color(color), rects));
    }
    ret(S_OK)
}

fn validate_device(s: &mut Session) -> ApiResult {
    const CONFLICTING_RENDER_STATE: u32 = 0x8876_0821;

    let [_, passes] = s.args::<2>()?;
    if passes == 0 {
        return ret(INVALID_CALL);
    }
    if device(s)?.renderer.has_conflicting_depth_state() {
        return ret(CONFLICTING_RENDER_STATE);
    }
    // The supported texture pipeline uses one pass and filterable textures.
    s.mem.write_u32(passes, 1)?;
    ret(S_OK)
}

fn set_fvf(s: &mut Session) -> ApiResult {
    let fvf = Fvf::from_bits(s.arg(1)?);
    let d = device(s)?;
    let result = d.renderer.set_fvf(fvf);
    if result.is_ok() {
        d.declaration = None;
    }
    status(result)
}

fn set_viewport(s: &mut Session) -> ApiResult {
    let ptr = s.arg(1)?;
    if ptr == 0 {
        return ret(INVALID_CALL);
    }
    let vp = Viewport {
        x: s.mem.read_u32(ptr)?,
        y: s.mem.read_u32(ptr + 4)?,
        width: s.mem.read_u32(ptr + 8)?,
        height: s.mem.read_u32(ptr + 12)?,
        min_z: f32::from_bits(s.mem.read_u32(ptr + 16)?),
        max_z: f32::from_bits(s.mem.read_u32(ptr + 20)?),
    };
    status(device(s)?.renderer.set_viewport(vp))
}

fn get_viewport(s: &mut Session) -> ApiResult {
    let out = s.arg(1)?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let vp = device(s)?.renderer.viewport();
    for (i, value) in [vp.x, vp.y, vp.width, vp.height, vp.min_z.to_bits(), vp.max_z.to_bits()]
        .into_iter()
        .enumerate()
    {
        s.mem.write_u32(out + i as u32 * 4, value)?;
    }
    ret(S_OK)
}

fn set_scissor_rect(s: &mut Session) -> ApiResult {
    let ptr = s.arg(1)?;
    if ptr == 0 {
        return ret(INVALID_CALL);
    }
    let bytes = s.mem.slice(ptr, 16)?;
    let at = |i| i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let rect = Rect { left: at(0), top: at(4), right: at(8), bottom: at(12) };
    status(device(s)?.renderer.set_scissor_rect(rect))
}

fn get_scissor_rect(s: &mut Session) -> ApiResult {
    let out = s.arg(1)?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let rect = device(s)?.renderer.scissor_rect();
    for (i, value) in [rect.left, rect.top, rect.right, rect.bottom].into_iter().enumerate() {
        s.mem.write_u32(out + i as u32 * 4, value as u32)?;
    }
    ret(S_OK)
}

fn set_transform(s: &mut Session) -> ApiResult {
    let [_, state, ptr] = s.args::<3>()?;
    let transform = match state {
        2 => Some(Transform::View),
        3 => Some(Transform::Projection),
        16..=23 => None,
        256 => Some(Transform::World),
        257 => Some(Transform::World1),
        258 => Some(Transform::World2),
        259 => Some(Transform::World3),
        _ => return ret(NOT_AVAILABLE),
    };
    if ptr == 0 {
        return ret(INVALID_CALL);
    }
    let mut matrix = [[0.0; 4]; 4];
    for (i, value) in matrix.iter_mut().flatten().enumerate() {
        *value = f32::from_bits(s.mem.read_u32(ptr + i as u32 * 4)?);
    }
    let renderer = &mut device(s)?.renderer;
    if let Some(transform) = transform {
        renderer.set_transform(transform, Matrix(matrix));
        ret(S_OK)
    } else {
        status(renderer.set_stage_texture_matrix(state - 16, Matrix(matrix)))
    }
}

fn set_clip_plane(s: &mut Session) -> ApiResult {
    let [_, index, ptr] = s.args::<3>()?;
    if ptr == 0 || index >= d3d9_wgpu::MAX_CLIP_PLANES as u32 {
        return ret(INVALID_CALL);
    }
    let bytes = s.mem.slice(ptr, 16)?;
    let equation = std::array::from_fn(|i| {
        f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
    });
    status(device(s)?.renderer.set_clip_plane(index, equation))
}

fn get_clip_plane(s: &mut Session) -> ApiResult {
    let [_, index, out] = s.args::<3>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let equation = match device(s)?.renderer.clip_plane(index) {
        Ok(value) => value,
        Err(err) => return status(Err(err)),
    };
    let bytes = equation.map(f32::to_le_bytes);
    s.mem.write(out, bytes.as_flattened())?;
    ret(S_OK)
}

impl Device {
    fn update_depth_bounds(&mut self) {
        let [mode, min, max] = self.nvdb_states;
        self.renderer.set_depth_bounds(
            (mode == NVDB_FORMAT).then(|| [f32::from_bits(min), f32::from_bits(max)]),
        );
    }
}

fn nvdb_state_index(state: u32) -> Option<usize> {
    match state {
        ADAPTIVE_TESS_X => Some(0),
        ADAPTIVE_TESS_Z => Some(1),
        ADAPTIVE_TESS_W => Some(2),
        _ => None,
    }
}

fn set_render_state(s: &mut Session) -> ApiResult {
    let [_, state, value] = s.args::<3>()?;
    let d = device(s)?;
    if let Some(result) = d.fragment_state.set_render_state(&mut d.renderer, state, value) {
        return status(result);
    }
    if let Some(result) = vertex_state::set_render_state(&mut d.renderer, state, value) {
        return status(result);
    }
    if let Some(slot) = nvdb_state_index(state) {
        d.nvdb_states[slot] = value;
        d.update_depth_bounds();
        return ret(S_OK);
    }
    if state == ADAPTIVE_TESS_Y {
        d.adaptive_tess_y = value;
        d.renderer.set_alpha_to_coverage(value == ATOC_FORMAT);
        return ret(S_OK);
    }
    if state == POINT_SIZE {
        let mut point = d.renderer.point_state();
        point.size = f32::from_bits(value);
        d.renderer.set_point_state(point);
        if value == RESZ_TRIGGER && !surface_readback::bound_depth_locked(d) {
            let source = d.renderer.depth_surface();
            let target = d.texture_bindings[0].and_then(|id| d.textures[&id].depth_target.as_ref());
            if let (Some(source), Some(target)) = (source, target)
                && !source.same_surface(target)
                && source.desc().width == target.desc().width
                && source.desc().height == target.desc().height
            {
                return status(d.renderer.resolve_depth_to_intz(&source, target));
            }
        }
        return ret(S_OK);
    }
    if matches!(state, POINT_SIZE_MIN..=POINT_SCALE_C | POINT_SIZE_MAX) {
        let mut point = d.renderer.point_state();
        match state {
            POINT_SIZE_MIN => point.min_size = f32::from_bits(value),
            POINT_SIZE_MAX => point.max_size = f32::from_bits(value),
            POINT_SPRITE_ENABLE => point.sprite_enabled = value != 0,
            POINT_SCALE_ENABLE => point.scale_enabled = value != 0,
            _ => point.attenuation[(state - POINT_SCALE_A) as usize] = f32::from_bits(value),
        }
        d.renderer.set_point_state(point);
        return ret(S_OK);
    }
    let r = &mut d.renderer;
    match (state, value) {
        (FILL_MODE, FILL_SOLID) => (),
        (FILL_MODE, 1 | 2) => return ret(NOT_AVAILABLE),
        (FILL_MODE, _) => return ret(INVALID_CALL),
        (22, 1) => r.set_cull_mode(CullMode::None),
        (22, 2) => r.set_cull_mode(CullMode::Clockwise),
        (22, 3) => r.set_cull_mode(CullMode::CounterClockwise),
        (22, _) => return ret(INVALID_CALL),
        (CLIPPING, _) => {
            // Hardware vertex processing clips regardless of this render state.
            if d.software_vertex_processing {
                if let Err(err) = r.set_depth_clip_enable(value != 0) {
                    return status(Err(err));
                }
                r.set_user_clipping(value != 0);
            }
            d.clipping = value;
        }
        (CLIP_PLANE_ENABLE, _) => return status(r.set_clip_plane_mask(value)),
        (MULTISAMPLE_MASK, _) => r.set_sample_mask(value),
        (SCISSOR_ENABLE, _) => r.set_scissor_enable(value != 0),
        (SRGB_WRITE, _) => r.set_srgb_write(value != 0),
        (137, _) => r.set_lighting(value != 0),
        (7, 0 | 1) => r.set_depth_enable(value != 0),
        (14, _) => r.set_depth_write(value != 0),
        (23, _) => match CompareFunc::try_from(value) {
            Ok(compare) => r.set_depth_compare(compare),
            Err(err) => return status(Err(err)),
        },
        _ => return ret(NOT_AVAILABLE),
    }
    ret(S_OK)
}

fn set_software_vertex_processing(s: &mut Session) -> ApiResult {
    let enabled = s.arg(1)? != 0;
    let d = device(s)?;
    if !d.mixed_vertex_processing {
        return ret(INVALID_CALL);
    }
    if d.software_vertex_processing == enabled {
        return ret(S_OK);
    }
    let clipping = !enabled || d.clipping != 0;
    if let Err(err) = d.renderer.set_depth_clip_enable(clipping) {
        return status(Err(err));
    }
    if let Err(err) = d.renderer.set_software_vertex_processing(enabled) {
        return status(Err(err));
    }
    d.renderer.set_user_clipping(clipping);
    d.software_vertex_processing = enabled;
    ret(S_OK)
}

fn get_software_vertex_processing(s: &mut Session) -> ApiResult {
    ret(u32::from(device(s)?.software_vertex_processing))
}

fn draw_primitive_up(s: &mut Session) -> ApiResult {
    let [_, raw, count, ptr, stride] = s.args::<5>()?;
    let len = match PrimitiveType::try_from(raw).and_then(|kind| {
        let vertices = kind.vertex_count(count)?;
        vertices
            .checked_mul(stride)
            .map(|len| (kind, len))
            .ok_or(d3d9_wgpu::Error::InvalidCall("vertex byte length"))
    }) {
        Ok(value) => value,
        Err(err) => return status(Err(err)),
    };
    let (kind, len) = len;
    let d = device(s)?;
    if let Err(err) = d.renderer.check_primitive_up_streams_for(kind) {
        return status(Err(err));
    }
    if count == 0 {
        return status(d.renderer.draw_primitive_up(kind, 0));
    }
    if ptr == 0 || stride == 0 || stride > device(s)?.renderer.capabilities().max_stream_stride {
        return ret(INVALID_CALL);
    }
    let bytes = s.mem.read_vec(ptr, len)?;
    let owner = s.this_obj()?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    if d.in_scene {
        match residency::prepare_draw(&s.mem, d)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
    }
    let previous = d.streams[0].map(|binding| binding.id);
    let r = &mut d.renderer;
    let result = (|| {
        let buffer = r.create_vertex_buffer(u64::from(len))?;
        r.write_vertex_buffer(&buffer, 0, &bytes)?;
        r.set_stream_source(0, Some(&buffer), 0, stride)?;
        let draw = r.draw_primitive_up(kind, count);
        r.set_stream_source(0, None, 0, 0)?;
        d.streams[0] = None;
        draw
    })();
    reap_unbound_buffer(s, owner, previous);
    status(result)
}

fn draw_indexed_primitive_up(s: &mut Session) -> ApiResult {
    let [_, kind, min, vertices, count, index_ptr, format, vertex_ptr, stride] = s.args::<9>()?;
    let owner = s.this_obj()?;
    let d = device(s)?;
    // The UP call clears the guest-visible bindings even on rejected draws.
    let stream = d.streams[0].take().map(|binding| binding.id);
    let indices = d.index_id.take();
    let cleanup = clear_indexed_up_bindings(&mut d.renderer);
    reap_unbound_buffer(s, owner, stream);
    reap_unbound_buffer(s, owner, indices);
    if let Err(err) = cleanup {
        return status(Err(err));
    }
    let d = device(s)?;
    let caps = d.renderer.capabilities();
    let (Ok(kind), Ok(format)) = (PrimitiveType::try_from(kind), IndexFormat::try_from(format)) else {
        return ret(INVALID_CALL);
    };
    if kind == PrimitiveType::PointList || stride == 0 || stride > caps.max_stream_stride || !stride.is_multiple_of(4) {
        return ret(INVALID_CALL);
    }
    if count == 0 {
        return ret(S_OK);
    }
    if !d.in_scene || (1..MAX_VERTEX_STREAMS as u32).any(|stream| d.renderer.uses_vertex_stream(stream)) {
        return ret(INVALID_CALL);
    }
    let Ok(index_count) = kind.vertex_count(count) else {
        return ret(INVALID_CALL);
    };
    let (Some(end), Some(index_len), Some(vertex_len), Some(vertex_start)) = (
        min.checked_add(vertices),
        index_count.checked_mul(format.element_size() as u32),
        vertices.checked_mul(stride),
        min.checked_mul(stride)
            .and_then(|offset| vertex_ptr.checked_add(offset)),
    ) else {
        return ret(INVALID_CALL);
    };
    if index_ptr == 0
        || vertex_ptr == 0
        || vertices == 0
        || u64::from(index_len).next_multiple_of(4) > caps.max_vertex_buffer_size
        || u64::from(vertex_len) > caps.max_vertex_buffer_size
        || !s.mem.is_readable(index_ptr, index_len)
        || !s.mem.is_readable(vertex_start, vertex_len)
    {
        return ret(INVALID_CALL);
    }
    let indices = s.mem.read_vec(index_ptr, index_len)?;
    let vertices = s.mem.read_vec(vertex_start, vertex_len)?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    match residency::prepare_draw(&s.mem, d)? {
        ApiRet::Ret(S_OK) => (),
        failure => return Ok(failure),
    }
    let renderer = &mut d.renderer;
    let result = (|| {
        let vertex_buffer = renderer.create_vertex_buffer(u64::from(vertex_len))?;
        let index_buffer = renderer.create_index_buffer(index_len, format)?;
        renderer.write_vertex_buffer(&vertex_buffer, 0, &vertices)?;
        renderer.write_index_buffer(&index_buffer, 0, &indices)?;
        renderer.set_stream_source(0, Some(&vertex_buffer), 0, stride)?;
        renderer.set_indices(Some(&index_buffer))?;
        // The upload starts at MinVertexIndex. The original guest indices
        // are relative to the original pointer, so draw with a negative base.
        // The checked byte offset with stride >= 4 ensures min fits in i32.
        renderer.draw_indexed_primitive(kind, -(min as i32), min..end, 0, count)
    })();
    let result = result.and(clear_indexed_up_bindings(renderer));
    draw_status(s, "DrawIndexedPrimitiveUP", result)
}

fn process_vertices(s: &mut Session) -> ApiResult {
    let [_, first, dest_index, count, ptr, declaration, flags] = s.args::<7>()?;
    let Some(dest_id) = s.obj_of(ptr) else {
        return ret(INVALID_CALL);
    };
    let owner = s.this_obj()?;
    let d = &s.host.d3d9_devices[&owner];
    let Some(dest) = d.buffers.get(&dest_id) else {
        return ret(INVALID_CALL);
    };
    let BufferType::Vertex { buffer, fvf } = &dest.raw else {
        return ret(INVALID_CALL);
    };
    if dest.lock.is_some() || flags & !1 != 0 {
        return ret(INVALID_CALL);
    }
    if declaration != 0 || *fvf != Fvf::XYZRHW.bits() {
        return ret(NOT_AVAILABLE);
    }
    let Some((stream, position_offset)) = d.renderer.position_stream() else {
        return ret(INVALID_CALL);
    };
    let Some(binding) = d.streams[stream as usize] else {
        return ret(INVALID_CALL);
    };
    let source = &d.buffers[&binding.id];
    let dst = dest_index.checked_mul(16).zip(count.checked_mul(16));
    let Some((dst_offset, dst_len)) = dst.filter(|&(start, len)| len <= dest.size.saturating_sub(start) && start <= dest.size) else {
        return ret(INVALID_CALL);
    };
    if count == 0 {
        return ret(S_OK);
    }
    let src_range = (|| {
        let start = first.checked_mul(binding.stride)?
            .checked_add(binding.offset)?
            .checked_add(position_offset)?;
        let len = (count - 1).checked_mul(binding.stride)?.checked_add(12)?;
        (start.checked_add(len)? <= source.size).then_some((start, len))
    })();
    let Some((src_offset, src_len)) = src_range else {
        return ret(INVALID_CALL);
    };
    let input = s.mem.slice(source.guest + src_offset, src_len)?;
    let positions = (0..count).map(|index| {
        let offset = (index * binding.stride) as usize;
        std::array::from_fn(|component| {
            let at = offset + component * 4;
            f32::from_le_bytes(input[at..at + 4].try_into().unwrap())
        })
    });
    let mut output = Vec::with_capacity(dst_len as usize);
    for position in d.renderer.transform_positions(positions) {
        for component in position {
            output.extend_from_slice(&component.to_le_bytes());
        }
    }
    if let Some(buffer) = buffer
        && let Err(err) = d.renderer.write_vertex_buffer(buffer, u64::from(dst_offset), &output)
    {
        return status(Err(err));
    }
    s.mem.write(dest.guest + dst_offset, &output)?;
    ret(S_OK)
}

fn clear_indexed_up_bindings(renderer: &mut d3d9_wgpu::Device) -> d3d9_wgpu::Result<()> {
    renderer.set_stream_source(0, None, 0, 0)?;
    renderer.set_indices(None)
}

fn present(s: &mut Session) -> ApiResult {
    let [_, src, dst, window, dirty] = s.args::<5>()?;
    if src != 0 || dst != 0 || window != 0 || dirty != 0 {
        return ret(NOT_AVAILABLE);
    }
    let owner = s.this_obj()?;
    present_device(s, owner)
}

fn present_device(s: &mut Session, owner: u32) -> ApiResult {
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    if d.in_scene {
        return ret(INVALID_CALL);
    }
    if d.reset_required {
        return ret(DEVICE_LOST);
    }
    if d.target_locks.keys().any(|id| {
        matches!(d.surfaces.get(id), Some(Surface::Color(color)) if d.renderer.is_back_buffer(color))
    }) {
        return ret(INVALID_CALL);
    }
    let target = d.renderer.back_buffer();
    let desc = target.desc();
    let pixels = match d.renderer.read_render_target_bgra(&target) {
        Ok(pixels) => pixels,
        Err(err) => return status(Err(err)),
    };
    let front = match d.front {
        Some(front) => front,
        None => {
            let Ok(front) = s.alloc_surface(desc.width, desc.height, Fmt::Xrgb8888, false, 0) else {
                return ret(super::E_OUTOFMEMORY);
            };
            s.host.d3d9_devices.get_mut(&owner).unwrap().front = Some(front);
            front
        }
    };
    let sf = s.display.surfaces[&front].clone();
    let row = desc.width as usize * 4;
    if !sf.bottom_up && sf.pitch as usize == row {
        s.mem.write(sf.mem, &pixels)?;
    } else {
        for (y, bytes) in pixels.chunks_exact(row).enumerate() {
            s.mem.write(sf.row_addr(y as u32), bytes)?;
        }
    }
    if let Err(err) = s.host.d3d9_devices[&owner].renderer.advance_back_buffers() {
        return status(Err(err));
    }
    s.surface_cpu_access(front, true);
    s.display.front = front;
    super::ddraw::present(s);
    ret(S_OK)
}

pub static D3D9_EXPORTS: &[ExportDef] = &[export!("Direct3DCreate9", 1, direct3d_create9)];

macro_rules! unhandled {
    ($name:literal, $arity:literal) => {
        ExportDef {
            name: $name,
            ordinal: None,
            conv: Conv::Stdcall($arity),
            handler: None,
        }
    };
}

pub static IDIRECT3D9: IfaceDef = IfaceDef {
    name: "IDirect3D9",
    iid: guid("81bdcbca-64d4-426d-ae8d-ad0147f4275c"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("RegisterSoftwareDevice", 2, unsupported),
        export!("GetAdapterCount", 1, adapter_count),
        export!("GetAdapterIdentifier", 4, adapter_identifier),
        export!("GetAdapterModeCount", 3, adapter_mode_count),
        export!("EnumAdapterModes", 5, enum_adapter_modes),
        export!("GetAdapterDisplayMode", 3, adapter_display_mode),
        export!("CheckDeviceType", 6, check_device_type),
        export!("CheckDeviceFormat", 7, check_device_format),
        export!("CheckDeviceMultiSampleType", 7, check_device_multisample_type),
        export!("CheckDepthStencilMatch", 6, check_depth_stencil_match),
        export!("CheckDeviceFormatConversion", 5, check_device_format_conversion),
        export!("GetDeviceCaps", 4, adapter_caps),
        unhandled!("GetAdapterMonitor", 2),
        export!("CreateDevice", 7, create_device),
    ],
};

pub static IDIRECT3DSWAPCHAIN9: IfaceDef = IfaceDef {
    name: "IDirect3DSwapChain9",
    iid: guid("794950f2-adfc-458a-905e-10a10b0b503b"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("Present", 6, swap_chain_present),
        export!("GetFrontBufferData", 2, swap_chain_front_buffer_data),
        export!("GetBackBuffer", 4, swap_chain_back_buffer),
        export!("GetRasterStatus", 2, unsupported),
        export!("GetDisplayMode", 2, swap_chain_display_mode),
        export!("GetDevice", 2, swap_chain_device),
        export!("GetPresentParameters", 2, swap_chain_parameters),
    ],
};

pub static IDIRECT3DDEVICE9: IfaceDef = IfaceDef {
    name: "IDirect3DDevice9",
    iid: guid("d0223b96-bf7a-43fd-92bd-a43b0d82b9eb"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("TestCooperativeLevel", 1, cooperative_level),
        export!("GetAvailableTextureMem", 1, available_texture_memory),
        export!("EvictManagedResources", 1, residency::evict_managed_resources),
        export!("GetDirect3D", 2, get_d3d),
        export!("GetDeviceCaps", 2, device_caps),
        export!("GetDisplayMode", 3, unsupported),
        export!("GetCreationParameters", 2, unsupported),
        export!("SetCursorProperties", 4, unsupported),
        unhandled!("SetCursorPosition", 4),
        unhandled!("ShowCursor", 2),
        export!("CreateAdditionalSwapChain", 3, unsupported),
        export!("GetSwapChain", 3, get_swap_chain),
        export!("GetNumberOfSwapChains", 1, |_: &mut Session| ret(1)),
        export!("Reset", 2, reset),
        export!("Present", 5, present),
        export!("GetBackBuffer", 5, get_back_buffer),
        export!("GetRasterStatus", 3, unsupported),
        export!("SetDialogBoxMode", 2, unsupported),
        unhandled!("SetGammaRamp", 4),
        unhandled!("GetGammaRamp", 3),
        export!("CreateTexture", 9, create_texture),
        export!("CreateVolumeTexture", 10, volume_texture::create),
        export!("CreateCubeTexture", 8, cube_texture::create),
        export!("CreateVertexBuffer", 7, create_vertex_buffer),
        export!("CreateIndexBuffer", 7, create_index_buffer),
        export!("CreateRenderTarget", 9, create_render_target),
        export!("CreateDepthStencilSurface", 9, create_depth_surface),
        export!("UpdateSurface", 5, texture_transfer::update_surface),
        export!("UpdateTexture", 3, texture_transfer::update_texture),
        export!("GetRenderTargetData", 3, surface_readback::get_render_target_data),
        export!("GetFrontBufferData", 3, get_front_buffer_data),
        export!("StretchRect", 6, texture_transfer::stretch_rect),
        export!("ColorFill", 4, surface_readback::color_fill),
        export!("CreateOffscreenPlainSurface", 7, surface_readback::create),
        export!("SetRenderTarget", 3, set_render_target),
        export!("GetRenderTarget", 3, get_render_target),
        export!("SetDepthStencilSurface", 2, set_depth_surface),
        export!("GetDepthStencilSurface", 2, get_depth_surface),
        export!("BeginScene", 1, begin_scene),
        export!("EndScene", 1, end_scene),
        export!("Clear", 7, clear),
        export!("SetTransform", 3, set_transform),
        export!("GetTransform", 3, unsupported),
        export!("MultiplyTransform", 3, unsupported),
        export!("SetViewport", 2, set_viewport),
        export!("GetViewport", 2, get_viewport),
        export!("SetMaterial", 2, vertex_state::set_material),
        export!("GetMaterial", 2, vertex_state::get_material),
        export!("SetLight", 3, vertex_state::set_light),
        export!("GetLight", 3, vertex_state::get_light),
        export!("LightEnable", 3, vertex_state::light_enable),
        export!("GetLightEnable", 3, vertex_state::get_light_enable),
        export!("SetClipPlane", 3, set_clip_plane),
        export!("GetClipPlane", 3, get_clip_plane),
        export!("SetRenderState", 3, set_render_state),
        export!("GetRenderState", 3, fragment_state::get_render_state),
        export!("CreateStateBlock", 3, state_block::create),
        export!("BeginStateBlock", 1, unsupported),
        export!("EndStateBlock", 2, unsupported),
        export!("SetClipStatus", 2, unsupported),
        export!("GetClipStatus", 2, unsupported),
        export!("GetTexture", 3, get_texture),
        export!("SetTexture", 3, set_texture),
        export!("GetTextureStageState", 4, fragment_state::get_texture_stage_state),
        export!("SetTextureStageState", 4, fragment_state::set_texture_stage_state),
        export!("GetSamplerState", 4, fragment_state::get_sampler_state),
        export!("SetSamplerState", 4, fragment_state::set_sampler_state),
        export!("ValidateDevice", 2, validate_device),
        export!("SetPaletteEntries", 3, unsupported),
        export!("GetPaletteEntries", 3, unsupported),
        export!("SetCurrentTexturePalette", 2, unsupported),
        export!("GetCurrentTexturePalette", 2, unsupported),
        export!("SetScissorRect", 2, set_scissor_rect),
        export!("GetScissorRect", 2, get_scissor_rect),
        export!("SetSoftwareVertexProcessing", 2, set_software_vertex_processing),
        export!("GetSoftwareVertexProcessing", 1, get_software_vertex_processing),
        export!("SetNPatchMode", 2, unsupported),
        unhandled!("GetNPatchMode", 1),
        export!("DrawPrimitive", 4, draw_primitive),
        export!("DrawIndexedPrimitive", 7, draw_indexed_primitive),
        export!("DrawPrimitiveUP", 5, draw_primitive_up),
        export!("DrawIndexedPrimitiveUP", 9, draw_indexed_primitive_up),
        export!("ProcessVertices", 7, process_vertices),
        export!("CreateVertexDeclaration", 3, declaration::create),
        export!("SetVertexDeclaration", 2, declaration::set),
        export!("GetVertexDeclaration", 2, declaration::get),
        export!("SetFVF", 2, set_fvf),
        export!("GetFVF", 2, unsupported),
        export!("CreateVertexShader", 3, shader::create_vertex),
        export!("SetVertexShader", 2, shader::set_vertex),
        export!("GetVertexShader", 2, shader::get_vertex),
        export!("SetVertexShaderConstantF", 4, shader::set_vertex_constants),
        export!("GetVertexShaderConstantF", 4, shader::get_vertex_constants),
        export!("SetVertexShaderConstantI", 4, shader::set_vertex_integers),
        export!("GetVertexShaderConstantI", 4, shader::get_vertex_integers),
        export!("SetVertexShaderConstantB", 4, shader::set_vertex_booleans),
        export!("GetVertexShaderConstantB", 4, shader::get_vertex_booleans),
        export!("SetStreamSource", 5, set_stream_source),
        export!("GetStreamSource", 5, get_stream_source),
        export!("SetStreamSourceFreq", 3, set_stream_source_frequency),
        export!("GetStreamSourceFreq", 3, get_stream_source_frequency),
        export!("SetIndices", 2, set_indices),
        export!("GetIndices", 2, get_indices),
        export!("CreatePixelShader", 3, shader::create_pixel),
        export!("SetPixelShader", 2, shader::set_pixel),
        export!("GetPixelShader", 2, shader::get_pixel),
        export!("SetPixelShaderConstantF", 4, shader::set_pixel_constants),
        export!("GetPixelShaderConstantF", 4, shader::get_pixel_constants),
        export!("SetPixelShaderConstantI", 4, shader::set_pixel_integers),
        export!("GetPixelShaderConstantI", 4, shader::get_pixel_integers),
        export!("SetPixelShaderConstantB", 4, shader::set_pixel_booleans),
        export!("GetPixelShaderConstantB", 4, shader::get_pixel_booleans),
        export!("DrawRectPatch", 4, unsupported),
        export!("DrawTriPatch", 4, unsupported),
        export!("DeletePatch", 2, unsupported),
        export!("CreateQuery", 3, query::create),
    ],
};

fn texture_iface_for(s: &Session, id: u32) -> &'static IfaceDef {
    match s.com_obj(id).map(|obj| &obj.kind) {
        Some(ComKind::D3D9Texture { volume, cube, .. }) => texture_iface(*volume, *cube),
        _ => unreachable!("texture has a COM object"),
    }
}

pub(super) fn texture_iface(volume: bool, cube: bool) -> &'static IfaceDef {
    if cube {
        &cube_texture::IDIRECT3DCUBETEXTURE9
    } else if volume {
        &volume_texture::IDIRECT3DVOLUMETEXTURE9
    } else {
        &IDIRECT3DTEXTURE9
    }
}

pub static IDIRECT3DTEXTURE9: IfaceDef = IfaceDef {
    name: "IDirect3DTexture9",
    iid: guid("85c31227-3de5-4f00-9b3a-f11ac38c18b5"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, resource_get_device),
        export!("SetPrivateData", 5, unsupported),
        export!("GetPrivateData", 4, unsupported),
        export!("FreePrivateData", 2, unsupported),
        unhandled!("SetPriority", 2),
        unhandled!("GetPriority", 1),
        export!("PreLoad", 1, resource_noop),
        export!("GetType", 1, texture_type),
        export!("SetLOD", 2, set_texture_lod),
        export!("GetLOD", 1, get_texture_lod),
        export!("GetLevelCount", 1, level_count),
        export!("SetAutoGenFilterType", 2, set_autogen_filter),
        export!("GetAutoGenFilterType", 1, get_autogen_filter),
        export!("GenerateMipSubLevels", 1, generate_mip_sublevels),
        export!("GetLevelDesc", 3, get_level_desc),
        export!("GetSurfaceLevel", 3, get_surface_level),
        export!("LockRect", 5, lock_texture),
        export!("UnlockRect", 2, unlock_texture),
        export!("AddDirtyRect", 2, texture_transfer::add_dirty_rect),
    ],
};

pub static IDIRECT3DSURFACE9: IfaceDef = IfaceDef {
    name: "IDirect3DSurface9",
    iid: guid("0cfbaf3a-9ff6-429a-99b3-a2796af8b89b"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, resource_get_device),
        export!("SetPrivateData", 5, unsupported),
        export!("GetPrivateData", 4, unsupported),
        export!("FreePrivateData", 2, unsupported),
        unhandled!("SetPriority", 2),
        unhandled!("GetPriority", 1),
        export!("PreLoad", 1, resource_noop),
        export!("GetType", 1, surface_type),
        export!("GetContainer", 3, surface_get_container),
        export!("GetDesc", 2, get_surface_desc),
        export!("LockRect", 4, lock_surface),
        export!("UnlockRect", 1, unlock_surface),
        export!("GetDC", 2, texture_transfer::surface_get_dc),
        export!("ReleaseDC", 2, texture_transfer::surface_release_dc),
    ],
};

pub static IDIRECT3DVERTEXBUFFER9: IfaceDef = IfaceDef {
    name: "IDirect3DVertexBuffer9",
    iid: guid("b64bb1b5-fd70-4df6-bf91-19d0a12455e3"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, resource_get_device),
        export!("SetPrivateData", 5, unsupported),
        export!("GetPrivateData", 4, unsupported),
        export!("FreePrivateData", 2, unsupported),
        unhandled!("SetPriority", 2),
        unhandled!("GetPriority", 1),
        export!("PreLoad", 1, resource_noop),
        export!("GetType", 1, vertex_buffer_type),
        export!("Lock", 5, buffer_lock),
        export!("Unlock", 1, buffer_unlock),
        export!("GetDesc", 2, buffer_desc),
    ],
};

pub static IDIRECT3DINDEXBUFFER9: IfaceDef = IfaceDef {
    name: "IDirect3DIndexBuffer9",
    iid: guid("7c9dd65e-d3f7-4529-acee-785830acde35"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, resource_get_device),
        export!("SetPrivateData", 5, unsupported),
        export!("GetPrivateData", 4, unsupported),
        export!("FreePrivateData", 2, unsupported),
        unhandled!("SetPriority", 2),
        unhandled!("GetPriority", 1),
        export!("PreLoad", 1, resource_noop),
        export!("GetType", 1, index_buffer_type),
        export!("Lock", 5, buffer_lock),
        export!("Unlock", 1, buffer_unlock),
        export!("GetDesc", 2, buffer_desc),
    ],
};
