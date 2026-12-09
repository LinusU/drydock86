//! CPU texture levels and transfers to sampled GPU resources.

use super::*;
use drydock_core::mem::AddressSpace;

const DEFAULT_POOL: u32 = 0;
const NO_DIRTY_UPDATE: u32 = 0x8000;
pub(super) const NO_SYS_LOCK: u32 = 0x800;

pub(super) struct TextureLock {
    rect: Rect,
    flags: u32,
    dc: Option<TextureDc>,
}

#[derive(Clone, Copy)]
struct TextureDc {
    owner: u32,
    handle: u32,
    staging: u32,
}

pub(super) struct Layout {
    block_width: u32,
    block_height: u32,
    block_bytes: u32,
    pub(super) pitch: u32,
    rows: u32,
}

impl Layout {
    pub(super) fn size(&self) -> Option<u32> {
        self.pitch.checked_mul(self.rows)
    }

    pub(super) fn offset(&self, x: i32, y: i32) -> u32 {
        y as u32 / self.block_height * self.pitch + x as u32 / self.block_width * self.block_bytes
    }

    pub(super) fn aligned(&self, rect: Rect, desc: TextureDesc<TextureFormat>) -> bool {
        (rect.left as u32).is_multiple_of(self.block_width)
            && (rect.top as u32).is_multiple_of(self.block_height)
            && (rect.right as u32 == desc.width || (rect.right as u32).is_multiple_of(self.block_width))
            && (rect.bottom as u32 == desc.height || (rect.bottom as u32).is_multiple_of(self.block_height))
    }
}

pub(super) fn layout(desc: TextureDesc<TextureFormat>) -> Layout {
    let [block_width, block_height] = desc.format.block_extent();
    let block_bytes = desc.format.bytes_per_block();
    Layout {
        block_width,
        block_height,
        block_bytes,
        pitch: desc.width.div_ceil(block_width) * block_bytes,
        rows: desc.height.div_ceil(block_height),
    }
}

pub(super) fn mip_layout(desc: TextureDesc<TextureFormat>, count: u32) -> Option<(Vec<u32>, u32)> {
    let mut offsets = Vec::with_capacity(count as usize);
    let mut size = 0u32;
    for level in 0..count {
        offsets.push(size);
        size = size.checked_add(layout(desc.mip_level(level)).size()?)?;
    }
    Some((offsets, size))
}

pub(super) fn full_rect<F>(desc: TextureDesc<F>) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right: desc.width as i32,
        bottom: desc.height as i32,
    }
}

pub(super) fn read_rect<F>(
    mem: &AddressSpace,
    ptr: u32,
    desc: TextureDesc<F>,
) -> Result<Option<Rect>, ApiError> {
    if ptr == 0 {
        return Ok(Some(full_rect(desc)));
    }
    let rect = read_rect_fields(mem, ptr)?;
    Ok(in_bounds(rect, desc).then_some(rect))
}

fn read_rect_fields(mem: &AddressSpace, ptr: u32) -> Result<Rect, ApiError> {
    let bytes = mem.slice(ptr, 16)?;
    let at = |i| i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    Ok(Rect {
        left: at(0),
        top: at(4),
        right: at(8),
        bottom: at(12),
    })
}

fn in_bounds<F>(rect: Rect, desc: TextureDesc<F>) -> bool {
    rect.left >= 0
        && rect.top >= 0
        && rect.left < rect.right
        && rect.top < rect.bottom
        && rect.right <= desc.width as i32
        && rect.bottom <= desc.height as i32
}

