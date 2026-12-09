//! ImageHlp symbol options. Drydock has no guest debug symbol engine.

use super::kernel32::ERROR_NOT_SUPPORTED;
use crate::api::*;
use crate::export;
use crate::session::Session;

fn sym_set_options(s: &mut Session) -> ApiResult {
    let [options] = s.args::<1>()?;
    s.process.symbol_options = options;
    Ok(ApiRet::Ret(options))
}

fn sym_get_options(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(s.process.symbol_options))
}

fn sym_initialize(s: &mut Session) -> ApiResult {
    s.set_last_error(ERROR_NOT_SUPPORTED);
    Ok(ApiRet::Ret(0))
}

pub static IMAGEHLP_EXPORTS: &[ExportDef] = &[
    export!("SymGetOptions", 0, sym_get_options),
    export!("SymInitialize", 3, sym_initialize),
    export!("SymSetOptions", 1, sym_set_options),
];
