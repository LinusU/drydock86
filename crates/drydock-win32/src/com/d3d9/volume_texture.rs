//! CPU volume levels and their sampled GPU textures.

use super::*;
use d3d9_wgpu::VolumeTextureDesc;

pub(super) const VOLUME_TEXTURE: u32 = 4;
const VOLUME: u32 = 2;
const NO_DIRTY_UPDATE: u32 = 0x8000;

pub(super) struct Volume {
    depth: u32,
    priority: u32,
    locks: BTreeMap<u32, (Box3d, u32)>,
    dirty: Vec<Box3d>,
}

type Desc = VolumeTextureDesc<TextureFormat>;

#[derive(Clone, Copy)]
struct Box3d {
    start: [u32; 3],
    end: [u32; 3],
}

impl Box3d {
    fn full(desc: Desc) -> Self {
        Self {
            start: [0; 3],
            end: [desc.width, desc.height, desc.depth],
        }
    }

    fn from_guest(mem: &AddressSpace, ptr: u32, desc: Desc) -> Result<Option<Self>, ApiError> {
        if ptr == 0 {
            return Ok(Some(Self::full(desc)));
        }
        let bytes = mem.slice(ptr, 24)?;
        let word = |i: usize| u32::from_le_bytes(bytes[i * 4..][..4].try_into().unwrap());
        let area = Self {
            start: [word(0), word(1), word(4)],
            end: [word(2), word(3), word(5)],
        };
        Ok(area.in_bounds(desc).then_some(area))
    }

    fn in_bounds(self, desc: Desc) -> bool {
        let [bw, bh] = desc.format.block_extent();
        let bounds = Self::full(desc).end;
        (0..3).all(|axis| self.start[axis] < self.end[axis] && self.end[axis] <= bounds[axis])
            && self.start[0].is_multiple_of(bw)
            && self.start[1].is_multiple_of(bh)
            && (self.end[0] == desc.width || self.end[0].is_multiple_of(bw))
            && (self.end[1] == desc.height || self.end[1].is_multiple_of(bh))
    }

    fn at_level(self, level: u32, desc: Desc) -> Self {
        let [bw, bh] = desc.format.block_extent();
        let blocks = [bw, bh, 1];
        let bounds = Self::full(desc).end;
        let scale = 1u32 << level;
        Self {
            start: std::array::from_fn(|i| {
                (self.start[i] / scale / blocks[i] * blocks[i]).min(bounds[i])
            }),
            end: std::array::from_fn(|i| {
                (self.end[i].div_ceil(scale).next_multiple_of(blocks[i])).min(bounds[i])
            }),
        }
    }

    fn size(self) -> [u32; 3] {
        std::array::from_fn(|i| self.end[i] - self.start[i])
    }
}

fn describe(texture: &TextureResource) -> Desc {
    let desc = texture.desc();
    VolumeTextureDesc {
        width: desc.width,
        height: desc.height,
        depth: texture.volume.as_ref().unwrap().depth,
        format: desc.format,
    }
}

fn plane(desc: Desc) -> TextureDesc<TextureFormat> {
    TextureDesc {
        width: desc.width,
        height: desc.height,
        format: desc.format,
    }
}

pub(super) fn supports(format: TextureFormat, features: drydock_gfx::wgpu::Features) -> bool {
    !matches!(
        format,
        TextureFormat::Intz | TextureFormat::Df16 | TextureFormat::Df24
            | TextureFormat::Null
            | TextureFormat::P8
            | TextureFormat::Yuy2
            | TextureFormat::Uyvy
    ) && (format != TextureFormat::A16B16G16R16
        || features.contains(drydock_gfx::wgpu::Features::TEXTURE_FORMAT_16BIT_NORM))
}

