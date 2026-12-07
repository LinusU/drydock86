#include <windows.h>
void entry(void)
{
    WCHAR path[MAX_PATH];
    DWORD len = GetModuleFileNameW(0, path, MAX_PATH);
    if (!len || len >= MAX_PATH || path[len] || path[0] != 'C' || path[1] != ':') ExitProcess(61);
    SetLastError(42);
    path[2] = 0x1234;
    if (GetModuleFileNameW(0, path, 2) != 2 || GetLastError() != 42 ||
        path[0] != 'C' || path[1] != ':' || path[2] != 0x1234) ExitProcess(62);
    if (GetModuleFileNameW((HMODULE)1, path, MAX_PATH) || GetLastError() != ERROR_MOD_NOT_FOUND) ExitProcess(63);
    ExitProcess(0);
}