pub(super) fn lock_texture_level(s: &mut Session, owner: u32, id: u32, level: u32, out: u32, rect: u32, flags: u32) -> ApiResult {
    let resource = &s.host.d3d9_devices[&owner].textures[&id];
    let dynamic = resource.usage & DYNAMIC_TEXTURE != 0;
    // A full managed texture lock accepts DISCARD as an ordinary writable lock.
    let can_discard = dynamic || resource.pool == MANAGED_POOL;
    if out == 0
        || level >= resource.subresource_count()
        || !(dynamic || matches!(resource.pool, MANAGED_POOL | SYSTEM_MEMORY_POOL | SCRATCH_POOL))
        || resource.locks.contains_key(&level)
        || flags & !(LOCK_READ_ONLY | NO_SYS_LOCK | NO_DIRTY_UPDATE | LOCK_DISCARD) != 0
        || (flags & LOCK_DISCARD != 0 && (!can_discard || !level.is_multiple_of(resource.level_count()) || rect != 0 || flags & LOCK_READ_ONLY != 0))
    {
        return ret(INVALID_CALL);
    }
    let desc = resource.subresource_desc(level);
    let layout = layout(desc);
    let rect = if resource.pool == SYSTEM_MEMORY_POOL && rect != 0 && desc.format.block_extent() == [1, 1] {
        // System-memory locks tolerate out-of-bounds requests. Keep the
        // guest pointer within the level and the dirty area within its extent.
        let rect = read_rect_fields(&s.mem, rect)?;
        let area = full_rect(desc);
        Rect {
            left: rect.left.clamp(0, area.right),
            top: rect.top.clamp(0, area.bottom),
            right: rect.right.clamp(0, area.right),
            bottom: rect.bottom.clamp(0, area.bottom),
        }
    } else {
        let Some(rect) = read_rect(&s.mem, rect, desc)? else {
            return ret(INVALID_CALL);
        };
        rect
    };
    if !layout.aligned(rect, desc) {
        return ret(INVALID_CALL);
    }
    let resource = s.host.d3d9_devices.get_mut(&owner).unwrap().textures.get_mut(&id).unwrap();
    if resource.guest.is_none() {
        let Some(ptr) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, resource.guest_bytes, true) else {
            return ret(E_OUTOFMEMORY);
        };
        resource.guest = Some(ptr);
    }
    let guest = resource.guest_level(level).unwrap();
    let x = rect.left.min(desc.width as i32 - 1);
    let y = rect.top.min(desc.height as i32 - 1);
    s.mem.write_u32(out, layout.pitch)?;
    s.mem.write_u32(out + 4, guest + layout.offset(x, y))?;
    resource.locks.insert(level, TextureLock { rect, flags, dc: None });
    ret(S_OK)
}

pub(super) fn surface_get_dc(s: &mut Session) -> ApiResult {
    let [_, out] = s.args::<2>()?;
    let surface = s.this_obj()?;
    let Some(ComKind::D3D9Surface { device: owner, .. }) = s.com_obj(surface).map(|object| object.kind.clone()) else {
        return ret(INVALID_CALL);
    };
    let d = &s.host.d3d9_devices[&owner];
    let Some(&Surface::TextureLevel(id, level)) = d.surfaces.get(&surface) else {
        return ret(INVALID_CALL);
    };
    let resource = &d.textures[&id];
    let desc = resource.subresource_desc(level);
    if out == 0 || !resource.locks.is_empty()
        || !matches!(resource.pool, SYSTEM_MEMORY_POOL | MANAGED_POOL)
    {
        return ret(INVALID_CALL);
    }
    let format = match desc.format {
        TextureFormat::X8R8G8B8 => Fmt::Xrgb8888,
        TextureFormat::R5G6B5 => Fmt::Rgb565,
        TextureFormat::X1R5G5B5 => Fmt::Xrgb1555,
        _ => return ret(INVALID_CALL),
    };
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let resource = d.textures.get_mut(&id).unwrap();
    if resource.guest.is_none() {
        let Some(guest) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, resource.guest_bytes, true) else {
            return ret(E_OUTOFMEMORY);
        };
        resource.guest = Some(guest);
    }
    let guest = resource.guest_level(level).unwrap();
    let Ok(staging) = s.alloc_surface(desc.width, desc.height, format, false, 0) else {
        return ret(E_OUTOFMEMORY);
    };
    let layout = layout(desc);
    let result = (|| {
        for y in 0..desc.height {
            let from = guest + y * layout.pitch;
            let to = s.display.surfaces[&staging].row_addr(y);
            let row = s.mem.read_vec(from, layout.pitch)?;
            s.mem.write(to, &row)?;
        }
        Ok::<(), ApiError>(())
    })();
    if let Err(err) = result {
        s.free_surface(staging);
        return Err(err);
    }

    let handle = crate::dll::gdi32::create_dc(s, crate::dll::gdi32::DcTarget::Surface(staging));
    s.display.surfaces.get_mut(&staging).unwrap().dcs += 1;
    let dc = TextureDc { owner: surface, handle, staging };
    if let Err(err) = s.mem.write_u32(out, handle) {
        free_texture_dc(s, dc);
        return Err(err.into());
    }
    s.host.d3d9_devices.get_mut(&owner).unwrap().textures.get_mut(&id).unwrap().locks.insert(
        level, TextureLock { rect: full_rect(desc), flags: 0, dc: Some(dc) },
    );
    ret(S_OK)
}

