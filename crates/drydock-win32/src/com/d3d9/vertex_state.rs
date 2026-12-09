//! Fixed-function material and vertex lighting state.

use super::*;
use d3d9_wgpu::{Light, LightType, Material, MaterialSource};

pub(super) fn set_material(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    if ptr == 0 {
        return ret(INVALID_CALL);
    }
    let bytes = s.mem.slice(ptr, 68)?;
    let color =
        |i: usize| std::array::from_fn(|j| f32::from_le_bytes(bytes[i + j * 4..i + j * 4 + 4].try_into().unwrap()));
    let material = Material {
        diffuse: color(0),
        ambient: color(16),
        specular: color(32),
        emissive: color(48),
        power: f32::from_le_bytes(bytes[64..68].try_into().unwrap()),
    };
    let renderer = &mut device(s)?.renderer;
    let mut lighting = renderer.lighting_state();
    lighting.material = material;
    renderer.set_lighting_state(lighting);
    ret(S_OK)
}

pub(super) fn get_material(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let material = device(s)?.renderer.lighting_state().material;
    let bytes: Vec<_> = [material.diffuse, material.ambient, material.specular, material.emissive]
        .into_iter()
        .flatten()
        .chain([material.power])
        .flat_map(f32::to_le_bytes)
        .collect();
    s.mem.write(out, &bytes)?;
    ret(S_OK)
}

pub(super) fn set_light(s: &mut Session) -> ApiResult {
    let [_, index, ptr] = s.args::<3>()?;
    if ptr == 0 {
        return ret(INVALID_CALL);
    }
    let bytes = s.mem.slice(ptr, 104)?;
    let kind = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let Ok(kind) = LightType::try_from(kind) else {
        return ret(INVALID_CALL);
    };
    let value = |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let array = |offset: usize| std::array::from_fn(|i| value(offset + 4 * i));
    let vector = |offset: usize| std::array::from_fn(|i| value(offset + 4 * i));
    let light = Light {
        kind,
        diffuse: array(4),
        specular: array(20),
        ambient: array(36),
        position: vector(52),
        direction: vector(64),
        range: value(76),
        falloff: value(80),
        attenuation: vector(84),
        spot_angles: [value(96), value(100)],
    };
    status(device(s)?.renderer.set_light(index, light))
}

pub(super) fn get_light(s: &mut Session) -> ApiResult {
    let [_, index, out] = s.args::<3>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let light = match device(s)?.renderer.light(index) {
        Ok((light, _)) => light,
        Err(err) => return status(Err(err)),
    };
    let kind = (light.kind as u32).to_le_bytes();
    let bytes: Vec<_> = kind.into_iter().chain(
        light.diffuse.into_iter()
            .chain(light.specular)
            .chain(light.ambient)
            .chain(light.position)
            .chain(light.direction)
            .chain([light.range, light.falloff])
            .chain(light.attenuation)
            .chain(light.spot_angles)
            .flat_map(f32::to_le_bytes),
    ).collect();
    s.mem.write(out, &bytes)?;
    ret(S_OK)
}

pub(super) fn light_enable(s: &mut Session) -> ApiResult {
    let [_, index, enabled] = s.args::<3>()?;
    device(s)?.renderer.set_light_enable(index, enabled != 0);
    ret(S_OK)
}

pub(super) fn get_light_enable(s: &mut Session) -> ApiResult {
    let [_, index, out] = s.args::<3>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let enabled = match device(s)?.renderer.light(index) {
        Ok((_, enabled)) => enabled,
        Err(err) => return status(Err(err)),
    };
    s.mem.write_u32(out, if enabled { 128 } else { 0 })?;
    ret(S_OK)
}

pub(super) fn set_render_state(
    renderer: &mut d3d9_wgpu::Device,
    state: u32,
    value: u32,
) -> Option<d3d9_wgpu::Result<()>> {
    let mut lighting = renderer.lighting_state();
    match state {
        29 => {
            renderer.set_specular_enable(value != 0);
            return Some(Ok(()));
        }
        139 => lighting.ambient_light = Color(value),
        141 => lighting.sources.color_vertex = value != 0,
        142 => {
            renderer.set_local_viewer(value != 0);
            return Some(Ok(()));
        }
        143 => {
            renderer.set_normalize_normals(value != 0);
            return Some(Ok(()));
        }
        145..=148 => {
            let source = match MaterialSource::try_from(value) {
                Ok(source) => source,
                Err(err) => return Some(Err(err)),
            };
            match state {
                145 => lighting.sources.diffuse = source,
                146 => lighting.sources.specular = source,
                147 => lighting.sources.ambient = source,
                _ => lighting.sources.emissive = source,
            }
        }
        151 => return Some(renderer.set_vertex_blend_weights(value)),
        _ => return None,
    }
    renderer.set_lighting_state(lighting);
    Some(Ok(()))
}

pub(super) fn render_state(renderer: &d3d9_wgpu::Device, state: u32) -> Option<u32> {
    let lighting = renderer.lighting_state();
    match state {
        29 => Some(u32::from(renderer.specular_enabled())),
        139 => Some(lighting.ambient_light.0),
        141 => Some(u32::from(lighting.sources.color_vertex)),
        142 => Some(u32::from(renderer.local_viewer())),
        143 => Some(u32::from(renderer.normalize_normals())),
        145 => Some(lighting.sources.diffuse as u32),
        146 => Some(lighting.sources.specular as u32),
        147 => Some(lighting.sources.ambient as u32),
        148 => Some(lighting.sources.emissive as u32),
        151 => Some(renderer.vertex_blend_weights()),
        _ => None,
    }
}
