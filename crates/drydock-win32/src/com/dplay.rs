//! DirectPlay: the lobby object and the DirectPlay object. No lobby application
//! launched the process and no service providers are installed (the machine has no
//! network), so the lobby reports "not lobbied", no connections are enumerated and
//! multiplayer sessions cannot be created.

use super::*;
use crate::{export, iunknown, unimpl_method};

pub const DPERR_UNAVAILABLE: u32 = 0x8877_0050;
pub const DPERR_NOTLOBBIED: u32 = 0x8877_042e;
pub const DPERR_INVALIDPARAMS: u32 = E_INVALIDARG;

fn direct_play_lobby_create_a(s: &mut Session) -> ApiResult {
    let [_sp, pp, outer, _data, _size] = s.args::<5>()?;
    if pp == 0 {
        return Ok(ApiRet::Ret(DPERR_INVALIDPARAMS));
    }
    if outer != 0 {
        s.mem.write_u32(pp, 0)?;
        return Ok(ApiRet::Ret(0x8004_0110)); // CLASS_E_NOAGGREGATION
    }
    let id = s.com_new(ComKind::DPlayLobby);
    s.out_iface(pp, id, &IDIRECTPLAYLOBBYA)?;
    Ok(ApiRet::Ret(S_OK))
}

fn lobby_get_connection_settings(s: &mut Session) -> ApiResult {
    let [_this, _app, _data, psize] = s.args::<4>()?;
    if psize == 0 {
        return Ok(ApiRet::Ret(DPERR_INVALIDPARAMS));
    }
    Ok(ApiRet::Ret(DPERR_NOTLOBBIED))
}

fn lobby_enum_local_applications(_s: &mut Session) -> ApiResult {
    // No DirectPlay applications are registered.
    Ok(ApiRet::Ret(S_OK))
}

fn lobby_connect(s: &mut Session) -> ApiResult {
    let [_this, _flags, pp, _outer] = s.args::<4>()?;
    if pp != 0 {
        s.mem.write_u32(pp, 0)?;
    }
    Ok(ApiRet::Ret(DPERR_NOTLOBBIED))
}

fn lobby_connect_ex(s: &mut Session) -> ApiResult {
    let [_this, _flags, _iid, pp, _outer] = s.args::<5>()?;
    if pp != 0 {
        s.mem.write_u32(pp, 0)?;
    }
    Ok(ApiRet::Ret(DPERR_NOTLOBBIED))
}

fn lobby_set_lobby_message_event(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(DPERR_NOTLOBBIED))
}

fn lobby_receive_lobby_message(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(DPERR_NOTLOBBIED))
}

fn lobby_wait_for_connection_settings(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(DPERR_NOTLOBBIED))
}

/// IDirectPlayLobby3A methods; IDirectPlayLobbyA has the first 14 and
/// IDirectPlayLobby2A the first 15.
static LOBBY_METHODS: [ExportDef; 19] = [
    iunknown!()[0],
    iunknown!()[1],
    iunknown!()[2],
    export!("Connect", 4, lobby_connect),
    unimpl_method!("CreateAddress", 7),
    unimpl_method!("EnumAddress", 5),
    unimpl_method!("EnumAddressTypes", 5),
    export!("EnumLocalApplications", 4, lobby_enum_local_applications),
    export!("GetConnectionSettings", 4, lobby_get_connection_settings),
    export!("ReceiveLobbyMessage", 6, lobby_receive_lobby_message),
    unimpl_method!("RunApplication", 5),
    unimpl_method!("SendLobbyMessage", 5),
    unimpl_method!("SetConnectionSettings", 4),
    export!("SetLobbyMessageEvent", 4, lobby_set_lobby_message_event),
    unimpl_method!("CreateCompoundAddress", 5),
    export!("ConnectEx", 5, lobby_connect_ex),
    unimpl_method!("RegisterApplication", 3),
    unimpl_method!("UnregisterApplication", 3),
    export!("WaitForConnectionSettings", 2, lobby_wait_for_connection_settings),
];

pub static IDIRECTPLAYLOBBYA: IfaceDef = IfaceDef {
    name: "IDirectPlayLobbyA",
    iid: guid("26c66a70-b367-11cf-a024-00aa006157ac"),
    module: "DPLAYX.DLL",
    methods: LOBBY_METHODS.split_at(14).0,
};

