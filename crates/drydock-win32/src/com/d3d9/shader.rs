//! D3D9 shader objects and floating-point constant registers.

use super::*;
use d3d9_wgpu::{PIXEL_SHADER_3_CONSTANTS, PixelShader, VERTEX_SHADER_CONSTANTS, VertexShader};

#[derive(Clone)]
pub(super) enum Program {
    Vertex(VertexShader),
    Pixel(PixelShader),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Vertex,
    Pixel,
}

impl Stage {
    fn index(self) -> usize {
        usize::from(self == Self::Pixel)
    }

    fn max_constants(self, device: &Device) -> usize {
        match self {
            Self::Vertex => device.renderer.vertex_shader_constant_count(),
            Self::Pixel => PIXEL_SHADER_3_CONSTANTS,
        }
    }

    fn interface(self) -> &'static IfaceDef {
        shader_interface(self == Self::Pixel)
    }
}

pub(in crate::com) fn shader_interface(pixel: bool) -> &'static IfaceDef {
    if pixel { &IDIRECT3DPIXELSHADER9 } else { &IDIRECT3DVERTEXSHADER9 }
}

#[derive(Clone)]
pub(super) struct Binding {
    pub(super) id: u32,
    bytecode: Vec<u32>,
    shader: Program,
}

pub(super) fn create_vertex(s: &mut Session) -> ApiResult {
    create(s, Stage::Vertex)
}

pub(super) fn create_pixel(s: &mut Session) -> ApiResult {
    create(s, Stage::Pixel)
}

fn create(s: &mut Session, stage: Stage) -> ApiResult {
    let [_, ptr, out] = s.args::<3>()?;
    if out == 0 || ptr == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let owner = s.this_obj()?;
    let extended_vertex_constants = stage == Stage::Vertex
        && device(s)?.renderer.vertex_shader_constant_count() > VERTEX_SHADER_CONSTANTS;
    let mut bytecode = Vec::new();
    let tokens = (0..=65_536).map_while(|i| {
        let token = s.mem.read_u32(ptr.checked_add(i * 4)?).ok()?;
        bytecode.push(token);
        Some(token)
    });
    let shader = match stage {
        Stage::Vertex if extended_vertex_constants => {
            VertexShader::from_tokens_with_software_constants(tokens).map(Program::Vertex)
        }
        Stage::Vertex => VertexShader::from_tokens(tokens).map(Program::Vertex),
        Stage::Pixel => PixelShader::from_tokens(tokens).map(Program::Pixel),
    };
    let shader = match shader {
        Ok(shader) => shader,
        Err(err) => return status(Err(err)),
    };
    make_shader(s, owner, out, bytecode, shader, stage)?;
    ret(S_OK)
}

fn make_shader(
    s: &mut Session,
    device: u32,
    out: u32,
    bytecode: Vec<u32>,
    shader: Program,
    stage: Stage,
) -> Result<u32, ApiError> {
    let pixel = stage == Stage::Pixel;
    let id = s.com_new(ComKind::D3D9Shader { device, bytecode, pixel });
    s.com_addref(device);
    if let Err(err) = s.out_iface(out, id, stage.interface()) {
        s.com_release(id);
        return Err(err);
    }
    s.host
        .d3d9_devices
        .get_mut(&device)
        .unwrap()
        .shaders
        .insert(id, shader);
    Ok(id)
}

pub(in crate::com) fn destroy(s: &mut Session, id: u32, device: u32) {
    if let Some(device) = s.host.d3d9_devices.get_mut(&device) {
        device.shaders.remove(&id);
    }
    s.com_release(device);
}

pub(super) fn set_vertex(s: &mut Session) -> ApiResult {
    set(s, Stage::Vertex)
}

pub(super) fn set_pixel(s: &mut Session) -> ApiResult {
    set(s, Stage::Pixel)
}

fn set(s: &mut Session, stage: Stage) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    let owner = s.this_obj()?;
    if ptr == 0 {
        let d = device(s)?;
        d.shader_bindings[stage.index()] = None;
        match stage {
            Stage::Vertex => d.renderer.set_vertex_shader(None),
            Stage::Pixel => d.renderer.set_pixel_shader(None),
        }
        return ret(S_OK);
    }
    let Some(id) = s.obj_of(ptr) else {
        return ret(INVALID_CALL);
    };
    let Some(ComKind::D3D9Shader { device: parent, bytecode, pixel }) = s.com_obj(id).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    if *parent != owner || *pixel != (stage == Stage::Pixel) {
        return ret(INVALID_CALL);
    }
    let bytecode = bytecode.clone();
    let d = device(s)?;
    let Some(shader) = d.shaders.get(&id) else {
        return ret(INVALID_CALL);
    };
    match shader {
        Program::Vertex(shader) => d.renderer.set_vertex_shader(Some(shader)),
        Program::Pixel(shader) => d.renderer.set_pixel_shader(Some(shader)),
    }
    d.shader_bindings[stage.index()] = Some(Binding { id, bytecode, shader: shader.clone() });
    ret(S_OK)
}

