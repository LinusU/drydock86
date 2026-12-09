//! Winsock 1.1 and 2.2, with opt-in IPv4 sockets on Unix hosts.

use crate::api::*;
use crate::export;
use crate::session::Session;
use std::net::Ipv4Addr;

pub(super) const WSAEFAULT: u32 = 10014;
const WSAENOBUFS: u32 = 10055;
const WSAEAFNOSUPPORT: u32 = 10047;
pub(super) const WSAENETDOWN: u32 = 10050;
const WSAHOST_NOT_FOUND: u32 = 11001;
const SOCKET_ERROR: u32 = !0;
pub(super) const AF_INET: u16 = 2;
const HOSTENT_SIZE: u32 = 48;

pub(super) fn fail(s: &mut Session, err: u32, ret: u32) -> ApiResult {
    s.sched.cur_mut().winsock_error = err;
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
    let status = if local_address(s).is_some() {
        "Running"
    } else {
        "Running (no network adapter)"
    };
    s.write_str_trunc(data + 261, 129, status)?;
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
    Ok(ApiRet::Ret(s.sched.cur().winsock_error))
}
fn wsa_set_last_error(s: &mut Session) -> ApiResult {
    let [e] = s.args::<1>()?;
    s.sched.cur_mut().winsock_error = e;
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

fn parse_ipv4(text: &str) -> Option<Ipv4Addr> {
    let text = text.trim();
    let parts = text.split('.');
    let count = parts.clone().count();
    if count > 4 {
        return None;
    }
    let mut address = 0u32;
    for (index, part) in parts.enumerate() {
        let (digits, radix) = match part.as_bytes() {
            [b'0', b'x' | b'X', ..] => (&part[2..], 16),
            [b'0', ..] => (part, 8),
            _ => (part, 10),
        };
        if digits.starts_with('+') {
            return None;
        }
        let value = u32::from_str_radix(digits, radix).ok()?;
        // The last component occupies all remaining octets.
        if index + 1 == count {
            return (value <= u32::MAX >> (index * 8)).then(|| Ipv4Addr::from(address | value));
        }
        address |= u32::from(u8::try_from(value).ok()?) << ((3 - index) * 8);
    }
    None
}

fn inet_addr(s: &mut Session) -> ApiResult {
    let [text] = s.args::<1>()?;
    let address = s.read_str_opt(text)?.as_deref().and_then(parse_ipv4);
    Ok(ApiRet::Ret(
        address.map_or(!0, |addr| u32::from_le_bytes(addr.octets())),
    ))
}

fn inet_ntoa(s: &mut Session) -> ApiResult {
    let [addr] = s.args::<1>()?;
    let Some(base) = winsock_buffer(s) else {
        return fail(s, WSAENOBUFS, 0);
    };
    let text = Ipv4Addr::from(addr.to_le_bytes()).to_string();
    s.write_str_trunc(base + HOSTENT_SIZE, 16, &text)?;
    Ok(ApiRet::Ret(base + HOSTENT_SIZE))
}

/// Enable host sockets explicitly. The selected address is also reported as the
/// guest machine's IPv4 address. Fresh sessions otherwise remain offline.
pub fn enable_network(s: &mut Session, address: Ipv4Addr) -> Result<(), &'static str> {
    #[cfg(unix)]
    {
        if address.is_unspecified() || address.is_broadcast() || address.is_multicast() {
            return Err("select a concrete local IPv4 address for Winsock");
        }
        s.host.sockets.local = Some(address);
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (s, address);
        Err("host Winsock sockets are supported on Unix")
    }
}

fn local_address(s: &Session) -> Option<Ipv4Addr> {
    #[cfg(unix)]
    {
        s.host.sockets.local
    }
    #[cfg(not(unix))]
    {
        let _ = s;
        None
    }
}

#[cfg(unix)]
use super::winsock_net::{
    accept, bind, closesocket, connect, enum_network_events, event_select, getpeername, getsockname, getsockopt,
    ioctlsocket, listen, recv, recvfrom, select, send, sendto, setsockopt, shutdown, socket, wsa_fd_is_set,
};

#[cfg(not(unix))]
fn net_down(s: &mut Session) -> ApiResult {
    fail(s, WSAENETDOWN, SOCKET_ERROR)
}

#[cfg(not(unix))]
macro_rules! offline {
    ($($name:ident),* $(,)?) => {
        $(use net_down as $name;)*
    };
}

#[cfg(not(unix))]
offline!(
    accept,
    bind,
    closesocket,
    connect,
    enum_network_events,
    event_select,
    getpeername,
    getsockname,
    getsockopt,
    ioctlsocket,
    listen,
    recv,
    recvfrom,
    select,
    send,
    sendto,
    setsockopt,
    shutdown,
    socket,
    wsa_fd_is_set,
);

fn gethostname(s: &mut Session) -> ApiResult {
    let [buf, cap] = s.args::<2>()?;
    let name = s.config.windows.computer_name.clone();
    match s.write_str_buf(buf, cap, &name)? {
        Ok(_) => Ok(ApiRet::Ret(0)),
        Err(_) => fail(s, WSAEFAULT, SOCKET_ERROR),
    }
}

