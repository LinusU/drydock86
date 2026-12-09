//! advapi32: registry.

use super::kernel32::ERROR_INVALID_PARAMETER;
use crate::api::*;
use crate::export;
use crate::reg::*;
use crate::session::Session;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;

fn reg_open_key_ex_a(s: &mut Session) -> ApiResult {
    let [hkey, sub, _opts, _sam, out] = s.args::<5>()?;
    let sub = s.read_str_opt(sub)?.unwrap_or_default();
    let Some((root, path)) = s.registry.resolve(hkey, &sub) else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    if s.registry.key(root, &path).is_none() {
        return Ok(ApiRet::Ret(ERROR_FILE_NOT_FOUND));
    }
    let h = s.registry.open_handle(root, path);
    s.mem.write_u32(out, h)?;
    Ok(ApiRet::Ret(0))
}

fn reg_open_key_a(s: &mut Session) -> ApiResult {
    let [hkey, sub, out] = s.args::<3>()?;
    let sub = s.read_str_opt(sub)?.unwrap_or_default();
    let Some((root, path)) = s.registry.resolve(hkey, &sub) else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    if s.registry.key(root, &path).is_none() {
        return Ok(ApiRet::Ret(ERROR_FILE_NOT_FOUND));
    }
    let h = s.registry.open_handle(root, path);
    s.mem.write_u32(out, h)?;
    Ok(ApiRet::Ret(0))
}

fn reg_create_key_ex_a(s: &mut Session) -> ApiResult {
    let [hkey, sub, _r, _class, _opts, _sam, _sa, out, disp] = s.args::<9>()?;
    let sub = s.read_str_opt(sub)?.unwrap_or_default();
    let Some((root, path)) = s.registry.resolve(hkey, &sub) else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    let existed = s.registry.key(root, &path).is_some();
    s.registry.key_mut(root, &path, true);
    let h = s.registry.open_handle(root, path);
    s.mem.write_u32(out, h)?;
    if disp != 0 {
        s.mem.write_u32(disp, if existed { 2 } else { 1 })?;
    }
    Ok(ApiRet::Ret(0))
}

fn reg_create_key_a(s: &mut Session) -> ApiResult {
    let [hkey, sub, out] = s.args::<3>()?;
    let sub = s.read_str_opt(sub)?.unwrap_or_default();
    let Some((root, path)) = s.registry.resolve(hkey, &sub) else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    s.registry.key_mut(root, &path, true);
    let h = s.registry.open_handle(root, path);
    s.mem.write_u32(out, h)?;
    Ok(ApiRet::Ret(0))
}

fn reg_close_key(s: &mut Session) -> ApiResult {
    let [h] = s.args::<1>()?;
    Ok(ApiRet::Ret(if s.registry.close(h) { 0 } else { ERROR_INVALID_HANDLE }))
}

/// The registry is written to the overlay when the session ends; flushing only
/// checks the key.
fn reg_flush_key(s: &mut Session) -> ApiResult {
    let [h] = s.args::<1>()?;
    Ok(ApiRet::Ret(if s.registry.resolve(h, "").is_some() {
        0
    } else {
        ERROR_INVALID_HANDLE
    }))
}

fn reg_query_value_ex_a(s: &mut Session) -> ApiResult {
    let [hkey, name, _r, ptype, data, pcb] = s.args::<6>()?;
    let name = s.read_str_opt(name)?.unwrap_or_default();
    let Some((root, path)) = s.registry.resolve(hkey, "") else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    let Some(v) = s
        .registry
        .key(root, &path)
        .and_then(|k| k.values.get(&name.to_uppercase()))
        .cloned()
    else {
        return Ok(ApiRet::Ret(ERROR_FILE_NOT_FOUND));
    };
    if ptype != 0 {
        s.mem.write_u32(ptype, v.ty)?;
    }
    if pcb == 0 {
        return Ok(ApiRet::Ret(0));
    }
    let cap = s.mem.read_u32(pcb)?;
    s.mem.write_u32(pcb, v.data.len() as u32)?;
    if data == 0 {
        return Ok(ApiRet::Ret(0));
    }
    if (v.data.len() as u32) > cap {
        return Ok(ApiRet::Ret(ERROR_MORE_DATA));
    }
    s.mem.write(data, &v.data)?;
    Ok(ApiRet::Ret(0))
}

