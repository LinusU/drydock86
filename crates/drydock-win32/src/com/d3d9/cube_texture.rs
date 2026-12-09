//! Cube textures share the 2D transfer paths, with separate subresources per face.

use super::*;

pub(super) const CUBE_TEXTURE: u32 = 5;

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [_, size, levels, usage, format, pool, out, shared] = s.args::<8>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let autogen = usage & AUTOGEN_MIPMAP != 0;
    let base_usage = usage & !AUTOGEN_MIPMAP;
    if size == 0
        || shared != 0
        || (autogen && (pool >= SYSTEM_MEMORY_POOL || levels > 1))
        || !matches!(
            (base_usage, pool),
            (0, 0..=SCRATCH_POOL) | (DYNAMIC_TEXTURE | RENDER_TARGET, 0)
        )
    {
        return ret(INVALID_CALL);
    }
    let Ok(format) = TextureFormat::try_from(format) else {
        return ret(NOT_AVAILABLE);
    };
    let features = s
        .renderer()
        .map(|renderer| renderer.gpu.device.features())
        .unwrap_or_default();
    if !volume_texture::supports(format, features) {
        return ret(NOT_AVAILABLE);
    }
    let renderer = &device(s)?.renderer;
    if size > renderer.capabilities().max_texture_dimension_2d {
        return ret(INVALID_CALL);
    }
    let desc = TextureDesc {
        width: size,
        height: size,
        format,
    };
    let full = desc.full_level_count();
    let levels = if autogen {
        1
    } else if levels == 0 {
        full
    } else {
        levels
    };
    if levels > full {
        return ret(INVALID_CALL);
    }
    let Some((offsets, face_bytes)) = texture_transfer::mip_layout(desc, levels) else {
        return ret(E_OUTOFMEMORY);
    };
    let Some(guest_bytes) = face_bytes.checked_mul(6) else {
        return ret(E_OUTOFMEMORY);
    };
    let level_offsets = (0..6)
        .flat_map(|face| offsets.iter().map(move |offset| face * face_bytes + offset))
        .collect();
    let mut guest = None;
    let mut target = None;
    let storage = if matches!(pool, SYSTEM_MEMORY_POOL | SCRATCH_POOL) {
        let Some(ptr) = s
            .heaps
            .alloc(&mut s.mem, s.process.sys_heap, guest_bytes, true)
        else {
            return ret(E_OUTOFMEMORY);
        };
        guest = Some(ptr);
        TextureStorage::SystemMemory(desc)
    } else {
        let texture = match allocate(renderer, desc, levels, usage) {
            Ok(texture) => texture,
            Err(err) => return status(Err(err)),
        };
        if base_usage == RENDER_TARGET {
            target = Some(
                texture
                    .cube_face(0)
                    .unwrap()
                    .render_target_level(0)
                    .unwrap(),
            );
        }
        if pool == MANAGED_POOL {
            TextureStorage::Managed {
                desc,
                resident: Some(texture),
            }
        } else {
            TextureStorage::Gpu(texture)
        }
    };
    let cube_dirty = std::array::from_fn(|_| {
        if pool == SYSTEM_MEMORY_POOL {
            vec![texture_transfer::full_rect(desc)]
        } else {
            Vec::new()
        }
    });
    let owner = s.this_obj()?;
    let id = s.com_new(ComKind::D3D9Texture {
        device: owner,
        volume: false,
        cube: true,
    });
    s.com_addref(owner);
    device(s)?.textures.insert(
        id,
        TextureResource {
            usage,
            storage,
            sampling_copy: None,
            target,
            depth_target: None,
            pool,
            guest,
            locks: BTreeMap::new(),
            level_offsets,
            guest_bytes,
            autogen_filter: 2,
            lod: 0,
            dirty: Vec::new(),
            volume: None,
            cube_dirty: Some(cube_dirty),
            cube_priority: 0,
        },
    );
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DCUBETEXTURE9) {
        s.com_release(id);
        return Err(err);
    }
    ret(S_OK)
}

