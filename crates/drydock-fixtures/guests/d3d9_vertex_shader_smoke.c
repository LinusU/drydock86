#define COBJMACROS
#include <windows.h>
#include <d3d9.h>

static LRESULT CALLBACK wndproc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
    return DefWindowProcA(window, message, wparam, lparam);
}

void entry(void) {
    WNDCLASSA wc = {.lpfnWndProc = wndproc, .lpszClassName = "D3D9ShaderSmoke"};
    if (!RegisterClassA(&wc)) ExitProcess(1);
    HWND window = CreateWindowExA(0, wc.lpszClassName, "D3D9 vertex shader smoke",
                                  WS_POPUP, 0, 0, 32, 32, 0, 0, 0, 0);
    if (!window) ExitProcess(2);
    D3DPRESENT_PARAMETERS params = {
        .BackBufferWidth = 32, .BackBufferHeight = 32, .SwapEffect = D3DSWAPEFFECT_DISCARD,
        .Windowed = TRUE, .hDeviceWindow = window,
    };
    IDirect3D9 *d3d = Direct3DCreate9(D3D_SDK_VERSION);
    IDirect3DDevice9 *device;
    if (!d3d || IDirect3D9_CreateDevice(d3d, 0, D3DDEVTYPE_HAL, window,
                                        D3DCREATE_SOFTWARE_VERTEXPROCESSING, &params, &device)) ExitProcess(3);
    const D3DVERTEXELEMENT9 elements[] = {
        {0, 0, D3DDECLTYPE_FLOAT2, D3DDECLMETHOD_DEFAULT, D3DDECLUSAGE_POSITION, 0},
        D3DDECL_END()
    };
    IDirect3DVertexDeclaration9 *decl;
    if (IDirect3DDevice9_CreateVertexDeclaration(device, elements, &decl) ||
        IDirect3DDevice9_SetVertexDeclaration(device, decl)) ExitProcess(4);
    IDirect3DVertexDeclaration9_Release(decl);

    const DWORD tokens[] = {
        0xfffe0101,
        31, 0x80000000, 0x900f0003,             /* dcl_position v3 */
        1, 0xc00f0000, 0x90e40003,              /* mov oPos, v3 */
        1, 0xd00f0000, 0xa0e40004,              /* mov oD0, c4 */
        0xffff,
    };
    IDirect3DVertexShader9 *shader;
    if (IDirect3DDevice9_CreateVertexShader(device, tokens, &shader)) ExitProcess(5);
    UINT size = 0;
    if (IDirect3DVertexShader9_GetFunction(shader, 0, &size) || size != sizeof(tokens)) ExitProcess(6);
    DWORD copied[sizeof(tokens) / sizeof(*tokens)];
    if (IDirect3DVertexShader9_GetFunction(shader, copied, &size)) ExitProcess(7);
    for (UINT i = 0; i < size / sizeof(*tokens); i++) {
        if (copied[i] != tokens[i]) ExitProcess(8);
    }
    const float color[] = {1, 0, 1, 1};
    float current[4];
    if (IDirect3DDevice9_SetVertexShaderConstantF(device, 4, color, 1) ||
        IDirect3DDevice9_GetVertexShaderConstantF(device, 4, current, 1)) ExitProcess(9);
    for (UINT i = 0; i < 4; i++) {
        if (current[i] != color[i]) ExitProcess(10);
    }
    if (IDirect3DDevice9_SetVertexShader(device, shader)) ExitProcess(11);
    IDirect3DVertexShader9_Release(shader);
    if (IDirect3DDevice9_GetVertexShader(device, &shader) || !shader) ExitProcess(12);
    IDirect3DVertexShader9_Release(shader);
    const float triangle[][2] = {{-1, -1}, {1, -1}, {0, 1}};
    if (IDirect3DDevice9_SetRenderState(device, D3DRS_CULLMODE, D3DCULL_NONE) ||
        IDirect3DDevice9_Clear(device, 0, 0, D3DCLEAR_TARGET, 0xff000000, 1, 0) ||
        IDirect3DDevice9_BeginScene(device) ||
        IDirect3DDevice9_DrawPrimitiveUP(device, D3DPT_TRIANGLELIST, 1, triangle, sizeof(triangle[0])) ||
        IDirect3DDevice9_EndScene(device) || IDirect3DDevice9_Present(device, 0, 0, 0, 0)) ExitProcess(13);
    if (IDirect3DDevice9_SetVertexShader(device, 0) ||
        IDirect3DDevice9_GetVertexShader(device, &shader) || shader) ExitProcess(14);
    ExitProcess(0);
}