fn reg_query_info_key_a(s: &mut Session) -> ApiResult {
    let [
        hkey,
        class,
        class_len,
        reserved,
        subkeys,
        max_subkey,
        max_class,
        values,
        max_value_name,
        max_data,
        security,
        last_write,
    ] = s.args::<12>()?;
    if reserved != 0 || (class != 0 && class_len == 0) {
        return Ok(ApiRet::Ret(ERROR_INVALID_PARAMETER));
    }
    let Some(key) = s
        .registry
        .resolve(hkey, "")
        .and_then(|(root, path)| s.registry.key(root, &path))
    else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    let class_fits = class == 0 || s.mem.read_u32(class_len)? != 0;
    for (out, len) in [
        (subkeys, key.subkeys.len()),
        (
            max_subkey,
            key.subkeys
                .values()
                .map(|child| crate::strings::encode_ansi(&child.name).len())
                .max()
                .unwrap_or(0),
        ),
        (values, key.values.len()),
        (
            max_value_name,
            key.values
                .values()
                .map(|value| crate::strings::encode_ansi(&value.name).len())
                .max()
                .unwrap_or(0),
        ),
        (
            max_data,
            key.values.values().map(|value| value.data.len()).max().unwrap_or(0),
        ),
        // The emulated registry stores no class or security descriptor.
        (class_len, 0),
        (max_class, 0),
        (security, 0),
    ] {
        if out != 0 {
            s.mem.write_u32(out, len as u32)?;
        }
    }
    if last_write != 0 {
        s.mem.write_u64(last_write, 0)?;
    }
    if !class_fits {
        return Ok(ApiRet::Ret(ERROR_MORE_DATA));
    }
    if class != 0 {
        s.mem.write_u8(class, 0)?;
    }
    Ok(ApiRet::Ret(0))
}

fn reg_set_value_ex_a(s: &mut Session) -> ApiResult {
    let [hkey, name, _r, ty, data, cb] = s.args::<6>()?;
    let name = s.read_str_opt(name)?.unwrap_or_default();
    let Some((root, path)) = s.registry.resolve(hkey, "") else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    let mut bytes = s.mem.read_vec(data, cb)?;
    if (ty == REG_SZ || ty == REG_EXPAND_SZ) && bytes.last() != Some(&0) {
        bytes.push(0);
    }
    s.registry.set(root, &path, &name, ty, bytes);
    Ok(ApiRet::Ret(0))
}

fn reg_delete_value_a(s: &mut Session) -> ApiResult {
    let [hkey, name] = s.args::<2>()?;
    let name = s.read_str_opt(name)?.unwrap_or_default();
    let Some((root, path)) = s.registry.resolve(hkey, "") else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    let removed = s
        .registry
        .key_mut(root, &path, false)
        .and_then(|k| k.values.remove(&name.to_uppercase()));
    Ok(ApiRet::Ret(if removed.is_some() { 0 } else { ERROR_FILE_NOT_FOUND }))
}

fn registry_subkey_name(s: &Session, hkey: u32, index: u32) -> Result<&str, u32> {
    let Some((root, path)) = s.registry.resolve(hkey, "") else {
        return Err(ERROR_INVALID_HANDLE);
    };
    s.registry
        .key(root, &path)
        .and_then(|key| key.subkeys.values().nth(index as usize))
        .map(|key| key.name.as_str())
        .ok_or(ERROR_NO_MORE_ITEMS)
}

fn reg_enum_key_a(s: &mut Session) -> ApiResult {
    let [hkey, index, name, capacity] = s.args::<4>()?;
    let subkey = match registry_subkey_name(s, hkey, index) {
        Ok(subkey) => subkey.to_owned(),
        Err(code) => return Ok(ApiRet::Ret(code)),
    };
    Ok(ApiRet::Ret(match s.write_str_buf(name, capacity, &subkey)? {
        Ok(_) => 0,
        Err(_) => ERROR_MORE_DATA,
    }))
}

fn reg_enum_key_ex_a(s: &mut Session) -> ApiResult {
    let [hkey, index, name, pcch] = s.args::<4>()?;
    let sub = match registry_subkey_name(s, hkey, index) {
        Ok(subkey) => subkey.to_owned(),
        Err(code) => return Ok(ApiRet::Ret(code)),
    };
    let cap = s.mem.read_u32(pcch)?;
    match s.write_str_buf(name, cap, &sub)? {
        Ok(n) => {
            s.mem.write_u32(pcch, n)?;
            Ok(ApiRet::Ret(0))
        }
        Err(_) => Ok(ApiRet::Ret(ERROR_MORE_DATA)),
    }
}

fn reg_enum_value_a(s: &mut Session) -> ApiResult {
    let [hkey, index, name, name_len, reserved, value_type, data, data_len] = s.args::<8>()?;
    if name == 0 || name_len == 0 || reserved != 0 || (data != 0 && data_len == 0) {
        return Ok(ApiRet::Ret(ERROR_INVALID_PARAMETER));
    }
    let Some(key) = s
        .registry
        .resolve(hkey, "")
        .and_then(|(root, path)| s.registry.key(root, &path))
    else {
        return Ok(ApiRet::Ret(ERROR_INVALID_HANDLE));
    };
    let Some(value) = key.values.values().nth(index as usize) else {
        return Ok(ApiRet::Ret(ERROR_NO_MORE_ITEMS));
    };
    let enough_data = data == 0 || s.mem.read_u32(data_len)? >= value.data.len() as u32;
    if data != 0 && enough_data {
        s.mem.write(data, &value.data)?;
    }
    if value_type != 0 {
        s.mem.write_u32(value_type, value.ty)?;
    }
    if data_len != 0 {
        s.mem.write_u32(data_len, value.data.len() as u32)?;
    }
    if !enough_data {
        return Ok(ApiRet::Ret(ERROR_MORE_DATA));
    }
    let capacity = s.mem.read_u32(name_len)?;
    let value_name = crate::strings::encode_ansi(&value.name);
    if capacity == 0 {
        return Ok(ApiRet::Ret(ERROR_MORE_DATA));
    }
    let written = value_name.len().min(capacity as usize - 1);
    s.mem.write(name, &value_name[..written])?;
    s.mem.write_u8(name + written as u32, 0)?;
    if written != value_name.len() {
        return Ok(ApiRet::Ret(ERROR_MORE_DATA));
    }
    s.mem.write_u32(name_len, written as u32)?;
    Ok(ApiRet::Ret(0))
}

