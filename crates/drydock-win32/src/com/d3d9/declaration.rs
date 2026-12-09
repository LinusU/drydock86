//! Guest vertex declarations and their optional fixed-function equivalents.

use super::*;
use d3d9_wgpu::{VertexDeclaration, VertexElement, VertexElementFormat};

const END: [u8; 8] = [255, 0, 0, 0, 17, 0, 0, 0];

#[derive(Clone)]
pub(super) struct Binding {
    pub(super) id: u32,
    elements: Vec<[u8; 8]>,
    fvf: Fvf,
}

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [_, ptr, out] = s.args::<3>()?;
    if ptr == 0 || out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let mut elements = Vec::new();
    for i in 0..=64 {
        let element: [u8; 8] = s.mem.slice(ptr + i * 8, 8)?.try_into().unwrap();
        elements.push(element);
        if element == END {
            let entries = &elements[..elements.len() - 1];
            if let Err(err) = decode(entries) {
                return status(Err(err));
            }
            let fvf = as_fvf(entries).unwrap_or(Fvf::from_bits(0));
            make_declaration(s, s.this_obj()?, out, elements, fvf)?;
            return ret(S_OK);
        }
    }
    ret(INVALID_CALL)
}

fn decode(elements: &[[u8; 8]]) -> d3d9_wgpu::Result<VertexDeclaration> {
    let attributes = elements
        .iter()
        .map(
            |&[
                stream_low,
                stream_high,
                off_low,
                off_high,
                ty,
                method,
                usage,
                usage_index,
            ]| {
                if method != 0 {
                    return Err(d3d9_wgpu::Error::Unsupported("vertex declaration method"));
                }
                let stream = u32::from(u16::from_le_bytes([stream_low, stream_high]));
                Ok((
                    stream,
                    VertexElement {
                        offset: u16::from_le_bytes([off_low, off_high]),
                        format: VertexElementFormat::try_from(ty)?,
                        usage,
                        usage_index,
                    },
                ))
            },
        )
        .collect::<d3d9_wgpu::Result<Vec<_>>>()?;
    VertexDeclaration::from_streams(&attributes)
}

fn as_fvf(elements: &[[u8; 8]]) -> Option<Fvf> {
    let mut fvf = Fvf::from_bits(0);
    let mut offset = 0;
    let mut order = None;
    for &[stream_low, stream_high, off_low, off_high, ty, method, usage, index] in elements {
        if stream_low != 0
            || stream_high != 0
            || method != 0
            || u16::from_le_bytes([off_low, off_high]) != offset
        {
            return None;
        }
        let (next, bits, width) = match (ty, usage, index) {
            (2, 0, 0) => (0, Fvf::XYZ, 12),
            (3, 9, 0) => (0, Fvf::XYZRHW, 16),
            (2, 3, 0) => (1, Fvf::NORMAL, 12),
            (0, 4, 0) => (2, Fvf::PSIZE, 4),
            (4, 10, 0) => (3, Fvf::DIFFUSE, 4),
            (4, 10, 1) => (4, Fvf::SPECULAR, 4),
            (1, 5, 0) => (5, Fvf::TEX1, 8),
            _ => return None,
        };
        if order.is_some_and(|order| next <= order) {
            return None;
        }
        order = Some(next);
        fvf = fvf | bits;
        offset += width;
    }
    fvf.vertex_size().ok().map(|_| fvf)
}

fn make_declaration(s: &mut Session, device: u32, out: u32, elements: Vec<[u8; 8]>, fvf: Fvf) -> Result<u32, ApiError> {
    let id = s.com_new(ComKind::D3D9Declaration {
        device,
        elements,
        fvf: fvf.bits(),
    });
    s.com_addref(device);
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DVERTEXDECLARATION9) {
        s.com_release(id);
        return Err(err);
    }
    Ok(id)
}

pub(super) fn set(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    if ptr == 0 {
        let d = device(s)?;
        d.renderer.clear_vertex_format();
        d.declaration = None;
        return ret(S_OK);
    }
    let owner = s.this_obj()?;
    let Some(id) = s.obj_of(ptr) else {
        return ret(INVALID_CALL);
    };
    let Some(ComKind::D3D9Declaration {
        device: declaration_owner,
        elements,
        fvf,
    }) = s.com_obj(id).map(|o| &o.kind)
    else {
        return ret(INVALID_CALL);
    };
    if *declaration_owner != owner {
        return ret(INVALID_CALL);
    }
    let binding = Binding {
        id,
        elements: elements.clone(),
        fvf: Fvf::from_bits(*fvf),
    };
    let d = device(s)?;
    let result = decode(&binding.elements[..binding.elements.len() - 1]).and_then(|declaration| {
        let fvf = (binding.fvf.bits() != 0).then_some(binding.fvf);
        d.renderer.set_vertex_declaration(&declaration, fvf)
    });
    if result.is_ok() {
        d.declaration = Some(binding);
    }
    status(result)
}

pub(super) fn get(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let Some(binding) = device(s)?.declaration.as_ref() else {
        s.mem.write_u32(out, 0)?;
        return ret(S_OK);
    };
    let (id, fvf, elements) = (binding.id, binding.fvf, binding.elements.clone());
    if s.com_obj(id).is_some() {
        return out_resource(s, out, id, &IDIRECT3DVERTEXDECLARATION9);
    }
    let id = make_declaration(s, s.this_obj()?, out, elements, fvf)?;
    device(s)?.declaration.as_mut().unwrap().id = id;
    ret(S_OK)
}

fn get_elements(s: &mut Session) -> ApiResult {
    let [_, out, count] = s.args::<3>()?;
    if count == 0 {
        return ret(INVALID_CALL);
    }
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Declaration { elements, .. }) = s.com_obj(id).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    let elements = elements.clone();
    if out != 0 {
        s.mem.write(out, elements.as_flattened())?;
    }
    s.mem.write_u32(count, elements.len() as u32)?;
    ret(S_OK)
}

fn get_device(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Declaration { device, .. }) = s.com_obj(id).map(|o| &o.kind) else {
        return ret(INVALID_CALL);
    };
    out_resource(s, out, *device, &IDIRECT3DDEVICE9)
}

pub(crate) static IDIRECT3DVERTEXDECLARATION9: IfaceDef = IfaceDef {
    name: "IDirect3DVertexDeclaration9",
    iid: guid("dd13c59c-36fa-4098-a8fb-c7ed39dc8546"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, get_device),
        export!("GetDeclaration", 3, get_elements),
    ],
};
