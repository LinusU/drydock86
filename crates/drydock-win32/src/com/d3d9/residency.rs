//! GPU residency for resources backed by D3DPOOL_MANAGED guest memory.

use super::*;
use d3d9_wgpu::Filter;

pub(super) fn buffer_is_resident(buffer: &Buffer) -> bool {
    match &buffer.raw {
        BufferType::Vertex { buffer, .. } => buffer.is_some(),
        BufferType::Index { buffer, .. } => buffer.is_some(),
    }
}

fn evict_buffer(buffer: &mut Buffer) {
    match &mut buffer.raw {
        BufferType::Vertex { buffer, .. } => *buffer = None,
        BufferType::Index { buffer, .. } => *buffer = None,
    }
    buffer.initial_upload_done = false;
}

pub(super) fn ensure_buffer(mem: &AddressSpace, renderer: &d3d9_wgpu::Device, buffer: &mut Buffer) -> ApiResult {
    if buffer_is_resident(buffer) {
        return ret(S_OK);
    }
    match &mut buffer.raw {
        BufferType::Vertex { buffer: gpu, .. } => {
            *gpu = match renderer.create_vertex_buffer(u64::from(buffer.size).next_multiple_of(4)) {
                Ok(buffer) => Some(buffer),
                Err(err) => return status(Err(err)),
            };
        }
        BufferType::Index { buffer: gpu, format } => {
            *gpu = match renderer.create_index_buffer(buffer.size, *format) {
                Ok(buffer) => Some(buffer),
                Err(err) => return status(Err(err)),
            };
        }
    }

    match upload_buffer_range(mem, renderer, buffer, 0..buffer.size) {
        Ok(ApiRet::Ret(S_OK)) => {
            buffer.initial_upload_done = true;
            ret(S_OK)
        }
        failure => {
            evict_buffer(buffer);
            failure
        }
    }
}

pub(super) fn ensure_texture(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &mut TextureResource,
) -> ApiResult {
    if resource.volume.is_some() {
        return volume_texture::ensure(mem, renderer, resource);
    }
    if resource.pool == SYSTEM_MEMORY_POOL && resource.sampling_copy.is_none() {
        return texture_transfer::create_sampling_copy(mem, renderer, resource);
    }
    let TextureStorage::Managed { desc, resident: None } = resource.storage else {
        return ret(S_OK);
    };
    let texture = if resource.cube_dirty.is_some() {
        cube_texture::allocate(renderer, desc, resource.level_count(), resource.usage)
    } else if resource.usage & AUTOGEN_MIPMAP != 0
        && let Ok(format) = ColorFormat::try_from(desc.format as u32)
    {
        renderer.create_autogen_texture(TextureDesc {
            width: desc.width,
            height: desc.height,
            format,
        })
    } else {
        renderer.create_mip_texture(desc, resource.level_count())
    };
    let texture = match texture {
        Ok(texture) => texture,
        Err(err) => return status(Err(err)),
    };
    texture.set_lod(resource.lod);
    texture.set_autogen_filter(if resource.autogen_filter == 1 {
        Filter::Point
    } else {
        Filter::Linear
    });
    if resource.guest.is_some() {
        for mip in 0..resource.subresource_count() {
            let level = match resource.texture_level(&texture, mip) {
                Ok(level) => level,
                Err(err) => return status(Err(err)),
            };
            let rect = texture_transfer::full_rect(level.desc());
            match texture_transfer::upload_level(mem, renderer, resource, mip, &level, rect)? {
                ApiRet::Ret(S_OK) => (),
                failure => return Ok(failure),
            }
        }
    }
    resource.storage = TextureStorage::Managed {
        desc,
        resident: Some(texture),
    };
    resource.clear_dirty();
    ret(S_OK)
}

pub(super) fn evict_managed_resources(s: &mut Session) -> ApiResult {
    let d = device(s)?;
    d.managed_bindings_evicted = true;
    for (stage, id) in d.texture_bindings.iter().enumerate() {
        if id.is_some_and(|id| d.textures[&id].pool == MANAGED_POOL)
            && let Err(err) = d.renderer.set_texture(stage as u32, None)
        {
            return status(Err(err));
        }
    }
    for (slot, binding) in d.streams.iter().enumerate() {
        if binding.is_some_and(|binding| d.buffers[&binding.id].pool == MANAGED_POOL)
            && let Err(err) = d.renderer.set_stream_source(slot as u32, None, 0, 0)
        {
            return status(Err(err));
        }
    }
    if d.index_id.is_some_and(|id| d.buffers[&id].pool == MANAGED_POOL)
        && let Err(err) = d.renderer.set_indices(None)
    {
        return status(Err(err));
    }

    for resource in d.textures.values_mut() {
        if let TextureStorage::Managed { resident, .. } = &mut resource.storage {
            *resident = None;
        }
    }
    for buffer in d.buffers.values_mut().filter(|buffer| buffer.pool == MANAGED_POOL) {
        evict_buffer(buffer);
    }
    ret(S_OK)
}

pub(super) fn prepare_draw(mem: &AddressSpace, d: &mut Device) -> ApiResult {
    if surface_readback::bound_depth_locked(d) {
        return ret(INVALID_CALL);
    }
    if !d.managed_bindings_evicted {
        return ret(S_OK);
    }
    for (stage, id) in d.texture_bindings.iter().enumerate() {
        let Some(resource) = id
            .and_then(|id| d.textures.get_mut(&id))
            .filter(|r| r.pool == MANAGED_POOL)
        else {
            continue;
        };
        match ensure_texture(mem, &d.renderer, resource)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        if let Err(err) = d.renderer.set_texture(stage as u32, resource.gpu()) {
            return status(Err(err));
        }
    }

    for (slot, binding) in d.streams.iter().enumerate() {
        let Some(binding) = binding else { continue };
        let resource = d.buffers.get_mut(&binding.id).unwrap();
        if resource.pool != MANAGED_POOL {
            continue;
        }
        match ensure_buffer(mem, &d.renderer, resource)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        let BufferType::Vertex { buffer, .. } = &resource.raw else {
            unreachable!()
        };
        if let Err(err) =
            d.renderer
                .set_stream_source(slot as u32, buffer.as_ref(), u64::from(binding.offset), binding.stride)
        {
            return status(Err(err));
        }
    }

    if let Some(resource) = d
        .index_id
        .and_then(|id| d.buffers.get_mut(&id))
        .filter(|b| b.pool == MANAGED_POOL)
    {
        match ensure_buffer(mem, &d.renderer, resource)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
        let BufferType::Index { buffer, .. } = &resource.raw else {
            unreachable!()
        };
        if let Err(err) = d.renderer.set_indices(buffer.as_ref()) {
            return status(Err(err));
        }
    }
    d.managed_bindings_evicted = false;
    ret(S_OK)
}