pub(super) fn surface_release_dc(s: &mut Session) -> ApiResult {
    let [_, handle] = s.args::<2>()?;
    let surface = s.this_obj()?;
    let Some(ComKind::D3D9Surface { device: owner, .. }) = s.com_obj(surface).map(|object| object.kind.clone()) else {
        return ret(INVALID_CALL);
    };
    let d = &s.host.d3d9_devices[&owner];
    let Some(&Surface::TextureLevel(id, level)) = d.surfaces.get(&surface) else {
        return ret(INVALID_CALL);
    };
    let resource = &d.textures[&id];
    let Some(dc) = resource.locks.get(&level).and_then(|lock| lock.dc)
        .filter(|dc| dc.owner == surface && dc.handle == handle)
    else {
        return ret(INVALID_CALL);
    };
    let desc = resource.subresource_desc(level);
    let layout = layout(desc);
    let guest = resource.guest_level(level).unwrap();
    for y in 0..desc.height {
        let from = s.display.surfaces[&dc.staging].row_addr(y);
        let row = s.mem.read_vec(from, layout.pitch)?;
        s.mem.write(guest + y * layout.pitch, &row)?;
    }
    let lock = s.host.d3d9_devices.get_mut(&owner).unwrap().textures
        .get_mut(&id).unwrap().locks.get_mut(&level).unwrap();
    lock.dc = None;
    free_texture_dc(s, dc);
    unlock_texture_level(s, owner, id, level)
}

fn free_texture_dc(s: &mut Session, dc: TextureDc) {
    crate::dll::gdi32::release_dc_handle(s, dc.handle);
    s.free_surface(dc.staging);
}

pub(super) fn close_surface_dc(s: &mut Session, owner: u32, surface: u32) {
    let Some(d) = s.host.d3d9_devices.get_mut(&owner) else {
        return;
    };
    let Some(&Surface::TextureLevel(id, level)) = d.surfaces.get(&surface) else {
        return;
    };
    let resource = d.textures.get_mut(&id).unwrap();
    if let Some(dc) = resource.locks.get(&level).and_then(|lock| lock.dc).filter(|dc| dc.owner == surface) {
        resource.locks.remove(&level);
        free_texture_dc(s, dc);
    }
}

pub(super) fn upload_level(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &TextureResource,
    source_level: u32,
    texture: &Texture,
    rect: Rect,
) -> ApiResult {
    let layout = layout(resource.subresource_desc(source_level));
    let offset = layout.offset(rect.left, rect.top);
    let data = mem.slice(resource.guest_level(source_level).unwrap() + offset, layout.size().unwrap() - offset)?;
    status(renderer.write_texture_region(texture, rect, layout.pitch, data))
}

pub(super) fn create_sampling_copy(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &mut TextureResource,
) -> ApiResult {
    if !resource.locks.is_empty() {
        return ret(INVALID_CALL);
    }
    let desc = resource.desc();
    let texture = match if resource.cube_dirty.is_some() {
        cube_texture::allocate(renderer, desc, resource.level_count(), 0)
    } else {
        renderer.create_mip_texture(desc, resource.level_count())
    } {
        Ok(texture) => texture,
        Err(err) => return status(Err(err)),
    };
    for mip in 0..resource.subresource_count() {
        let level = resource.texture_level(&texture, mip).unwrap();
        match upload_level(mem, renderer, resource, mip, &level, full_rect(level.desc()))? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
    }
    resource.sampling_copy = Some(texture);
    ret(S_OK)
}

