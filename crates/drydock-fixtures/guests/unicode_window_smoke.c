#include <windows.h>

static const WCHAR class_name[] = L"Fixture \x03a9 class";
static const WCHAR title[] = L"\x03a9 title";
static BOOL saw_create;
static UINT size_messages;
static UINT move_messages;

static LRESULT CALLBACK window_proc(HWND window, UINT msg, WPARAM w, LPARAM l)
{
    if (msg == WM_NCCREATE) {
        const CREATESTRUCTW *create = (const CREATESTRUCTW *)l;
        saw_create = create->lpszName && lstrcmpW(create->lpszName, title) == 0;
    }
    if (msg == WM_SIZE) ++size_messages;
    if (msg == WM_MOVE) ++move_messages;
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
    if (size_messages != 1 || move_messages != 1 || !DestroyWindow(window)) ExitProcess(3);
    window = CreateWindowExW(0, MAKEINTRESOURCEW(atom), title, WS_POPUP, 0, 0, 100, 100, 0, 0, inst, 0);
    if (!window || !DestroyWindow(window)) ExitProcess(4);

    size_messages = move_messages = 0;
    window = CreateWindowExW(0, class_name, title, WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, 0, 0, inst, 0);
    if (!window || size_messages || move_messages) ExitProcess(5);
    ShowWindow(window, SW_SHOW);
    if (size_messages != 1 || move_messages != 1) ExitProcess(6);
    if (!DestroyWindow(window) || !UnregisterClassW(class_name, inst)) ExitProcess(7);
    ExitProcess(0);
}
