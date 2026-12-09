//! Numeric D3D9 render, texture-stage and sampler states for fragment processing.

use super::*;
use d3d9_wgpu::{
    AddressMode, AlphaTest, BlendFactor, BlendOperation, BlendState, Filter, FogMode, FogState, SamplerState, StageArgument, StageOp,
    StencilFace, StencilOp, StencilState, TextureCoordinateSource, TextureStageState, TextureTransform, MAX_SHADER_SAMPLERS, MAX_TEXTURE_SAMPLERS, MAX_TEXTURE_STAGES,
};

const FETCH4_ENABLE: u32 = u32::from_le_bytes(*b"GET4");
const FETCH4_DISABLE: u32 = u32::from_le_bytes(*b"GET1");
const LAST_PIXEL: u32 = 16;
const DITHER_ENABLE: u32 = 26;
const SLOPE_SCALE_DEPTH_BIAS: u32 = 175;
const ANTIALIASED_LINE_ENABLE: u32 = 176;
const DEPTH_BIAS: u32 = 195;

pub(super) struct State {
    alpha_enabled: bool,
    alpha_ref: u32,
    alpha_compare: CompareFunc,
    blend_enabled: bool,
    blend: BlendState,
    stencil: Stencil,
    stages: [Stage; MAX_SHADER_SAMPLERS],
    texture_factor: Option<u32>,
    color_writes: [Option<u32>; MAX_RENDER_TARGETS],
    shade_mode: u32,
    antialiased_line_enable: u32,
    dither_enable: u32,
}

struct Stage {
    combiner: TextureStageState,
    texcoord_index: u32,
    transform_flags: u32,
    sampler: SamplerState,
    mip_filter: u32,
    max_mip_level: u32,
    srgb_texture: u32,
    lod_bias: u32,
    address_w: AddressMode,
    cube_address: [Option<u32>; 3],
    border_color: u32,
    color_arg0: StageArgument,
    alpha_arg0: StageArgument,
    result: StageArgument,
    constant: u32,
    bump_map: [u32; 6],
}

impl Stage {
    fn new(index: usize) -> Self {
        Self {
            combiner: TextureStageState::for_stage(index),
            texcoord_index: index as u32,
            transform_flags: 0,
            sampler: SamplerState::default(),
            mip_filter: 0,
            max_mip_level: 0,
            srgb_texture: 0,
            lod_bias: 0,
            address_w: AddressMode::default(),
            cube_address: [None; 3],
            border_color: 0,
            color_arg0: StageArgument::Current,
            alpha_arg0: StageArgument::Current,
            result: StageArgument::Current,
            constant: 0xffff_ffff,
            bump_map: [0; 6],
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            alpha_enabled: false,
            alpha_ref: 0,
            alpha_compare: AlphaTest::default().compare,
            blend_enabled: false,
            blend: BlendState::default(),
            stencil: Stencil::default(),
            stages: std::array::from_fn(Stage::new),
            texture_factor: None,
            color_writes: [None; MAX_RENDER_TARGETS],
            shade_mode: 2,
            antialiased_line_enable: 0,
            dither_enable: 0,
        }
    }
}

pub(super) struct VertexState {
    shade_mode: u32,
    texture_coordinates: [(u32, u32); MAX_TEXTURE_STAGES],
}

impl State {
    pub(super) fn vertex_state(&self) -> VertexState {
        VertexState {
            shade_mode: self.shade_mode,
            texture_coordinates: std::array::from_fn(|index| {
                let stage = &self.stages[index];
                (stage.texcoord_index, stage.transform_flags)
            }),
        }
    }

    pub(super) fn apply_vertex_state(&mut self, state: &VertexState) {
        self.shade_mode = state.shade_mode;
        for (stage, (index, flags)) in self.stages.iter_mut().zip(state.texture_coordinates) {
            stage.texcoord_index = index;
            stage.transform_flags = flags;
        }
    }


