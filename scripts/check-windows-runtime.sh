#!/bin/sh
# Syntax-check the _WIN32 branch of runtime/native/nexa_runtime.c on a
# POSIX host, against faithful Win32/Winsock declarations generated
# below. This catches typos and type errors in the Windows shim; it
# is NOT a substitute for compiling/running on real Windows (or with
# a mingw cross-compiler), which remains the verification step.
set -eu
cd "$(dirname "$0")/.."
stub="$(mktemp -d)"
trap 'rm -rf "$stub"' EXIT
cat > "$stub/windows.h" <<'EOF'
#ifndef STUB_WINDOWS_H
#define STUB_WINDOWS_H
#include <stddef.h>
#include <stdint.h>
typedef void *HANDLE;
typedef uint32_t DWORD;
typedef int BOOL;
typedef void *LPVOID;
typedef size_t SIZE_T;
typedef struct { DWORD dwLowDateTime; DWORD dwHighDateTime; } FILETIME;
typedef struct { void *Ptr; } SRWLOCK;
#define SRWLOCK_INIT {0}
typedef struct { void *Ptr; } CONDITION_VARIABLE;
typedef DWORD (*LPTHREAD_START_ROUTINE)(LPVOID);
#define WINAPI
#define INFINITE 0xFFFFFFFFu
#define FORMAT_MESSAGE_FROM_SYSTEM 0x00001000u
#define FORMAT_MESSAGE_IGNORE_INSERTS 0x00000200u
#define JOB_OBJECT_LIMIT_PROCESS_MEMORY 0x00000100u
typedef enum { JobObjectExtendedLimitInformation = 9 } JOBOBJECTINFOCLASS;
typedef struct {
    int64_t PerProcessUserTimeLimit; int64_t PerJobUserTimeLimit;
    DWORD LimitFlags; SIZE_T MinimumWorkingSetSize; SIZE_T MaximumWorkingSetSize;
    DWORD ActiveProcessLimit; uintptr_t Affinity; DWORD PriorityClass; DWORD SchedulingClass;
} JOBOBJECT_BASIC_LIMIT_INFORMATION;
typedef struct {
    uint64_t ReadOperationCount, WriteOperationCount, OtherOperationCount;
    uint64_t ReadTransferCount, WriteTransferCount, OtherTransferCount;
} IO_COUNTERS;
typedef struct {
    JOBOBJECT_BASIC_LIMIT_INFORMATION BasicLimitInformation;
    IO_COUNTERS IoInfo;
    SIZE_T ProcessMemoryLimit; SIZE_T JobMemoryLimit;
    SIZE_T PeakProcessMemoryUsed; SIZE_T PeakJobMemoryUsed;
} JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
void InitializeSRWLock(SRWLOCK *);
void AcquireSRWLockExclusive(SRWLOCK *);
void ReleaseSRWLockExclusive(SRWLOCK *);
void InitializeConditionVariable(CONDITION_VARIABLE *);
void WakeConditionVariable(CONDITION_VARIABLE *);
void WakeAllConditionVariable(CONDITION_VARIABLE *);
BOOL SleepConditionVariableSRW(CONDITION_VARIABLE *, SRWLOCK *, DWORD, unsigned long);
HANDLE CreateThread(void *, SIZE_T, LPTHREAD_START_ROUTINE, LPVOID, DWORD, DWORD *);
DWORD WaitForSingleObject(HANDLE, DWORD);
BOOL CloseHandle(HANDLE);
void Sleep(DWORD);
BOOL SwitchToThread(void);
void GetSystemTimeAsFileTime(FILETIME *);
DWORD FormatMessageA(DWORD, const void *, DWORD, DWORD, char *, DWORD, void *);
HANDLE CreateJobObjectA(void *, const char *);
BOOL SetInformationJobObject(HANDLE, JOBOBJECTINFOCLASS, void *, DWORD);
BOOL AssignProcessToJobObject(HANDLE, HANDLE);
HANDLE GetCurrentProcess(void);
#endif
EOF
cat > "$stub/winsock2.h" <<'EOF'
#ifndef STUB_WINSOCK2_H
#define STUB_WINSOCK2_H
#include <stddef.h>
#include <stdint.h>
typedef uintptr_t SOCKET;
#define INVALID_SOCKET ((SOCKET)~(uintptr_t)0)
#define SOCKET_ERROR (-1)
#define WSAEINTR 10004
#define AF_UNSPEC 0
#define AF_INET 2
#define SOCK_STREAM 1
#define SOL_SOCKET 0xffff
#define SO_REUSEADDR 0x0004
#define INADDR_ANY 0u
typedef struct { uint16_t wVersion, wHighVersion; char rest[392]; } WSADATA;
#define MAKEWORD(a, b) ((uint16_t)((a) | ((b) << 8)))
struct sockaddr { uint16_t sa_family; char sa_data[14]; };
struct in_addr { uint32_t s_addr; };
struct sockaddr_in { int16_t sin_family; uint16_t sin_port; struct in_addr sin_addr; char sin_zero[8]; };
int WSAStartup(uint16_t, WSADATA *);
int WSAGetLastError(void);
int closesocket(SOCKET);
SOCKET socket(int, int, int);
int connect(SOCKET, const struct sockaddr *, int);
int send(SOCKET, const char *, int, int);
int recv(SOCKET, char *, int, int);
int bind(SOCKET, const struct sockaddr *, int);
int listen(SOCKET, int);
SOCKET accept(SOCKET, struct sockaddr *, int *);
int getsockname(SOCKET, struct sockaddr *, int *);
int setsockopt(SOCKET, int, int, const char *, int);
uint16_t htons(uint16_t); uint16_t ntohs(uint16_t); uint32_t htonl(uint32_t);
#endif
EOF
cat > "$stub/ws2tcpip.h" <<'EOF'
#ifndef STUB_WS2TCPIP_H
#define STUB_WS2TCPIP_H
#include <stddef.h>
struct addrinfo {
    int ai_flags, ai_family, ai_socktype, ai_protocol;
    size_t ai_addrlen; char *ai_canonname;
    struct sockaddr *ai_addr; struct addrinfo *ai_next;
};
int getaddrinfo(const char *, const char *, const struct addrinfo *, struct addrinfo **);
void freeaddrinfo(struct addrinfo *);
char *gai_strerror(int);
#endif
EOF
cat > "$stub/io.h" <<'EOF'
#ifndef STUB_IO_H
#define STUB_IO_H
int _access(const char *, int);
#endif
EOF
clang -D_WIN32 -fdeclspec -I"$stub" -std=c11 -Wall -Wextra -Werror -Wno-ignored-attributes -fsyntax-only runtime/native/nexa_runtime.c
echo "windows runtime shim: syntax check ok (stub headers; not run on Windows)"