pub(super) fn get_vertex(s: &mut Session) -> ApiResult {
    get(s, Stage::Vertex)
}

pub(super) fn get_pixel(s: &mut Session) -> ApiResult {
    get(s, Stage::Pixel)
}

fn get(s: &mut Session, stage: Stage) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let Some(binding) = device(s)?.shader_bindings[stage.index()].as_ref() else {
        s.mem.write_u32(out, 0)?;
        return ret(S_OK);
    };
    let (id, bytecode, shader) = (binding.id, binding.bytecode.clone(), binding.shader.clone());
    if s.com_obj(id).is_some() {
        return out_resource(s, out, id, stage.interface());
    }
    let id = make_shader(s, s.this_obj()?, out, bytecode, shader, stage)?;
    device(s)?.shader_bindings[stage.index()].as_mut().unwrap().id = id;
    ret(S_OK)
}

pub(super) fn set_vertex_integers(s: &mut Session) -> ApiResult {
    set_control(s, Stage::Vertex, true)
}

pub(super) fn set_vertex_booleans(s: &mut Session) -> ApiResult {
    set_control(s, Stage::Vertex, false)
}

pub(super) fn set_pixel_integers(s: &mut Session) -> ApiResult {
    set_control(s, Stage::Pixel, true)
}

pub(super) fn set_pixel_booleans(s: &mut Session) -> ApiResult {
    set_control(s, Stage::Pixel, false)
}

fn set_control(s: &mut Session, stage: Stage, is_integer: bool) -> ApiResult {
    let [_, first, ptr, count] = s.args::<4>()?;
    let Some(end) = first.checked_add(count) else {
        return ret(INVALID_CALL);
    };
    if end as usize > d3d9_wgpu::VERTEX_SHADER_CONTROL_CONSTANTS || (ptr == 0 && count != 0) {
        return ret(INVALID_CALL);
    }
    let bytes = if count == 0 {
        &[]
    } else {
        s.mem.slice(ptr, count * if is_integer { 16 } else { 4 })?
    };
    if is_integer {
        let values: Vec<_> = bytes
            .chunks_exact(16)
            .map(|value| {
                std::array::from_fn(|i| {
                    i32::from_le_bytes(value[i * 4..i * 4 + 4].try_into().unwrap())
                })
            })
            .collect();
        let renderer = &mut device(s)?.renderer;
        status(match stage {
            Stage::Vertex => renderer.set_vertex_shader_integers(first, &values),
            Stage::Pixel => renderer.set_pixel_shader_integers(first, &values),
        })
    } else {
        let values: Vec<_> = bytes
            .chunks_exact(4)
            .map(|value| u32::from_le_bytes(value.try_into().unwrap()))
            .collect();
        let renderer = &mut device(s)?.renderer;
        status(match stage {
            Stage::Vertex => renderer.set_vertex_shader_booleans(first, &values),
            Stage::Pixel => renderer.set_pixel_shader_booleans(first, &values),
        })
    }
}

pub(super) fn get_vertex_integers(s: &mut Session) -> ApiResult {
    get_control(s, Stage::Vertex, true)
}

pub(super) fn get_vertex_booleans(s: &mut Session) -> ApiResult {
    get_control(s, Stage::Vertex, false)
}

pub(super) fn get_pixel_integers(s: &mut Session) -> ApiResult {
    get_control(s, Stage::Pixel, true)
}

pub(super) fn get_pixel_booleans(s: &mut Session) -> ApiResult {
    get_control(s, Stage::Pixel, false)
}

fn get_control(s: &mut Session, stage: Stage, is_integer: bool) -> ApiResult {
    let [_, first, out, count] = s.args::<4>()?;
    let Some(end) = first.checked_add(count) else {
        return ret(INVALID_CALL);
    };
    if out == 0 && count != 0 {
        return ret(INVALID_CALL);
    }
    let range = first as usize..end as usize;
    let renderer = &device(s)?.renderer;
    let bytes: Vec<_> = if is_integer {
        let values = match stage {
            Stage::Vertex => renderer.vertex_shader_integers(range),
            Stage::Pixel => renderer.pixel_shader_integers(range),
        };
        match values {
            Ok(values) => values
                .iter()
                .flatten()
                .flat_map(|value| value.to_le_bytes())
                .collect(),
            Err(err) => return status(Err(err)),
        }
    } else {
        let values = match stage {
            Stage::Vertex => renderer.vertex_shader_booleans(range),
            Stage::Pixel => renderer.pixel_shader_booleans(range),
        };
        match values {
            Ok(values) => values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect(),
            Err(err) => return status(Err(err)),
        }
    };
    if count != 0 {
        s.mem.write(out, &bytes)?;
    }
    ret(S_OK)
}

