# Win32 guest smoke fixtures

The fixtures are original 32-bit Windows programs built without a C runtime.
Use an i686 MinGW-w64 compiler and put the output in a temporary directory.
They report failures through the guest exit code.

```sh
fixtures=crates/drydock-fixtures/guests
out=$(mktemp -d)
i686-w64-mingw32-gcc -Os -fno-stack-protector -nostdlib -Wl,--entry,_entry \
  "$fixtures/d3d9_smoke.c" -ld3d9 -luser32 -lkernel32 -o "$out/d3d9.exe"
i686-w64-mingw32-gcc -Os -fno-stack-protector -nostdlib -Wl,--entry,_entry \
  "$fixtures/d3d9_vertex_shader_smoke.c" -ld3d9 -luser32 -lkernel32 -o "$out/d3d9_vs.exe"
i686-w64-mingw32-gcc -Os -fno-stack-protector -nostdlib -Wl,--entry,_entry \
  "$fixtures/dinput8_smoke.c" -ldinput8 -ldxguid -lkernel32 -o "$out/dinput8.exe"
i686-w64-mingw32-gcc -Os -fno-stack-protector -nostdlib -Wl,--entry,_entry \
  "$fixtures/dinput8_wide_smoke.c" -ldinput8 -ldxguid -lkernel32 -o "$out/dinput8_wide.exe"
i686-w64-mingw32-gcc -Os -fno-stack-protector -nostdlib -Wl,--entry,_entry \
  "$fixtures/rpc_uuid_smoke.c" -lrpcrt4 -lkernel32 -o "$out/rpc.exe"

i686-w64-mingw32-gcc -Os -fno-stack-protector -nostdlib -Wl,--entry,_entry \
  "$fixtures/flush_instruction_cache_smoke.c" -lkernel32 -o "$out/flush.exe"

i686-w64-mingw32-gcc -Os -fno-stack-protector -nostdlib -Wl,--entry,_entry \
  "$fixtures/vectored_exception_smoke.c" -lkernel32 -o "$out/vectored_exception.exe"

for fixture in d3d9 d3d9_vs dinput8 dinput8_wide rpc flush vectored_exception; do
  drydock run --mode headless --root "$out" --exe "$fixture.exe" \
    --seconds 3 --audio none --artifacts "$out/$fixture"
done
```

A successful run ends with guest exit code 0 in `report.json`. The D3D9
fixture requires a working GPU backend and presents one 32×32 frame.
`final.png` contains a red triangle over a blue clear color. The pixels
at (4, 4) and (29, 29) are red and blue respectively.

The vertex shader fixture presents a magenta triangle over a black clear
color. The pixels at (16, 16) and (1, 1) are magenta and black respectively.