pub(super) fn refresh_sampling_copy(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &TextureResource,
    mip: u32,
    rect: Rect,
) -> ApiResult {
    if let Some(texture) = &resource.sampling_copy {
        let level = resource.texture_level(texture, mip).unwrap();
        return upload_level(mem, renderer, resource, mip, &level, rect);
    }
    ret(S_OK)
}

pub(super) fn unlock_texture_level(s: &mut Session, owner: u32, id: u32, level: u32) -> ApiResult {
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let resource = d.textures.get_mut(&id).unwrap();
    let Some(&TextureLock { flags, rect, dc: None }) = resource.locks.get(&level) else {
        return ret(INVALID_CALL);
    };
    let face = level / resource.level_count();
    let mip = level % resource.level_count();
    if flags & LOCK_READ_ONLY == 0 && rect.left < rect.right && rect.top < rect.bottom {
        if let Some(texture) = resource.gpu()
            .filter(|_| resource.pool != MANAGED_POOL || flags & NO_DIRTY_UPDATE == 0)
        {
            let desc = resource.desc();
            // The whole chain is contiguous in guest memory. Some D3D9
            // applications update it through a single full level-zero lock.
            let count = if mip == 0 && resource.pool == MANAGED_POOL && rect == full_rect(desc) {
                resource.level_count()
            } else {
                1
            };
            for mip in level..level + count {
                if mip != level && resource.locks.contains_key(&mip) {
                    continue;
                }
                let destination = resource.texture_level(texture, mip).unwrap();
                let rect = if mip == level { rect } else { full_rect(resource.subresource_desc(mip)) };
                match upload_level(&s.mem, &d.renderer, resource, mip, &destination, rect)? {
                    ApiRet::Ret(S_OK) => (),
                    failure => return Ok(failure),
                }
            }
        } else if resource.pool == SYSTEM_MEMORY_POOL {
            match refresh_sampling_copy(&s.mem, &d.renderer, resource, level, rect)? {
                ApiRet::Ret(S_OK) => (),
                failure => return Ok(failure),
            }
            if mip == 0 && flags & NO_DIRTY_UPDATE == 0 {
                mark_face_dirty(resource, face, rect);
            }
        }
    }
    resource.locks.remove(&level);
    flush_managed_dirty(&s.mem, &d.renderer, resource)
}

fn flush_managed_dirty(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &mut TextureResource,
) -> ApiResult {
    if resource.pool != MANAGED_POOL || !resource.locks.is_empty()
        || (0..resource.faces()).all(|face| resource.dirty_face(face).is_empty())
    {
        return ret(S_OK);
    }
    if let Some(texture) = resource.gpu()
        && resource.guest.is_some()
    {
        for subresource in 0..resource.subresource_count() {
            let level = resource.texture_level(texture, subresource).unwrap();
            let face = subresource / resource.level_count();
            let mip = subresource % resource.level_count();
            for &rect in resource.dirty_face(face) {
                let rect = scale_dirty(rect, mip, level.desc());
                if rect.left < rect.right && rect.top < rect.bottom {
                    match upload_level(mem, renderer, resource, subresource, &level, rect)? {
                        ApiRet::Ret(S_OK) => (),
                        failure => return Ok(failure),
                    }
                }
            }
        }
    }
    resource.clear_dirty();
    ret(S_OK)
}

pub(super) fn mark_dirty(resource: &mut TextureResource, rect: Rect) {
    mark_face_dirty(resource, 0, rect);
}

fn mark_face_dirty(resource: &mut TextureResource, face: u32, rect: Rect) {
    let full = full_rect(resource.desc());
    let dirty = resource.dirty_face_mut(face);
    if rect == full {
        dirty.clear();
        dirty.push(full);
    } else if !dirty.contains(&full) && !dirty.contains(&rect) {
        dirty.push(rect);
    }
}

pub(super) fn add_dirty_rect(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    add_dirty_face_rect(s, 0, ptr)
}