pub(super) fn create(s: &mut Session) -> ApiResult {
    let [
        _,
        width,
        height,
        depth,
        levels,
        usage,
        format,
        pool,
        out,
        shared,
    ] = s.args::<10>()?;
    if out == 0 {
        return ret(INVALID_CALL);
    }
    s.mem.write_u32(out, 0)?;
    if shared != 0 || !matches!((usage, pool), (DYNAMIC_TEXTURE, 0) | (0, 0..=SCRATCH_POOL)) {
        return ret(INVALID_CALL);
    }
    let Ok(format) = TextureFormat::try_from(format) else {
        return ret(NOT_AVAILABLE);
    };
    let features = s
        .renderer()
        .map(|renderer| renderer.gpu.device.features())
        .unwrap_or_default();
    if !supports(format, features) {
        return ret(NOT_AVAILABLE);
    }
    let renderer = &device(s)?.renderer;
    if [width, height, depth]
        .into_iter()
        .any(|d| d == 0 || d > renderer.max_volume_extent())
    {
        return ret(INVALID_CALL);
    }
    let desc = VolumeTextureDesc {
        width,
        height,
        depth,
        format,
    };
    let full = desc.full_level_count();
    let levels = if levels == 0 { full } else { levels };
    if levels > full {
        return ret(INVALID_CALL);
    }
    let mut guest_bytes = 0u32;
    let mut level_offsets = Vec::new();
    for level in 0..levels {
        let mip = desc.mip_level(level);
        let Some(size) = texture_transfer::layout(plane(mip))
            .size()
            .and_then(|slice| slice.checked_mul(mip.depth))
        else {
            return ret(E_OUTOFMEMORY);
        };
        level_offsets.push(guest_bytes);
        let Some(total) = guest_bytes.checked_add(size) else {
            return ret(E_OUTOFMEMORY);
        };
        guest_bytes = total;
    }
    let mut guest = None;
    let storage = if matches!(pool, SYSTEM_MEMORY_POOL | SCRATCH_POOL) {
        let Some(ptr) = s
            .heaps
            .alloc(&mut s.mem, s.process.sys_heap, guest_bytes, true)
        else {
            return ret(E_OUTOFMEMORY);
        };
        guest = Some(ptr);
        TextureStorage::SystemMemory(plane(desc))
    } else {
        let texture = match renderer.create_volume_texture(desc, levels) {
            Ok(texture) => texture,
            Err(err) => return status(Err(err)),
        };
        if pool == MANAGED_POOL {
            TextureStorage::Managed {
                desc: plane(desc),
                resident: Some(texture),
            }
        } else {
            TextureStorage::Gpu(texture)
        }
    };
    let dirty = if pool == SYSTEM_MEMORY_POOL {
        vec![Box3d::full(desc)]
    } else {
        Vec::new()
    };
    let owner = s.this_obj()?;
    let id = s.com_new(ComKind::D3D9Texture {
        device: owner,
        volume: true,
        cube: false,
    });
    s.com_addref(owner);
    device(s)?.textures.insert(
        id,
        TextureResource {
            usage,
            storage,
            sampling_copy: None,
            target: None,
            depth_target: None,
            pool,
            guest,
            locks: BTreeMap::new(),
            level_offsets,
            guest_bytes,
            autogen_filter: 2,
            lod: 0,
            dirty: Vec::new(),
            cube_dirty: None,
            cube_priority: 0,
            volume: Some(Volume {
                depth,
                priority: 0,
                locks: BTreeMap::new(),
                dirty,
            }),
        },
    );
    if let Err(err) = s.out_iface(out, id, &IDIRECT3DVOLUMETEXTURE9) {
        s.com_release(id);
        return Err(err);
    }
    ret(S_OK)
}

