/* NEXA native runtime (Milestone 8, Windows shim v0.2.0).
 * See nexa_runtime.h.
 *
 * Platform layer: POSIX (pthread mutex/condvar/thread, sched_yield,
 * nanosleep, clock_gettime, BSD sockets) and Windows (SRWLOCK,
 * CONDITION_VARIABLE, CreateThread, SwitchToThread, Sleep,
 * GetSystemTimeAsFileTime, Winsock2). All platform differences are
 * confined to the `nx_*` wrappers below and the socket section at
 * the bottom; the rest of the runtime is portable C11. The Windows
 * branch has not run on a real Windows machine yet (no Windows host
 * or mingw cross-compiler in the development environment); it is
 * syntax-checked against faithful Win32/Winsock declarations and
 * must be smoke-tested on Windows CI before being called verified.
 */
#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif
#include "nexa_runtime.h"

#include <setjmp.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <io.h>
#else
#include <pthread.h>
#include <sched.h>
#include <unistd.h>
#if defined(__linux__)
#include <sys/resource.h>
#endif
#endif

/* ------------------------------------------------------------------ */
/* Platform wrappers                                                   */
/* ------------------------------------------------------------------ */

#if defined(_WIN32)
typedef SRWLOCK nx_mutex;
#define NX_MUTEX_INIT SRWLOCK_INIT
typedef CONDITION_VARIABLE nx_cond;
typedef HANDLE nx_thread;
#define NX_THREAD_LOCAL __declspec(thread)
#else
typedef pthread_mutex_t nx_mutex;
#define NX_MUTEX_INIT PTHREAD_MUTEX_INITIALIZER
typedef pthread_cond_t nx_cond;
typedef pthread_t nx_thread;
#define NX_THREAD_LOCAL _Thread_local
#endif

static void nx_mutex_init(nx_mutex *mutex) {
#if defined(_WIN32)
    InitializeSRWLock(mutex);
#else
    pthread_mutex_init(mutex, NULL);
#endif
}

static void nx_mutex_lock(nx_mutex *mutex) {
#if defined(_WIN32)
    AcquireSRWLockExclusive(mutex);
#else
    pthread_mutex_lock(mutex);
#endif
}

static void nx_mutex_unlock(nx_mutex *mutex) {
#if defined(_WIN32)
    ReleaseSRWLockExclusive(mutex);
#else
    pthread_mutex_unlock(mutex);
#endif
}

static void nx_mutex_destroy(nx_mutex *mutex) {
#if defined(_WIN32)
    (void)mutex; /* SRWLOCK needs no teardown */
#else
    pthread_mutex_destroy(mutex);
#endif
}

static void nx_cond_init(nx_cond *cond) {
#if defined(_WIN32)
    InitializeConditionVariable(cond);
#else
    pthread_cond_init(cond, NULL);
#endif
}

static void nx_cond_signal(nx_cond *cond) {
#if defined(_WIN32)
    WakeConditionVariable(cond);
#else
    pthread_cond_signal(cond);
#endif
}

static void nx_cond_broadcast(nx_cond *cond) {
#if defined(_WIN32)
    WakeAllConditionVariable(cond);
#else
    pthread_cond_broadcast(cond);
#endif
}

static void nx_cond_destroy(nx_cond *cond) {
#if defined(_WIN32)
    (void)cond; /* CONDITION_VARIABLE needs no teardown */
#else
    pthread_cond_destroy(cond);
#endif
}

/* Wait on `cond` (releasing `mutex`) for at most `ms` milliseconds.
 * Spurious wakeups are possible on both platforms; callers loop. */
static void nx_cond_timedwait_ms(nx_cond *cond, nx_mutex *mutex, int64_t ms) {
#if defined(_WIN32)
    SleepConditionVariableSRW(cond, mutex, (DWORD)ms, 0);
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_sec += ms / 1000;
    ts.tv_nsec += (ms % 1000) * 1000000L;
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_nsec -= 1000000000L;
        ts.tv_sec += 1;
    }
    pthread_cond_timedwait(cond, mutex, &ts);
#endif
}

#if defined(_WIN32)
typedef struct {
    void *(*fn)(void *);
    void *arg;
} NxThreadPack;

static DWORD WINAPI nx_thread_trampoline(LPVOID param) {
    NxThreadPack *pack = (NxThreadPack *)param;
    void *(*fn)(void *) = pack->fn;
    void *arg = pack->arg;
    free(pack);
    fn(arg);
    return 0;
}
#endif

/* Start a joinable thread running `fn(arg)`; 0 on success. */
static int nx_thread_create(nx_thread *thread, void *(*fn)(void *), void *arg) {
#if defined(_WIN32)
    NxThreadPack *pack = (NxThreadPack *)malloc(sizeof(NxThreadPack));
    if (!pack) {
        return -1;
    }
    pack->fn = fn;
    pack->arg = arg;
    HANDLE handle = CreateThread(NULL, 0, nx_thread_trampoline, pack, 0, NULL);
    if (!handle) {
        free(pack);
        return -1;
    }
    *thread = handle;
    return 0;
#else
    return pthread_create(thread, NULL, fn, arg) == 0 ? 0 : -1;
#endif
}

static void nx_thread_join(nx_thread thread) {
#if defined(_WIN32)
    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
#else
    pthread_join(thread, NULL);
#endif
}

static void nx_thread_detach(nx_thread thread) {
#if defined(_WIN32)
    CloseHandle(thread); /* thread keeps running, handle released */
#else
    pthread_detach(thread);
#endif
}

static void nx_sleep_ms_raw(int64_t ms) {
    if (ms <= 0) {
        return;
    }
#if defined(_WIN32)
    while (ms > 0) {
        DWORD chunk = ms > 3600000 ? 3600000 : (DWORD)ms;
        Sleep(chunk);
        ms -= chunk;
    }
#else
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000L;
    while (nanosleep(&ts, &ts) != 0) {
        /* interrupted: `ts` now holds the remaining time */
    }
#endif
}

static void nx_yield(void) {
#if defined(_WIN32)
    SwitchToThread();
#else
    sched_yield();
#endif
}

/* Wall-clock Unix epoch milliseconds. */
static int64_t nx_now_ms_epoch(void) {
#if defined(_WIN32)
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    uint64_t ticks = ((uint64_t)ft.dwHighDateTime << 32) | ft.dwLowDateTime;
    /* 100 ns ticks since 1601-01-01; epoch offset in ticks. */
    return (int64_t)((ticks - 116444736000000000ULL) / 10000ULL);
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000L;
#endif
}

static int nx_file_exists(const char *path) {
#if defined(_WIN32)
    return _access(path, 0) == 0;
#else
    return access(path, F_OK) == 0;
#endif
}

/* Apply a process memory limit; returns 1 when enforced.
 * Linux: setrlimit(RLIMIT_AS). Windows: a job object with
 * JOB_OBJECT_LIMIT_PROCESS_MEMORY assigned to this process, which
 * caps its committed memory; allocations past the cap fail and
 * nexa_alloc reports NX0701. If the process cannot be assigned to
 * a job (already in an incompatible job), this returns 0 and the
 * caller warns that the limit is not enforced. The job handle is
 * intentionally kept open for the process lifetime. Other
 * platforms: not enforced (0). */
static int nx_apply_memory_limit(int64_t memory_bytes) {
#if defined(_WIN32)
    static HANDLE job = NULL;
    if (job) {
        return 1;
    }
    HANDLE created = CreateJobObjectA(NULL, NULL);
    if (!created) {
        return 0;
    }
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION info;
    memset(&info, 0, sizeof(info));
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    info.ProcessMemoryLimit = (SIZE_T)memory_bytes;
    if (!SetInformationJobObject(created, JobObjectExtendedLimitInformation,
                                 &info, sizeof(info)) ||
        !AssignProcessToJobObject(created, GetCurrentProcess())) {
        CloseHandle(created);
        return 0;
    }
    job = created;
    return 1;
#elif defined(__linux__)
    struct rlimit limit;
    limit.rlim_cur = (rlim_t)memory_bytes;
    limit.rlim_max = (rlim_t)memory_bytes;
    return setrlimit(RLIMIT_AS, &limit) == 0;
#else
    (void)memory_bytes;
    return 0;
#endif
}

/* ------------------------------------------------------------------ */
/* Resource enforcement                                                */
/* ------------------------------------------------------------------ */

static void nexa_alloc_stats_atexit(void);

static void *nexa_watchdog(void *arg) {
    int64_t timeout_ms = (int64_t)(intptr_t)arg;
    nx_sleep_ms_raw(timeout_ms);
    fprintf(stderr,
            "error[NX0701]: resource limit exceeded: timeout %lld ms "
            "(declared in `resource` contract, enforced by native watchdog)\n",
            (long long)timeout_ms);
    fflush(stderr);
    _Exit(124);
    return NULL;
}

void nexa_runtime_init(int64_t timeout_ms, int64_t memory_bytes,
                       int64_t cpu_cores) {
    (void)cpu_cores; /* declared parallelism; OS schedules threads */
    if (getenv("NEXA_ALLOC_STATS")) {
        static int stats_registered = 0;
        if (!stats_registered) {
            stats_registered = 1;
            atexit(nexa_alloc_stats_atexit);
        }
    }
    if (memory_bytes > 0 && !nx_apply_memory_limit(memory_bytes)) {
        fprintf(stderr,
                "nexa: warning: memory limit %lld bytes declared but not "
                "enforced on this platform\n",
                (long long)memory_bytes);
    }
    if (timeout_ms > 0) {
        nx_thread thread;
        if (nx_thread_create(&thread, nexa_watchdog,
                             (void *)(intptr_t)timeout_ms) == 0) {
            nx_thread_detach(thread);
        }
    }
}

