#include <windows.h>
void entry(void)
{
    WCHAR path[MAX_PATH];
    DWORD size = GetCurrentDirectoryW(0, 0);
    if (size != 8 || GetCurrentDirectoryW(MAX_PATH, path) != size - 1) ExitProcess(81);
    if (path[0] != 'C' || path[1] != ':' || path[2] != '\\' || path[7]) ExitProcess(82);
    static const WCHAR hello[] = {0x5171, 0x6709, 0};
    WCHAR dest[3] = {0x1234, 0x1234, 0x1234};
    if (lstrcpynW(dest, hello, 2) != dest || dest[0] != 0x5171 || dest[1] || dest[2] != 0x1234) ExitProcess(83);
    static const WCHAR name[] = L"\u5171\u6709.dat";
    HANDLE file = CreateFileW(name, GENERIC_WRITE, 0, 0, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
    if (file == INVALID_HANDLE_VALUE || !CloseHandle(file)) ExitProcess(84);
    WIN32_FIND_DATAW data;
    HANDLE search = FindFirstFileW(L"*.dat", &data);
    if (search == INVALID_HANDLE_VALUE || data.cFileName[0] != 0x5171 ||
        data.cFileName[1] != 0x6709 || data.cFileName[6]) ExitProcess(85);
    if (FindNextFileW(search, &data) || GetLastError() != ERROR_NO_MORE_FILES) ExitProcess(86);
    if (!FindClose(search)) ExitProcess(87);
    if (lstrcmpW(L"en", L"en") || !lstrcmpW(L"en", L".")) ExitProcess(88);
    ExitProcess(0);
}