pub(super) fn add_dirty_face_rect(s: &mut Session, face: u32, ptr: u32) -> ApiResult {
    let (owner, id) = this_texture(s)?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let resource = d.textures.get_mut(&id).unwrap();
    let desc = resource.desc();
    let Some(rect) = read_rect(&s.mem, ptr, desc)? else {
        return ret(INVALID_CALL);
    };
    if matches!(resource.pool, SYSTEM_MEMORY_POOL | MANAGED_POOL) {
        mark_face_dirty(resource, face, scale_dirty(rect, 0, desc));
        flush_managed_dirty(&s.mem, &d.renderer, resource)
    } else {
        // A default-pool texture has no dirty-region tracking.
        ret(S_OK)
    }
}

pub(super) fn update_formats_compatible(source: TextureFormat, destination: TextureFormat) -> bool {
    use TextureFormat::*;
    source == destination || matches!((source, destination),
        (A8R8G8B8 | X8R8G8B8, A8R8G8B8 | X8R8G8B8 | R5G6B5 | R32F))
}

fn transfer_pair(device: &Device, source: u32, destination: u32) -> Option<(&TextureResource, &Texture)> {
    let from = device.textures.get(&source)?;
    let to = device.textures.get(&destination)?;
    if from.pool != SYSTEM_MEMORY_POOL
        || to.pool != DEFAULT_POOL
        || from.faces() != to.faces()
        || !from.locks.is_empty()
        || !to.locks.is_empty()
        || !update_formats_compatible(from.desc().format, to.desc().format)
    {
        return None;
    }
    Some((from, to.gpu()?))
}

fn scale_dirty(rect: Rect, level: u32, desc: TextureDesc<TextureFormat>) -> Rect {
    let [bw, bh] = desc.format.block_extent();
    let shift = 1u32 << level;
    Rect {
        left: (rect.left as u32 / shift / bw * bw) as i32,
        top: (rect.top as u32 / shift / bh * bh) as i32,
        right: ((rect.right as u32).div_ceil(shift).next_multiple_of(bw).min(desc.width)) as i32,
        bottom: ((rect.bottom as u32).div_ceil(shift).next_multiple_of(bh).min(desc.height)) as i32,
    }
}

pub(super) fn rgb565(red: u8, green: u8, blue: u8) -> u16 {
    (u16::from(red >> 3) << 11) | (u16::from(green >> 2) << 5) | u16::from(blue >> 3)
}

pub(super) fn convert_update_row(format: TextureFormat, row: &[u8], output: &mut Vec<u8>) {
    for &[blue, green, red, _] in row.as_chunks::<4>().0 {
        match format {
            TextureFormat::R5G6B5 => output.extend_from_slice(&rgb565(red, green, blue).to_le_bytes()),
            TextureFormat::R32F => output.extend_from_slice(&(f32::from(red) / 255.0).to_le_bytes()),
            _ => output.extend_from_slice(&[blue, green, red, 255]),
        }
    }
}

fn transfer_level(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    from: &TextureResource,
    mip: u32,
    to: &Texture,
    rect: Rect,
) -> ApiResult {
    use TextureFormat::*;
    let src = from.subresource_desc(mip);
    let dst = to.desc();
    if src.format == dst.format || dst.format == X8R8G8B8 {
        return upload_level(mem, renderer, from, mip, to, rect);
    }

    let layout = layout(src);
    let width = (rect.right - rect.left) as u32;
    let height = (rect.bottom - rect.top) as u32;
    let pitch = width * dst.format.bytes_per_block();
    let mut converted = Vec::with_capacity(pitch as usize * height as usize);
    let base = from.guest_level(mip).unwrap();
    for y in rect.top..rect.bottom {
        let row = mem.slice(base + layout.offset(rect.left, y), width * 4)?;
        convert_update_row(dst.format, row, &mut converted);
    }
    status(renderer.write_texture_region(to, rect, pitch, &converted))
}