void *nexa_alloc(int64_t size);
void nexa_free_owned(void *ptr);

/* ------------------------------------------------------------------ */
/* Allocation registry                                                 */
/*                                                                     */
/* Every allocation made through nexa_alloc is registered here.     */
/* Generated drop glue frees owned strings/vectors/channels/tasks   */
/* through nexa_free_owned, which only frees registered pointers:   */
/* string literals (static storage), FFI pointers and NULL are       */
/* ignored, and a second free of the same pointer is a no-op. That  */
/* makes drop glue idempotent and safe for values that may hold a   */
/* literal on one path and a heap string on another. The live count */
/* backs the NEXA_ALLOC_STATS debugging output and leak tests.      */
/* ------------------------------------------------------------------ */

static nx_mutex nexa_alloc_mutex = NX_MUTEX_INIT;
static void **nexa_alloc_table = NULL;
static size_t nexa_alloc_capacity = 0;
static size_t nexa_alloc_live = 0;
static int64_t nexa_alloc_total = 0;

static size_t nexa_alloc_hash(void *ptr) {
    uintptr_t value = (uintptr_t)ptr;
    value ^= value >> 16;
    value *= (uintptr_t)0x9E3779B97F4A7C15ULL;
    value ^= value >> 29;
    return (size_t)value;
}

/* Caller holds nexa_alloc_mutex. */
static void nexa_alloc_register_locked(void *ptr) {
    if (!nexa_alloc_table || (nexa_alloc_live + 1) * 2 >= nexa_alloc_capacity) {
        size_t grown = nexa_alloc_capacity ? nexa_alloc_capacity * 2 : 1024;
        void **table = (void **)calloc(grown, sizeof(void *));
        if (!table) {
            fprintf(stderr, "error[NX0701]: allocation registry out of memory\n");
            _Exit(124);
        }
        for (size_t i = 0; i < nexa_alloc_capacity; i++) {
            void *entry = nexa_alloc_table[i];
            if (entry) {
                size_t slot = nexa_alloc_hash(entry) & (grown - 1);
                while (table[slot]) {
                    slot = (slot + 1) & (grown - 1);
                }
                table[slot] = entry;
            }
        }
        free(nexa_alloc_table);
        nexa_alloc_table = table;
        nexa_alloc_capacity = grown;
    }
    size_t slot = nexa_alloc_hash(ptr) & (nexa_alloc_capacity - 1);
    while (nexa_alloc_table[slot]) {
        if (nexa_alloc_table[slot] == ptr) {
            return;
        }
        slot = (slot + 1) & (nexa_alloc_capacity - 1);
    }
    nexa_alloc_table[slot] = ptr;
    nexa_alloc_live++;
    nexa_alloc_total++;
}

int64_t nexa_live_allocations(void) {
    nx_mutex_lock(&nexa_alloc_mutex);
    int64_t live = (int64_t)nexa_alloc_live;
    nx_mutex_unlock(&nexa_alloc_mutex);
    return live;
}

static void nexa_alloc_stats_atexit(void) {
    nx_mutex_lock(&nexa_alloc_mutex);
    fprintf(stderr, "nexa-alloc-stats: live=%zu total=%lld\n",
            nexa_alloc_live, (long long)nexa_alloc_total);
    nx_mutex_unlock(&nexa_alloc_mutex);
}

/* Checked array allocation: count * elem_size must not overflow.
 * A wrapped product would under-allocate and corrupt the heap when
 * the caller writes count elements (e.g. channel_bounded(huge)). */
static void *nexa_alloc_array(size_t count, size_t elem_size) {
    if (elem_size != 0 && count > SIZE_MAX / elem_size) {
        fprintf(stderr,
                "error[NX0701]: resource limit exceeded: allocation size "
                "overflow (%zu x %zu bytes)\n",
                count, elem_size);
        _Exit(124);
    }
    size_t total = count * elem_size;
    if (total > (size_t)INT64_MAX) {
        fprintf(stderr,
                "error[NX0701]: resource limit exceeded: allocation of "
                "%zu bytes is too large\n",
                total);
        _Exit(124);
    }
    return nexa_alloc((int64_t)total);
}

void *nexa_alloc(int64_t size) {
    void *ptr = calloc(1, size > 0 ? (size_t)size : 1);
    if (!ptr) {
        fprintf(stderr,
                "error[NX0701]: resource limit exceeded: allocation of "
                "%lld bytes failed (memory limit or out of memory)\n",
                (long long)size);
        _Exit(124);
    }
    nx_mutex_lock(&nexa_alloc_mutex);
    nexa_alloc_register_locked(ptr);
    nx_mutex_unlock(&nexa_alloc_mutex);
    return ptr;
}

/* Free a pointer allocated by nexa_alloc. NULL, static storage
 * (string literals), foreign FFI pointers and already-freed
 * pointers are ignored, so generated drop glue can call this
 * unconditionally on any owned String/Vector/channel/task slot. */
void nexa_free_owned(void *ptr) {
    if (!ptr) {
        return;
    }
    nx_mutex_lock(&nexa_alloc_mutex);
    int found = 0;
    if (nexa_alloc_table) {
        size_t mask = nexa_alloc_capacity - 1;
        size_t slot = nexa_alloc_hash(ptr) & mask;
        while (nexa_alloc_table[slot]) {
            if (nexa_alloc_table[slot] == ptr) {
                found = 1;
                break;
            }
            slot = (slot + 1) & mask;
        }
        if (found) {
            /* Backward-shift deletion keeps probe chains intact. */
            size_t hole = slot;
            size_t cursor = slot;
            for (;;) {
                cursor = (cursor + 1) & mask;
                void *entry = nexa_alloc_table[cursor];
                if (!entry) {
                    break;
                }
                size_t home = nexa_alloc_hash(entry) & mask;
                int in_range = hole < cursor
                                   ? (home > hole && home <= cursor)
                                   : (home > hole || home <= cursor);
                if (!in_range) {
                    nexa_alloc_table[hole] = entry;
                    hole = cursor;
                }
            }
            nexa_alloc_table[hole] = NULL;
            nexa_alloc_live--;
        }
    }
    nx_mutex_unlock(&nexa_alloc_mutex);
    if (found) {
        free(ptr);
    }
}

/* ------------------------------------------------------------------ */
/* Tasks                                                               */
/* ------------------------------------------------------------------ */

enum { TASK_RUNNING = 0, TASK_DONE = 1, TASK_PANICKED = 2, TASK_CANCELLED = 3 };

typedef struct {
    nx_thread thread;
    atomic_int state;
    atomic_int cancel_requested;
    /* Reference count: one for the handle, one for the thread.
     * Whichever side drops last frees the task, its argument block
     * and (when the handle was dropped without awaiting) the result
     * value via result_glue. */
    atomic_int refs;
    void *(*trampoline)(void *);
    void *args;
    void *result;
    void (*result_glue)(void *);
    int64_t result_offset;
    char panic_message[256];
    jmp_buf jump;
    int jump_set;
} NexaTask;

static void nexa_task_drop_ref(NexaTask *task, int drop_result) {
    if (atomic_fetch_sub(&task->refs, 1) != 1) {
        return;
    }
    if (drop_result && atomic_load(&task->state) == TASK_DONE &&
        task->result_glue && task->args) {
        task->result_glue((char *)task->args + task->result_offset);
    }
    nexa_free_owned(task->args);
    nexa_free_owned(task);
}

static NX_THREAD_LOCAL NexaTask *nexa_current_task = NULL;

static void nexa_checkpoint(void) {
    NexaTask *task = nexa_current_task;
    if (task && task->jump_set &&
        atomic_load(&task->cancel_requested)) {
        longjmp(task->jump, 2);
    }
}

static void *nexa_task_main(void *arg) {
    NexaTask *task = (NexaTask *)arg;
    nexa_current_task = task;
    int code = setjmp(task->jump);
    task->jump_set = 1;
    if (code == 0) {
        task->result = task->trampoline(task->args);
        atomic_store(&task->state, TASK_DONE);
    } else if (code == 1) {
        atomic_store(&task->state, TASK_PANICKED);
    } else {
        atomic_store(&task->state, TASK_CANCELLED);
    }
    nexa_current_task = NULL;
    nexa_task_drop_ref(task, 1);
    return NULL;
}

void *nexa_task_spawn(void *(*trampoline)(void *), void *args,
                      void (*result_glue)(void *), int64_t result_offset) {
    NexaTask *task = (NexaTask *)nexa_alloc(sizeof(NexaTask));
    task->trampoline = trampoline;
    task->args = args;
    task->result_glue = result_glue;
    task->result_offset = result_offset;
    atomic_init(&task->state, TASK_RUNNING);
    atomic_init(&task->cancel_requested, 0);
    atomic_init(&task->refs, 2);
    if (nx_thread_create(&task->thread, nexa_task_main, task) != 0) {
        fprintf(stderr, "error[NX0702]: failed to spawn task thread\n");
        _Exit(101);
    }
    return task;
}

void *nexa_task_await(void *handle) {
    NexaTask *task = (NexaTask *)handle;
    /* Awaiting is a cancellation checkpoint for the awaiting task,
     * checked before blocking in join. */
    nexa_checkpoint();
    nx_thread_join(task->thread);
    int state = atomic_load(&task->state);
    if (state == TASK_PANICKED) {
        fprintf(stderr, "error[NX0702]: task panicked: %s\n",
                task->panic_message[0] ? task->panic_message : "panic");
        fflush(stderr);
        _Exit(101);
    }
    if (state == TASK_CANCELLED) {
        fprintf(stderr, "error[NX0703]: task was cancelled\n");
        fflush(stderr);
        _Exit(101);
    }
    /* The result value lives in the argument block. The caller
     * loads it, then calls nexa_task_await_finish to free the
     * block and the task. */
    return (char *)task->args + task->result_offset;
}

