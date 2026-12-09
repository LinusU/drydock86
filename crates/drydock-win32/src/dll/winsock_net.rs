//! Nonblocking host IPv4 sockets behind guest Winsock handles.

use super::winsock::{AF_INET, WSAEFAULT, WSAENETDOWN, fail};
use crate::api::*;
use crate::objects::{KObj, ObjId};
use crate::session::Session;
use std::collections::BTreeMap;
use std::io;
use std::mem::size_of;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;

const WSAEINVAL: u32 = 10022;
const WSAEWOULDBLOCK: u32 = 10035;
const WSAENOTSOCK: u32 = 10038;
const WSAEAFNOSUPPORT: u32 = 10047;
const WSAEMSGSIZE: u32 = 10040;
const WSAENOPROTOOPT: u32 = 10042;
const WSAEOPNOTSUPP: u32 = 10045;
const RETRY_NS: u64 = 1_000_000;
const FD_READ: u32 = 1;
const FD_WRITE: u32 = 2;
const FD_OOB: u32 = 4;
const FD_ACCEPT: u32 = 8;
const FD_CONNECT: u32 = 16;
const FD_CLOSE: u32 = 32;

#[derive(Default)]
pub(crate) struct Sockets {
    pub(crate) local: Option<Ipv4Addr>,
    entries: BTreeMap<u32, Socket>,
    next: u32,
    next_poll: u64,
}

struct Socket {
    fd: OwnedFd,
    stream: bool,
    nonblocking: bool,
    listening: bool,
    connecting: bool,
    connect_error: Option<u32>,
    connected: bool,
    event: Option<SocketEvent>,
}

struct SocketEvent {
    object: ObjId,
    mask: u32,
    enabled: u32,
    pending: u32,
    errors: [u32; 6],
}

impl Socket {
    fn new(fd: OwnedFd, stream: bool) -> Self {
        Self {
            fd,
            stream,
            nonblocking: false,
            listening: false,
            connecting: false,
            connect_error: None,
            connected: false,
            event: None,
        }
    }

    fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    fn rearm(&mut self, mask: u32) {
        if let Some(event) = &mut self.event {
            event.enabled |= event.mask & mask;
        }
    }

    fn ready(&self, events: i16) -> Result<i16, u32> {
        let mut pollfd = libc::pollfd {
            fd: self.fd(),
            events,
            revents: 0,
        };
        // One valid pollfd, no host wait.
        sys(unsafe { libc::poll(&mut pollfd, 1, 0) })?;
        Ok(pollfd.revents)
    }

    fn finish_connect(&mut self) -> Result<bool, u32> {
        if !self.connecting {
            return Ok(false);
        }
        let ready = self.ready(libc::POLLOUT)?;
        if ready == 0 {
            return Ok(false);
        }
        let error = read_option(self.fd(), libc::SOL_SOCKET, libc::SO_ERROR)?;
        self.connecting = false;
        self.connected = error == 0;
        self.connect_error = (error != 0).then(|| winsock_error(error));
        Ok(true)
    }
}

impl Sockets {
    fn insert(&mut self, socket: Socket) -> u32 {
        // SOCKET values belong to their own namespace and never expose a host fd.
        self.next = self.next.checked_add(1).expect("exhausted socket handles");
        self.entries.insert(self.next, socket);
        self.next
    }

    fn get(&self, id: u32) -> Result<&Socket, u32> {
        self.entries
            .get(&id)
            .ok_or(if self.local.is_some() { WSAENOTSOCK } else { WSAENETDOWN })
    }

    fn get_mut(&mut self, id: u32) -> Result<&mut Socket, u32> {
        self.entries
            .get_mut(&id)
            .ok_or(if self.local.is_some() { WSAENOTSOCK } else { WSAENETDOWN })
    }