fn upload(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &TextureResource,
    mip: u32,
    dest: &Texture,
    area: Box3d,
) -> ApiResult {
    let layout = texture_transfer::layout(resource.desc().mip_level(mip));
    let stride = layout.size().unwrap();
    let [x, y, z] = area.start;
    let offset = z * stride + layout.offset(x as i32, y as i32);
    let bytes = describe(resource).mip_level(mip).depth * stride;
    let data = mem.slice(resource.guest_level(mip).unwrap() + offset, bytes - offset)?;
    let format = dest.desc().format;
    let size = area.size();
    if resource.desc().format == format || format == TextureFormat::X8R8G8B8 {
        return status(renderer.write_volume_texture(
            dest,
            area.start,
            size,
            [layout.pitch, stride],
            data,
        ));
    }
    let [width, height, layers] = size;
    let pitch = width * format.bytes_per_block();
    let slice = pitch * height;
    let mut converted = Vec::new();
    if converted
        .try_reserve_exact(slice as usize * layers as usize)
        .is_err()
    {
        return ret(E_OUTOFMEMORY);
    }
    for layer in 0..layers as usize {
        for row in 0..height as usize {
            let at = layer * stride as usize + row * layout.pitch as usize;
            texture_transfer::convert_update_row(
                format,
                &data[at..at + width as usize * 4],
                &mut converted,
            );
        }
    }
    status(renderer.write_volume_texture(dest, area.start, size, [pitch, slice], &converted))
}

pub(super) fn ensure(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &mut TextureResource,
) -> ApiResult {
    let managed = matches!(
        resource.storage,
        TextureStorage::Managed { resident: None, .. }
    );
    let system = resource.pool == SYSTEM_MEMORY_POOL && resource.sampling_copy.is_none();
    if !managed && !system {
        return ret(S_OK);
    }
    if !resource.volume.as_ref().unwrap().locks.is_empty() {
        return ret(INVALID_CALL);
    }
    let desc = describe(resource);
    let texture = match renderer.create_volume_texture(desc, resource.level_count()) {
        Ok(texture) => texture,
        Err(err) => return status(Err(err)),
    };
    texture.set_lod(resource.lod);
    if resource.guest.is_some() {
        for mip in 0..resource.level_count() {
            match upload(
                mem,
                renderer,
                resource,
                mip,
                &texture.level(mip).unwrap(),
                Box3d::full(desc.mip_level(mip)),
            )? {
                ApiRet::Ret(S_OK) => (),
                failure => return Ok(failure),
            }
        }
    }
    if managed {
        resource.volume.as_mut().unwrap().dirty.clear();
        resource.storage = TextureStorage::Managed {
            desc: plane(desc),
            resident: Some(texture),
        };
    } else {
        resource.sampling_copy = Some(texture);
    }
    ret(S_OK)
}

fn lock(
    s: &mut Session,
    owner: u32,
    id: u32,
    level: u32,
    out: u32,
    ptr: u32,
    flags: u32,
) -> ApiResult {
    let resource = &s.host.d3d9_devices[&owner].textures[&id];
    let dynamic = resource.usage & DYNAMIC_TEXTURE != 0;
    if out == 0
        || level >= resource.level_count()
        || resource.volume.as_ref().unwrap().locks.contains_key(&level)
        || !(dynamic
            || matches!(
                resource.pool,
                MANAGED_POOL | SYSTEM_MEMORY_POOL | SCRATCH_POOL
            ))
        || flags
            & !(LOCK_READ_ONLY | texture_transfer::NO_SYS_LOCK | NO_DIRTY_UPDATE | LOCK_DISCARD)
            != 0
        || (flags & LOCK_DISCARD != 0
            && (!(dynamic || resource.pool == MANAGED_POOL)
                || ptr != 0
                || flags & LOCK_READ_ONLY != 0))
    {
        return ret(INVALID_CALL);
    }
    let desc = describe(resource).mip_level(level);
    let Some(area) = Box3d::from_guest(&s.mem, ptr, desc)? else {
        return ret(INVALID_CALL);
    };
    let layout = texture_transfer::layout(plane(desc));
    let stride = layout.size().unwrap();
    let resource = s
        .host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .textures
        .get_mut(&id)
        .unwrap();
    if resource.guest.is_none() {
        let Some(guest) = s
            .heaps
            .alloc(&mut s.mem, s.process.sys_heap, resource.guest_bytes, true)
        else {
            return ret(E_OUTOFMEMORY);
        };
        resource.guest = Some(guest);
    }
    let [x, y, z] = area.start;
    let at = resource.guest_level(level).unwrap() + z * stride + layout.offset(x as i32, y as i32);
    let words = [layout.pitch, stride, at].map(u32::to_le_bytes);
    s.mem.write(out, words.as_flattened())?;
    resource
        .volume
        .as_mut()
        .unwrap()
        .locks
        .insert(level, (area, flags));
    ret(S_OK)
}