pub static IDIRECTPLAYLOBBY2A: IfaceDef = IfaceDef {
    name: "IDirectPlayLobby2A",
    iid: guid("1bb4af80-a303-11d0-9c4f-00a0c905425e"),
    module: "DPLAYX.DLL",
    methods: LOBBY_METHODS.split_at(15).0,
};

pub static IDIRECTPLAYLOBBY3A: IfaceDef = IfaceDef {
    name: "IDirectPlayLobby3A",
    iid: guid("2db72491-652c-11d1-a7a8-0000f803abfc"),
    module: "DPLAYX.DLL",
    methods: &LOBBY_METHODS,
};

// The Unicode interfaces have the same methods; none of the implemented ones takes
// strings.
pub static IDIRECTPLAYLOBBY: IfaceDef = IfaceDef {
    name: "IDirectPlayLobby",
    iid: guid("af465c71-9588-11cf-a020-00aa006157ac"),
    module: "DPLAYX.DLL",
    methods: LOBBY_METHODS.split_at(14).0,
};

pub static IDIRECTPLAYLOBBY2: IfaceDef = IfaceDef {
    name: "IDirectPlayLobby2",
    iid: guid("0194c220-a303-11d0-9c4f-00a0c905425e"),
    module: "DPLAYX.DLL",
    methods: LOBBY_METHODS.split_at(15).0,
};

pub static IDIRECTPLAYLOBBY3: IfaceDef = IfaceDef {
    name: "IDirectPlayLobby3",
    iid: guid("2db72490-652c-11d1-a7a8-0000f803abfc"),
    module: "DPLAYX.DLL",
    methods: &LOBBY_METHODS,
};

pub static LOBBY_IFACES: &[&IfaceDef] = &[
    &IDIRECTPLAYLOBBYA,
    &IDIRECTPLAYLOBBY2A,
    &IDIRECTPLAYLOBBY3A,
    &IDIRECTPLAYLOBBY,
    &IDIRECTPLAYLOBBY2,
    &IDIRECTPLAYLOBBY3,
];

pub const CLSID_DIRECTPLAYLOBBY: Guid = guid("2fe8f810-b2a5-11d0-a787-0000f803abfc");

/// CoCreateInstance of CLSID_DirectPlayLobby.
pub fn create_via_com(s: &mut Session, iid: &Guid, ppv: u32) -> ApiResult {
    let def = if *iid == IID_IUNKNOWN {
        Some(&IDIRECTPLAYLOBBYA)
    } else {
        LOBBY_IFACES.iter().copied().find(|d| d.iid == *iid)
    };
    let Some(def) = def else {
        return Ok(ApiRet::Ret(E_NOINTERFACE));
    };
    let id = s.com_new(ComKind::DPlayLobby);
    s.out_iface(ppv, id, def)?;
    Ok(ApiRet::Ret(S_OK))
}

pub static DPLAYX_LOBBY_EXPORTS: &[ExportDef] = &[export!("DirectPlayLobbyCreateA" @ 4, 5, direct_play_lobby_create_a)];

// ---------------------------------------------------------------- DirectPlay object

pub const CLSID_DIRECTPLAY: Guid = guid("d1eb6d20-8923-11d0-9d97-00a0c90a43cb");
pub const DPERR_UNINITIALIZED: u32 = 0x8877_0384;

fn dp_enum_connections(_s: &mut Session) -> ApiResult {
    // No service providers: the callback is never called.
    Ok(ApiRet::Ret(S_OK))
}

fn dp_initialize_connection(_s: &mut Session) -> ApiResult {
    Ok(ApiRet::Ret(DPERR_INVALIDPARAMS))
}

fn dp_close(_s: &mut Session) -> ApiResult {
    // No session was opened.
    Ok(ApiRet::Ret(DPERR_UNINITIALIZED))
}