int nexa_task_cancel(void *handle);
void nexa_task_release(void *handle);

/* Await with a timeout: like nexa_task_await, but returns NULL if
 * the task is still running after `timeout_ms` (negative behaves as
 * zero). On timeout the task is cancelled (cooperatively, observed
 * at its next checkpoint) and the handle is released, so the caller
 * must not use it again. A panicked/cancelled task exits with
 * NX0702/NX0703 exactly like nexa_task_await. On success the caller
 * loads the result and calls nexa_task_await_finish. */
void *nexa_task_await_timeout(void *handle, int64_t timeout_ms) {
    NexaTask *task = (NexaTask *)handle;
    nexa_checkpoint();
    int64_t deadline = nx_now_ms_epoch() + (timeout_ms > 0 ? timeout_ms : 0);
    while (atomic_load(&task->state) == TASK_RUNNING &&
           nx_now_ms_epoch() < deadline) {
        nx_sleep_ms_raw(1);
        nexa_checkpoint();
    }
    if (atomic_load(&task->state) != TASK_RUNNING) {
        return nexa_task_await(handle);
    }
    nexa_task_cancel(handle);
    nexa_task_release(handle);
    return NULL;
}

void nexa_task_await_finish(void *handle) {
    NexaTask *task = (NexaTask *)handle;
    if (task) {
        nexa_task_drop_ref(task, 0);
    }
}

/* Drop a task handle without awaiting: detach a still-running
 * thread (it frees the task/result when it finishes) or join a
 * finished one, then drop the handle reference. The result value
 * is dropped by whichever side drops the last reference. */
void nexa_task_release(void *handle) {
    NexaTask *task = (NexaTask *)handle;
    if (!task) {
        return;
    }
    if (atomic_load(&task->state) == TASK_RUNNING) {
        nx_thread_detach(task->thread);
    } else {
        nx_thread_join(task->thread);
    }
    nexa_task_drop_ref(task, 1);
}

int nexa_task_cancel(void *handle) {
    NexaTask *task = (NexaTask *)handle;
    if (atomic_load(&task->state) != TASK_RUNNING) {
        return 0;
    }
    atomic_store(&task->cancel_requested, 1);
    return 1;
}

int nexa_task_is_done(void *handle) {
    NexaTask *task = (NexaTask *)handle;
    return atomic_load(&task->state) != TASK_RUNNING;
}

void nexa_yield_now(void) {
    nexa_checkpoint();
    nx_yield();
    nexa_checkpoint();
}

void nexa_sleep_ms(int64_t ms) {
    /* Sleep in 1 ms slices so cancellation is observed promptly. */
    for (int64_t elapsed = 0; elapsed < ms; elapsed++) {
        nexa_checkpoint();
        nx_sleep_ms_raw(1);
    }
    nexa_checkpoint();
}

void nexa_panic(const char *message) {
    NexaTask *task = nexa_current_task;
    if (task && task->jump_set) {
        snprintf(task->panic_message, sizeof(task->panic_message), "%s",
                 message ? message : "panic");
        nexa_free_owned((void *)message);
        longjmp(task->jump, 1);
    }
    printf("%s\n", message ? message : "panic");
    fflush(stdout);
    nexa_free_owned((void *)message);
    _Exit(101);
}

/* ------------------------------------------------------------------ */
/* Channels                                                            */
/* ------------------------------------------------------------------ */

typedef struct {
    nx_mutex mutex;
    nx_cond not_empty;
    nx_cond not_full;
    unsigned char *slots;
    size_t elem_size;
    size_t capacity; /* 0 = unbounded (growable) */
    size_t allocated;
    size_t head;
    size_t count;
    int closed;
    atomic_int refs;
} NexaChannel;

void *nexa_channel_new(int64_t elem_size, int64_t capacity) {
    NexaChannel *channel = (NexaChannel *)nexa_alloc(sizeof(NexaChannel));
    nx_mutex_init(&channel->mutex);
    nx_cond_init(&channel->not_empty);
    nx_cond_init(&channel->not_full);
    channel->elem_size = elem_size > 0 ? (size_t)elem_size : 1;
    channel->capacity = capacity > 0 ? (size_t)capacity : 0;
    channel->allocated = channel->capacity ? channel->capacity : 16;
    channel->slots = (unsigned char *)nexa_alloc_array(channel->allocated,
                                                       channel->elem_size);
    atomic_init(&channel->refs, 1);
    return channel;
}

void *nexa_channel_clone(void *handle) {
    NexaChannel *channel = (NexaChannel *)handle;
    atomic_fetch_add(&channel->refs, 1);
    return channel;
}

static int nexa_channel_cancelled(void) {
    NexaTask *task = nexa_current_task;
    return task && atomic_load(&task->cancel_requested);
}

/* Wait with a 1 ms timeout so cancellation is observed while blocked.
 * Returns 1 if the caller should abandon the operation (cancelled). */
static int nexa_channel_wait(nx_cond *cond, nx_mutex *mutex) {
    nx_cond_timedwait_ms(cond, mutex, 1);
    return nexa_channel_cancelled();
}

int nexa_channel_send(void *handle, const void *value) {
    NexaChannel *channel = (NexaChannel *)handle;
    nx_mutex_lock(&channel->mutex);
    while (!channel->closed && channel->capacity &&
           channel->count >= channel->capacity) {
        if (nexa_channel_wait(&channel->not_full, &channel->mutex)) {
            nx_mutex_unlock(&channel->mutex);
            nexa_checkpoint(); /* longjmps */
        }
    }
    if (channel->closed) {
        nx_mutex_unlock(&channel->mutex);
        return 0;
    }
    if (channel->count == channel->allocated) {
        size_t grown = channel->allocated * 2;
        unsigned char *slots =
            (unsigned char *)nexa_alloc_array(grown, channel->elem_size);
        for (size_t i = 0; i < channel->count; i++) {
            size_t from = (channel->head + i) % channel->allocated;
            memcpy(slots + i * channel->elem_size,
                   channel->slots + from * channel->elem_size,
                   channel->elem_size);
        }
        nexa_free_owned(channel->slots);
        channel->slots = slots;
        channel->allocated = grown;
        channel->head = 0;
    }
    size_t tail = (channel->head + channel->count) % channel->allocated;
    memcpy(channel->slots + tail * channel->elem_size, value,
           channel->elem_size);
    channel->count++;
    nx_cond_signal(&channel->not_empty);
    nx_mutex_unlock(&channel->mutex);
    return 1;
}

int nexa_channel_recv(void *handle, void *out) {
    NexaChannel *channel = (NexaChannel *)handle;
    nx_mutex_lock(&channel->mutex);
    while (channel->count == 0 && !channel->closed) {
        if (nexa_channel_wait(&channel->not_empty, &channel->mutex)) {
            nx_mutex_unlock(&channel->mutex);
            nexa_checkpoint(); /* longjmps */
        }
    }
    if (channel->count == 0) {
        nx_mutex_unlock(&channel->mutex);
        return 0;
    }
    memcpy(out, channel->slots + channel->head * channel->elem_size,
           channel->elem_size);
    channel->head = (channel->head + 1) % channel->allocated;
    channel->count--;
    nx_cond_signal(&channel->not_full);
    nx_mutex_unlock(&channel->mutex);
    return 1;
}

/* Non-blocking receive: copies a queued value to `out` and returns
 * 1, or returns 0 when the channel is empty (including
 * closed-and-empty). Queued values still drain after close. */
int nexa_channel_try_recv(void *handle, void *out) {
    NexaChannel *channel = (NexaChannel *)handle;
    nx_mutex_lock(&channel->mutex);
    if (channel->count == 0) {
        nx_mutex_unlock(&channel->mutex);
        return 0;
    }
    memcpy(out, channel->slots + channel->head * channel->elem_size,
           channel->elem_size);
    channel->head = (channel->head + 1) % channel->allocated;
    channel->count--;
    nx_cond_signal(&channel->not_full);
    nx_mutex_unlock(&channel->mutex);
    return 1;
}

/* Receive with a timeout: like nexa_channel_recv, but returns 0
 * when `timeout_ms` elapses (negative behaves as zero) or the
 * channel is closed and empty, instead of blocking forever /
 * failing. Returns 1 with the value copied to `out` on success.
 * Cancellation is observed in short wait slices, like recv. */
int nexa_channel_recv_timeout(void *handle, void *out, int64_t timeout_ms) {
    NexaChannel *channel = (NexaChannel *)handle;
    int64_t deadline = nx_now_ms_epoch() + (timeout_ms > 0 ? timeout_ms : 0);
    nx_mutex_lock(&channel->mutex);
    while (channel->count == 0 && !channel->closed) {
        int64_t remaining = deadline - nx_now_ms_epoch();
        if (remaining <= 0) {
            break;
        }
        nx_cond_timedwait_ms(&channel->not_empty, &channel->mutex,
                             remaining < 5 ? remaining : 5);
        if (nexa_channel_cancelled()) {
            nx_mutex_unlock(&channel->mutex);
            nexa_checkpoint(); /* longjmps */
        }
    }
    if (channel->count == 0) {
        nx_mutex_unlock(&channel->mutex);
        return 0;
    }
    memcpy(out, channel->slots + channel->head * channel->elem_size,
           channel->elem_size);
    channel->head = (channel->head + 1) % channel->allocated;
    channel->count--;
    nx_cond_signal(&channel->not_full);
    nx_mutex_unlock(&channel->mutex);
    return 1;
}

