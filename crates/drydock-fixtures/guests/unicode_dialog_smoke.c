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

    HWND modeless = CreateDialogIndirectParamW(inst, LockResource(data), 0, 0, 0);
    HWND edit = GetDlgItem(modeless, 1029);
    if (!edit) ExitProcess(95);
    MSG msg = {0};
    msg.hwnd = edit;
    msg.message = WM_KEYDOWN;
    msg.wParam = 'A';
    msg.lParam = 1 | (0x1e << 16);
    if (!IsDialogMessageW(modeless, &msg)) ExitProcess(96);
    if (!PeekMessageW(&msg, edit, WM_CHAR, WM_CHAR, PM_REMOVE)) ExitProcess(97);
    if (!IsDialogMessageW(modeless, &msg)) ExitProcess(98);
    WCHAR text[4];
    if (SendMessageW(edit, WM_GETTEXT, 4, (LPARAM)text) != 1 || text[0] != L'a') ExitProcess(99);
    SendMessageW(edit, WM_CHAR, 0x03a9, 1);
    if (GetWindowTextLengthA(edit) != 2 || GetWindowTextLengthW(edit) != 2) ExitProcess(100);
    if (GetWindowTextW(edit, text, 4) != 2 || text[0] != L'a' || text[1] != 0x03a9 || text[2] != 0)
        ExitProcess(101);
    if (GetWindowTextW(edit, text, 2) != 1 || text[0] != L'a' || text[1] != 0) ExitProcess(102);
    DestroyWindow(modeless);
    ExitProcess(0);
}
