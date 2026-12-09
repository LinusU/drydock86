//! Plain surfaces, color fills, and render-target CPU access.

use super::*;

pub(super) struct PlainSurface {
    pub(super) desc: TextureDesc<TextureFormat>,
    pub(super) guest: u32,
    pub(super) pool: u32,
    locked: bool,
}

impl PlainSurface {
    pub(super) fn unlocked_memory(&self, pool: u32) -> Option<(TextureDesc<TextureFormat>, u32)> {
        (self.pool == pool && !self.locked).then_some((self.desc, self.guest))
    }
}

pub(super) struct PlanarSurface {
    pub(super) desc: TextureDesc<PlanarYuvFormat>,
    pub(super) guest: u32,
    pub(super) pool: u32,
    pub(super) size: u32,
    pub(super) locked: bool,
}

pub(super) struct TargetLock {
    pub(super) guest: u32,
    offset: u32,
    pitch: u32,
    size: u32,
    rect: Rect,
    read_only: bool,
}

pub(super) fn bound_depth_locked(d: &Device) -> bool {
    if d.target_locks.is_empty() {
        return false;
    }
    let Some(active) = d.renderer.depth_surface() else {
        return false;
    };
    d.target_locks.keys().any(|id| {
        matches!(d.surfaces.get(id), Some(Surface::Depth(surface)) if active.same_surface(surface))
    })
}

fn color_desc(target: &RenderTarget) -> TextureDesc<TextureFormat> {
    let desc = target.desc();
    TextureDesc {
        width: desc.width,
        height: desc.height,
        format: desc.format.into(),
    }
}

pub(super) fn plain_format(format: u32) -> Option<TextureFormat> {
    let format = TextureFormat::try_from(format).ok()?;
    matches!(format, TextureFormat::A8R8G8B8 | TextureFormat::X8R8G8B8
        | TextureFormat::R5G6B5 | TextureFormat::G16R16 | TextureFormat::A16B16G16R16
        | TextureFormat::P8 | TextureFormat::L8 | TextureFormat::Dxt1
        | TextureFormat::R16F | TextureFormat::G16R16F | TextureFormat::A16B16G16R16F
        | TextureFormat::R32F | TextureFormat::G32R32F | TextureFormat::A32B32G32R32F
        | TextureFormat::Yuy2 | TextureFormat::Uyvy).then_some(format)
}

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [_, width, height, format, pool, out, shared] = s.args::<7>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    if shared != 0 || !matches!(pool, 0 | SYSTEM_MEMORY_POOL | SCRATCH_POOL) || width == 0 || height == 0 {
        return ret(INVALID_CALL);
    }
    if width.max(height) > device(s)?.renderer.capabilities().max_texture_dimension_2d {
        return ret(NOT_AVAILABLE);
    }
    if let Ok(format) = PlanarYuvFormat::try_from(format) {
        if !(width | height).is_multiple_of(2) {
            return ret(INVALID_CALL);
        }
        let Some(size) = width.checked_mul(height).and_then(|luma| luma.checked_add(luma / 2)) else {
            return ret(E_OUTOFMEMORY);
        };
        let Some(guest) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, size, true) else {
            return ret(E_OUTOFMEMORY);
        };
        let surface = PlanarSurface {
            desc: TextureDesc { width, height, format },
            guest,
            pool,
            size,
            locked: false,
        };
        return out_surface(s, out, s.this_obj()?, Surface::PlanarYuv(surface));
    }
    let Some(format) = plain_format(format) else {
        return ret(NOT_AVAILABLE);
    };
    if matches!(format, TextureFormat::Yuy2 | TextureFormat::Uyvy) && !width.is_multiple_of(2) {
        return ret(INVALID_CALL);
    }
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
        pool,
        locked: false,
    };
    out_surface(s, out, s.this_obj()?, Surface::Plain(surface))
}