void nexa_channel_close(void *handle) {
    NexaChannel *channel = (NexaChannel *)handle;
    nx_mutex_lock(&channel->mutex);
    channel->closed = 1;
    nx_cond_broadcast(&channel->not_empty);
    nx_cond_broadcast(&channel->not_full);
    nx_mutex_unlock(&channel->mutex);
}

/* Drop one channel reference. The last reference drops any queued
 * elements with the element drop glue generated by the backend
 * (NULL for element types that own nothing), then frees the queue
 * and the channel. Clones share the queue and keep it alive. */
void nexa_channel_release(void *handle, void (*elem_glue)(void *)) {
    NexaChannel *channel = (NexaChannel *)handle;
    if (!channel) {
        return;
    }
    if (atomic_fetch_sub(&channel->refs, 1) != 1) {
        return;
    }
    if (elem_glue) {
        for (size_t i = 0; i < channel->count; i++) {
            size_t at = (channel->head + i) % channel->allocated;
            elem_glue(channel->slots + at * channel->elem_size);
        }
    }
    nexa_free_owned(channel->slots);
    nx_mutex_destroy(&channel->mutex);
    nx_cond_destroy(&channel->not_empty);
    nx_cond_destroy(&channel->not_full);
    nexa_free_owned(channel);
}

/* ------------------------------------------------------------------ */
/* Standard-library intrinsics (Milestone 9)                           */
/*                                                                     */
/* These implement the `__nexa_*` intrinsics for the native target;    */
/* semantics match the VM implementation in vm/engine exactly (the     */
/* driver differential tests compare them). Strings are owned,         */
/* NUL-terminated heap allocations; vectors are heap structs.          */
/* Generated drop glue frees them at scope exit via the allocation   */
/* registry (nexa_free_owned). Embedded NUL bytes in                    */
/* a String therefore truncate native string operations, unlike the    */
/* VM. Length/indexing count Unicode scalar values; case conversion   */
/* and trimming are ASCII-only on both targets.                        */
/* ------------------------------------------------------------------ */

#include <errno.h>
#include <limits.h>
#include <math.h>
#if !defined(_WIN32)
#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/types.h>
#endif

static char *nexa_str_dup_range(const char *start, size_t len) {
    char *out = (char *)nexa_alloc((int64_t)(len + 1));
    memcpy(out, start, len);
    out[len] = '\0';
    return out;
}

static char *nexa_str_dup(const char *text) {
    return nexa_str_dup_range(text ? text : "", text ? strlen(text) : 0);
}

/* Decode one UTF-8 codepoint; invalid bytes decode as themselves with
 * width 1 so counting/indexing stays total on arbitrary bytes. */
static int64_t nexa_utf8_decode(const unsigned char *text, size_t *width) {
    unsigned char first = text[0];
    if (first < 0x80) {
        *width = 1;
        return first;
    }
    int extra;
    int64_t codepoint;
    int64_t minimum;
    if ((first & 0xE0) == 0xC0) {
        extra = 1;
        codepoint = first & 0x1F;
        minimum = 0x80;
    } else if ((first & 0xF0) == 0xE0) {
        extra = 2;
        codepoint = first & 0x0F;
        minimum = 0x800;
    } else if ((first & 0xF8) == 0xF0) {
        extra = 3;
        codepoint = first & 0x07;
        minimum = 0x10000;
    } else {
        *width = 1;
        return first;
    }
    for (int i = 1; i <= extra; i++) {
        if ((text[i] & 0xC0) != 0x80) {
            *width = 1;
            return first;
        }
        codepoint = (codepoint << 6) | (text[i] & 0x3F);
    }
    if (codepoint < minimum || codepoint > 0x10FFFF ||
        (codepoint >= 0xD800 && codepoint <= 0xDFFF)) {
        *width = 1;
        return first;
    }
    *width = (size_t)(extra + 1);
    return codepoint;
}

int64_t nexa_str_len(const char *text) {
    if (!text) {
        return 0;
    }
    const unsigned char *cursor = (const unsigned char *)text;
    int64_t count = 0;
    while (*cursor) {
        size_t width;
        nexa_utf8_decode(cursor, &width);
        cursor += width;
        count++;
    }
    return count;
}

char *nexa_str_concat(const char *left, const char *right) {
    size_t left_len = left ? strlen(left) : 0;
    size_t right_len = right ? strlen(right) : 0;
    char *out = (char *)nexa_alloc((int64_t)(left_len + right_len + 1));
    memcpy(out, left ? left : "", left_len);
    memcpy(out + left_len, right ? right : "", right_len);
    out[left_len + right_len] = '\0';
    return out;
}

int nexa_str_eq(const char *left, const char *right) {
    return strcmp(left ? left : "", right ? right : "") == 0;
}

int nexa_str_cmp(const char *left, const char *right) {
    return strcmp(left ? left : "", right ? right : "");
}

int nexa_str_contains(const char *text, const char *needle) {
    return strstr(text ? text : "", needle ? needle : "") != NULL;
}

int nexa_str_starts_with(const char *text, const char *prefix) {
    size_t len = prefix ? strlen(prefix) : 0;
    return strncmp(text ? text : "", prefix ? prefix : "", len) == 0;
}

int nexa_str_ends_with(const char *text, const char *suffix) {
    size_t text_len = text ? strlen(text) : 0;
    size_t suffix_len = suffix ? strlen(suffix) : 0;
    if (suffix_len > text_len) {
        return 0;
    }
    return memcmp((text ? text : "") + text_len - suffix_len,
                  suffix ? suffix : "", suffix_len) == 0;
}

static int nexa_ascii_space(unsigned char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' ||
           c == '\v';
}

char *nexa_str_trim(const char *text) {
    if (!text) {
        return nexa_str_dup("");
    }
    const char *start = text;
    while (*start && nexa_ascii_space((unsigned char)*start)) {
        start++;
    }
    const char *end = text + strlen(text);
    while (end > start && nexa_ascii_space((unsigned char)end[-1])) {
        end--;
    }
    return nexa_str_dup_range(start, (size_t)(end - start));
}

char *nexa_str_upper(const char *text) {
    char *out = nexa_str_dup(text);
    for (char *cursor = out; *cursor; cursor++) {
        if (*cursor >= 'a' && *cursor <= 'z') {
            *cursor = (char)(*cursor - 'a' + 'A');
        }
    }
    return out;
}

char *nexa_str_lower(const char *text) {
    char *out = nexa_str_dup(text);
    for (char *cursor = out; *cursor; cursor++) {
        if (*cursor >= 'A' && *cursor <= 'Z') {
            *cursor = (char)(*cursor - 'A' + 'a');
        }
    }
    return out;
}

char *nexa_str_substr(const char *text, int64_t start, int64_t len) {
    if (!text || len <= 0) {
        return nexa_str_dup("");
    }
    if (start < 0) {
        start = 0;
    }
    const unsigned char *cursor = (const unsigned char *)text;
    int64_t index = 0;
    while (*cursor && index < start) {
        size_t width;
        nexa_utf8_decode(cursor, &width);
        cursor += width;
        index++;
    }
    const unsigned char *begin = cursor;
    int64_t taken = 0;
    while (*cursor && taken < len) {
        size_t width;
        nexa_utf8_decode(cursor, &width);
        cursor += width;
        taken++;
    }
    return nexa_str_dup_range((const char *)begin, (size_t)(cursor - begin));
}

int64_t nexa_str_char_at(const char *text, int64_t index) {
    if (!text || index < 0) {
        return -1;
    }
    const unsigned char *cursor = (const unsigned char *)text;
    int64_t current = 0;
    while (*cursor) {
        size_t width;
        int64_t codepoint = nexa_utf8_decode(cursor, &width);
        if (current == index) {
            return codepoint;
        }
        cursor += width;
        current++;
    }
    return -1;
}

void nexa_bounds_check(int64_t index, int64_t len) {
    if (index < 0 || index >= len) {
        char message[128];
        snprintf(message, sizeof(message),
                 "index out of bounds: index %lld, length %lld",
                 (long long)index, (long long)len);
        nexa_panic(message);
    }
}

int64_t nexa_str_index(const char *text, int64_t index) {
    int64_t codepoint = nexa_str_char_at(text, index);
    if (codepoint < 0) {
        nexa_bounds_check(index, nexa_str_len(text));
    }
    return codepoint;
}

/* Strict parse: optional sign, ASCII digits only, no whitespace. */
int nexa_str_parse_int(const char *text, int64_t *out) {
    if (!text || !*text) {
        return 0;
    }
    const char *cursor = text;
    int negative = 0;
    if (*cursor == '+' || *cursor == '-') {
        negative = *cursor == '-';
        cursor++;
    }
    if (!*cursor) {
        return 0;
    }
    uint64_t limit = negative ? (uint64_t)INT64_MAX + 1u : (uint64_t)INT64_MAX;
    uint64_t value = 0;
    for (; *cursor; cursor++) {
        if (*cursor < '0' || *cursor > '9') {
            return 0;
        }
        uint64_t digit = (uint64_t)(*cursor - '0');
        if (value > (limit - digit) / 10u) {
            return 0;
        }
        value = value * 10u + digit;
    }
    if (negative) {
        *out = value == (uint64_t)INT64_MAX + 1u ? INT64_MIN : -(int64_t)value;
    } else {
        *out = (int64_t)value;
    }
    return 1;
}