fn winsock_buffer(s: &mut Session) -> Option<u32> {
    let base = s.sched.cur().winsock_buffer;
    if base != 0 {
        return Some(base);
    }
    let base = s.heaps.alloc(&mut s.mem, s.process.sys_heap, HOSTENT_SIZE + 16, true)?;
    s.sched.cur_mut().winsock_buffer = base;
    Some(base)
}

/// HOSTENT followed by its empty alias list, address list, address and name.
fn hostent(s: &mut Session, name: &str, address: Ipv4Addr) -> ApiResult {
    let Some(base) = winsock_buffer(s) else {
        return fail(s, WSAENOBUFS, 0);
    };
    let aliases = base + 16;
    let addresses = base + 20;
    let ip = base + 28;
    let name_ptr = base + 32;
    s.mem.write_u32(base, name_ptr)?;
    s.mem.write_u32(base + 4, aliases)?;
    s.mem.write_u16(base + 8, AF_INET)?;
    s.mem.write_u16(base + 10, 4)?;
    s.mem.write_u32(base + 12, addresses)?;
    s.mem.write_u32(aliases, 0)?;
    s.mem.write_u32(addresses, ip)?;
    s.mem.write_u32(addresses + 4, 0)?;
    s.mem.write(ip, &address.octets())?;
    s.write_str_trunc(name_ptr, 16, name)?;
    Ok(ApiRet::Ret(base))
}

fn gethostbyname(s: &mut Session) -> ApiResult {
    let [name] = s.args::<1>()?;
    let name = s.read_str_opt(name)?.unwrap_or_default();
    let computer_name = s.config.windows.computer_name.clone();
    if name.is_empty() || name.eq_ignore_ascii_case(&computer_name) {
        return hostent(s, &computer_name, local_address(s).unwrap_or(Ipv4Addr::LOCALHOST));
    }
    if name.eq_ignore_ascii_case("localhost") {
        return hostent(s, "localhost", Ipv4Addr::LOCALHOST);
    }
    match name.parse::<Ipv4Addr>() {
        Ok(addr) => hostent(s, &addr.to_string(), addr),
        Err(_) => fail(s, WSAHOST_NOT_FOUND, 0),
    }
}

fn gethostbyaddr(s: &mut Session) -> ApiResult {
    let [addr, len, family] = s.args::<3>()?;
    if family != AF_INET as u32 {
        return fail(s, WSAEAFNOSUPPORT, 0);
    }
    let mut octets = [0; 4];
    if len != 4 || addr == 0 || s.mem.read(addr, &mut octets).is_err() {
        return fail(s, WSAEFAULT, 0);
    }
    let addr = Ipv4Addr::from(octets);
    if addr == Ipv4Addr::LOCALHOST {
        hostent(s, "localhost", addr)
    } else if local_address(s) == Some(addr) {
        let name = s.config.windows.computer_name.clone();
        hostent(s, &name, addr)
    } else {
        fail(s, WSAHOST_NOT_FOUND, 0)
    }
}

pub static WSOCK32_EXPORTS: &[ExportDef] = &[
    export!("accept" @ 1, 3, accept),
    export!("bind" @ 2, 3, bind),
    export!("closesocket" @ 3, 1, closesocket),
    export!("connect" @ 4, 3, connect),
    export!("getpeername" @ 5, 3, getpeername),
    export!("getsockname" @ 6, 3, getsockname),
    export!("getsockopt" @ 7, 5, getsockopt),
    export!("htonl" @ 8, 1, htonl),
    export!("htons" @ 9, 1, htons),
    export!("ioctlsocket" @ 10, 3, ioctlsocket),
    export!("inet_addr" @ 11, 1, inet_addr),
    export!("inet_ntoa" @ 12, 1, inet_ntoa),
    export!("listen" @ 13, 2, listen),
    export!("ntohl" @ 14, 1, htonl),
    export!("ntohs" @ 15, 1, htons),
    export!("recv" @ 16, 4, recv),
    export!("recvfrom" @ 17, 6, recvfrom),
    export!("select" @ 18, 5, select),
    export!("send" @ 19, 4, send),
    export!("sendto" @ 20, 6, sendto),
    export!("setsockopt" @ 21, 5, setsockopt),
    export!("shutdown" @ 22, 2, shutdown),
    export!("socket" @ 23, 3, socket),
    export!("gethostbyaddr" @ 51, 3, gethostbyaddr),
    export!("gethostbyname" @ 52, 1, gethostbyname),
    export!("gethostname" @ 57, 2, gethostname),
    export!("WSAGetLastError" @ 111, 0, wsa_get_last_error),
    export!("WSASetLastError" @ 112, 1, wsa_set_last_error),
    export!("WSAStartup" @ 115, 2, wsa_startup),
    export!("WSACleanup" @ 116, 0, wsa_cleanup),
    export!("__WSAFDIsSet" @ 151, 2, wsa_fd_is_set),
];

