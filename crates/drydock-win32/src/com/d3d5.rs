//! Direct3D 5: IDirect3D2, IDirect3DDevice2, IDirect3DViewport2 and
//! IDirect3DMaterial2.
//!
//! These are the Direct3D 6 objects seen through older interfaces: a device created
//! through IDirect3D2 is the same device as one created through IDirect3D3, and
//! viewports and materials are shared. What differs is the shape of some calls:
//! vertices are described by a D3DVERTEXTYPE instead of a flexible vertex format,
//! texture formats are enumerated as surface descriptions, and the device
//! description is the shorter Direct3D 5 structure.

use super::d3d::*;
use super::d3d6::*;
use super::*;
use crate::surface::Fmt;
use crate::{export, iunknown, unimpl_method};

/// Size of the Direct3D 5 D3DDEVICEDESC.
const DESC5_SIZE: usize = 204;

/// The flexible vertex format of a D3DVERTEXTYPE.
fn vertex_type_fvf(vt: u32) -> Option<u32> {
    match vt {
        1 => Some(0x112), // D3DVT_VERTEX: XYZ | NORMAL | TEX1
        2 => Some(0x1e2), // D3DVT_LVERTEX: XYZ | RESERVED1 | DIFFUSE | SPECULAR | TEX1
        3 => Some(0x1c4), // D3DVT_TLVERTEX: XYZRHW | DIFFUSE | SPECULAR | TEX1
        _ => None,
    }
}

// ---------------------------------------------------------------- IDirect3D2

fn d3_enum_devices(s: &mut Session) -> ApiResult {
    enum_devices(s, DESC5_SIZE)
}

fn d3_create_material(s: &mut Session) -> ApiResult {
    create_material(s, &IDIRECT3DMATERIAL2)
}

fn d3_create_viewport(s: &mut Session) -> ApiResult {
    create_viewport(s, &IDIRECT3DVIEWPORT2)
}

fn d3_create_device(s: &mut Session) -> ApiResult {
    let [_this, clsid_p, target_p, pp] = s.args::<4>()?;
    let clsid = s.read_guid(clsid_p)?;
    if clsid != IID_RGB_DEVICE && clsid != IID_HAL_DEVICE {
        s.mem.write_u32(pp, 0)?;
        return Ok(ApiRet::Ret(D3DERR_INVALID_DEVICE));
    }
    create_device(s, clsid, target_p, pp, &IDIRECT3DDEVICE2, Some(Box::new(Dev3::new())))
}

// ---------------------------------------------------------------- IDirect3DDevice2

fn dev2_get_caps(s: &mut Session) -> ApiResult {
    dev3_get_caps(s)
}

/// EnumTextureFormats: each format is reported as a DDSURFACEDESC.
fn dev2_enum_texture_formats(s: &mut Session) -> ApiResult {
    let [_this, cb, ctx] = s.args::<3>()?;
    let fmts = [
        Fmt::Rgb565,
        Fmt::Xrgb1555,
        Fmt::Argb1555,
        Fmt::Argb4444,
        Fmt::Xrgb8888,
        Fmt::Argb8888,
    ];
    let items = fmts
        .iter()
        .map(|f| {
            let mut d = vec![0u8; 108];
            d[0..4].copy_from_slice(&108u32.to_le_bytes());
            d[4..8].copy_from_slice(&(0x1u32 | 0x1000).to_le_bytes()); // DDSD_CAPS | DDSD_PIXELFORMAT
            d[72..104].copy_from_slice(&f.ddpf());
            d[104..108].copy_from_slice(&super::ddraw::DDSCAPS_TEXTURE.to_le_bytes());
            vec![CallArg::Buf(d), CallArg::Val(ctx)]
        })
        .collect();
    enum_callbacks(cb, items, 0, D3D_OK)
}

fn dev2_draw_primitive(s: &mut Session) -> ApiResult {
    let [_this, prim, vt, verts, count, flags] = s.args::<6>()?;
    let Some(fvf) = vertex_type_fvf(vt) else {
        return Ok(ApiRet::Ret(D3DERR_INVALIDVERTEXTYPE));
    };
    sync3(s, fvf, flags)?;
    let st = streams_from_fvf(verts, fvf);
    let v = read_vertices(s, &st, fvf, 0, count)?;
    Ok(ApiRet::Ret(submit_draw(s, prim, fvf, v, None)?))
}

fn dev2_draw_indexed_primitive(s: &mut Session) -> ApiResult {
    let [_this, prim, vt, verts, vcount, idx, icount, flags] = s.args::<8>()?;
    let Some(fvf) = vertex_type_fvf(vt) else {
        return Ok(ApiRet::Ret(D3DERR_INVALIDVERTEXTYPE));
    };
    sync3(s, fvf, flags)?;
    let st = streams_from_fvf(verts, fvf);
    let v = read_vertices(s, &st, fvf, 0, vcount)?;
    let i = read_indices16(s, idx, icount)?;
    Ok(ApiRet::Ret(submit_draw(s, prim, fvf, v, Some(i))?))
}

// ---------------------------------------------------------------- QueryInterface

