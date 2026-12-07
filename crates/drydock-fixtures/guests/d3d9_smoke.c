#define COBJMACROS
#include <windows.h>
#include <d3d9.h>
typedef struct { float x,y,z,rhw; DWORD color; float u,v; } Vertex;
static Vertex tri[] = {
    {0,0,.5f,1,0xffffffff,0,0}, {32,0,.5f,1,0xffffffff,1,0}, {0,32,.5f,1,0xffffffff,0,1}
};
static D3DPRESENT_PARAMETERS params = {
    .BackBufferWidth=32, .BackBufferHeight=32, .SwapEffect=D3DSWAPEFFECT_DISCARD, .Windowed=TRUE,
    .EnableAutoDepthStencil=TRUE, .AutoDepthStencilFormat=D3DFMT_D16, .Flags=D3DPRESENTFLAG_DISCARD_DEPTHSTENCIL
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
    D3DCAPS9 caps;
    const DWORD filtering = D3DPTFILTERCAPS_MINFPOINT | D3DPTFILTERCAPS_MINFLINEAR |
                            D3DPTFILTERCAPS_MAGFPOINT | D3DPTFILTERCAPS_MAGFLINEAR;
    if (IDirect3D9_GetDeviceCaps(d3d,0,D3DDEVTYPE_HAL,&caps) ||
        (caps.TextureCaps & (D3DPTEXTURECAPS_PERSPECTIVE | D3DPTEXTURECAPS_ALPHA)) !=
        (D3DPTEXTURECAPS_PERSPECTIVE | D3DPTEXTURECAPS_ALPHA) ||
        (caps.TextureFilterCaps & filtering) != filtering ||
        caps.MaxPrimitiveCount < 1 || caps.MaxVertexIndex < 3) ExitProcess(70);
    struct { D3DADAPTER_IDENTIFIER9 info; volatile DWORD canary; } adapter;
    adapter.canary=0x5a5a1234;
    if (IDirect3D9_GetAdapterIdentifier(d3d,0,0,&adapter.info) || adapter.canary!=0x5a5a1234) ExitProcess(19);
    if (IDirect3D9_CheckDeviceFormat(d3d,0,D3DDEVTYPE_HAL,D3DFMT_X8R8G8B8,D3DUSAGE_DEPTHSTENCIL,
                                    D3DRTYPE_SURFACE,D3DFMT_D16)) ExitProcess(32);
    if (IDirect3D9_CheckDepthStencilMatch(d3d,0,D3DDEVTYPE_HAL,D3DFMT_X8R8G8B8,D3DFMT_X8R8G8B8,
                                         D3DFMT_D16)) ExitProcess(33);
    IDirect3DDevice9 *dev=0;
    if (IDirect3D9_CreateDevice(d3d,0,D3DDEVTYPE_HAL,wnd,D3DCREATE_SOFTWARE_VERTEXPROCESSING,&params,&dev)) ExitProcess(12);
    UINT budget=IDirect3DDevice9_GetAvailableTextureMem(dev);
    if (!budget || budget % (1 << 20)) ExitProcess(45);
    if (IDirect3D9_CheckDeviceFormat(d3d,0,D3DDEVTYPE_HAL,D3DFMT_X8R8G8B8,D3DUSAGE_RENDERTARGET,
                                    D3DRTYPE_TEXTURE,D3DFMT_A8R8G8B8)) ExitProcess(20);
    if (IDirect3D9_CheckDeviceFormat(d3d,0,D3DDEVTYPE_HAL,D3DFMT_X8R8G8B8,D3DUSAGE_RENDERTARGET,
                                    D3DRTYPE_SURFACE,D3DFMT_A8R8G8B8)) ExitProcess(30);
    IDirect3DSurface9 *standalone;
    if (IDirect3DDevice9_CreateRenderTarget(dev,2,2,D3DFMT_A8R8G8B8,D3DMULTISAMPLE_NONE,0,FALSE,
                                           &standalone,0)) ExitProcess(31);
    IDirect3DSurface9_Release(standalone);
    IDirect3DSurface9 *depth;
    if (IDirect3DDevice9_GetDepthStencilSurface(dev,&depth)) ExitProcess(34);
    D3DSURFACE_DESC depth_desc;
    if (IDirect3DSurface9_GetDesc(depth,&depth_desc) || depth_desc.Width != 32 ||
        depth_desc.Format != D3DFMT_D16 || depth_desc.Usage != D3DUSAGE_DEPTHSTENCIL) ExitProcess(35);
    IDirect3DSurface9_Release(depth);
    IDirect3DTexture9 *texture;
    if (IDirect3DDevice9_CreateTexture(dev,2,2,1,D3DUSAGE_RENDERTARGET,D3DFMT_A8R8G8B8,
                                       D3DPOOL_DEFAULT,&texture,0)) ExitProcess(21);
    IDirect3DSurface9 *back, *surface, *current;
    if (IDirect3DDevice9_GetBackBuffer(dev,0,0,D3DBACKBUFFER_TYPE_MONO,&back)) ExitProcess(22);
    if (IDirect3DTexture9_GetSurfaceLevel(texture,0,&surface)) ExitProcess(23);
    D3DSURFACE_DESC desc;
    if (IDirect3DSurface9_GetDesc(surface,&desc) || desc.Width != 2 || desc.Height != 2 ||
        desc.Usage != D3DUSAGE_RENDERTARGET) ExitProcess(24);
    if (IDirect3DDevice9_SetRenderTarget(dev,0,surface)) ExitProcess(25);
    if (IDirect3DDevice9_GetRenderTarget(dev,0,&current) || current != surface) ExitProcess(26);
    IDirect3DSurface9_Release(current);
    if (IDirect3DDevice9_Clear(dev,0,0,D3DCLEAR_TARGET,0xffff0000,1,0)) ExitProcess(27);
    if (IDirect3DDevice9_SetRenderTarget(dev,0,back)) ExitProcess(28);
    if (IDirect3DDevice9_SetTexture(dev,0,(IDirect3DBaseTexture9 *)texture)) ExitProcess(29);
    IDirect3DSurface9_Release(surface);
    IDirect3DSurface9_Release(back);
    IDirect3DTexture9_Release(texture);
    if (IDirect3DDevice9_Clear(dev,0,0,D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER,0xff0000ff,1,0)) ExitProcess(13);
    DWORD state;
    if (IDirect3DDevice9_SetRenderState(dev,D3DRS_ALPHATESTENABLE,TRUE) ||
        IDirect3DDevice9_SetRenderState(dev,D3DRS_ALPHAFUNC,D3DCMP_GREATER) ||
        IDirect3DDevice9_SetRenderState(dev,D3DRS_ALPHAREF,127) ||
        IDirect3DDevice9_GetRenderState(dev,D3DRS_ALPHAREF,&state) || state != 127 ||
        IDirect3DDevice9_SetRenderState(dev,D3DRS_ALPHABLENDENABLE,TRUE) ||
        IDirect3DDevice9_SetRenderState(dev,D3DRS_SRCBLEND,D3DBLEND_SRCALPHA) ||
        IDirect3DDevice9_SetRenderState(dev,D3DRS_DESTBLEND,D3DBLEND_INVSRCALPHA))
        ExitProcess(55);
    if (IDirect3DDevice9_SetTextureStageState(dev,0,D3DTSS_COLOROP,D3DTOP_SELECTARG1) ||
        IDirect3DDevice9_SetTextureStageState(dev,0,D3DTSS_COLORARG1,D3DTA_TEXTURE) ||
        IDirect3DDevice9_GetTextureStageState(dev,0,D3DTSS_COLOROP,&state) || state != D3DTOP_SELECTARG1 ||
        IDirect3DDevice9_SetSamplerState(dev,0,D3DSAMP_ADDRESSU,D3DTADDRESS_CLAMP) ||
        IDirect3DDevice9_GetSamplerState(dev,0,D3DSAMP_ADDRESSU,&state) || state != D3DTADDRESS_CLAMP)
        ExitProcess(56);
    const D3DMATERIAL9 material = {.Diffuse = {1,0,1,1}, .Ambient = {0,0,1,1}, .Power = 4};
    D3DMATERIAL9 current_material;
    if (IDirect3DDevice9_SetMaterial(dev,&material) || IDirect3DDevice9_GetMaterial(dev,&current_material) ||
        current_material.Diffuse.r != 1 || current_material.Ambient.b != 1 || current_material.Power != 4 ||
        IDirect3DDevice9_SetRenderState(dev,D3DRS_AMBIENT,0xff123456) ||
        IDirect3DDevice9_GetRenderState(dev,D3DRS_AMBIENT,&state) || state != 0xff123456)
        ExitProcess(57);
    const D3DVERTEXELEMENT9 elements[] = {
        {0,0,D3DDECLTYPE_FLOAT4,D3DDECLMETHOD_DEFAULT,D3DDECLUSAGE_POSITIONT,0},
        {0,16,D3DDECLTYPE_D3DCOLOR,D3DDECLMETHOD_DEFAULT,D3DDECLUSAGE_COLOR,0},
        {0,20,D3DDECLTYPE_FLOAT2,D3DDECLMETHOD_DEFAULT,D3DDECLUSAGE_TEXCOORD,0},
        D3DDECL_END()
    };
    IDirect3DVertexDeclaration9 *decl;
    if (IDirect3DDevice9_CreateVertexDeclaration(dev,elements,&decl) ||
        IDirect3DDevice9_SetVertexDeclaration(dev,decl)) ExitProcess(14);
    IDirect3DVertexDeclaration9_Release(decl);
    if (IDirect3DDevice9_GetVertexDeclaration(dev,&decl) || !decl) ExitProcess(46);
    UINT element_count=0;
    if (IDirect3DVertexDeclaration9_GetDeclaration(decl,0,&element_count) || element_count!=4)
        ExitProcess(47);
    IDirect3DVertexDeclaration9_Release(decl);
    IDirect3DVertexBuffer9 *vb;
    IDirect3DIndexBuffer9 *ib;
    if (IDirect3DDevice9_CreateVertexBuffer(dev,sizeof(tri),D3DUSAGE_WRITEONLY,0,D3DPOOL_MANAGED,
                                            &vb,0)) ExitProcess(38);
    if (IDirect3DDevice9_CreateIndexBuffer(dev,6,D3DUSAGE_DYNAMIC | D3DUSAGE_WRITEONLY,D3DFMT_INDEX16,
                                          D3DPOOL_DEFAULT,&ib,0)) ExitProcess(39);
    D3DVERTEXBUFFER_DESC vb_desc;
    if (IDirect3DVertexBuffer9_GetDesc(vb,&vb_desc) || vb_desc.Pool != D3DPOOL_MANAGED ||
        vb_desc.Size != sizeof(tri)) ExitProcess(44);
    Vertex *vertices;
    WORD *indices;
    if (IDirect3DVertexBuffer9_Lock(vb,0,0,(void **)&vertices,0)) ExitProcess(40);
    if (IDirect3DIndexBuffer9_Lock(ib,0,0,(void **)&indices,D3DLOCK_DISCARD)) ExitProcess(41);
    for (unsigned i=0; i<3; i++) {
        vertices[i]=tri[i];
        indices[i]=i;
    }
    if (IDirect3DVertexBuffer9_Unlock(vb) || IDirect3DIndexBuffer9_Unlock(ib)) ExitProcess(42);
    if (IDirect3DDevice9_SetStreamSource(dev,0,vb,0,sizeof(Vertex)) || IDirect3DDevice9_SetIndices(dev,ib))
        ExitProcess(43);
    if (IDirect3DDevice9_BeginScene(dev)) ExitProcess(15);
    if (IDirect3DDevice9_DrawIndexedPrimitive(dev,D3DPT_TRIANGLELIST,0,0,3,0,1)) ExitProcess(16);
    IDirect3DVertexBuffer9_Release(vb);
    IDirect3DIndexBuffer9_Release(ib);
    if (IDirect3DDevice9_SetTexture(dev,0,0)) ExitProcess(36);
    for (unsigned i=0; i<3; i++) {
        tri[i].z=.75f;
        tri[i].color=0xff00ff00;
    }
    if (IDirect3DDevice9_DrawPrimitiveUP(dev,D3DPT_TRIANGLELIST,1,tri,sizeof(Vertex))) ExitProcess(37);
    IDirect3DTexture9 *sampled;
    if (IDirect3D9_CheckDeviceFormat(d3d,0,D3DDEVTYPE_HAL,D3DFMT_X8R8G8B8,0,D3DRTYPE_TEXTURE,
                                    D3DFMT_A8R8G8B8)) ExitProcess(48);
    if (IDirect3DDevice9_CreateTexture(dev,2,2,1,0,D3DFMT_A8R8G8B8,D3DPOOL_MANAGED,&sampled,0))
        ExitProcess(49);
    IDirect3DSurface9 *level;
    if (IDirect3DTexture9_GetSurfaceLevel(sampled,0,&level)) ExitProcess(50);
    D3DLOCKED_RECT locked;
    if (IDirect3DSurface9_LockRect(level,&locked,0,0)) ExitProcess(51);
    for (unsigned y=0; y<2; y++) {
        DWORD *row=(DWORD *)((char *)locked.pBits+y*locked.Pitch);
        row[0]=row[1]=0xff00ff00;
    }
    if (IDirect3DSurface9_UnlockRect(level)) ExitProcess(52);
    IDirect3DSurface9_Release(level);
    if (IDirect3DDevice9_SetTexture(dev,0,(IDirect3DBaseTexture9 *)sampled)) ExitProcess(53);
    IDirect3DTexture9_Release(sampled);
    tri[0].x=24;
    tri[1].x=tri[2].x=32;
    tri[2].y=8;
    for (unsigned i=0; i<3; i++) {
        tri[i].z=.25f;
        tri[i].color=0xffffffff;
    }
    if (IDirect3DDevice9_DrawPrimitiveUP(dev,D3DPT_TRIANGLELIST,1,tri,sizeof(Vertex))) ExitProcess(54);
    IDirect3DTexture9 *dxt1;
    if (IDirect3D9_CheckDeviceFormat(d3d,0,D3DDEVTYPE_HAL,D3DFMT_X8R8G8B8,D3DUSAGE_QUERY_FILTER,
                                    D3DRTYPE_TEXTURE,D3DFMT_DXT1) ||
        IDirect3DDevice9_CreateTexture(dev,4,4,1,0,D3DFMT_DXT1,D3DPOOL_MANAGED,&dxt1,0))
        ExitProcess(58);
    if (IDirect3DTexture9_LockRect(dxt1,0,&locked,0,0) || locked.Pitch != 8)
        ExitProcess(59);
    ((DWORD *)locked.pBits)[0]=0x0000ffe0; /* yellow endpoint, then black */
    ((DWORD *)locked.pBits)[1]=0;          /* first endpoint in every texel */
    if (IDirect3DTexture9_UnlockRect(dxt1,0) ||
        IDirect3DDevice9_SetTexture(dev,0,(IDirect3DBaseTexture9 *)dxt1)) ExitProcess(60);
    IDirect3DTexture9_Release(dxt1);
    tri[0].x=tri[2].x=1;
    tri[0].y=tri[1].y=24;
    tri[1].x=9;
    tri[2].y=32;
    if (IDirect3DDevice9_DrawPrimitiveUP(dev,D3DPT_TRIANGLELIST,1,tri,sizeof(Vertex))) ExitProcess(61);
    IDirect3DTexture9 *staging, *gpu;
    if (IDirect3DDevice9_CreateTexture(dev,2,2,1,0,D3DFMT_A8R8G8B8,D3DPOOL_SYSTEMMEM,&staging,0) ||
        IDirect3DDevice9_CreateTexture(dev,2,2,1,0,D3DFMT_A8R8G8B8,D3DPOOL_DEFAULT,&gpu,0) ||
        IDirect3DDevice9_SetTexture(dev,0,(IDirect3DBaseTexture9 *)staging) != D3DERR_INVALIDCALL)
        ExitProcess(62);
    if (IDirect3DTexture9_LockRect(staging,0,&locked,0,0)) ExitProcess(63);
    for (unsigned y=0; y<2; y++) {
        DWORD *row=(DWORD *)((char *)locked.pBits+y*locked.Pitch);
        row[0]=row[1]=0xff0000ff;
    }
    if (IDirect3DTexture9_UnlockRect(staging,0) ||
        IDirect3DDevice9_UpdateTexture(dev,(IDirect3DBaseTexture9 *)staging,(IDirect3DBaseTexture9 *)gpu))
        ExitProcess(64);
    if (IDirect3DTexture9_LockRect(staging,0,&locked,0,D3DLOCK_NO_DIRTY_UPDATE)) ExitProcess(65);
    ((DWORD *)locked.pBits)[0]=0xff00ffff;
    ((DWORD *)((char *)locked.pBits+locked.Pitch))[1]=0xffffff00;
    const RECT top_left = {0,0,1,1};
    if (IDirect3DTexture9_UnlockRect(staging,0) || IDirect3DTexture9_AddDirtyRect(staging,&top_left) ||
        IDirect3DDevice9_UpdateTexture(dev,(IDirect3DBaseTexture9 *)staging,(IDirect3DBaseTexture9 *)gpu))
        ExitProcess(66);
    IDirect3DSurface9 *source_level, *gpu_level;
    const RECT bottom_right = {1,1,2,2};
    const POINT bottom_left = {0,1};
    if (IDirect3DTexture9_GetSurfaceLevel(staging,0,&source_level) ||
        IDirect3DTexture9_GetSurfaceLevel(gpu,0,&gpu_level) ||
        IDirect3DDevice9_UpdateSurface(dev,source_level,&bottom_right,gpu_level,&bottom_left))
        ExitProcess(67);
    IDirect3DSurface9_Release(source_level);
    IDirect3DSurface9_Release(gpu_level);
    IDirect3DTexture9_Release(staging);
    if (IDirect3DDevice9_SetTexture(dev,0,(IDirect3DBaseTexture9 *)gpu)) ExitProcess(68);
    IDirect3DTexture9_Release(gpu);
    const Vertex quad[] = {
        {16,20,.125f,1,0xffffffff,0,0}, {24,20,.125f,1,0xffffffff,1,0},
        {16,32,.125f,1,0xffffffff,0,1}, {24,32,.125f,1,0xffffffff,1,1},
    };
    if (IDirect3DDevice9_DrawPrimitiveUP(dev,D3DPT_TRIANGLESTRIP,2,quad,sizeof(Vertex))) ExitProcess(69);
    if (IDirect3DDevice9_EndScene(dev)) ExitProcess(17);
    if (IDirect3DDevice9_Present(dev,0,0,0,0)) ExitProcess(18);
    ExitProcess(0);
}