pub(super) fn lock(s: &mut Session, owner: u32, id: u32, out: u32, rect: u32, flags: u32) -> ApiResult {
    if matches!(s.host.d3d9_devices[&owner].surfaces.get(&id), Some(Surface::Color(_) | Surface::Depth(_))) {
        return lock_target(s, owner, id, out, rect, flags);
    }
    if out == 0 || flags & !(LOCK_READ_ONLY | texture_transfer::NO_SYS_LOCK) != 0 {
        return ret(INVALID_CALL);
    }
    let surfaces = &mut s.host.d3d9_devices.get_mut(&owner).unwrap().surfaces;
    let (pitch, guest, locked) = match surfaces.get_mut(&id) {
        Some(Surface::Plain(surface)) if !surface.locked => {
            let Some(rect) = texture_transfer::read_rect(&s.mem, rect, surface.desc)? else {
                return ret(INVALID_CALL);
            };
            let layout = texture_transfer::layout(surface.desc);
            if !layout.aligned(rect, surface.desc) {
                return ret(INVALID_CALL);
            }
            (layout.pitch, surface.guest + layout.offset(rect.left, rect.top), &mut surface.locked)
        }
        Some(Surface::PlanarYuv(surface)) if !surface.locked => {
            if texture_transfer::read_rect(&s.mem, rect, surface.desc)?
                != Some(texture_transfer::full_rect(surface.desc))
            {
                return ret(INVALID_CALL);
            }
            (surface.desc.width, surface.guest, &mut surface.locked)
        }
        _ => return ret(INVALID_CALL),
    };
    s.mem.write_u32(out, pitch)?;
    s.mem.write_u32(out + 4, guest)?;
    *locked = true;
    ret(S_OK)
}

pub(super) fn unlock(s: &mut Session, owner: u32, id: u32) -> ApiResult {
    if matches!(s.host.d3d9_devices[&owner].surfaces.get(&id), Some(Surface::Color(_) | Surface::Depth(_))) {
        return unlock_target(s, owner, id);
    }
    let surfaces = &mut s.host.d3d9_devices.get_mut(&owner).unwrap().surfaces;
    let locked = match surfaces.get_mut(&id) {
        Some(Surface::Plain(surface)) => &mut surface.locked,
        Some(Surface::PlanarYuv(surface)) => &mut surface.locked,
        _ => return ret(INVALID_CALL),
    };
    if !*locked {
        return ret(INVALID_CALL);
    }
    *locked = false;
    ret(S_OK)
}

fn lock_target(s: &mut Session, owner: u32, id: u32, out: u32, rect: u32, flags: u32) -> ApiResult {
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    if out == 0 || d.target_locks.contains_key(&id)
        || flags & !(LOCK_READ_ONLY | texture_transfer::NO_SYS_LOCK) != 0
    {
        return ret(INVALID_CALL);
    }
    let surface = d.surfaces.get(&id);
    let (width, height, bytes_per_pixel) = match surface {
        Some(Surface::Color(target)) if target.is_lockable() => {
            let desc = color_desc(target);
            (desc.width, desc.height, desc.format.bytes_per_block())
        }
        Some(Surface::Depth(target)) => {
            let desc = target.desc();
            let Some(bytes) = desc.format.lockable_bytes() else {
                return ret(INVALID_CALL);
            };
            (desc.width, desc.height, bytes)
        }
        _ => return ret(INVALID_CALL),
    };
    let Some(rect) = texture_transfer::read_rect(&s.mem, rect, TextureDesc { width, height, format: () })? else {
        return ret(INVALID_CALL);
    };
    let pitch = width * bytes_per_pixel;
    let Some(size) = pitch.checked_mul(height) else {
        return ret(E_OUTOFMEMORY);
    };
    let data = match surface.unwrap() {
        Surface::Color(target) => d.renderer.read_render_target_raw(target),
        Surface::Depth(target) => d.renderer.read_locked_depth(target),
        _ => unreachable!("only color and depth targets can reach this lock"),
    };
    let data = match data {
        Ok(data) => data,
        Err(err) => return status(Err(err)),
    };
    let Some(guest) = s.heaps.alloc(&mut s.mem, s.process.sys_heap, size, false) else {
        return ret(E_OUTOFMEMORY);
    };
    let offset = rect.top as u32 * pitch + rect.left as u32 * bytes_per_pixel;
    let mut output = [0; 8];
    output[..4].copy_from_slice(&pitch.to_le_bytes());
    output[4..].copy_from_slice(&(guest + offset).to_le_bytes());
    if let Err(err) = s.mem.write(guest, &data).and_then(|()| s.mem.write(out, &output)) {
        s.heaps.free(s.process.sys_heap, guest);
        return Err(err.into());
    }
    d.target_locks.insert(id, TargetLock { guest, offset, pitch, size, rect, read_only: flags & LOCK_READ_ONLY != 0 });
    ret(S_OK)
}

