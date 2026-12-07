//! wsock32 and ws2_32: Winsock 1.1 and 2.2 for a machine with no network adapter,
//! plus the small network-adjacent DLLs (url).
//!
//! The emulated machine is offline: the stack starts up, byte-order helpers work, names
//! do not resolve, and no socket can be created (WSAENETDOWN).

use crate::api::*;
use crate::export;
use crate::session::Session;

const WSAENETDOWN: u32 = 10050;
const WSAHOST_NOT_FOUND: u32 = 11001;
const INVALID_SOCKET: u32 = !0;
const SOCKET_ERROR: u32 = !0;
const HOST_NAME: &str = "DRYDOCK";

fn fail(s: &mut Session, err: u32, ret: u32) -> ApiResult {
    s.process.wsa_error = err;
    Ok(ApiRet::Ret(ret))
}

/// WSAStartup of a stack whose highest version is `high` (major in the low byte).
fn startup(s: &mut Session, high: u16, description: &str) -> ApiResult {
    let [version, data] = s.args::<2>()?;
    let (major, minor) = (version & 0xff, (version >> 8) & 0xff);
    if major == 0 {
        return Ok(ApiRet::Ret(10092)); // WSAVERNOTSUPPORTED
    }
    let (hmajor, hminor) = ((high & 0xff) as u32, (high >> 8) as u32);
    // The version used is the lower of the requested one and the highest supported.
    let used = if (major, minor) < (hmajor, hminor) {
        version as u16
    } else {
        high
    };
    // WSADATA: wVersion, wHighVersion, szDescription[257], szSystemStatus[129],
    // iMaxSockets, iMaxUdpDg, lpVendorInfo.
    s.mem.fill(data, 400, 0)?;
    s.mem.write_u16(data, used)?;
    s.mem.write_u16(data + 2, high)?;
    s.write_str_trunc(data + 4, 257, description)?;
    s.write_str_trunc(data + 261, 129, "Running (no network adapter)")?;
    // Winsock 2 reports 0 for the obsolete socket and datagram limits.
    if hmajor < 2 {
        s.mem.write_u16(data + 390, 32767)?;
        s.mem.write_u16(data + 392, 65467)?;
    }
    Ok(ApiRet::Ret(0))
}

fn wsa_startup(s: &mut Session) -> ApiResult {
    startup(s, 0x0101, "Drydock Winsock 1.1")
}

fn ws2_wsa_startup(s: &mut Session) -> ApiResult {
    startup(s, 0x0202, "Drydock Winsock 2.2")
}

fn wsa_cleanup(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(0))
}
fn wsa_get_last_error(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(s.process.wsa_error))
}
fn wsa_set_last_error(s: &mut Session) -> ApiResult {
    let [e] = s.args::<1>()?;
    s.process.wsa_error = e;
    Ok(ApiRet::Ret(0))
}

fn htons(s: &mut Session) -> ApiResult {
    let [v] = s.args::<1>()?;
    Ok(ApiRet::Ret((v as u16).swap_bytes() as u32))
}
fn htonl(s: &mut Session) -> ApiResult {
    let [v] = s.args::<1>()?;
    Ok(ApiRet::Ret(v.swap_bytes()))
}

fn socket(s: &mut Session) -> ApiResult {
    fail(s, WSAENETDOWN, INVALID_SOCKET)
}
/// Every operation on a socket fails: no socket handle can exist.
fn net_down(s: &mut Session) -> ApiResult {
    fail(s, WSAENETDOWN, SOCKET_ERROR)
}
fn accept(s: &mut Session) -> ApiResult {
    fail(s, WSAENETDOWN, INVALID_SOCKET)
}
fn closesocket(s: &mut Session) -> ApiResult {
    fail(s, 10038, SOCKET_ERROR) // WSAENOTSOCK
}

fn gethostname(s: &mut Session) -> ApiResult {
    let [buf, cap] = s.args::<2>()?;
    match s.write_str_buf(buf, cap, HOST_NAME)? {
        Ok(_) => Ok(ApiRet::Ret(0)),
        Err(_) => fail(s, 10014, SOCKET_ERROR), // WSAEFAULT
    }
}
fn gethostbyname(s: &mut Session) -> ApiResult {
    fail(s, WSAHOST_NOT_FOUND, 0)
}

pub static WSOCK32_EXPORTS: &[ExportDef] = &[
    export!("accept" @ 1, 3, accept),
    export!("bind" @ 2, 3, net_down),
    export!("closesocket" @ 3, 1, closesocket),
    export!("connect" @ 4, 3, net_down),
    export!("getsockname" @ 6, 3, net_down),
    export!("htonl" @ 8, 1, htonl),
    export!("htons" @ 9, 1, htons),
    export!("listen" @ 13, 2, net_down),
    export!("ntohl" @ 14, 1, htonl),
    export!("ntohs" @ 15, 1, htons),
    export!("recv" @ 16, 4, net_down),
    export!("send" @ 19, 4, net_down),
    export!("socket" @ 23, 3, socket),
    export!("gethostbyaddr" @ 51, 3, gethostbyname),
    export!("gethostbyname" @ 52, 1, gethostbyname),
    export!("gethostname" @ 57, 2, gethostname),
    export!("WSAGetLastError" @ 111, 0, wsa_get_last_error),
    export!("WSASetLastError" @ 112, 1, wsa_set_last_error),
    export!("WSAStartup" @ 115, 2, wsa_startup),
    export!("WSACleanup" @ 116, 0, wsa_cleanup),
];

// url.dll: the machine is offline.
fn inet_is_offline(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(1))
}

/// ws2_32 keeps the Winsock 1.1 ordinals for the functions both versions share.
pub static WS2_32_EXPORTS: &[ExportDef] = &[
    export!("accept" @ 1, 3, accept),
    export!("bind" @ 2, 3, net_down),
    export!("closesocket" @ 3, 1, closesocket),
    export!("connect" @ 4, 3, net_down),
    export!("getsockname" @ 6, 3, net_down),
    export!("htonl" @ 8, 1, htonl),
    export!("htons" @ 9, 1, htons),
    export!("listen" @ 13, 2, net_down),
    export!("ntohl" @ 14, 1, htonl),
    export!("ntohs" @ 15, 1, htons),
    export!("recv" @ 16, 4, net_down),
    export!("send" @ 19, 4, net_down),
    export!("socket" @ 23, 3, socket),
    export!("gethostbyaddr" @ 51, 3, gethostbyname),
    export!("gethostbyname" @ 52, 1, gethostbyname),
    export!("gethostname" @ 57, 2, gethostname),
    export!("WSAGetLastError" @ 111, 0, wsa_get_last_error),
    export!("WSASetLastError" @ 112, 1, wsa_set_last_error),
    export!("WSAStartup" @ 115, 2, ws2_wsa_startup),
    export!("WSACleanup" @ 116, 0, wsa_cleanup),
];

pub static URL_EXPORTS: &[ExportDef] = &[export!("InetIsOffline", 1, inet_is_offline)];

// WinINet has no transport in the offline guest environment.
fn internet_open(s: &mut Session) -> ApiResult {
    const ERROR_INTERNET_DISCONNECTED: u32 = 12163;
    s.set_last_error(ERROR_INTERNET_DISCONNECTED);
    Ok(ApiRet::Ret(0))
}

pub static WININET_EXPORTS: &[ExportDef] = &[
    export!("InternetOpenA", 5, internet_open),
    export!("InternetOpenW", 5, internet_open),
];
