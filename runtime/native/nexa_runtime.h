/* NEXA native runtime (Milestones 8-9).
 *
 * Linked into native executables by the LLVM backend driver when a
 * program uses tasks, channels, sleep/yield, a resource contract, or
 * standard-library intrinsics.
 * Tasks are OS threads (pthread); cancellation is cooperative and is
 * observed at yield/sleep/channel/await checkpoints — a compute loop
 * that never reaches a checkpoint cannot be cancelled. A task panic
 * is caught at the thread boundary (setjmp/longjmp) and reported at
 * `await` as NX0702; it never unwinds into other threads.
 */
#ifndef NEXA_RUNTIME_H
#define NEXA_RUNTIME_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Apply the declared resource contract (0 = no limit). Timeout is
 * enforced by a watchdog thread (exit code 124, NX0701 on stderr).
 * Memory uses setrlimit(RLIMIT_AS) on Linux and is reported as
 * unenforced on other platforms. cpu_cores is declared parallelism;
 * threads are scheduled by the OS and are not pinned. */
void nexa_runtime_init(int64_t timeout_ms, int64_t memory_bytes,
                       int64_t cpu_cores);

void *nexa_alloc(int64_t size);

/* Task lifecycle. The trampoline receives the argument block and
 * returns a pointer to the result slot (or NULL for Unit). */
void *nexa_task_spawn(void *(*trampoline)(void *), void *args);
/* Join; on panic/cancellation prints NX0702/NX0703 and exits 101. */
void *nexa_task_await(void *task);
int nexa_task_cancel(void *task);
int nexa_task_is_done(void *task);

void nexa_yield_now(void);
void nexa_sleep_ms(int64_t ms);

/* Panic: in a task, unwinds to the task boundary; in main, prints
 * the message and exits 101. */
void nexa_panic(const char *message);

/* Channels: type-erased elements of `elem_size` bytes, copied by
 * memcpy. capacity < 0 means unbounded. send returns 0 when closed;
 * recv returns 0 when closed and empty. Blocking operations observe
 * cancellation. */
void *nexa_channel_new(int64_t elem_size, int64_t capacity);
int nexa_channel_send(void *channel, const void *value);
int nexa_channel_recv(void *channel, void *out);
void nexa_channel_close(void *channel);
void *nexa_channel_clone(void *channel);

/* Standard-library intrinsics (Milestone 9). Strings are owned,
 * NUL-terminated heap allocations and vectors are heap structs;
 * generated code does not free them yet (they leak until exit).
 * Fallible operations report through `error_out` (a heap string) or a
 * NULL/-1 return, which the LLVM backend wraps into Result/Option. */
int64_t nexa_str_len(const char *text);
char *nexa_str_concat(const char *left, const char *right);
int nexa_str_eq(const char *left, const char *right);
int nexa_str_cmp(const char *left, const char *right);
int nexa_str_contains(const char *text, const char *needle);
int nexa_str_starts_with(const char *text, const char *prefix);
int nexa_str_ends_with(const char *text, const char *suffix);
char *nexa_str_trim(const char *text);
char *nexa_str_upper(const char *text);
char *nexa_str_lower(const char *text);
char *nexa_str_substr(const char *text, int64_t start, int64_t len);
int64_t nexa_str_char_at(const char *text, int64_t index);
int64_t nexa_str_index(const char *text, int64_t index);
int nexa_str_parse_int(const char *text, int64_t *out);
char *nexa_int_to_string(int64_t value);
char *nexa_float_to_string(double value);
char *nexa_char_to_string(int32_t codepoint);
void *nexa_str_split(const char *text, const char *separator);

void *nexa_vec_new(void);
void nexa_vec_push_i64(void *vector, int64_t value);
void nexa_vec_push_str(void *vector, const char *value);
int64_t nexa_vec_len(void *vector);
int64_t nexa_vec_get_i64(void *vector, int64_t index);
char *nexa_vec_get_str(void *vector, int64_t index);
void nexa_vec_set_i64(void *vector, int64_t index, int64_t value);
void nexa_vec_set_str(void *vector, int64_t index, const char *value);
int64_t nexa_vec_pop_i64(void *vector);
char *nexa_vec_pop_str(void *vector);
void nexa_vec_sort_i64(void *vector);
void *nexa_vec_data(void *vector);
void nexa_vec_check(void *vector, int64_t index);
void nexa_bounds_check(int64_t index, int64_t len);

void nexa_print_str(const char *text);
void nexa_eprint_str(const char *text);
char *nexa_read_line(void);
void nexa_set_args(int argc, char **argv);
int64_t nexa_arg_count(void);
char *nexa_arg(int64_t index);

char *nexa_fs_read_file(const char *path, char **error_out);
int nexa_fs_write_file(const char *path, const char *content,
                       char **error_out);
int nexa_fs_exists(const char *path);

double nexa_math_sqrt(double value);
double nexa_math_pow(double base, double exponent);
double nexa_math_floor(double value);
double nexa_math_ceil(double value);
int64_t nexa_now_ms(void);

/* Blocking TCP; handles are opaque registry ids, not raw fds. */
int64_t nexa_tcp_connect(const char *host, int64_t port, char **error_out);
int nexa_tcp_send(int64_t handle, const char *data, char **error_out);
char *nexa_tcp_recv(int64_t handle, int64_t max, char **error_out);
int nexa_tcp_close(int64_t handle);
int64_t nexa_tcp_listen(int64_t port, char **error_out);
int64_t nexa_tcp_accept(int64_t handle, char **error_out);
int64_t nexa_tcp_local_port(int64_t handle);

#ifdef __cplusplus
}
#endif

#endif /* NEXA_RUNTIME_H */