    pub(crate) fn is_live(&self) -> bool {
        !self.entries.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

fn winsock_error(error: i32) -> u32 {
    match error {
        libc::EINTR => 10004,
        libc::EACCES | libc::EPERM => 10013,
        libc::EFAULT => WSAEFAULT,
        libc::EINVAL => WSAEINVAL,
        libc::EMFILE | libc::ENFILE => 10024,
        libc::EAGAIN | libc::EINPROGRESS => WSAEWOULDBLOCK,
        libc::EALREADY => 10037,
        libc::EBADF | libc::ENOTSOCK => WSAENOTSOCK,
        libc::EDESTADDRREQ => 10039,
        libc::EMSGSIZE => WSAEMSGSIZE,
        libc::EPROTOTYPE => 10041,
        libc::ENOPROTOOPT => WSAENOPROTOOPT,
        libc::EPROTONOSUPPORT => 10043,
        libc::EOPNOTSUPP => WSAEOPNOTSUPP,
        libc::EAFNOSUPPORT => WSAEAFNOSUPPORT,
        libc::EADDRINUSE => 10048,
        libc::EADDRNOTAVAIL => 10049,
        libc::ENETDOWN => WSAENETDOWN,
        libc::ENETUNREACH => 10051,
        libc::ENETRESET => 10052,
        libc::ECONNABORTED => 10053,
        libc::ECONNRESET => 10054,
        libc::ENOBUFS | libc::ENOMEM => 10055,
        libc::EISCONN => 10056,
        libc::ENOTCONN => 10057,
        libc::EPIPE | libc::ESHUTDOWN => 10058,
        libc::ETIMEDOUT => 10060,
        libc::ECONNREFUSED => 10061,
        libc::EHOSTUNREACH => 10065,
        _ => WSAEINVAL,
    }
}

fn last_error() -> u32 {
    winsock_error(io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL))
}

fn sys(value: i32) -> Result<u32, u32> {
    if value < 0 { Err(last_error()) } else { Ok(value as u32) }
}

fn transfer(value: isize) -> Result<u32, u32> {
    if value < 0 { Err(last_error()) } else { Ok(value as u32) }
}

fn ret(s: &mut Session, result: Result<u32, u32>) -> ApiResult {
    match result {
        Ok(value) => Ok(ApiRet::Ret(value)),
        Err(error) => fail(s, error, !0),
    }
}

fn retry(s: &Session, deadline: Option<u64>) -> ApiRet {
    let next = s.clock.now_ns().saturating_add(RETRY_NS);
    ApiRet::Block(Block {
        wait: WaitKind::Sleep,
        deadline: Some(deadline.map_or(next, |end| next.min(end))),
        cont: deadline.map_or(Cont::Retry, Cont::WinsockSelect),
    })
}

fn complete_io(s: &mut Session, id: u32, result: Result<u32, u32>) -> ApiResult {
    if result == Err(WSAEWOULDBLOCK) && s.host.sockets.get(id).is_ok_and(|socket| !socket.nonblocking) {
        return Ok(retry(s, None));
    }
    ret(s, result)
}

fn set_option(fd: RawFd, level: i32, option: i32, value: i32) -> Result<u32, u32> {
    // All supported options use a native integer payload.
    sys(unsafe { libc::setsockopt(fd, level, option, ptr::from_ref(&value).cast(), size_of::<i32>() as _) })
}

fn read_option(fd: RawFd, level: i32, option: i32) -> Result<i32, u32> {
    let mut value = 0i32;
    let mut len = size_of::<i32>() as libc::socklen_t;
    // The host can write at most the length of the local value.
    sys(unsafe { libc::getsockopt(fd, level, option, ptr::from_mut(&mut value).cast(), &mut len) })?;
    Ok(value)
}

fn open_fd(fd: i32) -> Result<OwnedFd, u32> {
    sys(fd)?;
    // The successful socket or accept call transferred ownership of the descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // Mark the descriptor close-on-exec and leave all host I/O nonblocking.
    sys(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    sys(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) })?;
    #[cfg(target_os = "macos")]
    set_option(fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_NOSIGPIPE, 1)?;
    Ok(fd)
}

fn sockaddr(s: &Session, addr: u32, len: u32) -> Result<libc::sockaddr_in, u32> {
    let mut bytes = [0; 16];
    if addr == 0 || len < 16 || s.mem.read(addr, &mut bytes).is_err() {
        return Err(WSAEFAULT);
    }
    if u16::from_le_bytes([bytes[0], bytes[1]]) != AF_INET {
        return Err(WSAEAFNOSUPPORT);
    }
    // A zero-initialized sockaddr has no platform-private flags.
    let mut native: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    #[cfg(target_os = "macos")]
    {
        native.sin_len = size_of::<libc::sockaddr_in>() as u8;
    }
    native.sin_family = libc::AF_INET as _;
    native.sin_port = u16::from_ne_bytes([bytes[2], bytes[3]]);
    native.sin_addr.s_addr = u32::from_ne_bytes(bytes[4..8].try_into().unwrap());
    Ok(native)
}

fn check_output(s: &Session, addr: u32, len: u32) -> Result<(), u32> {
    if addr == 0 || s.mem.read_u32(len).unwrap_or(0) < 16 || !s.mem.is_writable(addr, 16) || !s.mem.is_writable(len, 4)
    {
        return Err(WSAEFAULT);
    }
    Ok(())
}