pub(super) fn update_texture(s: &mut Session) -> ApiResult {
    let [_, source, destination] = s.args::<3>()?;
    let (Some(source), Some(destination)) = (s.obj_of(source), s.obj_of(destination)) else {
        return ret(INVALID_CALL);
    };
    let owner = s.this_obj()?;
    let device = &s.host.d3d9_devices[&owner];
    if [source, destination].into_iter().any(|id| device.textures.get(&id).is_some_and(|resource| resource.volume.is_some())) {
        return volume_texture::update(s, owner, source, destination);
    }
    let Some((from, to)) = transfer_pair(device, source, destination) else {
        return ret(INVALID_CALL);
    };
    let max_dimension = |desc: TextureDesc<TextureFormat>| desc.width.max(desc.height);
    let destination_desc = to.desc();
    let first = (0..from.level_count())
        .find(|&level| max_dimension(from.desc().mip_level(level)) <= max_dimension(destination_desc));
    let Some(first) = first else {
        return ret(INVALID_CALL);
    };
    let destination_levels = device.textures[&destination].level_count();
    let levels = destination_levels.min(from.level_count() - first);
    for mip in 0..levels {
        let src = from.desc().mip_level(first + mip);
        let dst = to.desc().mip_level(mip);
        if src.format.block_extent() != [1, 1] && (src.width, src.height) != (dst.width, dst.height) {
            return ret(INVALID_CALL);
        }
    }
    let destination_resource = &device.textures[&destination];
    for face in 0..from.faces() {
        for mip in 0..levels {
            let dest_index = face * destination_levels + mip;
            let destination = destination_resource.texture_level(to, dest_index).unwrap();
            let source_level = first + mip;
            let source_index = face * from.level_count() + source_level;
            let src = from.subresource_desc(source_index);
            let dst = destination.desc();
            for &rect in from.dirty_face(face) {
                let mut rect = scale_dirty(rect, source_level, src);
                rect.right = rect.right.min(dst.width as i32);
                rect.bottom = rect.bottom.min(dst.height as i32);
                if rect.left < rect.right && rect.top < rect.bottom {
                    match transfer_level(&s.mem, &device.renderer, from, source_index, &destination, rect)? {
                        ApiRet::Ret(S_OK) => (),
                        failure => return Ok(failure),
                    }
                }
            }
        }
    }
    s.host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .textures
        .get_mut(&source)
        .unwrap()
        .clear_dirty();
    ret(S_OK)
}

fn cpu_surface(device: &Device, id: u32, pool: u32) -> Option<(TextureDesc<TextureFormat>, u32)> {
    match device.surfaces.get(&id)? {
        Surface::Plain(surface) => surface.unlocked_memory(pool),
        Surface::TextureLevel(id, level) if pool == SYSTEM_MEMORY_POOL => {
            let resource = device.textures.get(id)?;
            (resource.pool == pool && !resource.locks.contains_key(level))
                .then(|| (resource.subresource_desc(*level), resource.guest_level(*level).unwrap()))
        }
        _ => None,
    }
}

fn copy_plain_rect(
    mem: &mut AddressSpace,
    source: u32,
    source_layout: &Layout,
    source_rect: Rect,
    destination: u32,
    destination_layout: &Layout,
    destination_rect: Rect,
) -> ApiResult {
    let row_bytes = ((source_rect.right - source_rect.left) as u32)
        .div_ceil(source_layout.block_width) * source_layout.block_bytes;
    let height = (source_rect.bottom - source_rect.top) as u32;
    for row in (0..height).step_by(source_layout.block_height as usize) {
        let from = source + source_layout.offset(source_rect.left, source_rect.top + row as i32);
        let to = destination + destination_layout.offset(destination_rect.left, destination_rect.top + row as i32);
        let data = mem.read_vec(from, row_bytes)?;
        mem.write(to, &data)?;
    }
    ret(S_OK)
}