/// IDirectPlay4 methods; IDirectPlay2 has the first 32 and IDirectPlay3 the first 47.
static DP_METHODS: [ExportDef; 53] = [
    iunknown!()[0],
    iunknown!()[1],
    iunknown!()[2],
    unimpl_method!("AddPlayerToGroup", 3),
    export!("Close", 1, dp_close),
    unimpl_method!("CreateGroup", 6),
    unimpl_method!("CreatePlayer", 7),
    unimpl_method!("DeletePlayerFromGroup", 3),
    unimpl_method!("DestroyGroup", 2),
    unimpl_method!("DestroyPlayer", 2),
    unimpl_method!("EnumGroupPlayers", 6),
    unimpl_method!("EnumGroups", 5),
    unimpl_method!("EnumPlayers", 5),
    unimpl_method!("EnumSessions", 6),
    unimpl_method!("GetCaps", 3),
    unimpl_method!("GetGroupData", 5),
    unimpl_method!("GetGroupName", 4),
    unimpl_method!("GetMessageCount", 3),
    unimpl_method!("GetPlayerAddress", 4),
    unimpl_method!("GetPlayerCaps", 4),
    unimpl_method!("GetPlayerData", 5),
    unimpl_method!("GetPlayerName", 4),
    unimpl_method!("GetSessionDesc", 3),
    unimpl_method!("Initialize", 2),
    unimpl_method!("Open", 3),
    unimpl_method!("Receive", 6),
    unimpl_method!("Send", 6),
    unimpl_method!("SetGroupData", 5),
    unimpl_method!("SetGroupName", 4),
    unimpl_method!("SetPlayerData", 5),
    unimpl_method!("SetPlayerName", 4),
    unimpl_method!("SetSessionDesc", 3),
    unimpl_method!("AddGroupToGroup", 3),
    unimpl_method!("CreateGroupInGroup", 7),
    unimpl_method!("DeleteGroupFromGroup", 3),
    export!("EnumConnections", 5, dp_enum_connections),
    unimpl_method!("EnumGroupsInGroup", 6),
    unimpl_method!("GetGroupConnectionSettings", 5),
    export!("InitializeConnection", 3, dp_initialize_connection),
    unimpl_method!("SecureOpen", 5),
    unimpl_method!("SendChatMessage", 5),
    unimpl_method!("SetGroupConnectionSettings", 4),
    unimpl_method!("StartSession", 3),
    unimpl_method!("GetGroupFlags", 3),
    unimpl_method!("GetGroupParent", 3),
    unimpl_method!("GetPlayerAccount", 5),
    unimpl_method!("GetPlayerFlags", 3),
    unimpl_method!("GetGroupOwner", 3),
    unimpl_method!("SetGroupOwner", 3),
    unimpl_method!("SendEx", 10),
    unimpl_method!("GetMessageQueue", 6),
    unimpl_method!("CancelMessage", 3),
    unimpl_method!("CancelPriority", 4),
];

macro_rules! dp_iface {
    ($name:ident, $s:literal, $iid:literal, $n:expr) => {
        pub static $name: IfaceDef = IfaceDef {
            name: $s,
            iid: guid($iid),
            module: "DPLAYX.DLL",
            methods: DP_METHODS.split_at($n).0,
        };
    };
}

// The Unicode and ANSI interfaces differ only in the strings they take and return.
dp_iface!(IDIRECTPLAY2, "IDirectPlay2", "2b74f7c0-9154-11cf-a9cd-00aa006886e3", 32);
dp_iface!(
    IDIRECTPLAY2A,
    "IDirectPlay2A",
    "9d460580-a822-11cf-960c-0080c7534e82",
    32
);
dp_iface!(IDIRECTPLAY3, "IDirectPlay3", "133efe40-32dc-11d0-9cfb-00a0c90a43cb", 47);
dp_iface!(
    IDIRECTPLAY3A,
    "IDirectPlay3A",
    "133efe41-32dc-11d0-9cfb-00a0c90a43cb",
    47
);
dp_iface!(IDIRECTPLAY4, "IDirectPlay4", "0ab1c530-4745-11d1-a7a1-0000f803abfc", 53);
dp_iface!(
    IDIRECTPLAY4A,
    "IDirectPlay4A",
    "0ab1c531-4745-11d1-a7a1-0000f803abfc",
    53
);

pub static DPLAY_IFACES: &[&IfaceDef] = &[
    &IDIRECTPLAY4A,
    &IDIRECTPLAY4,
    &IDIRECTPLAY3A,
    &IDIRECTPLAY3,
    &IDIRECTPLAY2A,
    &IDIRECTPLAY2,
];

/// CoCreateInstance of CLSID_DirectPlay.
pub fn create_dplay_via_com(s: &mut Session, iid: &Guid, ppv: u32) -> ApiResult {
    let def = if *iid == IID_IUNKNOWN {
        Some(&IDIRECTPLAY4A)
    } else {
        DPLAY_IFACES.iter().copied().find(|d| d.iid == *iid)
    };
    let Some(def) = def else {
        return Ok(ApiRet::Ret(E_NOINTERFACE));
    };
    let id = s.com_new(ComKind::DPlay);
    s.out_iface(ppv, id, def)?;
    Ok(ApiRet::Ret(S_OK))
}