char *nexa_int_to_string(int64_t value) {
    char buffer[32];
    snprintf(buffer, sizeof(buffer), "%lld", (long long)value);
    return nexa_str_dup(buffer);
}

char *nexa_float_to_string(double value) {
    char buffer[64];
    snprintf(buffer, sizeof(buffer), "%g", value);
    return nexa_str_dup(buffer);
}

char *nexa_bool_to_string(int value) {
    return nexa_str_dup(value ? "true" : "false");
}

char *nexa_uint_to_string(uint64_t value) {
    char buffer[32];
    snprintf(buffer, sizeof(buffer), "%llu", (unsigned long long)value);
    return nexa_str_dup(buffer);
}

/* Strict float parse, same grammar as the VM: optional sign, digits
 * with an optional fraction (or a leading .digits), optional
 * exponent. No whitespace, inf/nan, hex, or underscores; overflow
 * to infinity fails. */
int nexa_str_parse_float(const char *text, double *out) {
    if (!text || !*text) {
        return 0;
    }
    const char *cursor = text;
    if (*cursor == '+' || *cursor == '-') {
        cursor++;
    }
    size_t int_digits = 0;
    while (*cursor >= '0' && *cursor <= '9') {
        cursor++;
        int_digits++;
    }
    size_t frac_digits = 0;
    if (*cursor == '.') {
        cursor++;
        while (*cursor >= '0' && *cursor <= '9') {
            cursor++;
            frac_digits++;
        }
    }
    if (int_digits == 0 && frac_digits == 0) {
        return 0;
    }
    if (*cursor == 'e' || *cursor == 'E') {
        cursor++;
        if (*cursor == '+' || *cursor == '-') {
            cursor++;
        }
        size_t exp_digits = 0;
        while (*cursor >= '0' && *cursor <= '9') {
            cursor++;
            exp_digits++;
        }
        if (exp_digits == 0) {
            return 0;
        }
    }
    if (*cursor != '\0') {
        return 0;
    }
    char *end = NULL;
    double value = strtod(text, &end);
    if (end == text || *end != '\0' || value == HUGE_VAL || value == -HUGE_VAL) {
        return 0;
    }
    *out = value;
    return 1;
}

/* -- vectors ------------------------------------------------------- */

typedef struct {
    int64_t len;
    int64_t cap;
    void *data; /* int64_t array or char* array, by element kind */
} NexaVector;

void *nexa_vec_new(void) {
    NexaVector *vector = (NexaVector *)nexa_alloc(sizeof(NexaVector));
    vector->len = 0;
    vector->cap = 0;
    vector->data = NULL;
    return vector;
}

static void nexa_vec_reserve(NexaVector *vector, size_t elem_size) {
    if (vector->len == vector->cap) {
        int64_t grown = vector->cap ? vector->cap * 2 : 8;
        void *data = nexa_alloc_array((size_t)grown, elem_size);
        if (vector->data) {
            memcpy(data, vector->data, (size_t)vector->len * elem_size);
            nexa_free_owned(vector->data);
        }
        vector->data = data;
        vector->cap = grown;
    }
}

void nexa_vec_push_i64(void *handle, int64_t value) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_vec_reserve(vector, sizeof(int64_t));
    ((int64_t *)vector->data)[vector->len++] = value;
}

/* Takes ownership of `value` (the caller moved it in); the vector
 * frees it on drop/set/pop-transfer. A string literal is stored
 * as-is and ignored by the registry on free. */
void nexa_vec_push_str(void *handle, const char *value) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_vec_reserve(vector, sizeof(char *));
    ((char **)vector->data)[vector->len++] = (char *)value;
}

int64_t nexa_vec_len(void *handle) {
    return handle ? ((NexaVector *)handle)->len : 0;
}

int64_t nexa_vec_get_i64(void *handle, int64_t index) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_bounds_check(index, vector->len);
    return ((int64_t *)vector->data)[index];
}

char *nexa_vec_get_str(void *handle, int64_t index) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_bounds_check(index, vector->len);
    return nexa_str_dup(((char **)vector->data)[index]);
}

void nexa_vec_set_i64(void *handle, int64_t index, int64_t value) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_bounds_check(index, vector->len);
    ((int64_t *)vector->data)[index] = value;
}

/* Takes ownership of `value`; the replaced element is freed. */
void nexa_vec_set_str(void *handle, int64_t index, const char *value) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_bounds_check(index, vector->len);
    char **slot = &((char **)vector->data)[index];
    if (*slot != value) {
        nexa_free_owned(*slot);
    }
    *slot = (char *)value;
}

int64_t nexa_vec_pop_i64(void *handle) {
    NexaVector *vector = (NexaVector *)handle;
    if (vector->len == 0) {
        nexa_panic("pop from an empty vector");
    }
    return ((int64_t *)vector->data)[--vector->len];
}

/* Transfers ownership of the popped element to the caller. */
char *nexa_vec_pop_str(void *handle) {
    NexaVector *vector = (NexaVector *)handle;
    if (vector->len == 0) {
        nexa_panic("pop from an empty vector");
    }
    char **slot = &((char **)vector->data)[--vector->len];
    char *value = *slot;
    *slot = NULL;
    return value;
}

void nexa_vec_drop_i64(void *handle) {
    NexaVector *vector = (NexaVector *)handle;
    if (!vector) {
        return;
    }
    nexa_free_owned(vector->data);
    nexa_free_owned(vector);
}

void nexa_vec_drop_str(void *handle) {
    NexaVector *vector = (NexaVector *)handle;
    if (!vector) {
        return;
    }
    for (int64_t i = 0; i < vector->len; i++) {
        nexa_free_owned(((char **)vector->data)[i]);
    }
    nexa_free_owned(vector->data);
    nexa_free_owned(vector);
}

static int nexa_compare_i64(const void *left, const void *right) {
    int64_t a = *(const int64_t *)left;
    int64_t b = *(const int64_t *)right;
    return (a > b) - (a < b);
}

void nexa_vec_sort_i64(void *handle) {
    NexaVector *vector = (NexaVector *)handle;
    if (vector->len > 1) {
        qsort(vector->data, (size_t)vector->len, sizeof(int64_t),
              nexa_compare_i64);
    }
}

void *nexa_vec_data(void *handle) {
    return handle ? ((NexaVector *)handle)->data : NULL;
}

void nexa_vec_check(void *handle, int64_t index) {
    nexa_bounds_check(index, nexa_vec_len(handle));
}

/* Generic Vector<T> operations (v0.4): elements are opaque byte
 * blocks of `elem_size` bytes (at least 1, even for Unit). Push/set
 * take ownership of the element bytes; pop transfers ownership to
 * the caller's out slot; set/drop run the element drop glue (a
 * generated `void (*)(void *)`, or NULL for plain-data elements). */

void nexa_vec_push_bytes(void *handle, int64_t elem_size, const void *value) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_vec_reserve(vector, (size_t)elem_size);
    memcpy((char *)vector->data + (size_t)vector->len * (size_t)elem_size,
           value, (size_t)elem_size);
    vector->len++;
}

void nexa_vec_pop_bytes(void *handle, int64_t elem_size, void *out) {
    NexaVector *vector = (NexaVector *)handle;
    if (vector->len == 0) {
        nexa_panic("pop from an empty vector");
    }
    vector->len--;
    char *slot = (char *)vector->data + (size_t)vector->len * (size_t)elem_size;
    memcpy(out, slot, (size_t)elem_size);
    memset(slot, 0, (size_t)elem_size);
}

void nexa_vec_set_bytes(void *handle, int64_t elem_size, int64_t index,
                        const void *value, void (*elem_drop)(void *)) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_bounds_check(index, vector->len);
    char *slot = (char *)vector->data + (size_t)index * (size_t)elem_size;
    if (elem_drop) {
        elem_drop(slot);
    }
    memcpy(slot, value, (size_t)elem_size);
}

void nexa_vec_swap(void *handle, int64_t elem_size, int64_t i, int64_t j) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_bounds_check(i, vector->len);
    nexa_bounds_check(j, vector->len);
    char *a = (char *)vector->data + (size_t)i * (size_t)elem_size;
    char *b = (char *)vector->data + (size_t)j * (size_t)elem_size;
    for (int64_t k = 0; k < elem_size; k++) {
        char tmp = a[k];
        a[k] = b[k];
        b[k] = tmp;
    }
}

void nexa_vec_drop_generic(void *handle, int64_t elem_size,
                           void (*elem_drop)(void *)) {
    NexaVector *vector = (NexaVector *)handle;
    if (!vector) {
        return;
    }
    if (elem_drop) {
        for (int64_t i = 0; i < vector->len; i++) {
            elem_drop((char *)vector->data + (size_t)i * (size_t)elem_size);
        }
    }
    nexa_free_owned(vector->data);
    nexa_free_owned(vector);
}

void *nexa_str_split(const char *text, const char *separator) {
    void *vector = nexa_vec_new();
    if (!separator || !*separator) {
        nexa_vec_push_str(vector, nexa_str_dup(text ? text : ""));
        return vector;
    }
    const char *cursor = text ? text : "";
    size_t separator_len = strlen(separator);
    for (;;) {
        const char *found = strstr(cursor, separator);
        if (!found) {
            nexa_vec_push_str(vector, nexa_str_dup(cursor));
            return vector;
        }
        char *part = nexa_str_dup_range(cursor, (size_t)(found - cursor));
        nexa_vec_push_str(vector, part);
        cursor = found + separator_len;
    }
}

/* -- IO ------------------------------------------------------------ */