pub(super) fn set_vertex_constants(s: &mut Session) -> ApiResult {
    set_constants(s, Stage::Vertex)
}

pub(super) fn set_pixel_constants(s: &mut Session) -> ApiResult {
    set_constants(s, Stage::Pixel)
}

fn set_constants(s: &mut Session, stage: Stage) -> ApiResult {
    let [_, first, ptr, count] = s.args::<4>()?;
    let Some(end) = first.checked_add(count) else {
        return ret(INVALID_CALL);
    };
    if end as usize > stage.max_constants(device(s)?) || (ptr == 0 && count != 0) {
        return ret(INVALID_CALL);
    }
    let mut values = Vec::with_capacity(count as usize);
    if count != 0 {
        for bytes in s.mem.slice(ptr, count * 16)?.chunks_exact(16) {
            values.push(std::array::from_fn(|i| {
                f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
            }));
        }
    }
    let renderer = &mut device(s)?.renderer;
    status(match stage {
        Stage::Vertex => renderer.set_vertex_shader_constants(first, &values),
        Stage::Pixel => renderer.set_pixel_shader_constants(first, &values),
    })
}

pub(super) fn get_vertex_constants(s: &mut Session) -> ApiResult {
    get_constants(s, Stage::Vertex)
}

pub(super) fn get_pixel_constants(s: &mut Session) -> ApiResult {
    get_constants(s, Stage::Pixel)
}

fn get_constants(s: &mut Session, stage: Stage) -> ApiResult {
    let [_, first, out, count] = s.args::<4>()?;
    let Some(end) = first.checked_add(count) else {
        return ret(INVALID_CALL);
    };
    if out == 0 && count != 0 {
        return ret(INVALID_CALL);
    }
    let range = first as usize..end as usize;
    let renderer = &device(s)?.renderer;
    let values = match match stage {
        Stage::Vertex => renderer.vertex_shader_constants(range),
        Stage::Pixel => renderer.pixel_shader_constants(range),
    } {
        Ok(values) => values.to_vec(),
        Err(err) => return status(Err(err)),
    };
    if count != 0 {
        let bytes: Vec<_> = values.into_iter().flatten().flat_map(f32::to_le_bytes).collect();
        s.mem.write(out, &bytes)?;
    }
    ret(S_OK)
}

fn get_device(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let Some(ComKind::D3D9Shader { device, .. }) = s.com_obj(s.this_obj()?).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    out_resource(s, out, *device, &IDIRECT3DDEVICE9)
}

fn get_function(s: &mut Session) -> ApiResult {
    let [_, out, size] = s.args::<3>()?;
    if size == 0 {
        return ret(INVALID_CALL);
    }
    let Some(ComKind::D3D9Shader { bytecode, .. }) = s.com_obj(s.this_obj()?).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    let required = bytecode.len() as u32 * 4;
    if out != 0 {
        if s.mem.read_u32(size)? < required {
            return ret(INVALID_CALL);
        }
        let bytes: Vec<_> = bytecode.iter().flat_map(|token| token.to_le_bytes()).collect();
        s.mem.write(out, &bytes)?;
    }
    s.mem.write_u32(size, required)?;
    ret(S_OK)
}

static SHADER_METHODS: &[crate::api::ExportDef] = &[
    export!("QueryInterface", 3, query_interface),
    export!("AddRef", 1, add_ref),
    export!("Release", 1, release),
    export!("GetDevice", 2, get_device),
    export!("GetFunction", 3, get_function),
];

static IDIRECT3DVERTEXSHADER9: IfaceDef = IfaceDef {
    name: "IDirect3DVertexShader9",
    iid: guid("efc5557e-6265-4613-8a94-43857889eb36"),
    module: "D3D9.DLL",
    methods: SHADER_METHODS,
};

static IDIRECT3DPIXELSHADER9: IfaceDef = IfaceDef {
    name: "IDirect3DPixelShader9",
    iid: guid("6d3bdbdc-5b02-4415-b852-ce5e8bccb289"),
    module: "D3D9.DLL",
    methods: SHADER_METHODS,
};