pub(super) fn update_surface(s: &mut Session) -> ApiResult {
    let [_, source, rect, destination, point] = s.args::<5>()?;
    let (Some(source), Some(destination)) = (s.obj_of(source), s.obj_of(destination)) else {
        return ret(INVALID_CALL);
    };
    let owner = s.this_obj()?;
    let device = &s.host.d3d9_devices[&owner];
    let Some((source_desc, guest)) = cpu_surface(device, source, SYSTEM_MEMORY_POOL) else {
        return ret(INVALID_CALL);
    };
    let Some(rect) = read_rect(&s.mem, rect, source_desc)? else {
        return ret(INVALID_CALL);
    };
    let (x, y) = if point == 0 {
        (0, 0)
    } else {
        let point = s.mem.slice(point, 8)?;
        (
            i32::from_le_bytes(point[..4].try_into().unwrap()),
            i32::from_le_bytes(point[4..].try_into().unwrap()),
        )
    };
    let target = Rect {
        left: x,
        top: y,
        right: x.saturating_add(rect.right - rect.left),
        bottom: y.saturating_add(rect.bottom - rect.top),
    };
    let source_layout = layout(source_desc);
    if !source_layout.aligned(rect, source_desc) {
        return ret(INVALID_CALL);
    }
    if let Some((desc, dest_guest)) = cpu_surface(device, destination, DEFAULT_POOL) {
        let dest_layout = layout(desc);
        if source_desc.format != desc.format || !in_bounds(target, desc) || !dest_layout.aligned(target, desc) {
            return ret(INVALID_CALL);
        }
        return copy_plain_rect(&mut s.mem, guest, &source_layout, rect, dest_guest, &dest_layout, target);
    }
    let texture = match device.surfaces.get(&destination) {
        Some(Surface::Color(target)) if !device.target_locks.contains_key(&destination) => target.as_texture(),
        Some(Surface::TextureLevel(id, level)) => {
            let resource = &device.textures[id];
            if resource.pool != DEFAULT_POOL || resource.locks.contains_key(level) {
                return ret(INVALID_CALL);
            }
            resource.texture_level(resource.gpu().unwrap(), *level).unwrap()
        }
        _ => return ret(INVALID_CALL),
    };
    if source_desc.format != texture.desc().format || !in_bounds(target, texture.desc()) {
        return ret(INVALID_CALL);
    }
    let offset = source_layout.offset(rect.left, rect.top);
    let data = s.mem.slice(guest + offset, source_layout.size().unwrap() - offset)?;
    status(device.renderer.write_texture_region(&texture, target, source_layout.pitch, data))
}