    pub(super) fn set_render_state(
        &mut self,
        renderer: &mut d3d9_wgpu::Device,
        state: u32,
        value: u32,
    ) -> Option<d3d9_wgpu::Result<()>> {
        if let Some(result) = self.stencil.set(state, value) {
            if result.is_ok() {
                renderer.set_stencil_state(self.stencil.renderer_state());
            }
            return Some(result);
        }
        let mut fog = renderer.fog_state();
        if let Some(result) = set_fog_state(&mut fog, state, value) {
            if result.is_ok() {
                renderer.set_fog_state(fog);
            }
            return Some(result);
        }
        let result = match state {
            9 => {
                if !matches!(value, 1..=3) {
                    return Some(Err(d3d9_wgpu::Error::InvalidCall("shade mode")));
                }
                self.shade_mode = value;
                renderer.set_flat_shading(value == 1);
                return Some(Ok(()));
            }
            15 => {
                self.alpha_enabled = value != 0;
                Ok(())
            }
            LAST_PIXEL => {
                return Some(if value != 0 {
                    Ok(())
                } else {
                    Err(d3d9_wgpu::Error::Unsupported("disabling the last line pixel"))
                });
            }
            DITHER_ENABLE => {
                // The device does not advertise raster dithering.
                self.dither_enable = value;
                return Some(Ok(()));
            }
            24 => {
                self.alpha_ref = value;
                Ok(())
            }
            25 => CompareFunc::try_from(value).map(|compare| self.alpha_compare = compare),
            27 => {
                self.blend_enabled = value != 0;
                Ok(())
            }
            19 => BlendFactor::try_from(value).map(|factor| self.blend.source = factor),
            20 => BlendFactor::try_from(value).and_then(|factor| {
                if factor == BlendFactor::SourceAlphaSaturate {
                    return Err(d3d9_wgpu::Error::InvalidCall("destination blend factor"));
                }
                self.blend.destination = factor;
                Ok(())
            }),
            60 => {
                self.texture_factor = Some(value);
                renderer.set_texture_factor(Color(value));
                return Some(Ok(()));
            }
            168 | 190..=192 => {
                let slot = color_write_slot(state).unwrap();
                let result = renderer.set_render_target_color_writes(
                    slot as u32, d3d9_wgpu::wgpu::ColorWrites::from_bits_truncate(value),
                );
                if result.is_ok() {
                    self.color_writes[slot] = Some(value);
                }
                return Some(result);
            }
            ANTIALIASED_LINE_ENABLE => {
                // There is no line-antialiasing capability on this adapter.
                self.antialiased_line_enable = value;
                return Some(Ok(()));
            }
            DEPTH_BIAS => {
                let [_, slope] = renderer.depth_bias();
                return Some(renderer.set_depth_bias(f32::from_bits(value), slope));
            }
            SLOPE_SCALE_DEPTH_BIAS => {
                let [constant, _] = renderer.depth_bias();
                return Some(renderer.set_depth_bias(constant, f32::from_bits(value)));
            }
            171 => BlendOperation::try_from(value).map(|operation| self.blend.operation = operation),
            _ => return None,
        };
        if result.is_ok() {
            renderer.set_alpha_test(self.alpha_enabled.then_some(AlphaTest {
                reference: self.alpha_ref as u8,
                compare: self.alpha_compare,
            }));
            renderer.set_blend_state(self.blend_enabled.then_some(self.blend));
        }
        Some(result)
    }
}

fn set_fog_state(fog: &mut FogState, state: u32, value: u32) -> Option<d3d9_wgpu::Result<()>> {
    Some(match state {
        28 => Ok(fog.enabled = value != 0),
        34 => Ok(fog.color = Color(value)),
        35 => FogMode::try_from(value).map(|mode| fog.table_mode = mode),
        36 => Ok(fog.start = f32::from_bits(value)),
        37 => Ok(fog.end = f32::from_bits(value)),
        38 => Ok(fog.density = f32::from_bits(value)),
        48 => Ok(fog.range = value != 0),
        140 => FogMode::try_from(value).map(|mode| fog.vertex_mode = mode),
        _ => return None,
    })
}