fn check_address(s: &Session, native: &libc::sockaddr_in) -> Result<(), u32> {
    let remote = Ipv4Addr::from(native.sin_addr.s_addr.to_ne_bytes());
    if s.host.sockets.local.is_some_and(|local| local.is_loopback()) && !remote.is_loopback() {
        return Err(10051); // WSAENETUNREACH
    }
    Ok(())
}

fn write_addr(s: &mut Session, addr: u32, len: u32, native: libc::sockaddr_in) -> Result<(), u32> {
    let mut bytes = [0; 16];
    bytes[..2].copy_from_slice(&AF_INET.to_le_bytes());
    bytes[2..4].copy_from_slice(&native.sin_port.to_ne_bytes());
    bytes[4..8].copy_from_slice(&native.sin_addr.s_addr.to_ne_bytes());
    s.mem.write(addr, &bytes).map_err(|_| WSAEFAULT)?;
    s.mem.write_u32(len, 16).map_err(|_| WSAEFAULT)
}

pub(super) fn socket(s: &mut Session) -> ApiResult {
    let [family, kind, protocol] = s.args::<3>()?;
    let result = (|| {
        if s.host.sockets.local.is_none() {
            return Err(WSAENETDOWN);
        }
        if family != AF_INET as u32 {
            return Err(WSAEAFNOSUPPORT);
        }
        let (kind, stream) = match (kind, protocol) {
            (1, 0 | 6) => (libc::SOCK_STREAM, true),
            (2, 0 | 17) => (libc::SOCK_DGRAM, false),
            (1 | 2, _) => return Err(10043),
            _ => return Err(10044),
        };
        // Only ordinary IPv4 streams and datagrams can be created.
        let fd = open_fd(unsafe { libc::socket(libc::AF_INET, kind, protocol as i32) })?;
        Ok(s.host.sockets.insert(Socket::new(fd, stream)))
    })();
    ret(s, result)
}

pub(super) fn closesocket(s: &mut Session) -> ApiResult {
    let [id] = s.args::<1>()?;
    let result = s.host.sockets.entries.remove(&id).map(|_| 0).ok_or(WSAENOTSOCK);
    ret(s, result)
}

pub(super) fn bind(s: &mut Session) -> ApiResult {
    let [id, addr, len] = s.args::<3>()?;
    let result = (|| {
        let socket = s.host.sockets.get(id)?;
        let mut native = sockaddr(s, addr, len)?;
        let local = s.host.sockets.local.unwrap();
        // Keep loopback-only sessions on loopback. LAN datagrams retain wildcard
        // binding to receive broadcasts alongside unicast.
        if native.sin_addr.s_addr == 0 && (local.is_loopback() || socket.stream) {
            native.sin_addr.s_addr = u32::from_ne_bytes(local.octets());
        }
        check_address(s, &native)?;
        sys(unsafe {
            libc::bind(
                socket.fd(),
                ptr::from_ref(&native).cast(),
                size_of::<libc::sockaddr_in>() as _,
            )
        })
    })();
    ret(s, result)
}

pub(super) fn listen(s: &mut Session) -> ApiResult {
    let [id, backlog] = s.args::<2>()?;
    let result = s.host.sockets.get_mut(id).and_then(|socket| {
        sys(unsafe { libc::listen(socket.fd(), backlog as i32) })?;
        socket.listening = true;
        Ok(0)
    });
    ret(s, result)
}

pub(super) fn accept(s: &mut Session) -> ApiResult {
    let [id, addr, len] = s.args::<3>()?;
    let result = (|| {
        if addr != 0 {
            check_output(s, addr, len)?;
        }
        let socket = s.host.sockets.get_mut(id)?;
        socket.rearm(FD_ACCEPT);
        let mut native: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        let mut size = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let fd = open_fd(unsafe { libc::accept(socket.fd(), ptr::from_mut(&mut native).cast(), &mut size) })?;
        let mut accepted = Socket::new(fd, true);
        accepted.nonblocking = socket.nonblocking;
        accepted.connected = true;
        if addr != 0 {
            write_addr(s, addr, len, native)?;
        }
        Ok(s.host.sockets.insert(accepted))
    })();
    complete_io(s, id, result)
}