pub(super) fn stretch_rect(s: &mut Session) -> ApiResult {
    let [_, source, source_rect, destination, dest_rect, filter] = s.args::<6>()?;
    let (Some(source), Some(destination)) = (s.obj_of(source), s.obj_of(destination)) else {
        return ret(INVALID_CALL);
    };
    let filter = match filter {
        0 | 1 => d3d9_wgpu::Filter::Point,
        2 => d3d9_wgpu::Filter::Linear,
        _ => return ret(INVALID_CALL),
    };
    let owner = s.this_obj()?;
    let device = &s.host.d3d9_devices[&owner];
    if source == destination || device.target_locks.contains_key(&source) || device.target_locks.contains_key(&destination) {
        return ret(INVALID_CALL);
    }
    if let (Some(Surface::Depth(source)), Some(Surface::Depth(target))) =
        (device.surfaces.get(&source), device.surfaces.get(&destination))
    {
        let desc = source.desc();
        let full = Rect { left: 0, top: 0, right: desc.width as i32, bottom: desc.height as i32 };
        if (source_rect != 0 && read_rect_fields(&s.mem, source_rect)? != full)
            || (dest_rect != 0 && read_rect_fields(&s.mem, dest_rect)? != full)
        {
            return ret(INVALID_CALL);
        }
        return status(device.renderer.copy_depth_surface(source, target));
    }
    let plain = cpu_surface(device, source, DEFAULT_POOL);
    if let Some((dest_desc, dest_guest)) = cpu_surface(device, destination, DEFAULT_POOL) {
        let Some((source_desc, source_guest)) = plain else {
            return ret(INVALID_CALL);
        };
        let (Some(src), Some(dst)) = (read_rect(&s.mem, source_rect, source_desc)?, read_rect(&s.mem, dest_rect, dest_desc)?) else {
            return ret(INVALID_CALL);
        };
        let src_layout = layout(source_desc);
        let dst_layout = layout(dest_desc);
        if src.right - src.left != dst.right - dst.left || src.bottom - src.top != dst.bottom - dst.top
            || !src_layout.aligned(src, source_desc) || !dst_layout.aligned(dst, dest_desc)
        {
            return ret(INVALID_CALL);
        }
        if source_desc.format == dest_desc.format {
            return copy_plain_rect(&mut s.mem, source_guest, &src_layout, src, dest_guest, &dst_layout, dst);
        }
        if !matches!(source_desc.format, TextureFormat::Yuy2 | TextureFormat::Uyvy)
            || dest_desc.format != TextureFormat::R5G6B5
        {
            return ret(INVALID_CALL);
        }
        let width = (src.right - src.left) as u32;
        let height = (src.bottom - src.top) as u32;
        let offset = src_layout.offset(src.left, src.top);
        let data = s.mem.slice(source_guest + offset, src_layout.size().unwrap() - offset)?;
        let decoded = match d3d9_wgpu::decode_packed_yuv_bgra(source_desc.format, width, height, src_layout.pitch, data) {
            Ok(decoded) => decoded,
            Err(err) => return status(Err(err)),
        };
        let mut packed = Vec::with_capacity(width as usize * 2);
        for (y, row) in decoded.chunks_exact(width as usize * 4).enumerate() {
            packed.clear();
            for &[blue, green, red, _] in row.as_chunks::<4>().0 {
                packed.extend_from_slice(&rgb565(red, green, blue).to_le_bytes());
            }
            s.mem.write(dest_guest + dst_layout.offset(dst.left, dst.top + y as i32), &packed)?;
        }
        return ret(S_OK);
    }

    let Some(Surface::Color(target)) = device.surfaces.get(&destination) else {
        return ret(INVALID_CALL);
    };
    let target = target.clone();
    let Some(dst) = read_rect(&s.mem, dest_rect, target.as_texture().desc())? else {
        return ret(INVALID_CALL);
    };
    let (texture, src) = if let Some(Surface::PlanarYuv(surface)) = device.surfaces.get(&source) {
        if surface.pool != DEFAULT_POOL || surface.locked
            || !matches!(target.desc().format, ColorFormat::A8R8G8B8 | ColorFormat::X8R8G8B8)
        {
            return ret(INVALID_CALL);
        }
        let Some(src) = read_rect(&s.mem, source_rect, surface.desc)? else {
            return ret(INVALID_CALL);
        };
        let TextureDesc { format, width, height } = surface.desc;
        let data = s.mem.slice(surface.guest, surface.size)?;
        let result = (|| {
            let pixels = d3d9_wgpu::decode_planar_yuv_bgra(format, width, height, width, data)?;
            let texture = device.renderer.create_texture(TextureDesc {
                width,
                height,
                format: TextureFormat::X8R8G8B8,
            })?;
            device.renderer.write_texture(&texture, width * 4, &pixels)?;
            Ok(texture)
        })();
        let texture = match result {
            Ok(texture) => texture,
            Err(err) => return status(Err(err)),
        };
        (texture, src)
    } else if let Some((desc, guest)) = plain {
        let Some(src) = read_rect(&s.mem, source_rect, desc)? else {
            return ret(INVALID_CALL);
        };
        let renderer = &device.renderer;
        let texture = match renderer.create_texture(desc) {
            Ok(texture) => texture,
            Err(err) => return status(Err(err)),
        };
        let layout = layout(desc);
        if !layout.aligned(src, desc) {
            return ret(INVALID_CALL);
        }
        let offset = layout.offset(src.left, src.top);
        let data = s.mem.slice(guest + offset, layout.size().unwrap() - offset)?;
        if let Err(err) = renderer.write_texture_region(&texture, src, layout.pitch, data) {
            return status(Err(err));
        }
        (texture, src)
    } else {
        let texture = match device.surfaces.get(&source) {
            Some(Surface::Color(target)) => target.as_texture(),
            Some(Surface::TextureLevel(id, level)) => {
                let resource = &device.textures[id];
                if resource.pool != DEFAULT_POOL || resource.locks.contains_key(level) {
                    return ret(INVALID_CALL);
                }
                resource.texture_level(resource.gpu().unwrap(), *level).unwrap()
            }
            _ => return ret(INVALID_CALL),
        };
        let Some(src) = read_rect(&s.mem, source_rect, texture.desc())? else {
            return ret(INVALID_CALL);
        };
        (texture, src)
    };
    status(super::device(s)?.renderer.stretch_rect(&texture, src, &target, dst, filter))
}
