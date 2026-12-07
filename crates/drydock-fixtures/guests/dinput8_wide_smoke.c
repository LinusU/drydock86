#define COBJMACROS
#define DIRECTINPUT_VERSION 0x0800
#include <windows.h>
#include <dinput.h>

static BOOL CALLBACK check_mouse(const DIDEVICEINSTANCEW *info, void *count) {
    if (info->dwSize != sizeof(*info) || (info->dwDevType & 255) != DI8DEVTYPE_MOUSE ||
        info->tszInstanceName[0] != L'M' || info->tszProductName[1] != L'o') ExitProcess(24);
    ++*(int*)count;
    return DIENUM_CONTINUE;
}

static BOOL CALLBACK check_objects(const DIDEVICEOBJECTINSTANCEW *info, void *count) {
    if (info->dwSize != sizeof(*info) || info->tszName[0] != L'B') ExitProcess(25);
    ++*(int*)count;
    return DIENUM_CONTINUE;
}

void entry(void) {
    IDirectInput8W *di=0;
    IDirectInputDevice8W *mouse=0;
    int count=0;
    if (DirectInput8Create(GetModuleHandleA(0),DIRECTINPUT_VERSION,&IID_IDirectInput8W,(void**)&di,0))
        ExitProcess(21);
    if (IDirectInput8_EnumDevices(di,DI8DEVCLASS_POINTER,check_mouse,&count,DIEDFL_ATTACHEDONLY) || count!=1)
        ExitProcess(22);
    if (IDirectInput8_CreateDevice(di,&GUID_SysMouse,&mouse,0)) ExitProcess(23);
    DIDEVICEINSTANCEW info = {.dwSize=sizeof(info)};
    if (IDirectInputDevice8_GetDeviceInfo(mouse,&info) || info.tszInstanceName[4] != L'e')
        ExitProcess(26);
    count=0;
    if (IDirectInputDevice8_EnumObjects(mouse,check_objects,&count,DIDFT_BUTTON) || !count)
        ExitProcess(27);

    IDirectInputDevice8A *ansi=0;
    if (IDirectInputDevice8_QueryInterface(mouse,&IID_IDirectInputDevice8A,(void**)&ansi)) ExitProcess(28);
    DIDEVICEINSTANCEA info_a = {.dwSize=sizeof(info_a)};
    if (IDirectInputDevice8_GetDeviceInfo(ansi,&info_a) || info_a.tszInstanceName[4] != 'e')
        ExitProcess(29);
    IDirectInputDevice8_Release(ansi);

    const DIOBJECTDATAFORMAT button = {&GUID_Button,0,DIDFT_PSHBUTTON | DIDFT_MAKEINSTANCE(0),0};
    const DIDATAFORMAT format = {sizeof(DIDATAFORMAT),sizeof(DIOBJECTDATAFORMAT),DIDF_RELAXIS,4,1,
                                 (DIOBJECTDATAFORMAT*)&button};
    DWORD state=0xaabbccdd;
    if (IDirectInputDevice8_SetDataFormat(mouse,&format) ||
        IDirectInputDevice8_Acquire(mouse) ||
        IDirectInputDevice8_GetDeviceState(mouse,sizeof(state),&state) || state != 0)
        ExitProcess(30);
    IDirectInputDevice8_Unacquire(mouse);
    IDirectInputDevice8_Release(mouse);
    IDirectInput8_Release(di);
    ExitProcess(0);
}
