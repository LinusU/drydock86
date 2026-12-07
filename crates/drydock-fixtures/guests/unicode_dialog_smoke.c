#include <windows.h>
static UINT seen;
static LRESULT CALLBACK hook(int msg, WPARAM w, LPARAM l)
{
    if (msg == HCBT_CREATEWND) ++seen;
    return CallNextHookEx(0, msg, w, l);
}
static INT_PTR CALLBACK dlg(HWND hwnd, UINT msg, WPARAM w, LPARAM l)
{
    (void)w;
    (void)l;
    if (msg == WM_INITDIALOG) {
        EndDialog(hwnd, GetDlgItem(hwnd, 1029) ? 42 : 91);
        return TRUE;
    }
    return FALSE;
}
void entry(void)
{
    HINSTANCE inst = GetModuleHandleA(0);
    HRSRC res = FindResourceW(inst, MAKEINTRESOURCEW(102), MAKEINTRESOURCEW(5));
    HGLOBAL data = LoadResource(inst, res);
    HHOOK h = SetWindowsHookExW(WH_CBT, hook, 0, GetCurrentThreadId());
    if (!data || !h) ExitProcess(92);
    if (DialogBoxIndirectParamW(inst, LockResource(data), 0, dlg, 0) != 42) ExitProcess(93);
    if (seen != 2 || !UnhookWindowsHookEx(h)) ExitProcess(94);
    ExitProcess(0);
}