pub(super) fn connect(s: &mut Session) -> ApiResult {
    let [id, addr, len] = s.args::<3>()?;
    let result = (|| {
        let native = sockaddr(s, addr, len)?;
        check_address(s, &native)?;
        let socket = s.host.sockets.get_mut(id)?;
        if socket.connecting {
            if socket.nonblocking {
                return Err(10037); // WSAEALREADY
            }
            if !socket.finish_connect()? {
                return Err(WSAEWOULDBLOCK);
            }
            return socket.connect_error.take().map_or(Ok(0), Err);
        }
        match sys(unsafe {
            libc::connect(
                socket.fd(),
                ptr::from_ref(&native).cast(),
                size_of::<libc::sockaddr_in>() as _,
            )
        }) {
            Ok(_) => {
                socket.connected = true;
                Ok(0)
            }
            Err(WSAEWOULDBLOCK) => {
                socket.connecting = true;
                Err(WSAEWOULDBLOCK)
            }
            Err(error) => Err(error),
        }
    })();
    complete_io(s, id, result)
}

fn socket_name(s: &mut Session, peer: bool) -> ApiResult {
    let [id, addr, len] = s.args::<3>()?;
    let result = (|| {
        let socket = s.host.sockets.get(id)?;
        check_output(s, addr, len)?;
        let mut native: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        let mut size = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let f = if peer { libc::getpeername } else { libc::getsockname };
        sys(unsafe { f(socket.fd(), ptr::from_mut(&mut native).cast(), &mut size) })?;
        write_addr(s, addr, len, native)?;
        Ok(0)
    })();
    ret(s, result)
}

pub(super) fn getpeername(s: &mut Session) -> ApiResult {
    socket_name(s, true)
}

pub(super) fn getsockname(s: &mut Session) -> ApiResult {
    socket_name(s, false)
}

fn io_flags(flags: u32, send: bool) -> Result<i32, u32> {
    let native = match (send, flags) {
        (_, 0) => 0,
        (_, 1) => libc::MSG_OOB,
        (false, 2) => libc::MSG_PEEK,
        (true, 4) => libc::MSG_DONTROUTE,
        _ => return Err(WSAEOPNOTSUPP),
    };
    #[cfg(not(target_os = "macos"))]
    let native = if send { native | libc::MSG_NOSIGNAL } else { native };
    Ok(native)
}

fn send_bytes(s: &mut Session, id: u32, buf: u32, len: u32, flags: u32, to: Option<(u32, u32)>) -> ApiResult {
    let result = (|| {
        let socket = s.host.sockets.get_mut(id)?;
        let fd = socket.fd();
        socket.rearm(FD_WRITE);
        let flags = io_flags(flags, true)?;
        // Stream sends may complete partially. Reject oversize datagrams.
        if (len as i32) < 0 || (!socket.stream && len > 65_507) {
            return Err(WSAEMSGSIZE);
        }
        let bytes = s.mem.read_vec(buf, len.min(65_536)).map_err(|_| WSAEFAULT)?;
        if let Some((addr, len)) = to {
            let native = sockaddr(s, addr, len)?;
            check_address(s, &native)?;
            transfer(unsafe {
                libc::sendto(
                    fd,
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    flags,
                    ptr::from_ref(&native).cast(),
                    size_of::<libc::sockaddr_in>() as _,
                )
            })
        } else {
            transfer(unsafe { libc::send(fd, bytes.as_ptr().cast(), bytes.len(), flags) })
        }
    })();
    complete_io(s, id, result)
}

fn receive_bytes(s: &mut Session, id: u32, buf: u32, len: u32, flags: u32, from: Option<(u32, u32)>) -> ApiResult {
    let result = (|| {
        if let Some((addr, len)) = from {
            check_output(s, addr, len)?;
        }
        let socket = s.host.sockets.get_mut(id)?;
        let fd = socket.fd();
        let flags = io_flags(flags, false)?;
        socket.rearm(if flags == libc::MSG_OOB { FD_OOB } else { FD_READ });
        if (len as i32) < 0 {
            return Err(WSAEINVAL);
        }
        let length = len.min(65_536);
        if !s.mem.is_writable(buf, length) {
            return Err(WSAEFAULT);
        }
        let mut bytes = vec![0; length as usize];
        let count = if let Some((addr, len)) = from {
            let mut native: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            let mut size = size_of::<libc::sockaddr_in>() as libc::socklen_t;
            let count = transfer(unsafe {
                libc::recvfrom(
                    fd,
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                    flags,
                    ptr::from_mut(&mut native).cast(),
                    &mut size,
                )
            })?;
            write_addr(s, addr, len, native)?;
            count
        } else {
            transfer(unsafe { libc::recv(fd, bytes.as_mut_ptr().cast(), bytes.len(), flags) })?
        };
        s.mem.write(buf, &bytes[..count as usize]).map_err(|_| WSAEFAULT)?;
        Ok(count)
    })();
    complete_io(s, id, result)
}