/// IDirect3D2 is an interface of the DirectDraw object.
pub fn ddraw_qi(s: &mut Session, id: u32, iid: &Guid, ppv: u32) -> Result<Option<u32>, ApiError> {
    if *iid == IDIRECT3D2.iid {
        s.out_iface(ppv, id, &IDIRECT3D2)?;
        s.com_addref(id);
        return Ok(Some(S_OK));
    }
    Ok(None)
}

// ---------------------------------------------------------------- interface tables

pub static IDIRECT3D2: IfaceDef = IfaceDef {
    name: "IDirect3D2",
    iid: guid("6aae1ec1-662a-11d0-889d-00aa00bbb76a"),
    module: "DDRAW.DLL",
    methods: &[
        iunknown!()[0],
        iunknown!()[1],
        iunknown!()[2],
        export!("EnumDevices", 3, d3_enum_devices),
        export!("CreateLight", 3, d3_create_light),
        export!("CreateMaterial", 3, d3_create_material),
        export!("CreateViewport", 3, d3_create_viewport),
        export!("FindDevice", 3, d3_find_device),
        export!("CreateDevice", 4, d3_create_device),
    ],
};

pub static IDIRECT3DDEVICE2: IfaceDef = IfaceDef {
    name: "IDirect3DDevice2",
    iid: guid("93281501-8cf8-11d0-89ab-00a0c9054129"),
    module: "DDRAW.DLL",
    methods: &[
        iunknown!()[0],
        iunknown!()[1],
        iunknown!()[2],
        export!("GetCaps", 3, dev2_get_caps),
        unimpl_method!("SwapTextureHandles", 3),
        export!("GetStats", 2, dev3_get_stats),
        export!("AddViewport", 2, dev3_add_viewport),
        export!("DeleteViewport", 2, dev3_delete_viewport),
        export!("NextViewport", 4, dev3_next_viewport),
        export!("EnumTextureFormats", 3, dev2_enum_texture_formats),
        export!("BeginScene", 1, dev_begin_scene),
        export!("EndScene", 1, dev_end_scene),
        export!("GetDirect3D", 2, dev3_get_direct3d),
        export!("SetCurrentViewport", 2, dev3_set_current_viewport),
        export!("GetCurrentViewport", 2, dev3_get_current_viewport),
        export!("SetRenderTarget", 3, dev_set_render_target),
        export!("GetRenderTarget", 2, dev3_get_render_target),
        unimpl_method!("Begin", 4),
        unimpl_method!("BeginIndexed", 6),
        unimpl_method!("Vertex", 2),
        unimpl_method!("Index", 2),
        unimpl_method!("End", 2),
        export!("GetRenderState", 3, dev_get_render_state),
        export!("SetRenderState", 3, dev3_set_render_state),
        export!("GetLightState", 3, dev3_get_light_state),
        export!("SetLightState", 3, dev3_set_light_state),
        export!("SetTransform", 3, dev_set_transform),
        export!("GetTransform", 3, dev_get_transform),
        export!("MultiplyTransform", 3, dev_multiply_transform),
        export!("DrawPrimitive", 6, dev2_draw_primitive),
        export!("DrawIndexedPrimitive", 8, dev2_draw_indexed_primitive),
        export!("SetClipStatus", 2, dev_set_clip_status),
        export!("GetClipStatus", 2, dev_get_clip_status),
    ],
};

pub static IDIRECT3DVIEWPORT2: IfaceDef = IfaceDef {
    name: "IDirect3DViewport2",
    iid: guid("93281500-8cf8-11d0-89ab-00a0c9054129"),
    module: "DDRAW.DLL",
    methods: &[
        iunknown!()[0],
        iunknown!()[1],
        iunknown!()[2],
        export!("Initialize", 2, vp_initialize),
        export!("GetViewport", 2, vp_get_viewport),
        export!("SetViewport", 2, vp_set_viewport),
        unimpl_method!("TransformVertices", 5),
        unimpl_method!("LightElements", 3),
        export!("SetBackground", 2, vp_set_background),
        export!("GetBackground", 3, vp_get_background),
        unimpl_method!("SetBackgroundDepth", 2),
        unimpl_method!("GetBackgroundDepth", 3),
        export!("Clear", 4, vp_clear),
        export!("AddLight", 2, vp_add_light),
        export!("DeleteLight", 2, vp_delete_light),
        export!("NextLight", 4, vp_next_light),
        export!("GetViewport2", 2, vp_get_viewport2),
        export!("SetViewport2", 2, vp_set_viewport2),
    ],
};

pub static IDIRECT3DMATERIAL2: IfaceDef = IfaceDef {
    name: "IDirect3DMaterial2",
    iid: guid("93281503-8cf8-11d0-89ab-00a0c9054129"),
    module: "DDRAW.DLL",
    methods: &[
        iunknown!()[0],
        iunknown!()[1],
        iunknown!()[2],
        export!("SetMaterial", 2, mat_set_material),
        export!("GetMaterial", 2, mat_get_material),
        export!("GetHandle", 3, get_handle),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_types() {
        assert_eq!(fvf_stride(vertex_type_fvf(1).unwrap()), 32);
        assert_eq!(fvf_stride(vertex_type_fvf(2).unwrap()), 32);
        assert_eq!(fvf_stride(vertex_type_fvf(3).unwrap()), 32);
        assert!(vertex_type_fvf(4).is_none());
    }
}