fn unlock(s: &mut Session, owner: u32, id: u32, level: u32) -> ApiResult {
    let d = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let resource = d.textures.get_mut(&id).unwrap();
    let Some(&(area, flags)) = resource.volume.as_ref().unwrap().locks.get(&level) else {
        return ret(INVALID_CALL);
    };
    if flags & LOCK_READ_ONLY == 0 {
        let dest = resource
            .gpu()
            .filter(|_| resource.pool != MANAGED_POOL || flags & NO_DIRTY_UPDATE == 0)
            .or(resource.sampling_copy.as_ref());
        if let Some(texture) = dest {
            match upload(
                &s.mem,
                &d.renderer,
                resource,
                level,
                &texture.level(level).unwrap(),
                area,
            )? {
                ApiRet::Ret(S_OK) => (),
                failure => return Ok(failure),
            }
        }
        if level == 0 && resource.pool == SYSTEM_MEMORY_POOL && flags & NO_DIRTY_UPDATE == 0 {
            resource.volume.as_mut().unwrap().dirty.push(area);
        }
    }
    resource.volume.as_mut().unwrap().locks.remove(&level);
    flush_managed_dirty(&s.mem, &d.renderer, resource)
}

pub(super) fn update(s: &mut Session, owner: u32, source: u32, destination: u32) -> ApiResult {
    let device = &s.host.d3d9_devices[&owner];
    let (Some(from), Some(to)) = (
        device.textures.get(&source),
        device.textures.get(&destination),
    ) else {
        return ret(INVALID_CALL);
    };
    let (Some(src), Some(dst), Some(texture)) = (&from.volume, &to.volume, to.gpu()) else {
        return ret(INVALID_CALL);
    };
    if from.pool != SYSTEM_MEMORY_POOL
        || to.pool != 0
        || !texture_transfer::update_formats_compatible(from.desc().format, to.desc().format)
        || !src.locks.is_empty()
        || !dst.locks.is_empty()
    {
        return ret(INVALID_CALL);
    }
    let src_desc = describe(from);
    let dst_desc = describe(to);
    let extent = |desc: Desc| desc.width.max(desc.height).max(desc.depth);
    let Some(first) = (0..from.level_count())
        .find(|&level| extent(src_desc.mip_level(level)) <= extent(dst_desc))
    else {
        return ret(INVALID_CALL);
    };
    let count = to.level_count().min(from.level_count() - first);
    for mip in 0..count {
        if src_desc.format.block_extent() != [1, 1]
            && src_desc.mip_level(first + mip) != dst_desc.mip_level(mip)
        {
            return ret(INVALID_CALL);
        }
    }
    for mip in 0..count {
        let level = first + mip;
        let dest = texture.level(mip).unwrap();
        let source_size = src_desc.mip_level(level);
        let dst = dst_desc.mip_level(mip);
        let common = Desc {
            width: source_size.width.min(dst.width),
            height: source_size.height.min(dst.height),
            depth: source_size.depth.min(dst.depth),
            ..source_size
        };
        for area in &src.dirty {
            let area = area.at_level(level, common);
            if area.in_bounds(common) {
                match upload(&s.mem, &device.renderer, from, level, &dest, area)? {
                    ApiRet::Ret(S_OK) => (),
                    failure => return Ok(failure),
                }
            }
        }
    }
    device_mut(s, owner, source)
        .volume
        .as_mut()
        .unwrap()
        .dirty
        .clear();
    ret(S_OK)
}

fn device_mut(s: &mut Session, owner: u32, id: u32) -> &mut TextureResource {
    s.host
        .d3d9_devices
        .get_mut(&owner)
        .unwrap()
        .textures
        .get_mut(&id)
        .unwrap()
}

