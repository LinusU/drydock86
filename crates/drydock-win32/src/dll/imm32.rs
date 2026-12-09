//! Input context management for a system without an installed IME.

use crate::api::*;
use crate::export;
use crate::session::Session;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct ImeState {
    contexts: BTreeMap<u32, InputContext>,
    windows: BTreeMap<u32, u32>,
    next: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct InputContext {
    owner: u32,
    open: bool,
    composition_window: [u8; 28],
}

impl ImeState {
    pub(super) fn remove_window(&mut self, hwnd: u32) {
        self.windows.remove(&hwnd);
    }
}

fn create_context(s: &mut Session) -> ApiResult {
    let owner = s.tid();
    let ime = &mut s.user.ime;
    let handle = ime.next.max(0x0200_0000);
    ime.next = handle + 1;
    ime.contexts.insert(
        handle,
        InputContext {
            owner,
            ..Default::default()
        },
    );
    Ok(ApiRet::Ret(handle))
}

fn destroy_context(s: &mut Session) -> ApiResult {
    let [handle] = s.args::<1>()?;
    let tid = s.tid();
    let ime = &mut s.user.ime;
    if !ime.contexts.get(&handle).is_some_and(|c| c.owner == tid) || ime.windows.values().any(|&v| v == handle) {
        return Ok(ApiRet::Ret(0));
    }
    ime.contexts.remove(&handle);
    Ok(ApiRet::Ret(1))
}

fn associate_context(s: &mut Session) -> ApiResult {
    let [hwnd, handle] = s.args::<2>()?;
    let tid = s.tid();
    if !s.window(hwnd).is_some_and(|w| w.tid == tid) {
        return Ok(ApiRet::Ret(0));
    }
    let ime = &mut s.user.ime;
    let old = if handle == 0 {
        ime.windows.remove(&hwnd)
    } else if ime.contexts.get(&handle).is_some_and(|c| c.owner == tid) {
        ime.windows.insert(hwnd, handle)
    } else {
        None
    };
    Ok(ApiRet::Ret(old.unwrap_or(0)))
}

fn get_context(s: &mut Session) -> ApiResult {
    let [hwnd] = s.args::<1>()?;
    Ok(ApiRet::Ret(s.user.ime.windows.get(&hwnd).copied().unwrap_or(0)))
}

fn release_context(s: &mut Session) -> ApiResult {
    let [hwnd, handle] = s.args::<2>()?;
    Ok(ApiRet::Ret((s.user.ime.windows.get(&hwnd) == Some(&handle)) as u32))
}

fn get_open_status(s: &mut Session) -> ApiResult {
    let [handle] = s.args::<1>()?;
    Ok(ApiRet::Ret(
        s.user.ime.contexts.get(&handle).is_some_and(|c| c.open) as u32
    ))
}

fn set_open_status(s: &mut Session) -> ApiResult {
    let [handle, open] = s.args::<2>()?;
    let tid = s.tid();
    let Some(ctx) = s.user.ime.contexts.get_mut(&handle).filter(|c| c.owner == tid) else {
        return Ok(ApiRet::Ret(0));
    };
    ctx.open = open != 0;
    Ok(ApiRet::Ret(1))
}

fn set_composition_window(s: &mut Session) -> ApiResult {
    let [handle, form] = s.args::<2>()?;
    let tid = s.tid();
    let Some(ctx) = s
        .user
        .ime
        .contexts
        .get_mut(&handle)
        .filter(|c| c.owner == tid && form != 0)
    else {
        return Ok(ApiRet::Ret(0));
    };
    ctx.composition_window.copy_from_slice(s.mem.slice(form, 28)?);
    Ok(ApiRet::Ret(1))
}

fn get_composition_window(s: &mut Session) -> ApiResult {
    let [handle, form] = s.args::<2>()?;
    let Some(ctx) = s.user.ime.contexts.get(&handle).filter(|_| form != 0) else {
        return Ok(ApiRet::Ret(0));
    };
    s.mem.write(form, &ctx.composition_window)?;
    Ok(ApiRet::Ret(1))
}

fn get_composition_string(s: &mut Session) -> ApiResult {
    let [handle, _, _, _] = s.args::<4>()?;
    let ret = if s.user.ime.contexts.contains_key(&handle) {
        -1i32 // IMM_ERROR_NODATA
    } else {
        -2i32 // IMM_ERROR_GENERAL
    };
    Ok(ApiRet::Ret(ret as u32))
}

fn unavailable(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(0))
}

pub(super) static IMM32_EXPORTS: &[ExportDef] = &[
    export!("ImmAssociateContext", 2, associate_context),
    export!("ImmCreateContext", 0, create_context),
    export!("ImmDestroyContext", 1, destroy_context),
    export!("ImmGetCandidateListA", 4, unavailable),
    export!("ImmGetCompositionStringA", 4, get_composition_string),
    export!("ImmGetCompositionStringW", 4, get_composition_string),
    export!("ImmGetCompositionWindow", 2, get_composition_window),
    export!("ImmGetContext", 1, get_context),
    export!("ImmGetDefaultIMEWnd", 1, unavailable),
    export!("ImmGetDescriptionA", 3, unavailable),
    export!("ImmGetOpenStatus", 1, get_open_status),
    export!("ImmGetProperty", 2, unavailable),
    export!("ImmNotifyIME", 4, unavailable),
    export!("ImmReleaseContext", 2, release_context),
    export!("ImmSetCompositionStringA", 6, unavailable),
    export!("ImmSetCompositionWindow", 2, set_composition_window),
    export!("ImmSetOpenStatus", 2, set_open_status),
];
