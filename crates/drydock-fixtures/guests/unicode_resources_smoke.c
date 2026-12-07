#include <windows.h>
void entry(void)
{
    HINSTANCE instance = GetModuleHandleA(0);
    HRSRC res = FindResourceW(instance, L"MYDATA", MAKEINTRESOURCEW(10));
    if (!res || SizeofResource(instance, res) != 2) ExitProcess(91);
    WCHAR small[3];
    if (LoadStringW(instance, 42, small, 3) != 2 ||
        small[0] != 'W' || small[1] != 'i' || small[2]) ExitProcess(92);
    const WCHAR *raw = 0;
    if (LoadStringW(instance, 42, (LPWSTR)&raw, 0) != 13 || !raw || raw[12] != 'e') ExitProcess(93);
    ExitProcess(0);
}