fn flush_managed_dirty(
    mem: &AddressSpace,
    renderer: &d3d9_wgpu::Device,
    resource: &mut TextureResource,
) -> ApiResult {
    let volume = resource.volume.as_ref().unwrap();
    if resource.pool != MANAGED_POOL
        || resource.guest.is_none()
        || !volume.locks.is_empty()
        || volume.dirty.is_empty()
    {
        return ret(S_OK);
    }
    if let Some(texture) = resource.gpu() {
        let desc = describe(resource);
        for mip in 0..resource.level_count() {
            let texture = texture.level(mip).unwrap();
            let level = desc.mip_level(mip);
            for area in &volume.dirty {
                let area = area.at_level(mip, level);
                if area.in_bounds(level) {
                    match upload(mem, renderer, resource, mip, &texture, area)? {
                        ApiRet::Ret(S_OK) => (),
                        failure => return Ok(failure),
                    }
                }
            }
        }
        resource.volume.as_mut().unwrap().dirty.clear();
    }
    ret(S_OK)
}

fn add_dirty(s: &mut Session) -> ApiResult {
    let [_, ptr] = s.args::<2>()?;
    let (owner, id) = this_texture(s)?;
    let device = s.host.d3d9_devices.get_mut(&owner).unwrap();
    let resource = device.textures.get_mut(&id).unwrap();
    let Some(area) = Box3d::from_guest(&s.mem, ptr, describe(resource))? else {
        return ret(INVALID_CALL);
    };
    if matches!(resource.pool, SYSTEM_MEMORY_POOL | MANAGED_POOL) {
        let dirty = &mut resource.volume.as_mut().unwrap().dirty;
        if ptr == 0 {
            dirty.clear();
        }
        dirty.push(area);
    }
    flush_managed_dirty(&s.mem, &device.renderer, resource)
}

fn write_desc(s: &mut Session, owner: u32, id: u32, level: u32, out: u32) -> ApiResult {
    let t = &s.host.d3d9_devices[&owner].textures[&id];
    if out == 0 || level >= t.level_count() {
        return ret(INVALID_CALL);
    }
    let desc = describe(t).mip_level(level);
    let words = [
        desc.format as u32,
        VOLUME,
        t.usage,
        t.pool,
        desc.width,
        desc.height,
        desc.depth,
    ]
    .map(u32::to_le_bytes);
    s.mem.write(out, words.as_flattened())?;
    ret(S_OK)
}

fn get_level(s: &mut Session) -> ApiResult {
    let [_, level, out] = s.args::<3>()?;
    let (owner, id) = this_texture(s)?;
    if out == 0 || level >= s.host.d3d9_devices[&owner].textures[&id].level_count() {
        return ret(INVALID_CALL);
    }
    if let Some(volume) = s.com.objs.values().find(|obj| {
        matches!(obj.kind, ComKind::D3D9Volume { texture, mip } if texture == id && mip == level)
    }).map(|obj| obj.id) {
        return out_resource(s, out, volume, &IDIRECT3DVOLUME9);
    }
    let volume = s.com_new(ComKind::D3D9Volume {
        texture: id,
        mip: level,
    });
    s.com_addref(id);
    if let Err(err) = s.out_iface(out, volume, &IDIRECT3DVOLUME9) {
        s.com_release(volume);
        return Err(err);
    }
    ret(S_OK)
}

fn level_index(s: &Session) -> Result<(u32, u32, u32), ApiError> {
    let id = s.this_obj()?;
    let Some(ComKind::D3D9Volume { texture, mip }) = s.com_obj(id).map(|object| &object.kind)
    else {
        return Err(ApiError::Fatal("missing D3D9 volume level".into()));
    };
    let Some(ComKind::D3D9Texture { device, .. }) = s.com_obj(*texture).map(|object| &object.kind)
    else {
        return Err(ApiError::Fatal("missing D3D9 volume parent".into()));
    };
    Ok((*device, *texture, *mip))
}

