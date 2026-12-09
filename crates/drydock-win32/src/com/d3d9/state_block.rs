//! Captured D3D9 vertex state and its guest COM lifetime.

use super::*;

const VERTEX_STATE: u32 = 3;

pub(super) struct StateBlock {
    renderer: d3d9_wgpu::VertexStateBlock,
    fragment: fragment_state::VertexState,
    declaration: Option<declaration::Binding>,
    shader: Option<shader::Binding>,
    refs: [Option<u32>; 2],
    clipping: u32,
    point_size: u32,
    adaptive_tess_y: u32,
    nvdb_states: [u32; 3],
}

impl StateBlock {
    fn capture(s: &mut Session, owner: u32) -> Self {
        let d = &s.host.d3d9_devices[&owner];
        let declaration = d.declaration.clone();
        let shader = d.shader_bindings[0].clone();
        let refs = [
            declaration.as_ref().map(|binding| binding.id),
            shader.as_ref().map(|binding| binding.id),
        ]
        .map(|id| id.filter(|&id| s.com_obj(id).is_some()));
        let block = Self {
            renderer: d.renderer.capture_vertex_state(),
            fragment: d.fragment_state.vertex_state(),
            declaration,
            shader,
            refs,
            clipping: d.clipping,
            point_size: d.point_size,
            adaptive_tess_y: d.adaptive_tess_y,
            nvdb_states: d.nvdb_states,
        };
        for id in refs.into_iter().flatten() {
            s.com_addref(id);
        }
        block
    }
}

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [_, kind, out] = s.args::<3>()?;
    if out == 0 || !matches!(kind, 1..=3) {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    if kind != VERTEX_STATE {
        return ret(NOT_AVAILABLE);
    }
    let device = s.this_obj()?;
    let block = StateBlock::capture(s, device);
    let id = s.com_new(ComKind::D3D9StateBlock { device });
    s.com_addref(device);
    s.host
        .d3d9_devices
        .get_mut(&device)
        .unwrap()
        .state_blocks
        .insert(id, block);
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DSTATEBLOCK9) {
        s.com_release(id);
        return Err(err);
    }
    ret(S_OK)
}

pub(crate) fn destroy(s: &mut Session, id: u32, owner: u32) {
    if let Some(block) = s
        .host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .state_blocks
        .remove(&id)
    {
        for resource in block.refs.into_iter().flatten() {
            s.com_release(resource);
        }
    }
    s.com_release(owner);
}

fn this_block(s: &Session) -> Result<(u32, u32), ApiError> {
    let id = s.this_obj()?;
    let Some(ComKind::D3D9StateBlock { device }) = s.com_obj(id).map(|obj| &obj.kind) else {
        return Err(ApiError::Fatal("missing D3D9 state block".into()));
    };
    Ok((*device, id))
}

fn get_device(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let (owner, _) = this_block(s)?;
    out_resource(s, out, owner, &IDIRECT3DDEVICE9)
}

fn capture(s: &mut Session) -> ApiResult {
    let (owner, id) = this_block(s)?;
    let block = StateBlock::capture(s, owner);
    let old = s
        .host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .state_blocks
        .insert(id, block)
        .unwrap();
    for resource in old.refs.into_iter().flatten() {
        s.com_release(resource);
    }
    ret(S_OK)
}

fn apply(s: &mut Session) -> ApiResult {
    let (owner, id) = this_block(s)?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let block = &d.state_blocks[&id];
    if let Err(err) = d.renderer.apply_vertex_state(&block.renderer) {
        return status(Err(err));
    }
    d.fragment_state.apply_vertex_state(&block.fragment);
    d.declaration = block.declaration.clone();
    d.shader_bindings[0] = block.shader.clone();
    d.clipping = block.clipping;
    d.point_size = block.point_size;
    d.adaptive_tess_y = block.adaptive_tess_y;
    d.nvdb_states = block.nvdb_states;
    d.update_depth_bounds();
    ret(S_OK)
}

pub static IDIRECT3DSTATEBLOCK9: IfaceDef = IfaceDef {
    name: "IDirect3DStateBlock9",
    iid: guid("b07c4fe5-310d-4ba8-a23c-4f0f206f218b"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, get_device),
        export!("Capture", 1, capture),
        export!("Apply", 1, apply),
    ],
};
