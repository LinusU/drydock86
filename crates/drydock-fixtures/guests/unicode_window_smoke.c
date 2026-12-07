#include <windows.h>

static const WCHAR class_name[] = L"Fixture \x03a9 class";
static const WCHAR title[] = L"\x03a9 title";
static BOOL saw_create;

static LRESULT CALLBACK window_proc(HWND window, UINT msg, WPARAM w, LPARAM l)
{
    if (msg == WM_NCCREATE) {
        const CREATESTRUCTW *create = (const CREATESTRUCTW *)l;
        saw_create = create->lpszName && lstrcmpW(create->lpszName, title) == 0;
    }
    return DefWindowProcW(window, msg, w, l);
}

void entry(void)
{
    HINSTANCE inst = GetModuleHandleA(0);
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = window_proc;
    wc.hInstance = inst;
    wc.lpszClassName = class_name;
    ATOM atom = RegisterClassExW(&wc);
    if (!atom) ExitProcess(1);
    HWND window = CreateWindowExW(0, class_name, title, WS_POPUP, 0, 0, 100, 100, 0, 0, inst, 0);
    WCHAR text[32];
    if (!window || !saw_create || !GetWindowTextW(window, text, 32) || lstrcmpW(text, title)) ExitProcess(2);
    if (!DestroyWindow(window)) ExitProcess(3);
    window = CreateWindowExW(0, MAKEINTRESOURCEW(atom), title, WS_POPUP, 0, 0, 100, 100, 0, 0, inst, 0);
    if (!window || !DestroyWindow(window) || !UnregisterClassW(class_name, inst)) ExitProcess(4);
    ExitProcess(0);
}