pub static IDIRECT3DVOLUMETEXTURE9: IfaceDef = IfaceDef {
    name: "IDirect3DVolumeTexture9",
    iid: guid("2518526c-e789-4111-a7b9-47ef328d13e6"),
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
            let texture = device_mut(s, owner, id);
            if texture.pool != MANAGED_POOL {
                return ret(0);
            }
            ret(std::mem::replace(
                &mut texture.volume.as_mut().unwrap().priority,
                priority,
            ))
        }),
        export!("GetPriority", 1, |s: &mut Session| {
            let (owner, id) = this_texture(s)?;
            ret(s.host.d3d9_devices[&owner].textures[&id]
                .volume
                .as_ref()
                .unwrap()
                .priority)
        }),
        export!("PreLoad", 1, resource_noop),
        export!("GetType", 1, |_: &mut Session| ret(VOLUME_TEXTURE)),
        export!("SetLOD", 2, set_texture_lod),
        export!("GetLOD", 1, get_texture_lod),
        export!("GetLevelCount", 1, level_count),
        export!("SetAutoGenFilterType", 2, set_autogen_filter),
        export!("GetAutoGenFilterType", 1, get_autogen_filter),
        export!("GenerateMipSubLevels", 1, generate_mip_sublevels),
        export!("GetLevelDesc", 3, |s: &mut Session| {
            let [_, level, out] = s.args::<3>()?;
            let (owner, id) = this_texture(s)?;
            write_desc(s, owner, id, level, out)
        }),
        export!("GetVolumeLevel", 3, get_level),
        export!("LockBox", 5, |s: &mut Session| {
            let [_, level, out, ptr, flags] = s.args::<5>()?;
            let (owner, id) = this_texture(s)?;
            lock(s, owner, id, level, out, ptr, flags)
        }),
        export!("UnlockBox", 2, |s: &mut Session| {
            let [_, level] = s.args::<2>()?;
            let (owner, id) = this_texture(s)?;
            unlock(s, owner, id, level)
        }),
        export!("AddDirtyBox", 2, add_dirty),
    ],
};

pub static IDIRECT3DVOLUME9: IfaceDef = IfaceDef {
    name: "IDirect3DVolume9",
    iid: guid("24f416e6-1f67-4aa7-b88e-d33f6f3128a1"),
    module: "D3D9.DLL",
    methods: &[
        export!("QueryInterface", 3, query_interface),
        export!("AddRef", 1, add_ref),
        export!("Release", 1, release),
        export!("GetDevice", 2, |s: &mut Session| {
            let [_, out] = s.args::<2>()?;
            let (owner, _, _) = level_index(s)?;
            if out == 0 {
                return ret(INVALID_CALL);
            }
            out_resource(s, out, owner, &IDIRECT3DDEVICE9)
        }),
        export!("SetPrivateData", 5, unsupported),
        export!("GetPrivateData", 4, unsupported),
        export!("FreePrivateData", 2, unsupported),
        export!("GetContainer", 3, |s: &mut Session| {
            let [_, iid, out] = s.args::<3>()?;
            if iid == 0 || out == 0 {
                return ret(INVALID_CALL);
            }
            s.mem.write_u32(out, 0)?;
            let iid = s.read_guid(iid)?;
            let (_, id, _) = level_index(s)?;
            if [
                IID_IUNKNOWN,
                RESOURCE_IID,
                BASE_TEXTURE_IID,
                IDIRECT3DVOLUMETEXTURE9.iid,
            ]
            .contains(&iid)
            {
                out_resource(s, out, id, &IDIRECT3DVOLUMETEXTURE9)
            } else {
                ret(E_NOINTERFACE)
            }
        }),
        export!("GetDesc", 2, |s: &mut Session| {
            let [_, out] = s.args::<2>()?;
            let (owner, id, level) = level_index(s)?;
            write_desc(s, owner, id, level, out)
        }),
        export!("LockBox", 4, |s: &mut Session| {
            let [_, out, ptr, flags] = s.args::<4>()?;
            let (owner, id, level) = level_index(s)?;
            lock(s, owner, id, level, out, ptr, flags)
        }),
        export!("UnlockBox", 1, |s: &mut Session| {
            let (owner, id, level) = level_index(s)?;
            unlock(s, owner, id, level)
        }),
    ],
};
