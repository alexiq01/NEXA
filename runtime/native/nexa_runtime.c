/* NEXA native runtime (Milestone 8). See nexa_runtime.h. */
#define _POSIX_C_SOURCE 200809L
#include "nexa_runtime.h"

#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdint.h>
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

void *nexa_alloc(int64_t size);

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
        unsigned char *slots =
            (unsigned char *)nexa_alloc_array(grown, channel->elem_size);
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

/* ------------------------------------------------------------------ */
/* Standard-library intrinsics (Milestone 9)                           */
/*                                                                     */
/* These implement the `__nexa_*` intrinsics for the native target;    */
/* semantics match the VM implementation in vm/engine exactly (the     */
/* driver differential tests compare them). Strings are owned,         */
/* NUL-terminated heap allocations; vectors are heap structs.          */
/* Generated code does not free them yet: allocations leak until       */
/* process exit (documented in docs/adr/0006). Embedded NUL bytes in   */
/* a String therefore truncate native string operations, unlike the    */
/* VM. Length/indexing count Unicode scalar values; case conversion   */
/* and trimming are ASCII-only on both targets.                        */
/* ------------------------------------------------------------------ */

#include <errno.h>
#include <limits.h>
#include <math.h>
#include <netdb.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/types.h>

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
            free(vector->data);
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

void nexa_vec_push_str(void *handle, const char *value) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_vec_reserve(vector, sizeof(char *));
    ((char **)vector->data)[vector->len++] = nexa_str_dup(value);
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

void nexa_vec_set_str(void *handle, int64_t index, const char *value) {
    NexaVector *vector = (NexaVector *)handle;
    nexa_bounds_check(index, vector->len);
    ((char **)vector->data)[index] = nexa_str_dup(value);
}

int64_t nexa_vec_pop_i64(void *handle) {
    NexaVector *vector = (NexaVector *)handle;
    if (vector->len == 0) {
        nexa_panic("pop from an empty vector");
    }
    return ((int64_t *)vector->data)[--vector->len];
}

