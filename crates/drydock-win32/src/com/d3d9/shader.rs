//! Shader Model 1.1 vertex shader objects and float constants.

use super::*;
use d3d9_wgpu::{VERTEX_SHADER_CONSTANTS, VertexShader};

pub(super) struct Binding {
    id: u32,
    bytecode: Vec<u32>,
    shader: VertexShader,
}

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [_, ptr, out] = s.args::<3>()?;
    if out == 0 || ptr == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let owner = s.this_obj()?;
    let mut bytecode = Vec::new();
    let tokens = (0..=65_536).map_while(|i| {
        let token = s.mem.read_u32(ptr.checked_add(i * 4)?).ok()?;
        bytecode.push(token);
        Some(token)
    });
    let shader = match VertexShader::from_tokens(tokens) {
        Ok(shader) => shader,
        Err(err) => return status(Err(err)),
    };
    make_shader(s, owner, out, bytecode, shader)?;
    ret(S_OK)
}

fn make_shader(
    s: &mut Session,
    device: u32,
    out: u32,
    bytecode: Vec<u32>,
    shader: VertexShader,
) -> Result<u32, ApiError> {
    let id = s.com_new(ComKind::D3D9VertexShader { device, bytecode });
    s.com_addref(device);
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DVERTEXSHADER9) {
        s.com_release(id);
        return Err(err);
    }
    s.host
        .d3d9_devices
        .get_mut(&device)
        .unwrap()
        .vertex_shaders
        .insert(id, shader);
    Ok(id)
}

pub(in crate::com) fn destroy(s: &mut Session, id: u32, device: u32) {
    if let Some(device) = s.host.d3d9_devices.get_mut(&device) {
        device.vertex_shaders.remove(&id);
    }
    s.com_release(device);
}

pub(super) fn set(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    if ptr == 0 {
        let d = device(s)?;
        d.vertex_shader = None;
        d.renderer.set_vertex_shader(None);
        return ret(S_OK);
    }
    let Some(id) = s.obj_of(ptr) else {
        return ret(INVALID_CALL);
    };
    let Some(ComKind::D3D9VertexShader { bytecode, .. }) = s.com_obj(id).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    let bytecode = bytecode.clone();
    let d = device(s)?;
    let Some(shader) = d.vertex_shaders.get(&id) else {
        return ret(INVALID_CALL);
    };
    d.renderer.set_vertex_shader(Some(shader));
    d.vertex_shader = Some(Binding {
        id,
        bytecode,
        shader: shader.clone(),
    });
    ret(S_OK)
}

pub(super) fn get(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let Some(binding) = device(s)?.vertex_shader.as_ref() else {
        s.mem.write_u32(out, 0)?;
        return ret(S_OK);
    };
    let (id, bytecode, shader) = (binding.id, binding.bytecode.clone(), binding.shader.clone());
    if s.com_obj(id).is_some() {
        return out_resource(s, out, id, &IDIRECT3DVERTEXSHADER9);
    }
    let id = make_shader(s, s.this_obj()?, out, bytecode, shader)?;
    device(s)?.vertex_shader.as_mut().unwrap().id = id;
    ret(S_OK)
}

pub(super) fn set_constants(s: &mut Session) -> ApiResult {
    let [_, first, ptr, count] = s.args::<4>()?;
    let Some(end) = first.checked_add(count) else {
        return ret(INVALID_CALL);
    };
    if end as usize > VERTEX_SHADER_CONSTANTS || (ptr == 0 && count != 0) {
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
    status(device(s)?.renderer.set_vertex_shader_constants(first, &values))
}

pub(super) fn get_constants(s: &mut Session) -> ApiResult {
    let [_, first, out, count] = s.args::<4>()?;
    let Some(end) = first.checked_add(count) else {
        return ret(INVALID_CALL);
    };
    if out == 0 && count != 0 {
        return ret(INVALID_CALL);
    }
    let values = match device(s)?
        .renderer
        .vertex_shader_constants(first as usize..end as usize)
    {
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
    let Some(ComKind::D3D9VertexShader { device, .. }) = s.com_obj(s.this_obj()?).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    out_resource(s, out, *device, &IDIRECT3DDEVICE9)
}

fn get_function(s: &mut Session) -> ApiResult {
    let [_, out, size] = s.args::<3>()?;
    if size == 0 {
        return ret(INVALID_CALL);
    }
    let Some(ComKind::D3D9VertexShader { bytecode, .. }) = s.com_obj(s.this_obj()?).map(|o| &o.kind) else {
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

pub(crate) static IDIRECT3DVERTEXSHADER9: IfaceDef = IfaceDef {
    name: "IDirect3DVertexShader9",
    iid: guid("efc5557e-6265-4613-8a94-43857889eb36"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, get_device),
        export!("GetFunction", 3, get_function),
    ],
};