fn fog_state(fog: FogState, state: u32) -> Option<u32> {
    Some(match state {
        28 => u32::from(fog.enabled),
        34 => fog.color.0,
        35 => fog.table_mode as u32,
        36 => fog.start.to_bits(),
        37 => fog.end.to_bits(),
        38 => fog.density.to_bits(),
        48 => u32::from(fog.range),
        140 => fog.vertex_mode as u32,
        _ => return None,
    })
}

struct Stencil {
    enabled: bool,
    two_sided: bool,
    clockwise: StencilFace,
    counterclockwise: StencilFace,
    reference: u32,
    read_mask: u32,
    write_mask: u32,
}

impl Default for Stencil {
    fn default() -> Self {
        Self {
            enabled: false,
            two_sided: false,
            clockwise: StencilFace::default(),
            counterclockwise: StencilFace::default(),
            reference: 0,
            read_mask: u32::MAX,
            write_mask: u32::MAX,
        }
    }
}

impl Stencil {
    fn renderer_state(&self) -> Option<StencilState> {
        self.enabled.then_some(StencilState {
            clockwise: self.clockwise,
            counterclockwise: self.two_sided.then_some(self.counterclockwise),
            reference: self.reference as u8,
            read_mask: self.read_mask as u8,
            write_mask: self.write_mask as u8,
        })
    }

    fn set(&mut self, state: u32, value: u32) -> Option<d3d9_wgpu::Result<()>> {
        Some(match state {
            52 => Ok(self.enabled = value != 0),
            53 => StencilOp::try_from(value).map(|op| self.clockwise.fail = op),
            54 => StencilOp::try_from(value).map(|op| self.clockwise.depth_fail = op),
            55 => StencilOp::try_from(value).map(|op| self.clockwise.pass = op),
            56 => CompareFunc::try_from(value).map(|compare| self.clockwise.compare = compare),
            57 => Ok(self.reference = value),
            58 => Ok(self.read_mask = value),
            59 => Ok(self.write_mask = value),
            185 => Ok(self.two_sided = value != 0),
            186 => StencilOp::try_from(value).map(|op| self.counterclockwise.fail = op),
            187 => StencilOp::try_from(value).map(|op| self.counterclockwise.depth_fail = op),
            188 => StencilOp::try_from(value).map(|op| self.counterclockwise.pass = op),
            189 => CompareFunc::try_from(value).map(|compare| self.counterclockwise.compare = compare),
            _ => return None,
        })
    }

    fn get(&self, state: u32) -> Option<u32> {
        Some(match state {
            52 => u32::from(self.enabled),
            53 => self.clockwise.fail as u32,
            54 => self.clockwise.depth_fail as u32,
            55 => self.clockwise.pass as u32,
            56 => self.clockwise.compare as u32,
            57 => self.reference,
            58 => self.read_mask,
            59 => self.write_mask,
            185 => u32::from(self.two_sided),
            186 => self.counterclockwise.fail as u32,
            187 => self.counterclockwise.depth_fail as u32,
            188 => self.counterclockwise.pass as u32,
            189 => self.counterclockwise.compare as u32,
            _ => return None,
        })
    }
}