// url.dll: keep Internet availability separate from an optional socket transport.
fn inet_is_offline(s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(u32::from(local_address(s).is_none())))
}

/// ws2_32 keeps the Winsock 1.1 ordinals for the functions both versions share.
pub static WS2_32_EXPORTS: &[ExportDef] = &[
    export!("accept" @ 1, 3, accept),
    export!("bind" @ 2, 3, bind),
    export!("closesocket" @ 3, 1, closesocket),
    export!("connect" @ 4, 3, connect),
    export!("getpeername" @ 5, 3, getpeername),
    export!("getsockname" @ 6, 3, getsockname),
    export!("getsockopt" @ 7, 5, getsockopt),
    export!("htonl" @ 8, 1, htonl),
    export!("htons" @ 9, 1, htons),
    export!("ioctlsocket" @ 10, 3, ioctlsocket),
    export!("inet_addr" @ 11, 1, inet_addr),
    export!("inet_ntoa" @ 12, 1, inet_ntoa),
    export!("listen" @ 13, 2, listen),
    export!("ntohl" @ 14, 1, htonl),
    export!("ntohs" @ 15, 1, htons),
    export!("recv" @ 16, 4, recv),
    export!("recvfrom" @ 17, 6, recvfrom),
    export!("select" @ 18, 5, select),
    export!("send" @ 19, 4, send),
    export!("sendto" @ 20, 6, sendto),
    export!("setsockopt" @ 21, 5, setsockopt),
    export!("shutdown" @ 22, 2, shutdown),
    export!("socket" @ 23, 3, socket),
    export!("gethostbyaddr" @ 51, 3, gethostbyaddr),
    export!("gethostbyname" @ 52, 1, gethostbyname),
    export!("gethostname" @ 57, 2, gethostname),
    export!("WSAGetLastError" @ 111, 0, wsa_get_last_error),
    export!("WSASetLastError" @ 112, 1, wsa_set_last_error),
    export!("WSAStartup" @ 115, 2, ws2_wsa_startup),
    export!("WSACleanup" @ 116, 0, wsa_cleanup),
    export!("__WSAFDIsSet" @ 151, 2, wsa_fd_is_set),
    export!("WSAEventSelect", 3, event_select),
    export!("WSAEnumNetworkEvents", 3, enum_network_events),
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

#[cfg(test)]
mod tests {
    use super::parse_ipv4;
    use crate::session::{RunLimit, RunStop};
    use drydock_fixtures::PeBuilder;
    use iced_x86::code_asm::*;

    #[test]
    fn legacy_address_notation() {
        for text in ["127.0.0.1", "127.1", "0177.0.0x1", "0x7f000001"] {
            assert_eq!(parse_ipv4(text), Some(std::net::Ipv4Addr::LOCALHOST), "{text}");
        }
        for text in ["", "+127.0.0.1", "127.256.0.1", "127.0.0.1.1", "127.0x", "127.0.65536"] {
            assert_eq!(parse_ipv4(text), None, "{text}");
        }
    }

    #[test]
    fn resolves_the_guest_computer_name() {
        let mut result = 0;
        let pe = PeBuilder::new()
            .import("WS2_32.DLL", &["gethostname", "gethostbyname"])
            .import("KERNEL32.DLL", &["ExitProcess"])
            .bss(32)
            .build(|a, l| {
                let name = l.data;
                result = name + 16;
                a.push(16)?;
                a.push(name as i32)?;
                a.call(dword_ptr(l.import("WS2_32.DLL", "gethostname")))?;
                a.mov(dword_ptr(result), eax)?;
                a.push(name as i32)?;
                a.call(dword_ptr(l.import("WS2_32.DLL", "gethostbyname")))?;
                let mut done = a.create_label();
                a.test(eax, eax)?;
                a.jz(done)?;
                a.mov(edx, dword_ptr(eax + 8))?;
                a.mov(dword_ptr(result + 4), edx)?;
                a.mov(edx, dword_ptr(eax + 12))?;
                a.mov(edx, dword_ptr(edx))?;
                a.mov(edx, dword_ptr(edx))?;
                a.mov(dword_ptr(result + 8), edx)?;
                a.set_label(&mut done)?;
                a.push(0)?;
                a.call(dword_ptr(l.import("KERNEL32.DLL", "ExitProcess")))
            });
        let mut s = crate::testutil::session_with(&pe);
        s.config.windows.computer_name = "DOCK-TEST".into();
        let stop = s.run(RunLimit {
            until_ns: 1_000_000_000,
            max_insns: None,
            stop_on_present: false,
            jump_idle: true,
        });
        assert_eq!(stop, RunStop::Exited { code: 0 });
        assert_eq!(s.mem.read_vec(result - 16, 10).unwrap(), b"DOCK-TEST\0");
        assert_eq!(s.mem.read_u32(result).unwrap(), 0);
        assert_eq!(s.mem.read_u32(result + 4).unwrap(), 0x0004_0002);
        assert_eq!(s.mem.read_vec(result + 8, 4).unwrap(), [127, 0, 0, 1]);
    }
}