fn unlock_target(s: &mut Session, owner: u32, id: u32) -> ApiResult {
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let (Some(target), Some(lock)) = (d.surfaces.get(&id), d.target_locks.get(&id)) else {
        return ret(INVALID_CALL);
    };
    if !lock.read_only {
        let data = s.mem.slice(lock.guest + lock.offset, lock.size - lock.offset)?;
        let result = match target {
            Surface::Color(target) => d.renderer.write_locked_target_raw(target, lock.rect, lock.pitch, data),
            Surface::Depth(target) => d.renderer.write_locked_depth(target, lock.rect, lock.pitch, data),
            _ => return ret(INVALID_CALL),
        };
        if let Err(err) = result {
            return status(Err(err));
        }
    }
    let lock = d.target_locks.remove(&id).unwrap();
    s.heaps.free(s.process.sys_heap, lock.guest);
    ret(S_OK)
}

// Every nonzero byte divided by 255 is a normal binary16 value.
fn unorm8_to_half(channel: u8) -> u16 {
    if channel == 0 {
        return 0;
    }
    let bits = (f32::from(channel) / 255.0).to_bits();
    let base = ((bits >> 13) - (112 << 10)) as u16;
    let remainder = bits & 0x1fff;
    base + u16::from(remainder > 0x1000 || (remainder == 0x1000 && base & 1 != 0))
}

pub(super) fn color_fill(s: &mut Session) -> ApiResult {
    let [_, surface, rect, color] = s.args::<4>()?;
    let Some(id) = s.obj_of(surface) else {
        return ret(INVALID_CALL);
    };
    let owner = s.this_obj()?;
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    match d.surfaces.get(&id) {
        Some(Surface::Color(target)) if !d.target_locks.contains_key(&id) => {
            let Some(rect) = texture_transfer::read_rect(&s.mem, rect, color_desc(target))? else {
                return ret(INVALID_CALL);
            };
            status(d.renderer.color_fill(target, Color(color), Some(rect)))
        }
        Some(Surface::Plain(surface)) if surface.pool == 0 && !surface.locked => {
            let Some(rect) = texture_transfer::read_rect(&s.mem, rect, surface.desc)? else {
                return ret(INVALID_CALL);
            };
            let layout = texture_transfer::layout(surface.desc);
            if !layout.aligned(rect, surface.desc) {
                return ret(INVALID_CALL);
            }
            use TextureFormat::*;
            let [a, r, g, b] = color.to_be_bytes();
            let channels = [r, g, b, a];
            let pixel = match surface.desc.format {
                A8R8G8B8 => color.to_le_bytes().to_vec(),
                X8R8G8B8 => (color | 0xff00_0000).to_le_bytes().to_vec(),
                R5G6B5 => texture_transfer::rgb565(r, g, b).to_le_bytes().to_vec(),
                P8 => vec![b],
                L8 => vec![r],
                G16R16 | A16B16G16R16 => {
                    let bytes = channels.map(|channel| [channel, channel]);
                    bytes.as_flattened()[..surface.desc.format.bytes_per_block() as usize].to_vec()
                }
                R16F | G16R16F | A16B16G16R16F => {
                    let bytes = channels.map(|channel| unorm8_to_half(channel).to_le_bytes());
                    bytes.as_flattened()[..surface.desc.format.bytes_per_block() as usize].to_vec()
                }
                R32F | G32R32F | A32B32G32R32F => {
                    let bytes = channels.map(|channel| (f32::from(channel) / 255.0).to_le_bytes());
                    bytes.as_flattened()[..surface.desc.format.bytes_per_block() as usize].to_vec()
                }
                Dxt1 => {
                    let mut block = [0; 8];
                    if a < 128 {
                        // Equal endpoints and selector 3 encode transparent black.
                        block[4..].fill(0xff);
                    } else {
                        let endpoint = texture_transfer::rgb565(r, g, b).to_le_bytes();
                        block[..2].copy_from_slice(&endpoint);
                        block[2..4].copy_from_slice(&endpoint);
                    }
                    block.to_vec()
                }
                _ => return ret(INVALID_CALL),
            };
            let [block_width, block_height] = surface.desc.format.block_extent();
            let width = (rect.right - rect.left) as u32;
            let row = pixel.repeat(width.div_ceil(block_width) as usize);
            for y in (rect.top..rect.bottom).step_by(block_height as usize) {
                s.mem.write(surface.guest + layout.offset(rect.left, y), &row)?;
            }
            ret(S_OK)
        }
        _ => ret(INVALID_CALL),
    }
}