pub(super) fn get_render_state(s: &mut Session) -> ApiResult {
    let [_, state, out] = s.args::<3>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let d = device(s)?;
    let state_data = &d.fragment_state;
    let point = d.renderer.point_state();
    let value = match state {
        super::FILL_MODE => super::FILL_SOLID,
        9 => state_data.shade_mode,
        15 => u32::from(state_data.alpha_enabled),
        LAST_PIXEL => 1,
        DITHER_ENABLE => state_data.dither_enable,
        19 => state_data.blend.source as u32,
        20 => state_data.blend.destination as u32,
        24 => state_data.alpha_ref,
        25 => state_data.alpha_compare as u32,
        27 => u32::from(state_data.blend_enabled),
        60 => state_data.texture_factor.unwrap_or(0xffff_ffff),
        168 | 190..=192 => state_data.color_writes[color_write_slot(state).unwrap()].unwrap_or(0x0f),
        ADAPTIVE_TESS_Y => d.adaptive_tess_y,
        CLIPPING => d.clipping,
        super::CLIP_PLANE_ENABLE => d.renderer.clip_plane_mask(),
        super::MULTISAMPLE_MASK => d.renderer.sample_mask(),
        POINT_SIZE => point.size.to_bits(),
        POINT_SIZE_MIN => point.min_size.to_bits(),
        POINT_SIZE_MAX => point.max_size.to_bits(),
        POINT_SPRITE_ENABLE => u32::from(point.sprite_enabled),
        POINT_SCALE_ENABLE => u32::from(point.scale_enabled),
        POINT_SCALE_A..=POINT_SCALE_C => point.attenuation[(state - POINT_SCALE_A) as usize].to_bits(),
        SCISSOR_ENABLE => u32::from(d.renderer.scissor_enabled()),
        SRGB_WRITE => u32::from(d.renderer.srgb_write()),
        171 => state_data.blend.operation as u32,
        ANTIALIASED_LINE_ENABLE => state_data.antialiased_line_enable,
        DEPTH_BIAS => d.renderer.depth_bias()[0].to_bits(),
        SLOPE_SCALE_DEPTH_BIAS => d.renderer.depth_bias()[1].to_bits(),
        _ => match state_data
            .stencil
            .get(state)
            .or_else(|| fog_state(d.renderer.fog_state(), state))
            .or_else(|| super::nvdb_state_index(state).map(|slot| d.nvdb_states[slot]))
            .or_else(|| super::vertex_state::render_state(&d.renderer, state))
        {
            Some(value) => value,
            None => return ret(NOT_AVAILABLE),
        },
    };
    s.mem.write_u32(out, value)?;
    ret(S_OK)
}

fn color_write_slot(state: u32) -> Option<usize> {
    match state {
        168 => Some(0),
        190..=192 => Some((state - 189) as usize),
        _ => None,
    }
}

fn bump_map_index(state: u32) -> Option<usize> {
    match state {
        7..=10 => Some((state - 7) as usize),
        22..=23 => Some((state - 18) as usize),
        _ => None,
    }
}

pub(super) fn set_texture_stage_state(s: &mut Session) -> ApiResult {
    let [_, index, state, value] = s.args::<4>()?;
    if index as usize >= MAX_TEXTURE_STAGES {
        return ret(NOT_AVAILABLE);
    }
    let d = device(s)?;
    let state_data = &mut d.fragment_state.stages[index as usize];
    if let Some(slot) = bump_map_index(state) {
        let mut bump_map = state_data.bump_map;
        bump_map[slot] = value;
        let [m00, m01, m10, m11, scale, offset] = bump_map.map(f32::from_bits);
        let result = d.renderer.set_texture_stage_bump_map(index, [m00, m01, m10, m11], [scale, offset]);
        if result.is_ok() {
            state_data.bump_map = bump_map;
        }
        return status(result);
    }
    let mut stage = state_data.combiner;
    let result = match (state, value) {
        (1, _) => StageOp::try_from(value).map(|op| stage.color_op = op),
        (2, _) => StageArgument::try_from(value).map(|arg| stage.color_arg1 = arg),
        (3, _) => StageArgument::try_from(value).map(|arg| stage.color_arg2 = arg),
        (4, _) => StageOp::try_from(value).map(|op| stage.alpha_op = op),
        (5, _) => StageArgument::try_from(value).map(|arg| stage.alpha_arg1 = arg),
        (6, _) => StageArgument::try_from(value).map(|arg| stage.alpha_arg2 = arg),
        (26 | 27, _) => {
            let arg = match StageArgument::try_from(value) {
                Ok(arg) => arg,
                Err(err) => return status(Err(err)),
            };
            let (color, alpha) = if state == 26 {
                (arg, state_data.alpha_arg0)
            } else {
                (state_data.color_arg0, arg)
            };
            let result = d.renderer.set_texture_stage_arg0(index, color, alpha);
            if result.is_ok() {
                state_data.color_arg0 = color;
                state_data.alpha_arg0 = alpha;
            }
            return status(result);
        }
        (11, _) => {
            let coordinate_index = value & 0xffff;
            if coordinate_index >= 8 {
                return ret(INVALID_CALL);
            }
            let source = match value >> 16 {
                0 => TextureCoordinateSource::Vertex(coordinate_index as u8),
                1 => TextureCoordinateSource::CameraNormal,
                2 => TextureCoordinateSource::CameraPosition,
                3 => TextureCoordinateSource::CameraReflection,
                _ => return ret(NOT_AVAILABLE),
            };
            let result = d.renderer.set_stage_texture_coordinate_source(index, source);
            if result.is_ok() {
                state_data.texcoord_index = value;
            }
            return status(result);
        }
        (24, _) => {
            let transform = match value {
                // On the 2D fixed-function path COUNT1 leaves UVs unchanged.
                0 | 1 => TextureTransform::Disabled,
                2 => TextureTransform::Count2,
                3 => TextureTransform::Count3,
                4 => TextureTransform::Count4,
                0x102 => TextureTransform::ProjectedCount2,
                0x103 => TextureTransform::ProjectedCount3,
                0x104 => TextureTransform::ProjectedCount4,
                flags if flags & 0x100 != 0 => TextureTransform::Projected,
                _ => TextureTransform::Disabled,
            };
            let result = d.renderer.set_stage_texture_transform(index, transform);
            if result.is_ok() {
                state_data.transform_flags = value;
            }
            return status(result);
        }
        (28, _) => {
            let result = match StageArgument::try_from(value) {
                Ok(arg) => arg,
                Err(err) => return status(Err(err)),
            };
            let status_code = d.renderer.set_texture_stage_result(index, result);
            if status_code.is_ok() {
                state_data.result = result;
            }
            return status(status_code);
        }
        (32, _) => {
            let result = d.renderer.set_texture_stage_constant(index, d3d9_wgpu::Color(value));
            if result.is_ok() {
                state_data.constant = value;
            }
            return status(result);
        }
        _ => return ret(NOT_AVAILABLE),
    };
    status(result.and_then(|()| {
        d.renderer.set_texture_stage_state(index, stage)?;
        state_data.combiner = stage;
        Ok(())
    }))
}

