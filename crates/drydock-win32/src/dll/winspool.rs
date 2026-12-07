//! Printer handles for the virtual environment, which has no print provider.
use crate::api::*;
use crate::export;
use crate::session::Session;

fn close_printer(s: &mut Session) -> ApiResult {
    // No API in the virtual environment creates a printer handle.
    s.set_last_error(6); // ERROR_INVALID_HANDLE
    Ok(ApiRet::Ret(0))
}

pub static WINSPOOL_EXPORTS: &[ExportDef] = &[export!("ClosePrinter", 1, close_printer)];