void nexa_print_str(const char *text) {
    fputs(text ? text : "", stdout);
    fflush(stdout);
}

void nexa_eprint_str(const char *text) {
    fputs(text ? text : "", stderr);
    fflush(stderr);
}

char *nexa_read_line(void) {
    /* Portable line reader (getline is POSIX-only): accumulate
     * fgets chunks until newline or EOF. Strips trailing CR/LF;
     * EOF with nothing read yields "". */
    size_t len = 0;
    size_t cap = 128;
    char *buffer = (char *)nexa_alloc((int64_t)cap);
    buffer[0] = '\0';
    for (;;) {
        if (len + 128 + 1 > cap) {
            size_t grown = cap * 2;
            char *next = (char *)nexa_alloc((int64_t)grown);
            memcpy(next, buffer, len + 1);
            nexa_free_owned(buffer);
            buffer = next;
            cap = grown;
        }
        if (!fgets(buffer + len, (int)(cap - len), stdin)) {
            break; /* EOF or error: return what we have ("" at EOF) */
        }
        len += strlen(buffer + len);
        if (len > 0 && buffer[len - 1] == '\n') {
            break;
        }
    }
    while (len > 0 && (buffer[len - 1] == '\n' || buffer[len - 1] == '\r')) {
        buffer[--len] = '\0';
    }
    return buffer;
}

static int nexa_argc = 0;
static char **nexa_argv = NULL;

void nexa_set_args(int argc, char **argv) {
    nexa_argc = argc;
    nexa_argv = argv;
}

int64_t nexa_arg_count(void) {
    return nexa_argc > 0 ? nexa_argc - 1 : 0;
}

char *nexa_arg(int64_t index) {
    if (index < 0 || index + 1 >= nexa_argc || !nexa_argv) {
        return nexa_str_dup("");
    }
    return nexa_str_dup(nexa_argv[index + 1]);
}

/* -- filesystem ------------------------------------------------------ */

char *nexa_fs_read_file(const char *path, char **error_out) {
    FILE *file = fopen(path ? path : "", "rb");
    if (!file) {
        *error_out = nexa_str_dup(strerror(errno));
        return NULL;
    }
    size_t len = 0;
    size_t cap = 8192;
    char *buffer = (char *)nexa_alloc((int64_t)cap);
    for (;;) {
        if (len + 4096 + 1 > cap) {
            char *grown = (char *)nexa_alloc((int64_t)(cap * 2));
            memcpy(grown, buffer, len);
            nexa_free_owned(buffer);
            buffer = grown;
            cap *= 2;
        }
        size_t read = fread(buffer + len, 1, 4096, file);
        len += read;
        if (read < 4096) {
            if (ferror(file)) {
                *error_out = nexa_str_dup(strerror(errno));
                nexa_free_owned(buffer);
                fclose(file);
                return NULL;
            }
            break;
        }
    }
    fclose(file);
    buffer[len] = '\0';
    return buffer;
}

int nexa_fs_write_file(const char *path, const char *content,
                       char **error_out) {
    FILE *file = fopen(path ? path : "", "wb");
    if (!file) {
        *error_out = nexa_str_dup(strerror(errno));
        return 0;
    }
    size_t len = content ? strlen(content) : 0;
    if (len > 0 && fwrite(content, 1, len, file) != len) {
        *error_out = nexa_str_dup(strerror(errno));
        fclose(file);
        return 0;
    }
    if (fclose(file) != 0) {
        *error_out = nexa_str_dup(strerror(errno));
        return 0;
    }
    return 1;
}

int nexa_fs_exists(const char *path) {
    return nx_file_exists(path ? path : "");
}

/* -- math / time ----------------------------------------------------- */

double nexa_math_sqrt(double value) { return sqrt(value); }
double nexa_math_pow(double base, double exponent) {
    return pow(base, exponent);
}
double nexa_math_floor(double value) { return floor(value); }
double nexa_math_ceil(double value) { return ceil(value); }

int64_t nexa_now_ms(void) { return nx_now_ms_epoch(); }

/* -- networking (blocking sockets: BSD on POSIX, Winsock2 on
 * Windows) ------------------------------------------------------- */

#if defined(_WIN32)
typedef SOCKET nx_socket;
#define NX_INVALID_SOCKET INVALID_SOCKET
typedef int nx_socklen;
#else
typedef int nx_socket;
#define NX_INVALID_SOCKET (-1)
typedef socklen_t nx_socklen;
#endif

/* Winsock needs one WSAStartup before any socket call. */
static void nx_socket_init(void) {
#if defined(_WIN32)
    static nx_mutex init_mutex = NX_MUTEX_INIT;
    static int started = 0;
    nx_mutex_lock(&init_mutex);
    if (!started) {
        WSADATA data;
        if (WSAStartup(MAKEWORD(2, 2), &data) == 0) {
            started = 1;
        }
    }
    nx_mutex_unlock(&init_mutex);
#endif
}

static void nx_socket_close(nx_socket sock) {
#if defined(_WIN32)
    closesocket(sock);
#else
    close(sock);
#endif
}

/* Last socket error as an owned string. */
static char *nx_socket_error(void) {
#if defined(_WIN32)
    int code = WSAGetLastError();
    char buffer[256];
    DWORD written = FormatMessageA(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL,
        (DWORD)code, 0, buffer, sizeof(buffer), NULL);
    if (written == 0) {
        snprintf(buffer, sizeof(buffer), "winsock error %d", code);
    } else {
        while (written > 0 &&
               (buffer[written - 1] == '\n' || buffer[written - 1] == '\r')) {
            buffer[--written] = '\0';
        }
    }
    return nexa_str_dup(buffer);
#else
    return nexa_str_dup(strerror(errno));
#endif
}

static int nx_socket_interrupted(void) {
#if defined(_WIN32)
    return WSAGetLastError() == WSAEINTR;
#else
    return errno == EINTR;
#endif
}

enum { NEXA_TCP_STREAM = 1, NEXA_TCP_LISTENER = 2, NEXA_UDP_SOCKET = 3 };

typedef struct {
    nx_socket sock;
    int kind;
    int used;
} NexaTcpEntry;

static NexaTcpEntry *nexa_tcp_entries = NULL;
static size_t nexa_tcp_count = 0;
static size_t nexa_tcp_capacity = 0;
static nx_mutex nexa_tcp_mutex = NX_MUTEX_INIT;

static int64_t nexa_tcp_register(nx_socket sock, int kind) {
    nx_mutex_lock(&nexa_tcp_mutex);
    if (nexa_tcp_count == nexa_tcp_capacity) {
        size_t grown = nexa_tcp_capacity ? nexa_tcp_capacity * 2 : 16;
        NexaTcpEntry *entries = (NexaTcpEntry *)nexa_alloc_array(
            grown, sizeof(NexaTcpEntry));
        if (nexa_tcp_entries) {
            memcpy(entries, nexa_tcp_entries,
                   nexa_tcp_count * sizeof(NexaTcpEntry));
            nexa_free_owned(nexa_tcp_entries);
        }
        nexa_tcp_entries = entries;
        nexa_tcp_capacity = grown;
    }
    size_t index = nexa_tcp_count++;
    nexa_tcp_entries[index].sock = sock;
    nexa_tcp_entries[index].kind = kind;
    nexa_tcp_entries[index].used = 1;
    nx_mutex_unlock(&nexa_tcp_mutex);
    return (int64_t)index + 1;
}

static nx_socket nexa_tcp_socket(int64_t handle, int kind) {
    nx_mutex_lock(&nexa_tcp_mutex);
    nx_socket sock = NX_INVALID_SOCKET;
    if (handle >= 1 && (size_t)handle <= nexa_tcp_count) {
        NexaTcpEntry *entry = &nexa_tcp_entries[handle - 1];
        if (entry->used && entry->kind == kind) {
            sock = entry->sock;
        }
    }
    nx_mutex_unlock(&nexa_tcp_mutex);
    return sock;
}

