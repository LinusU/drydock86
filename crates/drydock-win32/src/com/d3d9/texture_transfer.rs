//! CPU texture levels and transfers to sampled GPU resources.

use super::*;
use drydock_core::mem::AddressSpace;

const DEFAULT_POOL: u32 = 0;
const MANAGED_POOL: u32 = 1;
const NO_DIRTY_UPDATE: u32 = 0x8000;
pub(super) const NO_SYS_LOCK: u32 = 0x800;

pub(super) struct TextureLock {
    rect: Rect,
    flags: u32,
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

    fn aligned(&self, rect: Rect, desc: TextureDesc<TextureFormat>) -> bool {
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

pub(super) fn full_rect(desc: TextureDesc<TextureFormat>) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right: desc.width as i32,
        bottom: desc.height as i32,
    }
}

pub(super) fn read_rect(
    mem: &AddressSpace,
    ptr: u32,
    desc: TextureDesc<TextureFormat>,
) -> Result<Option<Rect>, ApiError> {
    if ptr == 0 {
        return Ok(Some(full_rect(desc)));
    }
    let bytes = mem.slice(ptr, 16)?;
    let at = |i| i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let rect = Rect {
        left: at(0),
        top: at(4),
        right: at(8),
        bottom: at(12),
    };
    Ok(in_bounds(rect, desc).then_some(rect))
}

fn in_bounds(rect: Rect, desc: TextureDesc<TextureFormat>) -> bool {
    rect.left >= 0
        && rect.top >= 0
        && rect.left < rect.right
        && rect.top < rect.bottom
        && rect.right <= desc.width as i32
        && rect.bottom <= desc.height as i32
}

pub(super) fn lock_texture_level(s: &mut Session, owner: u32, id: u32, out: u32, rect: u32, flags: u32) -> ApiResult {
    let resource = &s.host.d3d9_devices[&owner].textures[&id];
    let dynamic = resource.usage == DYNAMIC_TEXTURE;
    if out == 0
        || !(dynamic || matches!(resource.pool, MANAGED_POOL | SYSTEM_MEMORY_POOL | SCRATCH_POOL))
        || resource.lock.is_some()
        || flags & !(LOCK_READ_ONLY | NO_SYS_LOCK | NO_DIRTY_UPDATE | LOCK_DISCARD) != 0
        || (flags & NO_DIRTY_UPDATE != 0 && resource.pool != SYSTEM_MEMORY_POOL)
        || (flags & LOCK_DISCARD != 0 && (!dynamic || rect != 0 || flags & LOCK_READ_ONLY != 0))
    {
        return ret(INVALID_CALL);
    }
    let desc = resource.desc();
    let layout = layout(desc);
    let Some(rect) = read_rect(&s.mem, rect, desc)? else {
        return ret(INVALID_CALL);
    };
    if !layout.aligned(rect, desc) {
        return ret(INVALID_CALL);
    }
    let resource = s
        .host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .textures
        .get_mut(&id)
        .unwrap();
    let guest = if let Some(ptr) = resource.guest {
        ptr
    } else {
        let Some(size) = layout.size() else {
            return ret(E_OUTOFMEMORY);
        };
        let Some(ptr) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, size, true) else {
            return ret(E_OUTOFMEMORY);
        };
        resource.guest = Some(ptr);
        ptr
    };
    s.mem.write_u32(out, layout.pitch)?;
    s.mem.write_u32(out + 4, guest + layout.offset(rect.left, rect.top))?;
    resource.lock = Some(TextureLock { rect, flags });
    ret(S_OK)
}