pub(super) fn get_texture_stage_state(s: &mut Session) -> ApiResult {
    let [_, index, state, out] = s.args::<4>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    if index as usize >= MAX_TEXTURE_STAGES {
        return ret(NOT_AVAILABLE);
    }
    let state_data = &device(s)?.fragment_state.stages[index as usize];
    let stage = state_data.combiner;
    let value = match state {
        1 => stage.color_op as u32,
        2 => stage.color_arg1.bits(),
        3 => stage.color_arg2.bits(),
        4 => stage.alpha_op as u32,
        5 => stage.alpha_arg1.bits(),
        6 => stage.alpha_arg2.bits(),
        11 => state_data.texcoord_index,
        24 => state_data.transform_flags,
        26 => state_data.color_arg0.bits(),
        27 => state_data.alpha_arg0.bits(),
        28 => state_data.result.bits(),
        32 => state_data.constant,
        _ => {
            let Some(slot) = bump_map_index(state) else {
                return ret(NOT_AVAILABLE);
            };
            state_data.bump_map[slot]
        }
    };
    s.mem.write_u32(out, value)?;
    ret(S_OK)
}

fn address(value: u32) -> d3d9_wgpu::Result<AddressMode> {
    match value {
        1 => Ok(AddressMode::Wrap),
        2 => Ok(AddressMode::Mirror),
        3 => Ok(AddressMode::Clamp),
        _ => Err(d3d9_wgpu::Error::Unsupported("sampler address mode")),
    }
}

fn address_bits(value: AddressMode) -> u32 {
    match value {
        AddressMode::Wrap => 1,
        AddressMode::Mirror => 2,
        AddressMode::Clamp => 3,
    }
}

fn filter(value: u32) -> d3d9_wgpu::Result<Filter> {
    match value {
        1 => Ok(Filter::Point),
        2 => Ok(Filter::Linear),
        _ => Err(d3d9_wgpu::Error::Unsupported("sampler filter")),
    }
}