int64_t nexa_tcp_connect(const char *host, int64_t port, char **error_out) {
    if (port < 0 || port > 65535) {
        char message[64];
        snprintf(message, sizeof(message), "invalid port %lld",
                 (long long)port);
        *error_out = nexa_str_dup(message);
        return -1;
    }
    nx_socket_init();
    char port_text[16];
    snprintf(port_text, sizeof(port_text), "%lld", (long long)port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_family = AF_UNSPEC;
    struct addrinfo *results = NULL;
    int status = getaddrinfo(host ? host : "", port_text, &hints, &results);
    if (status != 0) {
        *error_out = nexa_str_dup(gai_strerror(status));
        return -1;
    }
    nx_socket sock = NX_INVALID_SOCKET;
    char *last_error = NULL;
    for (struct addrinfo *entry = results; entry; entry = entry->ai_next) {
        sock = socket(entry->ai_family, entry->ai_socktype, entry->ai_protocol);
        if (sock == NX_INVALID_SOCKET) {
            nexa_free_owned(last_error);
            last_error = nx_socket_error();
            continue;
        }
        if (connect(sock, entry->ai_addr, (nx_socklen)entry->ai_addrlen) == 0) {
            break;
        }
        nexa_free_owned(last_error);
        last_error = nx_socket_error();
        nx_socket_close(sock);
        sock = NX_INVALID_SOCKET;
    }
    freeaddrinfo(results);
    if (sock == NX_INVALID_SOCKET) {
        *error_out = last_error ? last_error : nexa_str_dup("connect failed");
        return -1;
    }
    nexa_free_owned(last_error);
    return nexa_tcp_register(sock, NEXA_TCP_STREAM);
}

int nexa_tcp_send(int64_t handle, const char *data, char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_TCP_STREAM);
    if (sock == NX_INVALID_SOCKET) {
        char message[64];
        snprintf(message, sizeof(message), "invalid stream handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return 0;
    }
    const char *cursor = data ? data : "";
    size_t remaining = strlen(cursor);
    while (remaining > 0) {
#if defined(_WIN32)
        int chunk = remaining > 65536 ? 65536 : (int)remaining;
        int sent = send(sock, cursor, chunk, 0);
        if (sent == SOCKET_ERROR) {
#else
        ssize_t sent = send(sock, cursor, remaining, 0);
        if (sent < 0) {
#endif
            if (nx_socket_interrupted()) {
                continue;
            }
            *error_out = nx_socket_error();
            return 0;
        }
        cursor += sent;
        remaining -= (size_t)sent;
    }
    return 1;
}

char *nexa_tcp_recv(int64_t handle, int64_t max, char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_TCP_STREAM);
    if (sock == NX_INVALID_SOCKET) {
        char message[64];
        snprintf(message, sizeof(message), "invalid stream handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return NULL;
    }
    if (max < 0) {
        max = 0;
    }
    if (max > 16 * 1024 * 1024) {
        max = 16 * 1024 * 1024;
    }
    char *buffer = (char *)nexa_alloc(max + 1);
#if defined(_WIN32)
    int read;
    do {
        read = recv(sock, buffer, (int)max, 0);
    } while (read == SOCKET_ERROR && nx_socket_interrupted());
    if (read == SOCKET_ERROR) {
#else
    ssize_t read;
    do {
        read = recv(sock, buffer, (size_t)max, 0);
    } while (read < 0 && nx_socket_interrupted());
    if (read < 0) {
#endif
        *error_out = nx_socket_error();
        nexa_free_owned(buffer);
        return NULL;
    }
    buffer[read] = '\0';
    return buffer;
}

int nexa_tcp_close(int64_t handle) {
    nx_mutex_lock(&nexa_tcp_mutex);
    int closed = 0;
    if (handle >= 1 && (size_t)handle <= nexa_tcp_count) {
        NexaTcpEntry *entry = &nexa_tcp_entries[handle - 1];
        if (entry->used) {
            entry->used = 0;
            nx_socket_close(entry->sock);
            closed = 1;
        }
    }
    nx_mutex_unlock(&nexa_tcp_mutex);
    return closed;
}

int64_t nexa_tcp_listen(int64_t port, char **error_out) {
    if (port < 0 || port > 65535) {
        char message[64];
        snprintf(message, sizeof(message), "invalid port %lld",
                 (long long)port);
        *error_out = nexa_str_dup(message);
        return -1;
    }
    nx_socket_init();
    nx_socket sock = socket(AF_INET, SOCK_STREAM, 0);
    if (sock == NX_INVALID_SOCKET) {
        *error_out = nx_socket_error();
        return -1;
    }
#if !defined(_WIN32)
    /* SO_REUSEADDR on Windows would let another process hijack the
     * bound address, so it is only set on POSIX. */
    int reuse = 1;
    setsockopt(sock, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse));
#endif
    struct sockaddr_in address;
    memset(&address, 0, sizeof(address));
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_ANY);
    address.sin_port = htons((uint16_t)port);
    if (bind(sock, (struct sockaddr *)&address, sizeof(address)) != 0 ||
        listen(sock, 128) != 0) {
        *error_out = nx_socket_error();
        nx_socket_close(sock);
        return -1;
    }
    return nexa_tcp_register(sock, NEXA_TCP_LISTENER);
}

int64_t nexa_tcp_accept(int64_t handle, char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_TCP_LISTENER);
    if (sock == NX_INVALID_SOCKET) {
        char message[64];
        snprintf(message, sizeof(message), "invalid listener handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return -1;
    }
    nx_socket accepted;
    do {
        accepted = accept(sock, NULL, NULL);
    } while (accepted == NX_INVALID_SOCKET && nx_socket_interrupted());
    if (accepted == NX_INVALID_SOCKET) {
        *error_out = nx_socket_error();
        return -1;
    }
    return nexa_tcp_register(accepted, NEXA_TCP_STREAM);
}

int64_t nexa_tcp_local_port(int64_t handle) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_TCP_LISTENER);
    if (sock == NX_INVALID_SOCKET) {
        return -1;
    }
    struct sockaddr_in address;
    nx_socklen len = sizeof(address);
    if (getsockname(sock, (struct sockaddr *)&address, &len) != 0) {
        return -1;
    }
    return ntohs(address.sin_port);
}


/* -- socket timeouts, binary TCP, UDP, DNS (v0.7.0) --------------- */

/* SO_RCVTIMEO + SO_SNDTIMEO; 0 clears (block forever). */
static int nx_set_socket_timeout(nx_socket sock, int64_t millis,
                                 char **error_out) {
    if (millis < 0) {
        char message[64];
        snprintf(message, sizeof(message), "invalid timeout %lld",
                 (long long)millis);
        *error_out = nexa_str_dup(message);
        return 0;
    }
#if defined(_WIN32)
    DWORD timeout = millis > 0xFFFFFFFFLL ? 0xFFFFFFFFu : (DWORD)millis;
    if (setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, (const char *)&timeout,
                   sizeof(timeout)) != 0 ||
        setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, (const char *)&timeout,
                   sizeof(timeout)) != 0) {
#else
    struct timeval timeout;
    timeout.tv_sec = (time_t)(millis / 1000);
    timeout.tv_usec = (millis % 1000) * 1000;
    if (setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &timeout,
                   sizeof(timeout)) != 0 ||
        setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, &timeout,
                   sizeof(timeout)) != 0) {
#endif
        *error_out = nx_socket_error();
        return 0;
    }
    return 1;
}

static int nexa_socket_set_timeout(int64_t handle, int kind, int64_t millis,
                                   const char *what, char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, kind);
    if (sock == NX_INVALID_SOCKET) {
        char message[80];
        snprintf(message, sizeof(message), "invalid %s handle %lld", what,
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return 0;
    }
    return nx_set_socket_timeout(sock, millis, error_out);
}

int nexa_tcp_set_timeout(int64_t handle, int64_t millis, char **error_out) {
    return nexa_socket_set_timeout(handle, NEXA_TCP_STREAM, millis, "stream",
                                   error_out);
}

int nexa_udp_set_timeout(int64_t handle, int64_t millis, char **error_out) {
    return nexa_socket_set_timeout(handle, NEXA_UDP_SOCKET, millis,
                                   "UDP socket", error_out);
}

/* Copy a Vector<i64> of bytes (0..255 each) into a fresh buffer.
 * Returns NULL with *error_out set on an out-of-range element. */
static unsigned char *nexa_bytes_from_vector(void *vector, size_t *len_out,
                                             char **error_out) {
    int64_t count = nexa_vec_len(vector);
    unsigned char *buffer =
        (unsigned char *)nexa_alloc(count > 0 ? count : 1);
    for (int64_t i = 0; i < count; i++) {
        int64_t byte = nexa_vec_get_i64(vector, i);
        if (byte < 0 || byte > 255) {
            char message[80];
            snprintf(message, sizeof(message),
                     "byte value %lld out of range 0..255", (long long)byte);
            *error_out = nexa_str_dup(message);
            nexa_free_owned(buffer);
            return NULL;
        }
        buffer[i] = (unsigned char)byte;
    }
    *len_out = (size_t)count;
    return buffer;
}

