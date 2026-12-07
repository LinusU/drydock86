#include <windows.h>
void entry(void)
{
    static const WCHAR name[] = L"\x5171\x6709.txt";
    if (GetFileAttributesW(name) != INVALID_FILE_ATTRIBUTES) ExitProcess(71);
    HANDLE file = CreateFileW(name, GENERIC_WRITE, FILE_SHARE_READ, 0, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
    if (file == INVALID_HANDLE_VALUE || !CloseHandle(file)) ExitProcess(72);
    if (GetFileAttributesW(name) == INVALID_FILE_ATTRIBUTES) ExitProcess(73);
    file = CreateFileW(name, GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0);
    if (file == INVALID_HANDLE_VALUE || !CloseHandle(file)) ExitProcess(74);
    ExitProcess(0);
}
