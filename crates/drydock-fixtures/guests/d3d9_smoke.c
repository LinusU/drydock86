#define COBJMACROS
#include <windows.h>
#include <d3d9.h>
typedef struct { float x,y,z,rhw; DWORD color; } Vertex;
static Vertex tri[] = {{0,0,.5f,1,0xffff0000},{32,0,.5f,1,0xffff0000},{0,32,.5f,1,0xffff0000}};
static D3DPRESENT_PARAMETERS params = {
    .BackBufferWidth=32, .BackBufferHeight=32, .SwapEffect=D3DSWAPEFFECT_DISCARD, .Windowed=TRUE
};
static LRESULT CALLBACK wndproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    return DefWindowProcA(h,m,w,l);
}
void entry(void) {
    WNDCLASSA wc = {.lpfnWndProc = wndproc, .lpszClassName = "D3D9Smoke"};
    if (!RegisterClassA(&wc)) ExitProcess(9);
    HWND wnd=CreateWindowExA(0,"D3D9Smoke","D3D9 smoke",WS_POPUP,0,0,32,32,0,0,0,0);
    if (!wnd) ExitProcess(10);
    params.hDeviceWindow=wnd;
    IDirect3D9 *d3d=Direct3DCreate9(D3D_SDK_VERSION);
    if (!d3d || IDirect3D9_GetAdapterCount(d3d)!=1) ExitProcess(11);
    struct { D3DADAPTER_IDENTIFIER9 info; volatile DWORD canary; } adapter;
    adapter.canary=0x5a5a1234;
    if (IDirect3D9_GetAdapterIdentifier(d3d,0,0,&adapter.info) || adapter.canary!=0x5a5a1234) ExitProcess(19);
    IDirect3DDevice9 *dev=0;
    if (IDirect3D9_CreateDevice(d3d,0,D3DDEVTYPE_HAL,wnd,D3DCREATE_SOFTWARE_VERTEXPROCESSING,&params,&dev)) ExitProcess(12);
    if (IDirect3DDevice9_Clear(dev,0,0,D3DCLEAR_TARGET,0xff0000ff,1,0)) ExitProcess(13);
    if (IDirect3DDevice9_SetFVF(dev,D3DFVF_XYZRHW | D3DFVF_DIFFUSE)) ExitProcess(14);
    if (IDirect3DDevice9_BeginScene(dev)) ExitProcess(15);
    if (IDirect3DDevice9_DrawPrimitiveUP(dev,D3DPT_TRIANGLELIST,1,tri,sizeof(Vertex))) ExitProcess(16);
    if (IDirect3DDevice9_EndScene(dev)) ExitProcess(17);
    if (IDirect3DDevice9_Present(dev,0,0,0,0)) ExitProcess(18);
    ExitProcess(0);
}