int nexa_tcp_send_bytes(int64_t handle, void *bytes, char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_TCP_STREAM);
    if (sock == NX_INVALID_SOCKET) {
        char message[64];
        snprintf(message, sizeof(message), "invalid stream handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return 0;
    }
    size_t remaining = 0;
    unsigned char *buffer = nexa_bytes_from_vector(bytes, &remaining, error_out);
    if (!buffer) {
        return 0;
    }
    const unsigned char *cursor = buffer;
    while (remaining > 0) {
#if defined(_WIN32)
        int chunk = remaining > 65536 ? 65536 : (int)remaining;
        int sent = send(sock, (const char *)cursor, chunk, 0);
        if (sent == SOCKET_ERROR) {
#else
        ssize_t sent = send(sock, cursor, remaining, 0);
        if (sent < 0) {
#endif
            if (nx_socket_interrupted()) {
                continue;
            }
            *error_out = nx_socket_error();
            nexa_free_owned(buffer);
            return 0;
        }
        cursor += sent;
        remaining -= (size_t)sent;
    }
    nexa_free_owned(buffer);
    return 1;
}

void *nexa_tcp_recv_bytes(int64_t handle, int64_t max, char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_TCP_STREAM);
    if (sock == NX_INVALID_SOCKET) {
        char message[64];
        snprintf(message, sizeof(message), "invalid stream handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return NULL;
    }
    if (max < 0) {
        max = 0;
    }
    if (max > 16 * 1024 * 1024) {
        max = 16 * 1024 * 1024;
    }
    char *buffer = (char *)nexa_alloc(max + 1);
#if defined(_WIN32)
    int read;
    do {
        read = recv(sock, buffer, (int)max, 0);
    } while (read == SOCKET_ERROR && nx_socket_interrupted());
    if (read == SOCKET_ERROR) {
#else
    ssize_t read;
    do {
        read = recv(sock, buffer, (size_t)max, 0);
    } while (read < 0 && nx_socket_interrupted());
    if (read < 0) {
#endif
        *error_out = nx_socket_error();
        nexa_free_owned(buffer);
        return NULL;
    }
    void *vector = nexa_vec_new();
    for (int64_t i = 0; i < read; i++) {
        nexa_vec_push_i64(vector, (unsigned char)buffer[i]);
    }
    nexa_free_owned(buffer);
    return vector;
}

int64_t nexa_udp_bind(int64_t port, char **error_out) {
    if (port < 0 || port > 65535) {
        char message[64];
        snprintf(message, sizeof(message), "invalid port %lld",
                 (long long)port);
        *error_out = nexa_str_dup(message);
        return -1;
    }
    nx_socket_init();
    nx_socket sock = socket(AF_INET, SOCK_DGRAM, 0);
    if (sock == NX_INVALID_SOCKET) {
        *error_out = nx_socket_error();
        return -1;
    }
    struct sockaddr_in address;
    memset(&address, 0, sizeof(address));
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_ANY);
    address.sin_port = htons((uint16_t)port);
    if (bind(sock, (struct sockaddr *)&address, sizeof(address)) != 0) {
        *error_out = nx_socket_error();
        nx_socket_close(sock);
        return -1;
    }
    return nexa_tcp_register(sock, NEXA_UDP_SOCKET);
}

int nexa_udp_send_to(int64_t handle, const char *host, int64_t port,
                     void *bytes, char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_UDP_SOCKET);
    if (sock == NX_INVALID_SOCKET) {
        char message[64];
        snprintf(message, sizeof(message), "invalid UDP socket handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return 0;
    }
    if (port < 0 || port > 65535) {
        char message[64];
        snprintf(message, sizeof(message), "invalid port %lld",
                 (long long)port);
        *error_out = nexa_str_dup(message);
        return 0;
    }
    size_t len = 0;
    unsigned char *buffer = nexa_bytes_from_vector(bytes, &len, error_out);
    if (!buffer) {
        return 0;
    }
    nx_socket_init();
    char port_text[16];
    snprintf(port_text, sizeof(port_text), "%lld", (long long)port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_family = AF_UNSPEC;
    struct addrinfo *results = NULL;
    int status = getaddrinfo(host ? host : "", port_text, &hints, &results);
    if (status != 0) {
        *error_out = nexa_str_dup(gai_strerror(status));
        nexa_free_owned(buffer);
        return 0;
    }
    int sent_ok = 0;
    char *last_error = NULL;
    for (struct addrinfo *entry = results; entry && !sent_ok;
         entry = entry->ai_next) {
#if defined(_WIN32)
        int sent = sendto(sock, (const char *)buffer, (int)len, 0,
                          entry->ai_addr, (nx_socklen)entry->ai_addrlen);
        if (sent != SOCKET_ERROR) {
#else
        ssize_t sent = sendto(sock, buffer, len, 0, entry->ai_addr,
                              (nx_socklen)entry->ai_addrlen);
        if (sent >= 0) {
#endif
            sent_ok = 1;
        } else {
            nexa_free_owned(last_error);
            last_error = nx_socket_error();
        }
    }
    freeaddrinfo(results);
    nexa_free_owned(buffer);
    if (!sent_ok) {
        *error_out = last_error ? last_error : nexa_str_dup("send failed");
        return 0;
    }
    nexa_free_owned(last_error);
    return 1;
}

/* Replaces `out` (a Vector<i64>) with the datagram bytes and
 * returns the peer as an owned "ip:port" string ("[ip]:port" for
 * IPv6, matching the VM). NULL + *error_out on failure. */
char *nexa_udp_recv_from(int64_t handle, int64_t max, void *out,
                         char **error_out) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_UDP_SOCKET);
    if (sock == NX_INVALID_SOCKET) {
        char message[64];
        snprintf(message, sizeof(message), "invalid UDP socket handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return NULL;
    }
    if (max < 0) {
        max = 0;
    }
    if (max > 16 * 1024 * 1024) {
        max = 16 * 1024 * 1024;
    }
    char *buffer = (char *)nexa_alloc(max + 1);
    struct sockaddr_storage peer;
    nx_socklen peer_len = sizeof(peer);
#if defined(_WIN32)
    int read;
    do {
        peer_len = sizeof(peer);
        read = recvfrom(sock, buffer, (int)max, 0,
                        (struct sockaddr *)&peer, &peer_len);
    } while (read == SOCKET_ERROR && nx_socket_interrupted());
    if (read == SOCKET_ERROR) {
#else
    ssize_t read;
    do {
        peer_len = sizeof(peer);
        read = recvfrom(sock, buffer, (size_t)max, 0,
                        (struct sockaddr *)&peer, &peer_len);
    } while (read < 0 && nx_socket_interrupted());
    if (read < 0) {
#endif
        *error_out = nx_socket_error();
        nexa_free_owned(buffer);
        return NULL;
    }
    NexaVector *vector = (NexaVector *)out;
    vector->len = 0;
    for (int64_t i = 0; i < read; i++) {
        nexa_vec_push_i64(out, (unsigned char)buffer[i]);
    }
    nexa_free_owned(buffer);
    char ip[64];
    unsigned port = 0;
    const void *addr = NULL;
    if (peer.ss_family == AF_INET) {
        struct sockaddr_in *in = (struct sockaddr_in *)&peer;
        addr = &in->sin_addr;
        port = ntohs(in->sin_port);
    } else if (peer.ss_family == AF_INET6) {
        struct sockaddr_in6 *in6 = (struct sockaddr_in6 *)&peer;
        addr = &in6->sin6_addr;
        port = ntohs(in6->sin6_port);
    }
    if (!addr || !inet_ntop(peer.ss_family, addr, ip, sizeof(ip))) {
        snprintf(ip, sizeof(ip), "unknown");
    }
    char text[96];
    if (peer.ss_family == AF_INET6) {
        snprintf(text, sizeof(text), "[%s]:%u", ip, port);
    } else {
        snprintf(text, sizeof(text), "%s:%u", ip, port);
    }
    return nexa_str_dup(text);
}

int nexa_udp_close(int64_t handle) {
    nx_mutex_lock(&nexa_tcp_mutex);
    int closed = 0;
    if (handle >= 1 && (size_t)handle <= nexa_tcp_count) {
        NexaTcpEntry *entry = &nexa_tcp_entries[handle - 1];
        if (entry->used && entry->kind == NEXA_UDP_SOCKET) {
            entry->used = 0;
            nx_socket_close(entry->sock);
            closed = 1;
        }
    }
    nx_mutex_unlock(&nexa_tcp_mutex);
    return closed;
}

int64_t nexa_udp_local_port(int64_t handle) {
    nx_socket sock = nexa_tcp_socket(handle, NEXA_UDP_SOCKET);
    if (sock == NX_INVALID_SOCKET) {
        return -1;
    }
    struct sockaddr_in address;
    nx_socklen len = sizeof(address);
    if (getsockname(sock, (struct sockaddr *)&address, &len) != 0) {
        return -1;
    }
    return ntohs(address.sin_port);
}

/* All resolved IP addresses for `host`, deduplicated in resolver
 * order, as a Vector<String>. NULL + *error_out on failure. */
void *nexa_dns_lookup(const char *host, char **error_out) {
    nx_socket_init();
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_family = AF_UNSPEC;
    struct addrinfo *results = NULL;
    int status = getaddrinfo(host ? host : "", "0", &hints, &results);
    if (status != 0) {
        *error_out = nexa_str_dup(gai_strerror(status));
        return NULL;
    }
    void *vector = nexa_vec_new();
    for (struct addrinfo *entry = results; entry; entry = entry->ai_next) {
        char ip[64];
        const void *addr = NULL;
        if (entry->ai_family == AF_INET) {
            addr = &((struct sockaddr_in *)entry->ai_addr)->sin_addr;
        } else if (entry->ai_family == AF_INET6) {
            addr = &((struct sockaddr_in6 *)entry->ai_addr)->sin6_addr;
        }
        if (!addr || !inet_ntop(entry->ai_family, addr, ip, sizeof(ip))) {
            continue;
        }
        int duplicate = 0;
        for (int64_t i = 0; i < nexa_vec_len(vector); i++) {
            NexaVector *items = (NexaVector *)vector;
            if (strcmp(((char **)items->data)[i], ip) == 0) {
                duplicate = 1;
                break;
            }
        }
        if (!duplicate) {
            nexa_vec_push_str(vector, nexa_str_dup(ip));
        }
    }
    freeaddrinfo(results);
    if (nexa_vec_len(vector) == 0) {
        char message[256];
        snprintf(message, sizeof(message), "could not resolve %s",
                 host ? host : "");
        *error_out = nexa_str_dup(message);
        nexa_vec_drop_str(vector);
        return NULL;
    }
    return vector;
}

char *nexa_char_to_string(int32_t codepoint) {
    char buffer[8];
    size_t len = 0;
    uint32_t value = (uint32_t)codepoint;
    if (value < 0x80) {
        buffer[len++] = (char)value;
    } else if (value < 0x800) {
        buffer[len++] = (char)(0xC0 | (value >> 6));
        buffer[len++] = (char)(0x80 | (value & 0x3F));
    } else if (value < 0x10000) {
        buffer[len++] = (char)(0xE0 | (value >> 12));
        buffer[len++] = (char)(0x80 | ((value >> 6) & 0x3F));
        buffer[len++] = (char)(0x80 | (value & 0x3F));
    } else {
        buffer[len++] = (char)(0xF0 | (value >> 18));
        buffer[len++] = (char)(0x80 | ((value >> 12) & 0x3F));
        buffer[len++] = (char)(0x80 | ((value >> 6) & 0x3F));
        buffer[len++] = (char)(0x80 | (value & 0x3F));
    }
    buffer[len] = '\0';
    return nexa_str_dup(buffer);
}
