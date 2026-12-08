//! System-memory surfaces and render-target readback.

use super::*;

pub(super) struct PlainSurface {
    pub(super) desc: TextureDesc<TextureFormat>,
    pub(super) guest: u32,
    locked: bool,
}

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [_, width, height, format, pool, out, shared] = s.args::<7>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    if shared != 0 || !matches!(pool, 0 | SYSTEM_MEMORY_POOL | 3) || width == 0 || height == 0 {
        return ret(INVALID_CALL);
    }
    if pool != SYSTEM_MEMORY_POOL || width.max(height) > device(s)?.renderer.capabilities().max_texture_dimension_2d {
        return ret(NOT_AVAILABLE);
    }
    let format = match ColorFormat::try_from(format) {
        Ok(ColorFormat::A8R8G8B8) => TextureFormat::A8R8G8B8,
        Ok(ColorFormat::X8R8G8B8) => TextureFormat::X8R8G8B8,
        Err(_) => return ret(NOT_AVAILABLE),
    };
    let desc = TextureDesc { width, height, format };
    let Some(size) = texture_transfer::layout(desc).size() else {
        return ret(E_OUTOFMEMORY);
    };
    let Some(guest) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, size, true) else {
        return ret(E_OUTOFMEMORY);
    };
    let surface = PlainSurface {
        desc,
        guest,
        locked: false,
    };
    out_surface(s, out, s.this_obj()?, Surface::Plain(surface))
}

pub(super) fn lock(s: &mut Session, owner: u32, id: u32, out: u32, rect: u32, flags: u32) -> ApiResult {
    let Some(Surface::Plain(surface)) = s.host.d3d9_devices.get_mut(&owner).unwrap().surfaces.get_mut(&id) else {
        return ret(INVALID_CALL);
    };
    if out == 0 || surface.locked || flags & !(LOCK_READ_ONLY | texture_transfer::NO_SYS_LOCK) != 0 {
        return ret(INVALID_CALL);
    }
    let Some(rect) = texture_transfer::read_rect(&s.mem, rect, surface.desc)? else {
        return ret(INVALID_CALL);
    };
    let layout = texture_transfer::layout(surface.desc);
    let guest = surface.guest + layout.offset(rect.left, rect.top);
    s.mem.write_u32(out, layout.pitch)?;
    s.mem.write_u32(out + 4, guest)?;
    surface.locked = true;
    ret(S_OK)
}

pub(super) fn unlock(s: &mut Session, owner: u32, id: u32) -> ApiResult {
    let Some(Surface::Plain(surface)) = s.host.d3d9_devices.get_mut(&owner).unwrap().surfaces.get_mut(&id) else {
        return ret(INVALID_CALL);
    };
    if !surface.locked {
        return ret(INVALID_CALL);
    }
    surface.locked = false;
    ret(S_OK)
}

pub(super) fn get_render_target_data(s: &mut Session) -> ApiResult {
    let [_, source, destination] = s.args::<3>()?;
    let (Some(source), Some(destination)) = (s.obj_of(source), s.obj_of(destination)) else {
        return ret(INVALID_CALL);
    };
    let owner = s.this_obj()?;
    let d = &s.host.d3d9_devices[&owner];
    let Some(Surface::Color(target)) = d.surfaces.get(&source) else {
        return ret(INVALID_CALL);
    };
    let (desc, guest, texture) = match d.surfaces.get(&destination) {
        Some(Surface::Plain(surface)) if !surface.locked => (surface.desc, surface.guest, None),
        Some(Surface::TextureLevel(texture)) => {
            let resource = &d.textures[texture];
            let TextureStorage::SystemMemory(desc) = resource.storage else {
                return ret(INVALID_CALL);
            };
            if resource.lock.is_some() {
                return ret(INVALID_CALL);
            }
            (desc, resource.guest.unwrap(), Some(*texture))
        }
        _ => return ret(INVALID_CALL),
    };
    let source_desc = target.desc();
    if (source_desc.width, source_desc.height, source_desc.format as u32)
        != (desc.width, desc.height, desc.format as u32)
    {
        return ret(INVALID_CALL);
    }
    let data = match d.renderer.read_render_target_bgra(target) {
        Ok(data) => data,
        Err(err) => return status(Err(err)),
    };
    s.mem.write(guest, &data)?;
    if let Some(texture) = texture {
        let resource = s
            .host
            .d3d9_devices
            .get_mut(&owner)
            .unwrap()
            .textures
            .get_mut(&texture)
            .unwrap();
        texture_transfer::mark_dirty(resource, texture_transfer::full_rect(desc));
    }
    ret(S_OK)
}