fn filter_bits(value: Filter) -> u32 {
    match value {
        Filter::Point => 1,
        Filter::Linear => 2,
    }
}

pub(super) fn set_sampler_state(s: &mut Session) -> ApiResult {
    let [_, index, state, value] = s.args::<4>()?;
    let d = device(s)?;
    let Some(index) = super::sampler_index(index) else {
        return ret(NOT_AVAILABLE);
    };
    let cube_bound = d.texture_bindings[index as usize].is_some_and(|id| d.textures[&id].cube_dirty.is_some());
    let state_data = &mut d.fragment_state.stages[index as usize];
    if state == 8 && (index as usize) < MAX_TEXTURE_SAMPLERS
        && matches!(value, FETCH4_ENABLE | FETCH4_DISABLE)
    {
        return status(d.renderer.set_sampler_fetch4(index, value == FETCH4_ENABLE));
    }
    if state == 8 && index as usize >= MAX_TEXTURE_SAMPLERS {
        let result = d.renderer.set_sampler_lod_bias(index, f32::from_bits(value));
        if result.is_ok() {
            state_data.lod_bias = value;
        }
        return status(result);
    }
    if state == 11 {
        // Preserve the DWORD for GetSamplerState. Use its low bit for sampling.
        let result = d.renderer.set_srgb_sampling(index, value & 1 != 0);
        if result.is_ok() {
            state_data.srgb_texture = value;
        }
        return status(result);
    }
    if state == 4 {
        state_data.border_color = value;
        return ret(S_OK);
    }
    if cube_bound && matches!(state, 1..=3) && matches!(value, 4 | 5) {
        // Cube faces always clamp. Preserve the requested state for GetSamplerState.
        state_data.cube_address[(state - 1) as usize] = Some(value);
        return ret(S_OK);
    }
    let mut sampler = state_data.sampler;
    let result = match (state, value) {
        (1, _) => address(value).map(|mode| sampler.address_u = mode),
        (2, _) => address(value).map(|mode| sampler.address_v = mode),
        (3, _) => address(value).map(|mode| state_data.address_w = mode),
        (5, _) => filter(value).map(|filter| sampler.mag_filter = filter),
        (6, _) => filter(value).map(|filter| sampler.min_filter = filter),
        (7, 0..=2) => {
            state_data.mip_filter = value;
            Ok(())
        }
        (9, _) => {
            state_data.max_mip_level = value;
            Ok(())
        }
        _ => return ret(NOT_AVAILABLE),
    };
    status(result.and_then(|()| {
        let mip_filter = filter(state_data.mip_filter).ok();
        d.renderer.set_mip_sampling(index, mip_filter, state_data.max_mip_level)?;
        d.renderer.set_sampler_state(index, sampler)?;
        d.renderer.set_sampler_address_w(index, state_data.address_w)?;
        if matches!(state, 1..=3) {
            state_data.cube_address[(state - 1) as usize] = None;
        }
        state_data.sampler = sampler;
        Ok(())
    }))
}

pub(super) fn get_sampler_state(s: &mut Session) -> ApiResult {
    let [_, index, state, out] = s.args::<4>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let Some(index) = super::sampler_index(index) else {
        return ret(NOT_AVAILABLE);
    };
    let state_data = &device(s)?.fragment_state.stages[index as usize];
    let value = match state {
        1 => state_data.cube_address[0].unwrap_or_else(|| address_bits(state_data.sampler.address_u)),
        2 => state_data.cube_address[1].unwrap_or_else(|| address_bits(state_data.sampler.address_v)),
        3 => state_data.cube_address[2].unwrap_or_else(|| address_bits(state_data.address_w)),
        4 => state_data.border_color,
        5 => filter_bits(state_data.sampler.mag_filter),
        6 => filter_bits(state_data.sampler.min_filter),
        7 => state_data.mip_filter,
        8 if index as usize >= MAX_TEXTURE_SAMPLERS => state_data.lod_bias,
        9 => state_data.max_mip_level,
        11 => state_data.srgb_texture,
        _ => return ret(NOT_AVAILABLE),
    };
    s.mem.write_u32(out, value)?;
    ret(S_OK)
}
