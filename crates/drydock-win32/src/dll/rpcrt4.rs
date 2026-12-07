//! RPC UUID helpers using Drydock's deterministic GUID state.
use crate::api::*;
use crate::com::guid_str;
use crate::export;
use crate::session::Session;

const RPC_S_OK: u32 = 0;
const RPC_S_INVALID_ARG: u32 = 87;
const RPC_S_OUT_OF_MEMORY: u32 = 14;
const RPC_S_UUID_LOCAL_ONLY: u32 = 1824;

fn uuid_create(s: &mut Session) -> ApiResult {
    let out = s.arg(0)?;
    if out == 0 {
        return Ok(ApiRet::Ret(RPC_S_INVALID_ARG));
    }
    let guid = crate::com::ole::generate_guid(s);
    s.mem.write(out, &guid)?;
    Ok(ApiRet::Ret(RPC_S_OK))
}

fn uuid_create_sequential(s: &mut Session) -> ApiResult {
    let out = s.arg(0)?;
    if out == 0 {
        return Ok(ApiRet::Ret(RPC_S_INVALID_ARG));
    }

    // Use a reproducible synthetic timestamp and a multicast node identifier.
    // These UUIDs are unique within the virtual machine, with no network identity.
    let serial = crate::com::ole::next_guid_serial(s);
    let timestamp = 0x01b2_1dd2_1381_4000 + serial;
    let mut guid = [0; 16];
    guid[..4].copy_from_slice(&(timestamp as u32).to_le_bytes());
    guid[4..6].copy_from_slice(&((timestamp >> 32) as u16).to_le_bytes());
    guid[6..8].copy_from_slice(&(((timestamp >> 48) as u16) | 0x1000).to_le_bytes());
    guid[8..].copy_from_slice(&[0x80, 0, 0x65, 0x72, 0x79, 0x64, 0x6f, 0x63]);
    s.mem.write(out, &guid)?;
    Ok(ApiRet::Ret(RPC_S_UUID_LOCAL_ONLY))
}

fn uuid_to_string_a(s: &mut Session) -> ApiResult {
    let [uuid, out] = s.args::<2>()?;
    if out == 0 {
        return Ok(ApiRet::Ret(RPC_S_INVALID_ARG));
    }
    let guid = if uuid == 0 { [0; 16] } else { s.read_guid(uuid)? };
    let text = guid_str(&guid);
    let size = text.len() as u32 + 1;
    let ptr = s.heaps.alloc(&mut s.mem, s.process.sys_heap, size, false).unwrap_or(0);
    s.mem.write_u32(out, ptr)?;
    if ptr == 0 {
        return Ok(ApiRet::Ret(RPC_S_OUT_OF_MEMORY));
    }
    let _ = s.write_str_buf(ptr, size, &text)?;
    Ok(ApiRet::Ret(RPC_S_OK))
}

fn rpc_string_free_a(s: &mut Session) -> ApiResult {
    let out = s.arg(0)?;
    if out == 0 {
        return Ok(ApiRet::Ret(RPC_S_INVALID_ARG));
    }
    let ptr = s.mem.read_u32(out)?;
    if ptr != 0 {
        s.heaps.free(s.process.sys_heap, ptr);
        s.mem.write_u32(out, 0)?;
    }
    Ok(ApiRet::Ret(RPC_S_OK))
}

pub static RPCRT4_EXPORTS: &[ExportDef] = &[
    export!("UuidCreate", 1, uuid_create),
    export!("UuidCreateSequential", 1, uuid_create_sequential),
    export!("UuidToStringA", 2, uuid_to_string_a),
    export!("RpcStringFreeA", 1, rpc_string_free_a),
];