pub(super) fn unlock_texture_level(s: &mut Session, owner: u32, id: u32) -> ApiResult {
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let resource = d.textures.get_mut(&id).unwrap();
    let Some(TextureLock { flags, rect }) = resource.lock else {
        return ret(INVALID_CALL);
    };
    if flags & LOCK_READ_ONLY == 0 {
        if let Some(texture) = resource.gpu() {
            let layout = layout(resource.desc());
            let offset = layout.offset(rect.left, rect.top);
            let data = s
                .mem
                .slice(resource.guest.unwrap() + offset, layout.size().unwrap() - offset)?;
            if let Err(err) = d.renderer.write_texture_region(texture, rect, layout.pitch, data) {
                return status(Err(err));
            }
        } else if resource.pool == SYSTEM_MEMORY_POOL && flags & NO_DIRTY_UPDATE == 0 {
            mark_dirty(resource, rect);
        }
    }
    resource.lock = None;
    ret(S_OK)
}

pub(super) fn mark_dirty(resource: &mut TextureResource, rect: Rect) {
    let full = full_rect(resource.desc());
    if rect == full {
        resource.dirty.clear();
        resource.dirty.push(full);
    } else if !resource.dirty.contains(&full) && !resource.dirty.contains(&rect) {
        resource.dirty.push(rect);
    }
}

pub(super) fn add_dirty_rect(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    let (owner, id) = this_texture(s)?;
    let resource = &s.host.d3d9_devices[&owner].textures[&id];
    if !matches!(resource.pool, MANAGED_POOL | SYSTEM_MEMORY_POOL) {
        return ret(INVALID_CALL);
    }
    let desc = resource.desc();
    let Some(mut rect) = read_rect(&s.mem, ptr, desc)? else {
        return ret(INVALID_CALL);
    };
    // GPU-managed levels are uploaded at unlock. System-memory levels are
    // copied on demand and need to accumulate changes between updates.
    if resource.pool == SYSTEM_MEMORY_POOL {
        let [w, h] = desc.format.block_extent();
        rect.left = (rect.left as u32 / w * w) as i32;
        rect.top = (rect.top as u32 / h * h) as i32;
        rect.right = ((rect.right as u32).next_multiple_of(w).min(desc.width)) as i32;
        rect.bottom = ((rect.bottom as u32).next_multiple_of(h).min(desc.height)) as i32;
        mark_dirty(
            s.host
                .d3d9_devices
                .get_mut(&owner)
                .unwrap()
                .textures
                .get_mut(&id)
                .unwrap(),
            rect,
        );
    }
    ret(S_OK)
}

fn transfer_pair(device: &Device, source: u32, destination: u32) -> Option<(&TextureResource, &Texture)> {
    let from = device.textures.get(&source)?;
    let to = device.textures.get(&destination)?;
    if from.pool != SYSTEM_MEMORY_POOL
        || to.pool != DEFAULT_POOL
        || to.target.is_some()
        || from.lock.is_some()
        || to.lock.is_some()
        || from.desc().format != to.desc().format
    {
        return None;
    }
    Some((from, to.gpu()?))
}

fn upload(
    s: &Session,
    device: &Device,
    source: &TextureResource,
    destination: &Texture,
    source_rect: Rect,
    destination_rect: Rect,
) -> ApiResult {
    let layout = layout(source.desc());
    let offset = layout.offset(source_rect.left, source_rect.top);
    let data = s
        .mem
        .slice(source.guest.unwrap() + offset, layout.size().unwrap() - offset)?;
    status(
        device
            .renderer
            .write_texture_region(destination, destination_rect, layout.pitch, data),
    )
}

pub(super) fn update_texture(s: &mut Session) -> ApiResult {
    let [_, source, destination] = s.args::<3>()?;
    let (Some(source), Some(destination)) = (s.obj_of(source), s.obj_of(destination)) else {
        return ret(INVALID_CALL);
    };
    let owner = s.this_obj()?;
    let device = &s.host.d3d9_devices[&owner];
    let Some((from, to)) = transfer_pair(device, source, destination) else {
        return ret(INVALID_CALL);
    };
    if from.desc() != to.desc() {
        return ret(INVALID_CALL);
    }
    for &rect in &from.dirty {
        match upload(s, device, from, to, rect, rect)? {
            ApiRet::Ret(S_OK) => (),
            failure => return Ok(failure),
        }
    }
    s.host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .textures
        .get_mut(&source)
        .unwrap()
        .dirty
        .clear();
    ret(S_OK)
}