pub(super) fn send(s: &mut Session) -> ApiResult {
    let [id, buf, len, flags] = s.args::<4>()?;
    send_bytes(s, id, buf, len, flags, None)
}

pub(super) fn sendto(s: &mut Session) -> ApiResult {
    let [id, buf, len, flags, addr, size] = s.args::<6>()?;
    send_bytes(s, id, buf, len, flags, (addr != 0).then_some((addr, size)))
}

pub(super) fn recv(s: &mut Session) -> ApiResult {
    let [id, buf, len, flags] = s.args::<4>()?;
    receive_bytes(s, id, buf, len, flags, None)
}

pub(super) fn recvfrom(s: &mut Session) -> ApiResult {
    let [id, buf, len, flags, addr, size] = s.args::<6>()?;
    receive_bytes(s, id, buf, len, flags, (addr != 0).then_some((addr, size)))
}

pub(super) fn shutdown(s: &mut Session) -> ApiResult {
    let [id, how] = s.args::<2>()?;
    let result = s.host.sockets.get(id).and_then(|socket| {
        let how = match how {
            0 => libc::SHUT_RD,
            1 => libc::SHUT_WR,
            2 => libc::SHUT_RDWR,
            _ => return Err(WSAEINVAL),
        };
        sys(unsafe { libc::shutdown(socket.fd(), how) })
    });
    ret(s, result)
}

fn socket_option(level: u32, option: u32) -> Result<(i32, i32), u32> {
    let pair = match (level, option) {
        (0xffff, 0x4) => (libc::SOL_SOCKET, libc::SO_REUSEADDR),
        (0xffff, 0x8) => (libc::SOL_SOCKET, libc::SO_KEEPALIVE),
        (0xffff, 0x10) => (libc::SOL_SOCKET, libc::SO_DONTROUTE),
        (0xffff, 0x20) => (libc::SOL_SOCKET, libc::SO_BROADCAST),
        (0xffff, 0x1001) => (libc::SOL_SOCKET, libc::SO_SNDBUF),
        (0xffff, 0x1002) => (libc::SOL_SOCKET, libc::SO_RCVBUF),
        (0xffff, 0x1007) => (libc::SOL_SOCKET, libc::SO_ERROR),
        (0xffff, 0x1008) => (libc::SOL_SOCKET, libc::SO_TYPE),
        (6, 1) => (libc::IPPROTO_TCP, libc::TCP_NODELAY),
        _ => return Err(WSAENOPROTOOPT),
    };
    Ok(pair)
}

pub(super) fn setsockopt(s: &mut Session) -> ApiResult {
    let [id, level, option, buf, len] = s.args::<5>()?;
    let result = (|| {
        let socket = s.host.sockets.get(id)?;
        let (level, option) = socket_option(level, option)?;
        if len < 4 {
            return Err(WSAEFAULT);
        }
        let value = s.mem.read_i32(buf).map_err(|_| WSAEFAULT)?;
        // BSD needs SO_REUSEPORT in addition to SO_REUSEADDR for simultaneous
        // UDP wildcard binds and delivery of broadcasts to each socket.
        #[cfg(target_os = "macos")]
        if !socket.stream && level == libc::SOL_SOCKET && option == libc::SO_REUSEADDR {
            set_option(socket.fd(), libc::SOL_SOCKET, libc::SO_REUSEPORT, value)?;
        }
        set_option(socket.fd(), level, option, value)
    })();
    ret(s, result)
}

pub(super) fn getsockopt(s: &mut Session) -> ApiResult {
    let [id, level, option, buf, len] = s.args::<5>()?;
    let result = (|| {
        let socket = s.host.sockets.get_mut(id)?;
        let (level, option) = socket_option(level, option)?;
        if s.mem.read_u32(len).unwrap_or(0) < 4 {
            return Err(WSAEFAULT);
        }
        let value = if level == libc::SOL_SOCKET && option == libc::SO_ERROR {
            socket.connect_error.take().unwrap_or(
                read_option(socket.fd(), level, option)
                    .map(|error| if error == 0 { 0 } else { winsock_error(error) })?,
            )
        } else {
            read_option(socket.fd(), level, option)? as u32
        };
        s.mem.write_u32(buf, value).map_err(|_| WSAEFAULT)?;
        s.mem.write_u32(len, 4).map_err(|_| WSAEFAULT)?;
        Ok(0)
    })();
    ret(s, result)
}