struct ReadbackDestination {
    desc: TextureDesc<TextureFormat>,
    guest: u32,
    texture: Option<(u32, u32)>,
}

fn readback_destination(d: &Device, destination: u32) -> Option<ReadbackDestination> {
    let (desc, guest, texture) = match d.surfaces.get(&destination) {
        Some(Surface::Plain(surface)) if surface.pool == SYSTEM_MEMORY_POOL && !surface.locked => {
            (surface.desc, surface.guest, None)
        }
        Some(Surface::TextureLevel(texture, level)) => {
            let resource = &d.textures[texture];
            let TextureStorage::SystemMemory(_) = resource.storage else {
                return None;
            };
            if resource.pool != SYSTEM_MEMORY_POOL || resource.locks.contains_key(level) {
                return None;
            }
            (resource.subresource_desc(*level), resource.guest_level(*level)?, Some((*texture, *level)))
        }
        _ => return None,
    };
    Some(ReadbackDestination { desc, guest, texture })
}

pub(super) fn front_buffer_data(s: &mut Session, owner: u32, out: u32) -> ApiResult {
    let Some(destination) = s.obj_of(out) else {
        return ret(INVALID_CALL);
    };
    let d = &s.host.d3d9_devices[&owner];
    let (Some(front), Some(destination)) = (d.front, readback_destination(d, destination)) else {
        return ret(INVALID_CALL);
    };
    let front = &s.display.surfaces[&front];
    let desc = destination.desc;
    if (desc.width, desc.height) != (front.w, front.h)
        || !matches!(desc.format, TextureFormat::A8R8G8B8 | TextureFormat::X8R8G8B8)
    {
        return ret(INVALID_CALL);
    }
    let row = front.w * 4;
    let mut bytes = Vec::with_capacity((row * front.h) as usize);
    for y in 0..front.h {
        bytes.extend_from_slice(s.mem.slice(front.row_addr(y), row)?);
    }
    store_readback(s, owner, destination, &bytes)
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
    if target.sample_count() != 1 || d.target_locks.contains_key(&source) {
        return ret(INVALID_CALL);
    }
    let Some(destination) = readback_destination(d, destination) else {
        return ret(INVALID_CALL);
    };
    let desc = destination.desc;
    let source_desc = target.desc();
    if (source_desc.width, source_desc.height, source_desc.format as u32)
        != (desc.width, desc.height, desc.format as u32)
    {
        return ret(INVALID_CALL);
    }
    let data = match d.renderer.read_render_target_raw(target) {
        Ok(data) => data,
        Err(err) => return status(Err(err)),
    };
    store_readback(s, owner, destination, &data)
}

fn store_readback(s: &mut Session, owner: u32, destination: ReadbackDestination, data: &[u8]) -> ApiResult {
    let ReadbackDestination { desc, guest, texture } = destination;
    s.mem.write(guest, data)?;
    if let Some((texture, level)) = texture {
        let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
        let resource = d.textures.get_mut(&texture).unwrap();
        let rect = texture_transfer::full_rect(desc);
        if level == 0 {
            texture_transfer::mark_dirty(resource, rect);
        }
        return texture_transfer::refresh_sampling_copy(&s.mem, &d.renderer, resource, level, rect);
    }
    ret(S_OK)
}