pub(super) fn allocate(
    renderer: &d3d9_wgpu::Device,
    desc: TextureDesc<TextureFormat>,
    levels: u32,
    usage: u32,
) -> d3d9_wgpu::Result<Texture> {
    let color = ColorFormat::try_from(desc.format as u32);
    if usage & AUTOGEN_MIPMAP != 0
        && let Ok(format) = color
        && format.supports_srgb_write()
    {
        renderer.create_autogen_cube_texture(desc.width, format)
    } else if usage & RENDER_TARGET != 0 {
        renderer.create_renderable_cube_texture(desc.width, color?, levels)
    } else {
        renderer.create_cube_texture(desc.width, desc.format, levels)
    }
}

fn subresource(s: &mut Session, face: u32, mip: u32) -> Result<Option<(u32, u32, u32)>, ApiError> {
    let (owner, id) = this_texture(s)?;
    let levels = s.host.d3d9_devices[&owner].textures[&id].level_count();
    Ok((face < 6 && mip < levels).then(|| (owner, id, face * levels + mip)))
}

fn get_face(s: &mut Session) -> ApiResult {
    let [_, face, mip, out] = s.args::<4>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    let Some((owner, id, subresource)) = subresource(s, face, mip)? else {
        return ret(INVALID_CALL);
    };
    let resource = &s.host.d3d9_devices[&owner].textures[&id];
    let surface = if resource.target.is_some() {
        let texture = resource.gpu().unwrap().cube_face(face).unwrap();
        match texture.render_target_level(mip) {
            Ok(target) => Surface::Color(target),
            Err(err) => return status(Err(err)),
        }
    } else {
        Surface::TextureLevel(id, subresource)
    };
    out_surface(s, out, owner, surface)
}

pub static IDIRECT3DCUBETEXTURE9: IfaceDef = IfaceDef {
    name: "IDirect3DCubeTexture9",
    iid: guid("fff32f81-d953-473a-9223-93d652aba93f"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, resource_get_device),
        export!("SetPrivateData", 5, unsupported),
        export!("GetPrivateData", 4, unsupported),
        export!("FreePrivateData", 2, unsupported),
        export!("SetPriority", 2, |s: &mut Session| {
            let [_, priority] = s.args::<2>()?;
            let (owner, id) = this_texture(s)?;
            let texture = s.host.d3d9_devices.get_mut(&owner).unwrap().textures.get_mut(&id).unwrap();
            if texture.pool != MANAGED_POOL { return ret(0); }
            ret(std::mem::replace(&mut texture.cube_priority, priority))
        }),
        export!("GetPriority", 1, |s: &mut Session| {
            let (owner, id) = this_texture(s)?;
            ret(s.host.d3d9_devices[&owner].textures[&id].cube_priority)
        }),
        export!("PreLoad", 1, resource_noop),
        export!("GetType", 1, |_: &mut Session| ret(CUBE_TEXTURE)),
        export!("SetLOD", 2, set_texture_lod),
        export!("GetLOD", 1, get_texture_lod),
        export!("GetLevelCount", 1, level_count),
        export!("SetAutoGenFilterType", 2, set_autogen_filter),
        export!("GetAutoGenFilterType", 1, get_autogen_filter),
        export!("GenerateMipSubLevels", 1, generate_mip_sublevels),
        export!("GetLevelDesc", 3, get_level_desc),
        export!("GetCubeMapSurface", 4, get_face),
        export!("LockRect", 6, |s: &mut Session| {
            let [_, face, mip, out, rect, flags] = s.args::<6>()?;
            let Some((owner, id, subresource)) = subresource(s, face, mip)? else {
                return ret(INVALID_CALL);
            };
            texture_transfer::lock_texture_level(s, owner, id, subresource, out, rect, flags)
        }),
        export!("UnlockRect", 3, |s: &mut Session| {
            let [_, face, mip] = s.args::<3>()?;
            let Some((owner, id, subresource)) = subresource(s, face, mip)? else {
                return ret(INVALID_CALL);
            };
            texture_transfer::unlock_texture_level(s, owner, id, subresource)
        }),
        export!("AddDirtyRect", 3, |s: &mut Session| {
            let [_, face, rect] = s.args::<3>()?;
            if face >= 6 {
                return ret(INVALID_CALL);
            }
            texture_transfer::add_dirty_face_rect(s, face, rect)
        }),
    ],
};