pub(super) fn ioctlsocket(s: &mut Session) -> ApiResult {
    let [id, cmd, arg] = s.args::<3>()?;
    let result = (|| {
        let socket = s.host.sockets.get_mut(id)?;
        match cmd {
            0x8004_667e => {
                let mode = s.mem.read_u32(arg).map_err(|_| WSAEFAULT)? != 0;
                if !mode && socket.event.is_some() {
                    return Err(WSAEINVAL);
                }
                socket.nonblocking = mode;
            }
            0x4004_667f => {
                let mut available = 0i32;
                sys(unsafe { libc::ioctl(socket.fd(), libc::FIONREAD as _, &mut available) })?;
                s.mem.write_u32(arg, available as u32).map_err(|_| WSAEFAULT)?;
            }
            _ => return Err(WSAEINVAL),
        }
        Ok(0)
    })();
    ret(s, result)
}

fn fd_set(s: &Session, addr: u32) -> Result<Vec<u32>, u32> {
    if addr == 0 {
        return Ok(Vec::new());
    }
    let count = s.mem.read_u32(addr).map_err(|_| WSAEFAULT)?;
    if count > 64 {
        return Err(WSAEINVAL);
    }
    (0..count)
        .map(|i| s.mem.read_u32(addr.wrapping_add(4 + i * 4)).map_err(|_| WSAEFAULT))
        .collect()
}

pub(super) fn wsa_fd_is_set(s: &mut Session) -> ApiResult {
    let [id, addr] = s.args::<2>()?;
    let result = fd_set(s, addr).map(|set| u32::from(set.contains(&id)));
    ret(s, result)
}

pub(super) fn select(s: &mut Session) -> ApiResult {
    select_until(s, None)
}

pub(crate) fn select_until(s: &mut Session, deadline: Option<u64>) -> ApiResult {
    let [_, reads, writes, exceptions, timeout] = s.args::<5>()?;
    let result = (|| {
        let lists = [reads, writes, exceptions];
        let masks = [libc::POLLIN | libc::POLLHUP, libc::POLLOUT, libc::POLLPRI];
        let mut ready = [Vec::new(), Vec::new(), Vec::new()];
        let mut total = 0;
        let mut count = 0;
        for (index, addr) in lists.into_iter().enumerate() {
            for id in fd_set(s, addr)? {
                count += 1;
                let socket = s.host.sockets.get_mut(id)?;
                socket.finish_connect()?;
                let events = socket.ready(masks[index])?;
                let failed = socket.connect_error.is_some();
                if (events & masks[index] != 0 && !failed) || (index == 2 && failed) {
                    ready[index].push(id);
                    total += 1;
                }
            }
        }
        if count == 0 {
            return Err(WSAEINVAL);
        }
        let now = s.clock.now_ns();
        let deadline = match deadline {
            Some(end) => end,
            None if timeout == 0 => u64::MAX,
            None => {
                let secs = s.mem.read_i32(timeout).map_err(|_| WSAEFAULT)?;
                let micros = s.mem.read_i32(timeout.wrapping_add(4)).map_err(|_| WSAEFAULT)?;
                if secs < 0 || !(0..1_000_000).contains(&micros) {
                    return Err(WSAEINVAL);
                }
                now.saturating_add(secs as u64 * 1_000_000_000 + micros as u64 * 1_000)
            }
        };
        if total == 0 && now < deadline {
            return Ok(retry(s, Some(deadline)));
        }
        for (addr, handles) in lists.into_iter().zip(ready) {
            if addr != 0 {
                s.mem.write_u32(addr, handles.len() as u32).map_err(|_| WSAEFAULT)?;
                for (i, id) in handles.into_iter().enumerate() {
                    s.mem
                        .write_u32(addr.wrapping_add(4 + i as u32 * 4), id)
                        .map_err(|_| WSAEFAULT)?;
                }
            }
        }
        Ok(ApiRet::Ret(total))
    })();
    result.or_else(|error| fail(s, error, !0))
}

pub(super) fn event_select(s: &mut Session) -> ApiResult {
    let [id, handle, mask] = s.args::<3>()?;
    let result = (|| {
        let socket = s.host.sockets.get_mut(id)?;
        if mask == 0 {
            socket.event = None;
            return Ok(0);
        }
        let object = s.objects.lookup(handle).ok_or(WSAEINVAL)?;
        if !matches!(s.objects.get(object), Some(KObj::Event { .. })) {
            return Err(WSAEINVAL);
        }
        socket.nonblocking = true;
        socket.event = Some(SocketEvent {
            object,
            mask,
            enabled: mask,
            pending: 0,
            errors: [0; 6],
        });
        s.host.sockets.next_poll = s.clock.now_ns();
        Ok(0)
    })();
    ret(s, result)
}