fn cpu_surface(device: &Device, id: u32, pool: u32) -> Option<(TextureDesc<TextureFormat>, u32)> {
    match device.surfaces.get(&id)? {
        Surface::Plain(surface) => surface.unlocked_memory(pool),
        Surface::TextureLevel(id) if pool == SYSTEM_MEMORY_POOL => {
            let resource = device.textures.get(id)?;
            (resource.pool == pool && resource.lock.is_none())
                .then(|| (resource.desc(), resource.guest.unwrap()))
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
    let row_bytes = (source_rect.right - source_rect.left) as u32 * 4;
    for row in 0..source_rect.bottom - source_rect.top {
        let from = source + source_layout.offset(source_rect.left, source_rect.top + row);
        let to = destination + destination_layout.offset(destination_rect.left, destination_rect.top + row);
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
        if source_desc.format != desc.format || !in_bounds(target, desc) {
            return ret(INVALID_CALL);
        }
        return copy_plain_rect(&mut s.mem, guest, &source_layout, rect, dest_guest, &layout(desc), target);
    }
    let texture = match device.surfaces.get(&destination) {
        Some(Surface::Color(target)) if !device.color_locks.contains_key(&destination) => target.as_texture(),
        Some(Surface::TextureLevel(id)) => {
            let resource = &device.textures[id];
            if resource.pool != DEFAULT_POOL || resource.lock.is_some() {
                return ret(INVALID_CALL);
            }
            resource.gpu().unwrap().clone()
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
    if source == destination || device.color_locks.contains_key(&source) || device.color_locks.contains_key(&destination) {
        return ret(INVALID_CALL);
    }
    let plain = cpu_surface(device, source, DEFAULT_POOL);
    if let Some((dest_desc, dest_guest)) = cpu_surface(device, destination, DEFAULT_POOL) {
        let Some((source_desc, source_guest)) = plain else {
            return ret(INVALID_CALL);
        };
        let (Some(src), Some(dst)) = (read_rect(&s.mem, source_rect, source_desc)?, read_rect(&s.mem, dest_rect, dest_desc)?) else {
            return ret(INVALID_CALL);
        };
        if source_desc.format != dest_desc.format || src.right - src.left != dst.right - dst.left
            || src.bottom - src.top != dst.bottom - dst.top
        {
            return ret(INVALID_CALL);
        }
        return copy_plain_rect(&mut s.mem, source_guest, &layout(source_desc), src, dest_guest, &layout(dest_desc), dst);
    }

    let Some(Surface::Color(target)) = device.surfaces.get(&destination) else {
        return ret(INVALID_CALL);
    };
    let target = target.clone();
    let Some(dst) = read_rect(&s.mem, dest_rect, target.as_texture().desc())? else {
        return ret(INVALID_CALL);
    };
    let (texture, src) = if let Some((desc, guest)) = plain {
        let Some(src) = read_rect(&s.mem, source_rect, desc)? else {
            return ret(INVALID_CALL);
        };
        let renderer = &device.renderer;
        let texture = match renderer.create_texture(desc) {
            Ok(texture) => texture,
            Err(err) => return status(Err(err)),
        };
        let layout = layout(desc);
        let offset = layout.offset(src.left, src.top);
        let data = s.mem.slice(guest + offset, layout.size().unwrap() - offset)?;
        if let Err(err) = renderer.write_texture_region(&texture, src, layout.pitch, data) {
            return status(Err(err));
        }
        (texture, src)
    } else {
        let texture = match device.surfaces.get(&source) {
            Some(Surface::Color(target)) => target.as_texture(),
            Some(Surface::TextureLevel(id)) => {
                let resource = &device.textures[id];
                if resource.pool != DEFAULT_POOL || resource.lock.is_some() {
                    return ret(INVALID_CALL);
                }
                resource.gpu().unwrap().clone()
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
