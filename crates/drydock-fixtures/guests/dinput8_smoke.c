#define COBJMACROS
#define DIRECTINPUT_VERSION 0x0800
#include <windows.h>
#include <dinput.h>
static BOOL CALLBACK check(const DIDEVICEINSTANCEA *info, void *count) {
    if ((info->dwDevType & 255) != DI8DEVTYPE_KEYBOARD) ExitProcess(24);
    ++*(int*)count;
    return DIENUM_CONTINUE;
}
void entry(void) {
    IDirectInput8A *di=0;
    IDirectInputDevice8A *keyboard=0;
    int count=0;
    if (DirectInput8Create(GetModuleHandleA(0),DIRECTINPUT_VERSION,&IID_IDirectInput8A,(void**)&di,0)) ExitProcess(21);
    if (IDirectInput8_EnumDevices(di,DI8DEVCLASS_KEYBOARD,check,&count,DIEDFL_ATTACHEDONLY) || count!=1) ExitProcess(22);
    if (IDirectInput8_CreateDevice(di,&GUID_SysKeyboard,&keyboard,0)) ExitProcess(23);
    DIDEVCAPS caps = {.dwSize=sizeof(DIDEVCAPS)};
    if (IDirectInputDevice8_GetCapabilities(keyboard,&caps) || (caps.dwDevType & 255)!=DI8DEVTYPE_KEYBOARD) ExitProcess(25);
    IDirectInputDevice8_Release(keyboard);
    IDirectInput8_Release(di);
    ExitProcess(0);
}