pub(super) fn enum_network_events(s: &mut Session) -> ApiResult {
    let [id, handle, out] = s.args::<3>()?;
    let result = (|| {
        let socket = s.host.sockets.get_mut(id)?;
        let event = socket.event.as_mut().ok_or(WSAEINVAL)?;
        if handle != 0 && s.objects.lookup(handle) != Some(event.object) {
            return Err(WSAEINVAL);
        }
        s.mem.fill(out, 44, 0).map_err(|_| WSAEFAULT)?;
        s.mem.write_u32(out, event.pending).map_err(|_| WSAEFAULT)?;
        for (i, err) in event.errors.iter().enumerate() {
            s.mem.write_u32(out + 4 + i as u32 * 4, *err).map_err(|_| WSAEFAULT)?;
        }
        event.pending = 0;
        event.errors = [0; 6];
        if handle != 0
            && let Some(KObj::Event { signaled, .. }) = s.objects.get_mut(event.object)
        {
            *signaled = false;
        }
        Ok(0)
    })();
    ret(s, result)
}

pub(crate) fn next_event(s: &Session) -> Option<u64> {
    let sockets = &s.host.sockets;
    sockets
        .entries
        .values()
        .any(|socket| socket.event.is_some())
        .then_some(sockets.next_poll)
}

