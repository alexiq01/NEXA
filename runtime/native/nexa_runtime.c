/* NEXA native runtime (Milestone 8). See nexa_runtime.h. */
#define _POSIX_C_SOURCE 200809L
#include "nexa_runtime.h"

#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#if defined(__linux__)
#include <sys/resource.h>
#endif

/* ------------------------------------------------------------------ */
/* Resource enforcement                                                */
/* ------------------------------------------------------------------ */

static void *nexa_watchdog(void *arg) {
    int64_t timeout_ms = (int64_t)(intptr_t)arg;
    struct timespec ts;
    ts.tv_sec = timeout_ms / 1000;
    ts.tv_nsec = (timeout_ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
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
    if (memory_bytes > 0) {
#if defined(__linux__)
        struct rlimit limit;
        limit.rlim_cur = (rlim_t)memory_bytes;
        limit.rlim_max = (rlim_t)memory_bytes;
        if (setrlimit(RLIMIT_AS, &limit) != 0) {
            fprintf(stderr,
                    "nexa: warning: memory limit %lld bytes declared but "
                    "setrlimit failed; not enforced\n",
                    (long long)memory_bytes);
        }
#else
        fprintf(stderr,
                "nexa: warning: memory limit %lld bytes declared but not "
                "enforced on this platform\n",
                (long long)memory_bytes);
#endif
    }
    if (timeout_ms > 0) {
        pthread_t thread;
        if (pthread_create(&thread, NULL, nexa_watchdog,
                           (void *)(intptr_t)timeout_ms) == 0) {
            pthread_detach(thread);
        }
    }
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
    return ptr;
}

/* ------------------------------------------------------------------ */
/* Tasks                                                               */
/* ------------------------------------------------------------------ */

enum { TASK_RUNNING = 0, TASK_DONE = 1, TASK_PANICKED = 2, TASK_CANCELLED = 3 };

typedef struct {
    pthread_t thread;
    atomic_int state;
    atomic_int cancel_requested;
    void *(*trampoline)(void *);
    void *args;
    void *result;
    char panic_message[256];
    jmp_buf jump;
    int jump_set;
} NexaTask;

static _Thread_local NexaTask *nexa_current_task = NULL;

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
    return NULL;
}

void *nexa_task_spawn(void *(*trampoline)(void *), void *args) {
    NexaTask *task = (NexaTask *)nexa_alloc(sizeof(NexaTask));
    task->trampoline = trampoline;
    task->args = args;
    atomic_init(&task->state, TASK_RUNNING);
    atomic_init(&task->cancel_requested, 0);
    if (pthread_create(&task->thread, NULL, nexa_task_main, task) != 0) {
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
    pthread_join(task->thread, NULL);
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
    void *result = task->result;
    free(task);
    return result;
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
    sched_yield();
    nexa_checkpoint();
}

void nexa_sleep_ms(int64_t ms) {
    /* Sleep in 1 ms slices so cancellation is observed promptly. */
    for (int64_t elapsed = 0; elapsed < ms; elapsed++) {
        nexa_checkpoint();
        struct timespec ts = {0, 1000000L};
        nanosleep(&ts, NULL);
    }
    nexa_checkpoint();
}

void nexa_panic(const char *message) {
    NexaTask *task = nexa_current_task;
    if (task && task->jump_set) {
        snprintf(task->panic_message, sizeof(task->panic_message), "%s",
                 message ? message : "panic");
        longjmp(task->jump, 1);
    }
    printf("%s\n", message ? message : "panic");
    fflush(stdout);
    _Exit(101);
}

/* ------------------------------------------------------------------ */
/* Channels                                                            */
/* ------------------------------------------------------------------ */

typedef struct {
    pthread_mutex_t mutex;
    pthread_cond_t not_empty;
    pthread_cond_t not_full;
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
    pthread_mutex_init(&channel->mutex, NULL);
    pthread_cond_init(&channel->not_empty, NULL);
    pthread_cond_init(&channel->not_full, NULL);
    channel->elem_size = elem_size > 0 ? (size_t)elem_size : 1;
    channel->capacity = capacity > 0 ? (size_t)capacity : 0;
    channel->allocated = channel->capacity ? channel->capacity : 16;
    channel->slots = (unsigned char *)nexa_alloc(
        (int64_t)(channel->allocated * channel->elem_size));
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
static int nexa_channel_wait(pthread_cond_t *cond, pthread_mutex_t *mutex) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_nsec += 1000000L;
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_nsec -= 1000000000L;
        ts.tv_sec += 1;
    }
    pthread_cond_timedwait(cond, mutex, &ts);
    return nexa_channel_cancelled();
}

int nexa_channel_send(void *handle, const void *value) {
    NexaChannel *channel = (NexaChannel *)handle;
    pthread_mutex_lock(&channel->mutex);
    while (!channel->closed && channel->capacity &&
           channel->count >= channel->capacity) {
        if (nexa_channel_wait(&channel->not_full, &channel->mutex)) {
            pthread_mutex_unlock(&channel->mutex);
            nexa_checkpoint(); /* longjmps */
        }
    }
    if (channel->closed) {
        pthread_mutex_unlock(&channel->mutex);
        return 0;
    }
    if (channel->count == channel->allocated) {
        size_t grown = channel->allocated * 2;
        unsigned char *slots = (unsigned char *)nexa_alloc(
            (int64_t)(grown * channel->elem_size));
        for (size_t i = 0; i < channel->count; i++) {
            size_t from = (channel->head + i) % channel->allocated;
            memcpy(slots + i * channel->elem_size,
                   channel->slots + from * channel->elem_size,
                   channel->elem_size);
        }
        free(channel->slots);
        channel->slots = slots;
        channel->allocated = grown;
        channel->head = 0;
    }
    size_t tail = (channel->head + channel->count) % channel->allocated;
    memcpy(channel->slots + tail * channel->elem_size, value,
           channel->elem_size);
    channel->count++;
    pthread_cond_signal(&channel->not_empty);
    pthread_mutex_unlock(&channel->mutex);
    return 1;
}

int nexa_channel_recv(void *handle, void *out) {
    NexaChannel *channel = (NexaChannel *)handle;
    pthread_mutex_lock(&channel->mutex);
    while (channel->count == 0 && !channel->closed) {
        if (nexa_channel_wait(&channel->not_empty, &channel->mutex)) {
            pthread_mutex_unlock(&channel->mutex);
            nexa_checkpoint(); /* longjmps */
        }
    }
    if (channel->count == 0) {
        pthread_mutex_unlock(&channel->mutex);
        return 0;
    }
    memcpy(out, channel->slots + channel->head * channel->elem_size,
           channel->elem_size);
    channel->head = (channel->head + 1) % channel->allocated;
    channel->count--;
    pthread_cond_signal(&channel->not_full);
    pthread_mutex_unlock(&channel->mutex);
    return 1;
}

void nexa_channel_close(void *handle) {
    NexaChannel *channel = (NexaChannel *)handle;
    pthread_mutex_lock(&channel->mutex);
    channel->closed = 1;
    pthread_cond_broadcast(&channel->not_empty);
    pthread_cond_broadcast(&channel->not_full);
    pthread_mutex_unlock(&channel->mutex);
}
