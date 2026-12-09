#include <windows.h>

#define TEST_EXCEPTION 0xe041d003u

static PVOID removed_handler;
static unsigned order;

static LONG CALLBACK obsolete(EXCEPTION_POINTERS *pointers)
{
    (void)pointers;
    ExitProcess(10);
}

static LONG CALLBACK first(EXCEPTION_POINTERS *pointers)
{
    if (pointers->ExceptionRecord->ExceptionCode != TEST_EXCEPTION || order != 0
            || !RemoveVectoredExceptionHandler(removed_handler))
        ExitProcess(11);
    order = 1;
    return EXCEPTION_CONTINUE_SEARCH;
}

static LONG CALLBACK resume(EXCEPTION_POINTERS *pointers)
{
    if (pointers->ExceptionRecord->NumberParameters != 1
            || pointers->ExceptionRecord->ExceptionInformation[0] != 234 || order != 1
            || pointers->ContextRecord->Eip == 0)
        ExitProcess(12);
    order = 2;
    return EXCEPTION_CONTINUE_EXECUTION;
}

void __cdecl entry(void)
{
    removed_handler = AddVectoredExceptionHandler(0, obsolete);
    PVOID resume_handler = AddVectoredExceptionHandler(0, resume);
    PVOID first_handler = AddVectoredExceptionHandler(1, first);
    if (!first_handler || !resume_handler || !removed_handler)
        ExitProcess(1);
    ULONG_PTR parameter = 234;
    RaiseException(TEST_EXCEPTION, 0, 1, &parameter);
    if (order != 2 || !RemoveVectoredExceptionHandler(first_handler)
            || !RemoveVectoredExceptionHandler(resume_handler)
            || RemoveVectoredExceptionHandler(removed_handler))
        ExitProcess(2);
    ExitProcess(0);
}
