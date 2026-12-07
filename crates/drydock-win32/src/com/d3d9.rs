//! Win32 ABI adapter for the standalone D3D9 renderer.
use crate::api::*;
use crate::export;
use crate::session::Session;
use crate::surface::Fmt;

use d3d9_wgpu::{
    Color, ColorFormat, CullMode, Direct3D9, Fvf, Matrix, PrimitiveType, Rect, RenderTargetDesc, Transform, Viewport,
};

use super::{ComKind, IfaceDef, S_OK, add_ref, guid, query_interface, release};

const INVALID_CALL: u32 = 0x8876_086c;
const NOT_AVAILABLE: u32 = 0x8876_086a;

pub struct Device {
    renderer: d3d9_wgpu::Device,
    front: Option<u32>,
    in_scene: bool,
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

fn check_device_type(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, display, back, windowed] = s.args::<6>()?;
    if adapter != 0 || kind != 1 {
        return ret(INVALID_CALL);
    }
    if windowed == 0 || ColorFormat::try_from(display).is_err() || (back != 0 && ColorFormat::try_from(back).is_err()) {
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
    caps[5] = 0x8000_0000; // D3DPRESENT_INTERVAL_IMMEDIATE
    caps[47] = 1; // MaxStreams
    caps[48] = Fvf::from_bits(0x144).vertex_size().unwrap();
    caps[58] = 1; // NumberOfAdaptersInGroup
    caps[60] = 1; // NumSimultaneousRTs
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

fn create_device(s: &mut Session) -> ApiResult {
    let [_, adapter, kind, focus, behavior, params, out] = s.args::<7>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    if adapter != 0 || kind != 1 || params == 0 {
        return ret(INVALID_CALL);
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
        _,
        flags,
        refresh,
        interval,
    ] = p;
    if windowed == 0
        || auto_depth != 0
        || buffers > 1
        || samples != 0
        || quality != 0
        || swap != 1
        || flags != 0
        || refresh != 0
        || !matches!(interval, 0 | 0x8000_0000)
        || !matches!(behavior & 0xe0, 0x20 | 0x40)
    {
        return ret(NOT_AVAILABLE);
    }
    let hwnd = if hwnd == 0 { focus } else { hwnd };
    let Some(window) = s.user.windows.get(&hwnd) else {
        return ret(INVALID_CALL);
    };
    let client = crate::dll::user32::client_from_window(window);
    if width == 0 {
        width = (client.right - client.left).max(1) as u32;
    }
    if height == 0 {
        height = (client.bottom - client.top).max(1) as u32;
    }
    let format = if format == 0 {
        ColorFormat::X8R8G8B8
    } else {
        match ColorFormat::try_from(format) {
            Ok(f) => f,
            Err(_) => return ret(NOT_AVAILABLE),
        }
    };
    let Ok(gpu) = s.renderer().map(|r| r.gpu.clone()) else {
        return ret(NOT_AVAILABLE);
    };
    let factory = Direct3D9::new(gpu.device.clone(), gpu.queue.clone());
    let device = match factory.create_device(RenderTargetDesc { width, height, format }) {
        Ok(device) => device,
        Err(err) => return status(Err(err)),
    };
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
            front: None,
        },
    );
    for (i, value) in [width, height, format as u32, 1].into_iter().enumerate() {
        s.mem.write_u32(params + i as u32 * 4, value)?;
    }
    ret(S_OK)
}

