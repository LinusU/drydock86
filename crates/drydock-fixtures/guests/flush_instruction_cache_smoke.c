#include <windows.h>
void entry(void)
{
    if (FlushInstructionCache(0, 0, 0) || GetLastError() != ERROR_INVALID_HANDLE) ExitProcess(41);
    if (!FlushInstructionCache(GetCurrentProcess(), 0, 0)) ExitProcess(42);
    if (!FlushInstructionCache(GetCurrentProcess(), (const void *)entry, 4)) ExitProcess(43);
    ExitProcess(0);
}