char *nexa_vec_pop_str(void *handle) {
    NexaVector *vector = (NexaVector *)handle;
    if (vector->len == 0) {
        nexa_panic("pop from an empty vector");
    }
    return nexa_str_dup(((char **)vector->data)[--vector->len]);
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

void *nexa_str_split(const char *text, const char *separator) {
    void *vector = nexa_vec_new();
    if (!separator || !*separator) {
        nexa_vec_push_str(vector, text ? text : "");
        return vector;
    }
    const char *cursor = text ? text : "";
    size_t separator_len = strlen(separator);
    for (;;) {
        const char *found = strstr(cursor, separator);
        if (!found) {
            nexa_vec_push_str(vector, cursor);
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
    char *line = NULL;
    size_t capacity = 0;
    ssize_t read = getline(&line, &capacity, stdin);
    if (read < 0) {
        free(line);
        return nexa_str_dup("");
    }
    while (read > 0 && (line[read - 1] == '\n' || line[read - 1] == '\r')) {
        line[--read] = '\0';
    }
    char *out = nexa_str_dup(line);
    free(line);
    return out;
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
            free(buffer);
            buffer = grown;
            cap *= 2;
        }
        size_t read = fread(buffer + len, 1, 4096, file);
        len += read;
        if (read < 4096) {
            if (ferror(file)) {
                *error_out = nexa_str_dup(strerror(errno));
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
    return access(path ? path : "", F_OK) == 0;
}

/* -- math / time ----------------------------------------------------- */

double nexa_math_sqrt(double value) { return sqrt(value); }
double nexa_math_pow(double base, double exponent) {
    return pow(base, exponent);
}
double nexa_math_floor(double value) { return floor(value); }
double nexa_math_ceil(double value) { return ceil(value); }

int64_t nexa_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000L;
}

/* -- networking (blocking POSIX sockets) ----------------------------- */

enum { NEXA_TCP_STREAM = 1, NEXA_TCP_LISTENER = 2 };

typedef struct {
    int fd;
    int kind;
    int used;
} NexaTcpEntry;

static NexaTcpEntry *nexa_tcp_entries = NULL;
static size_t nexa_tcp_count = 0;
static size_t nexa_tcp_capacity = 0;
static pthread_mutex_t nexa_tcp_mutex = PTHREAD_MUTEX_INITIALIZER;

static int64_t nexa_tcp_register(int fd, int kind) {
    pthread_mutex_lock(&nexa_tcp_mutex);
    if (nexa_tcp_count == nexa_tcp_capacity) {
        size_t grown = nexa_tcp_capacity ? nexa_tcp_capacity * 2 : 16;
        NexaTcpEntry *entries = (NexaTcpEntry *)nexa_alloc_array(
            grown, sizeof(NexaTcpEntry));
        if (nexa_tcp_entries) {
            memcpy(entries, nexa_tcp_entries,
                   nexa_tcp_count * sizeof(NexaTcpEntry));
            free(nexa_tcp_entries);
        }
        nexa_tcp_entries = entries;
        nexa_tcp_capacity = grown;
    }
    size_t index = nexa_tcp_count++;
    nexa_tcp_entries[index].fd = fd;
    nexa_tcp_entries[index].kind = kind;
    nexa_tcp_entries[index].used = 1;
    pthread_mutex_unlock(&nexa_tcp_mutex);
    return (int64_t)index + 1;
}

static int nexa_tcp_fd(int64_t handle, int kind) {
    pthread_mutex_lock(&nexa_tcp_mutex);
    int fd = -1;
    if (handle >= 1 && (size_t)handle <= nexa_tcp_count) {
        NexaTcpEntry *entry = &nexa_tcp_entries[handle - 1];
        if (entry->used && entry->kind == kind) {
            fd = entry->fd;
        }
    }
    pthread_mutex_unlock(&nexa_tcp_mutex);
    return fd;
}

int64_t nexa_tcp_connect(const char *host, int64_t port, char **error_out) {
    if (port < 0 || port > 65535) {
        char message[64];
        snprintf(message, sizeof(message), "invalid port %lld",
                 (long long)port);
        *error_out = nexa_str_dup(message);
        return -1;
    }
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
    int fd = -1;
    int saved_errno = ECONNREFUSED;
    for (struct addrinfo *entry = results; entry; entry = entry->ai_next) {
        fd = socket(entry->ai_family, entry->ai_socktype, entry->ai_protocol);
        if (fd < 0) {
            saved_errno = errno;
            continue;
        }
        if (connect(fd, entry->ai_addr, entry->ai_addrlen) == 0) {
            break;
        }
        saved_errno = errno;
        close(fd);
        fd = -1;
    }
    freeaddrinfo(results);
    if (fd < 0) {
        *error_out = nexa_str_dup(strerror(saved_errno));
        return -1;
    }
    return nexa_tcp_register(fd, NEXA_TCP_STREAM);
}

int nexa_tcp_send(int64_t handle, const char *data, char **error_out) {
    int fd = nexa_tcp_fd(handle, NEXA_TCP_STREAM);
    if (fd < 0) {
        char message[64];
        snprintf(message, sizeof(message), "invalid stream handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return 0;
    }
    const char *cursor = data ? data : "";
    size_t remaining = strlen(cursor);
    while (remaining > 0) {
        ssize_t sent = send(fd, cursor, remaining, 0);
        if (sent < 0) {
            if (errno == EINTR) {
                continue;
            }
            *error_out = nexa_str_dup(strerror(errno));
            return 0;
        }
        cursor += sent;
        remaining -= (size_t)sent;
    }
    return 1;
}

char *nexa_tcp_recv(int64_t handle, int64_t max, char **error_out) {
    int fd = nexa_tcp_fd(handle, NEXA_TCP_STREAM);
    if (fd < 0) {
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
    ssize_t read;
    do {
        read = recv(fd, buffer, (size_t)max, 0);
    } while (read < 0 && errno == EINTR);
    if (read < 0) {
        *error_out = nexa_str_dup(strerror(errno));
        return NULL;
    }
    buffer[read] = '\0';
    return buffer;
}

int nexa_tcp_close(int64_t handle) {
    pthread_mutex_lock(&nexa_tcp_mutex);
    int closed = 0;
    if (handle >= 1 && (size_t)handle <= nexa_tcp_count) {
        NexaTcpEntry *entry = &nexa_tcp_entries[handle - 1];
        if (entry->used) {
            entry->used = 0;
            close(entry->fd);
            closed = 1;
        }
    }
    pthread_mutex_unlock(&nexa_tcp_mutex);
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
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) {
        *error_out = nexa_str_dup(strerror(errno));
        return -1;
    }
    int reuse = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse));
    struct sockaddr_in address;
    memset(&address, 0, sizeof(address));
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_ANY);
    address.sin_port = htons((uint16_t)port);
    if (bind(fd, (struct sockaddr *)&address, sizeof(address)) != 0 ||
        listen(fd, 128) != 0) {
        *error_out = nexa_str_dup(strerror(errno));
        close(fd);
        return -1;
    }
    return nexa_tcp_register(fd, NEXA_TCP_LISTENER);
}

int64_t nexa_tcp_accept(int64_t handle, char **error_out) {
    int fd = nexa_tcp_fd(handle, NEXA_TCP_LISTENER);
    if (fd < 0) {
        char message[64];
        snprintf(message, sizeof(message), "invalid listener handle %lld",
                 (long long)handle);
        *error_out = nexa_str_dup(message);
        return -1;
    }
    int accepted;
    do {
        accepted = accept(fd, NULL, NULL);
    } while (accepted < 0 && errno == EINTR);
    if (accepted < 0) {
        *error_out = nexa_str_dup(strerror(errno));
        return -1;
    }
    return nexa_tcp_register(accepted, NEXA_TCP_STREAM);
}

int64_t nexa_tcp_local_port(int64_t handle) {
    int fd = nexa_tcp_fd(handle, NEXA_TCP_LISTENER);
    if (fd < 0) {
        return -1;
    }
    struct sockaddr_in address;
    socklen_t len = sizeof(address);
    if (getsockname(fd, (struct sockaddr *)&address, &len) != 0) {
        return -1;
    }
    return ntohs(address.sin_port);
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
