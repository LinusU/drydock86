#include <windows.h>
#include <rpc.h>

void entry(void)
{
    UUID random, first, second;
    RPC_CSTR text = 0;
    if (UuidCreate(&random) != RPC_S_OK || random.Data3 >> 12 != 4) ExitProcess(31);
    RPC_STATUS status = UuidCreateSequential(&first);
    if ((status != RPC_S_UUID_LOCAL_ONLY && status != RPC_S_OK) || first.Data3 >> 12 != 1) ExitProcess(32);
    status = UuidCreateSequential(&second);
    if ((status != RPC_S_UUID_LOCAL_ONLY && status != RPC_S_OK) || second.Data1 != first.Data1 + 1) ExitProcess(33);
    if (UuidToStringA(&random, &text) || !text || text[8] != '-' || text[14] != '4' || text[36]) ExitProcess(34);
    if (RpcStringFreeA(&text) || text) ExitProcess(35);
    ExitProcess(0);
}