pub(crate) fn service(s: &mut Session) {
    let now = s.clock.now_ns();
    let sockets = &mut s.host.sockets;
    if sockets.entries.is_empty() || now < sockets.next_poll {
        return;
    }
    sockets.next_poll = now.saturating_add(RETRY_NS);
    for socket in sockets.entries.values_mut().filter(|socket| socket.event.is_some()) {
        let connected = socket.finish_connect().unwrap_or(false);
        let event = socket.event.as_ref().unwrap();
        let enabled = event.enabled;
        let mut poll_mask = 0;
        if enabled & (FD_READ | FD_ACCEPT | FD_CLOSE) != 0 {
            poll_mask |= libc::POLLIN;
        }
        if enabled & FD_WRITE != 0 {
            poll_mask |= libc::POLLOUT;
        }
        if enabled & FD_OOB != 0 {
            poll_mask |= libc::POLLPRI;
        }
        let ready = socket.ready(poll_mask).unwrap_or(0);
        let mut fired = 0;
        if ready & libc::POLLIN != 0 {
            fired |= if socket.listening { FD_ACCEPT } else { FD_READ };
        }
        if ready & libc::POLLOUT != 0 && !socket.connecting && (!socket.stream || socket.connected) {
            fired |= FD_WRITE;
        }
        if ready & libc::POLLPRI != 0 {
            fired |= FD_OOB;
        }
        if ready & (libc::POLLHUP | libc::POLLERR) != 0 && socket.connected {
            fired |= FD_CLOSE;
        }
        if connected || socket.connected || socket.connect_error.is_some() {
            fired |= FD_CONNECT;
        }
        let event = socket.event.as_mut().unwrap();
        fired &= enabled;
        if fired == 0 {
            continue;
        }
        event.enabled &= !fired;
        event.pending |= fired;
        if fired & FD_CONNECT != 0 {
            event.errors[4] = socket.connect_error.unwrap_or(0);
        }
        if let Some(KObj::Event { signaled, .. }) = s.objects.get_mut(event.object) {
            *signaled = true;
        } else {
            socket.event = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::session::{RunLimit, RunStop};
    use drydock_fixtures::PeBuilder;
    use iced_x86::code_asm::*;
    use std::net::Ipv4Addr;

    #[test]
    fn guest_exchanges_tcp_and_udp_over_loopback() {
        for kind in [1, 2] {
            let mut result = 0;
            let pe = PeBuilder::new()
                .import(
                    "WS2_32.DLL",
                    &[
                        "socket",
                        "bind",
                        "getsockname",
                        "listen",
                        "connect",
                        "accept",
                        "send",
                        "recv",
                        "sendto",
                        "recvfrom",
                        "WSAEventSelect",
                        "WSAEnumNetworkEvents",
                    ],
                )
                .import("KERNEL32.DLL", &["ExitProcess", "CreateEventA", "WaitForSingleObject"])
                .bss(128)
                .build(|a, l| {
                    let ws = |name| dword_ptr(l.import("WS2_32.DLL", name));
                    let k32 = |name| dword_ptr(l.import("KERNEL32.DLL", name));
                    let address = l.data;
                    let len = l.data + 16;
                    let msg = l.data + 20;
                    let buf = l.data + 24;
                    let events = l.data + 32;
                    result = l.data + 112;
                    let mut failed = a.create_label();
                    // Bind the receiving socket to an ephemeral port.
                    a.mov(dword_ptr(address), 2)?;
                    a.mov(dword_ptr(address + 4), 0x0100007f)?;
                    a.mov(dword_ptr(len), 16)?;
                    a.mov(dword_ptr(msg), 0x87654321u32 as i32)?;
                    a.push(0)?;
                    a.push(kind)?;
                    a.push(2)?;
                    a.call(ws("socket"))?;
                    a.cmp(eax, -1)?;
                    a.je(failed)?;
                    a.mov(esi, eax)?;
                    a.push(16)?;
                    a.push(address as i32)?;
                    a.push(esi)?;
                    a.call(ws("bind"))?;
                    a.test(eax, eax)?;
                    a.jnz(failed)?;
                    a.push(len as i32)?;
                    a.push(address as i32)?;
                    a.push(esi)?;
                    a.call(ws("getsockname"))?;
                    a.test(eax, eax)?;
                    a.jnz(failed)?;
                    a.push(0)?;
                    a.push(kind)?;
                    a.push(2)?;
                    a.call(ws("socket"))?;
                    a.cmp(eax, -1)?;
                    a.je(failed)?;
                    a.mov(edi, eax)?;
                    if kind == 1 {
                        a.push(2)?;
                        a.push(esi)?;
                        a.call(ws("listen"))?;
                        a.test(eax, eax)?;
                        a.jnz(failed)?;
                        a.push(16)?;
                        a.push(address as i32)?;
                        a.push(edi)?;
                        a.call(ws("connect"))?;
                        a.test(eax, eax)?;
                        a.jnz(failed)?;
                        a.push(0)?;
                        a.push(0)?;
                        a.push(esi)?;
                        a.call(ws("accept"))?;
                        a.cmp(eax, -1)?;
                        a.je(failed)?;
                        a.mov(esi, eax)?;
                        a.push(0)?;
                        a.push(4)?;
                        a.push(msg as i32)?;
                        a.push(edi)?;
                        a.call(ws("send"))?;
                        a.cmp(eax, 4)?;
                        a.jne(failed)?;
                    } else {
                        // UDP receive should wake an ordinary guest event wait.
                        for arg in [0, 0, 1, 0] {
                            a.push(arg)?;
                        }
                        a.call(k32("CreateEventA"))?;
                        a.mov(ebx, eax)?;
                        a.push(1)?;
                        a.push(ebx)?;
                        a.push(esi)?;
                        a.call(ws("WSAEventSelect"))?;
                        a.test(eax, eax)?;
                        a.jnz(failed)?;
                        a.push(16)?;
                        a.push(address as i32)?;
                        a.push(0)?;
                        a.push(4)?;
                        a.push(msg as i32)?;
                        a.push(edi)?;
                        a.call(ws("sendto"))?;
                        a.cmp(eax, 4)?;
                        a.jne(failed)?;
                        a.push(500)?;
                        a.push(ebx)?;
                        a.call(k32("WaitForSingleObject"))?;
                        a.test(eax, eax)?;
                        a.jnz(failed)?;
                        a.push(events as i32)?;
                        a.push(ebx)?;
                        a.push(esi)?;
                        a.call(ws("WSAEnumNetworkEvents"))?;
                        a.test(eax, eax)?;
                        a.jnz(failed)?;
                        a.test(dword_ptr(events), 1)?;
                        a.jz(failed)?;
                        a.push(len as i32)?;
                        a.push(address as i32)?;
                    }
                    a.push(0)?;
                    a.push(4)?;
                    a.push(buf as i32)?;
                    a.push(esi)?;
                    a.call(ws(if kind == 1 { "recv" } else { "recvfrom" }))?;
                    a.cmp(eax, 4)?;
                    a.jne(failed)?;
                    a.mov(eax, dword_ptr(buf))?;
                    a.mov(dword_ptr(result), eax)?;
                    a.push(0)?;
                    a.call(k32("ExitProcess"))?;
                    a.set_label(&mut failed)?;
                    a.push(1)?;
                    a.call(k32("ExitProcess"))
                });
            let mut s = crate::testutil::session_with(&pe);
            super::super::winsock::enable_network(&mut s, Ipv4Addr::LOCALHOST).unwrap();
            let stop = s.run(RunLimit {
                until_ns: 1_000_000_000,
                jump_idle: true,
                ..RunLimit::default()
            });
            assert_eq!(stop, RunStop::Exited { code: 0 }, "socket type {kind}");
            assert_eq!(s.mem.read_u32(result).unwrap(), 0x87654321);
        }
    }
}