fn get_user_name_a(s: &mut Session) -> ApiResult {
    let [name, size] = s.args::<2>()?;
    let capacity = s.mem.read_u32(size)?;
    let user = s.config.windows.user_name.clone();
    match s.write_str_buf(name, capacity, &user)? {
        Ok(written) => {
            s.mem.write_u32(size, written + 1)?;
            Ok(ApiRet::Ret(1))
        }
        Err(required) => {
            s.mem.write_u32(size, required)?;
            s.set_last_error(ERROR_INSUFFICIENT_BUFFER);
            Ok(ApiRet::Ret(0))
        }
    }
}

pub static ADVAPI32_EXPORTS: &[ExportDef] = &[
    export!("GetUserNameA", 2, get_user_name_a),
    export!("RegCloseKey", 1, reg_close_key),
    export!("RegCreateKeyA", 3, reg_create_key_a),
    export!("RegCreateKeyExA", 9, reg_create_key_ex_a),
    export!("RegDeleteValueA", 2, reg_delete_value_a),
    export!("RegEnumKeyA", 4, reg_enum_key_a),
    export!("RegEnumKeyExA", 8, reg_enum_key_ex_a),
    export!("RegEnumValueA", 8, reg_enum_value_a),
    export!("RegFlushKey", 1, reg_flush_key),
    export!("RegOpenKeyA", 3, reg_open_key_a),
    export!("RegOpenKeyExA", 5, reg_open_key_ex_a),
    export!("RegQueryInfoKeyA", 12, reg_query_info_key_a),
    export!("RegQueryValueExA", 6, reg_query_value_ex_a),
    export!("RegSetValueExA", 6, reg_set_value_ex_a),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{RunLimit, RunStop};
    use drydock_fixtures::PeBuilder;
    use iced_x86::code_asm::*;

    #[test]
    fn enumerate_registry_values() {
        let mut results = 0;
        let pe = PeBuilder::new()
            .import("ADVAPI32.DLL", &["RegEnumValueA"])
            .import("KERNEL32.DLL", &["ExitProcess"])
            .bss(64)
            .build(|a, l| {
                results = l.data;
                let name_len = l.data + 12;
                let data_len = l.data + 16;
                let value_type = l.data + 20;
                let data = l.data + 24;
                let name = l.data + 28;
                for (slot, (index, capacity)) in [(0, 1), (0, 4), (1, 4)].into_iter().enumerate() {
                    a.mov(dword_ptr(name_len), 16)?;
                    a.mov(dword_ptr(data_len), capacity)?;
                    for arg in [data_len, data, value_type, 0, name_len, name, index, HKEY_CURRENT_USER] {
                        a.push(arg as i32)?;
                    }
                    a.call(dword_ptr(l.import("ADVAPI32.DLL", "RegEnumValueA")))?;
                    a.mov(dword_ptr(results + slot as u32 * 4), eax)?;
                }
                a.push(0)?;
                a.call(dword_ptr(l.import("KERNEL32.DLL", "ExitProcess")))
            });
        let mut s = crate::testutil::session_with(&pe);
        s.registry
            .set(HKEY_CURRENT_USER, &[], "Café", REG_DWORD, 42u32.to_le_bytes().to_vec());
        let stop = s.run(RunLimit {
            until_ns: 1_000_000_000,
            max_insns: None,
            stop_on_present: false,
            jump_idle: true,
        });
        assert_eq!(stop, RunStop::Exited { code: 0 });
        assert_eq!(s.mem.read_u32(results).unwrap(), ERROR_MORE_DATA);
        assert_eq!(s.mem.read_u32(results + 4).unwrap(), 0);
        assert_eq!(s.mem.read_u32(results + 8).unwrap(), ERROR_NO_MORE_ITEMS);
        assert_eq!(s.mem.read_u32(results + 20).unwrap(), REG_DWORD);
        assert_eq!(s.mem.read_u32(results + 24).unwrap(), 42);
        assert_eq!(s.mem.read_vec(results + 28, 5).unwrap(), b"Caf\xe9\0");
    }
}