pub fn destroy_device(s: &mut Session, id: u32, parent: u32) {
    if let Some(front) = s.host.d3d9_devices.remove(&id).and_then(|d| d.front) {
        if s.display.front == front {
            s.display.front = 0;
        }
        s.free_surface(front);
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

fn cooperative_level(_s: &mut Session) -> ApiResult {
    ret(S_OK)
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
    let [_, count, ptr, flags, color, _, _] = s.args::<7>()?;
    if flags != 1 {
        return ret(INVALID_CALL);
    }
    let mut rects = Vec::new();
    if count != 0 {
        if ptr == 0 {
            return ret(INVALID_CALL);
        }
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
    status(device(s)?.renderer.clear(Color(color), (count != 0).then_some(&rects)))
}

fn set_fvf(s: &mut Session) -> ApiResult {
    let fvf = Fvf::from_bits(s.arg(1)?);
    status(device(s)?.renderer.set_fvf(fvf))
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

fn set_transform(s: &mut Session) -> ApiResult {
    let [_, state, ptr] = s.args::<3>()?;
    let transform = match state {
        2 => Transform::View,
        3 => Transform::Projection,
        256 => Transform::World,
        _ => return ret(NOT_AVAILABLE),
    };
    if ptr == 0 {
        return ret(INVALID_CALL);
    }
    let mut matrix = [[0.0; 4]; 4];
    for (i, value) in matrix.iter_mut().flatten().enumerate() {
        *value = f32::from_bits(s.mem.read_u32(ptr + i as u32 * 4)?);
    }
    device(s)?.renderer.set_transform(transform, Matrix(matrix));
    ret(S_OK)
}

fn set_render_state(s: &mut Session) -> ApiResult {
    let [_, state, value] = s.args::<3>()?;
    let r = &mut device(s)?.renderer;
    match (state, value) {
        (22, 1) => r.set_cull_mode(CullMode::None),
        (22, 2) => r.set_cull_mode(CullMode::Clockwise),
        (22, 3) => r.set_cull_mode(CullMode::CounterClockwise),
        (22, _) => return ret(INVALID_CALL),
        (137, _) => r.set_lighting(value != 0),
        (7 | 15 | 27 | 28, 0) => (), // Z, alpha test/blend and fog are disabled
        _ => return ret(NOT_AVAILABLE),
    }
    ret(S_OK)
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
    if count == 0 {
        return status(device(s)?.renderer.draw_primitive(kind, 0, 0));
    }
    if ptr == 0 || stride == 0 || stride > 28 {
        return ret(INVALID_CALL);
    }
    let bytes = s.mem.read_vec(ptr, len)?;
    let r = &mut device(s)?.renderer;
    let result = (|| {
        let buffer = r.create_vertex_buffer(u64::from(len))?;
        r.write_vertex_buffer(&buffer, 0, &bytes)?;
        r.set_stream_source(0, Some(&buffer), 0, stride)?;
        let draw = r.draw_primitive(kind, 0, count);
        r.set_stream_source(0, None, 0, 0)?;
        draw
    })();
    status(result)
}

fn present(s: &mut Session) -> ApiResult {
    let [_, src, dst, window, dirty] = s.args::<5>()?;
    if src != 0 || dst != 0 || window != 0 || dirty != 0 {
        return ret(NOT_AVAILABLE);
    }
    let d = device(s)?;
    if d.in_scene {
        return ret(INVALID_CALL);
    }
    let target = d.renderer.back_buffer();
    let desc = target.desc();
    let mut pixels = match d.renderer.read_render_target(&target) {
        Ok(pixels) => pixels,
        Err(err) => return status(Err(err)),
    };
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let front = match d.front {
        Some(front) => front,
        None => {
            let Ok(front) = s.alloc_surface(desc.width, desc.height, Fmt::Xrgb8888, false, 0) else {
                return ret(super::E_OUTOFMEMORY);
            };
            device(s)?.front = Some(front);
            front
        }
    };
    let sf = s.display.surfaces[&front].clone();
    let row = desc.width as usize * 4;
    for (y, bytes) in pixels.chunks_exact(row).enumerate() {
        s.mem.write(sf.row_addr(y as u32), bytes)?;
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
        export!("CheckDeviceFormat", 7, unsupported),
        export!("CheckDeviceMultiSampleType", 7, unsupported),
        export!("CheckDepthStencilMatch", 6, unsupported),
        export!("CheckDeviceFormatConversion", 5, unsupported),
        export!("GetDeviceCaps", 4, adapter_caps),
        unhandled!("GetAdapterMonitor", 2),
        export!("CreateDevice", 7, create_device),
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
        unhandled!("GetAvailableTextureMem", 1),
        export!("EvictManagedResources", 1, unsupported),
        export!("GetDirect3D", 2, get_d3d),
        export!("GetDeviceCaps", 2, device_caps),
        export!("GetDisplayMode", 3, unsupported),
        export!("GetCreationParameters", 2, unsupported),
        export!("SetCursorProperties", 4, unsupported),
        unhandled!("SetCursorPosition", 4),
        unhandled!("ShowCursor", 2),
        export!("CreateAdditionalSwapChain", 3, unsupported),
        export!("GetSwapChain", 3, unsupported),
        unhandled!("GetNumberOfSwapChains", 1),
        export!("Reset", 2, unsupported),
        export!("Present", 5, present),
        export!("GetBackBuffer", 5, unsupported),
        export!("GetRasterStatus", 3, unsupported),
        export!("SetDialogBoxMode", 2, unsupported),
        unhandled!("SetGammaRamp", 4),
        unhandled!("GetGammaRamp", 3),
        export!("CreateTexture", 9, unsupported),
        export!("CreateVolumeTexture", 10, unsupported),
        export!("CreateCubeTexture", 8, unsupported),
        export!("CreateVertexBuffer", 7, unsupported),
        export!("CreateIndexBuffer", 7, unsupported),
        export!("CreateRenderTarget", 9, unsupported),
        export!("CreateDepthStencilSurface", 9, unsupported),
        export!("UpdateSurface", 5, unsupported),
        export!("UpdateTexture", 3, unsupported),
        export!("GetRenderTargetData", 3, unsupported),
        export!("GetFrontBufferData", 3, unsupported),
        export!("StretchRect", 6, unsupported),
        export!("ColorFill", 4, unsupported),
        export!("CreateOffscreenPlainSurface", 7, unsupported),
        export!("SetRenderTarget", 3, unsupported),
        export!("GetRenderTarget", 3, unsupported),
        export!("SetDepthStencilSurface", 2, unsupported),
        export!("GetDepthStencilSurface", 2, unsupported),
        export!("BeginScene", 1, begin_scene),
        export!("EndScene", 1, end_scene),
        export!("Clear", 7, clear),
        export!("SetTransform", 3, set_transform),
        export!("GetTransform", 3, unsupported),
        export!("MultiplyTransform", 3, unsupported),
        export!("SetViewport", 2, set_viewport),
        export!("GetViewport", 2, unsupported),
        export!("SetMaterial", 2, unsupported),
        export!("GetMaterial", 2, unsupported),
        export!("SetLight", 3, unsupported),
        export!("GetLight", 3, unsupported),
        export!("LightEnable", 3, unsupported),
        export!("GetLightEnable", 3, unsupported),
        export!("SetClipPlane", 3, unsupported),
        export!("GetClipPlane", 3, unsupported),
        export!("SetRenderState", 3, set_render_state),
        export!("GetRenderState", 3, unsupported),
        export!("CreateStateBlock", 3, unsupported),
        export!("BeginStateBlock", 1, unsupported),
        export!("EndStateBlock", 2, unsupported),
        export!("SetClipStatus", 2, unsupported),
        export!("GetClipStatus", 2, unsupported),
        export!("GetTexture", 3, unsupported),
        export!("SetTexture", 3, unsupported),
        export!("GetTextureStageState", 4, unsupported),
        export!("SetTextureStageState", 4, unsupported),
        export!("GetSamplerState", 4, unsupported),
        export!("SetSamplerState", 4, unsupported),
        export!("ValidateDevice", 2, unsupported),
        export!("SetPaletteEntries", 3, unsupported),
        export!("GetPaletteEntries", 3, unsupported),
        export!("SetCurrentTexturePalette", 2, unsupported),
        export!("GetCurrentTexturePalette", 2, unsupported),
        export!("SetScissorRect", 2, unsupported),
        export!("GetScissorRect", 2, unsupported),
        export!("SetSoftwareVertexProcessing", 2, unsupported),
        unhandled!("GetSoftwareVertexProcessing", 1),
        export!("SetNPatchMode", 2, unsupported),
        unhandled!("GetNPatchMode", 1),
        export!("DrawPrimitive", 4, unsupported),
        export!("DrawIndexedPrimitive", 7, unsupported),
        export!("DrawPrimitiveUP", 5, draw_primitive_up),
        export!("DrawIndexedPrimitiveUP", 9, unsupported),
        export!("ProcessVertices", 7, unsupported),
        export!("CreateVertexDeclaration", 3, unsupported),
        export!("SetVertexDeclaration", 2, unsupported),
        export!("GetVertexDeclaration", 2, unsupported),
        export!("SetFVF", 2, set_fvf),
        export!("GetFVF", 2, unsupported),
        export!("CreateVertexShader", 3, unsupported),
        export!("SetVertexShader", 2, unsupported),
        export!("GetVertexShader", 2, unsupported),
        export!("SetVertexShaderConstantF", 4, unsupported),
        export!("GetVertexShaderConstantF", 4, unsupported),
        export!("SetVertexShaderConstantI", 4, unsupported),
        export!("GetVertexShaderConstantI", 4, unsupported),
        export!("SetVertexShaderConstantB", 4, unsupported),
        export!("GetVertexShaderConstantB", 4, unsupported),
        export!("SetStreamSource", 5, unsupported),
        export!("GetStreamSource", 5, unsupported),
        export!("SetStreamSourceFreq", 3, unsupported),
        export!("GetStreamSourceFreq", 3, unsupported),
        export!("SetIndices", 2, unsupported),
        export!("GetIndices", 2, unsupported),
        export!("CreatePixelShader", 3, unsupported),
        export!("SetPixelShader", 2, unsupported),
        export!("GetPixelShader", 2, unsupported),
        export!("SetPixelShaderConstantF", 4, unsupported),
        export!("GetPixelShaderConstantF", 4, unsupported),
        export!("SetPixelShaderConstantI", 4, unsupported),
        export!("GetPixelShaderConstantI", 4, unsupported),
        export!("SetPixelShaderConstantB", 4, unsupported),
        export!("GetPixelShaderConstantB", 4, unsupported),
        export!("DrawRectPatch", 4, unsupported),
        export!("DrawTriPatch", 4, unsupported),
        export!("DeletePatch", 2, unsupported),
        export!("CreateQuery", 3, unsupported),
    ],
};
