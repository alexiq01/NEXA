/* NEXA native runtime (Milestones 8-9).
 *
 * Linked into native executables by the LLVM backend driver when a
 * program uses tasks, channels, sleep/yield, a resource contract, or
 * standard-library intrinsics.
 * Tasks are OS threads (pthread on POSIX, CreateThread on Windows,
 * where mutexes/condition variables are SRWLOCK/CONDITION_VARIABLE
 * and sockets are Winsock2); cancellation is cooperative and is
 * observed at yield/sleep/channel/await checkpoints — a compute loop
 * that never reaches a checkpoint cannot be cancelled. A task panic
 * is caught at the thread boundary (setjmp/longjmp) and reported at
 * `await` as NX0702; it never unwinds into other threads. Before
 * either unwind `longjmp`s, the thread-local cleanup stack (below)
 * drops the owning locals of every abandoned frame.
 */
#ifndef NEXA_RUNTIME_H
#define NEXA_RUNTIME_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Apply the declared resource contract (0 = no limit). Timeout is
 * enforced by a watchdog thread (exit code 124, NX0701 on stderr).
 * Memory uses setrlimit(RLIMIT_AS) on Linux and a job-object
 * process memory limit on Windows (reported as unenforced when
 * neither applies or assignment fails). cpu_cores is declared
 * parallelism; threads are scheduled by the OS and are not pinned. */
void nexa_runtime_init(int64_t timeout_ms, int64_t memory_bytes,
                       int64_t cpu_cores);

void *nexa_alloc(int64_t size);

/* Free a nexa_alloc allocation. NULL, static storage (string
 * literals), foreign FFI pointers and already-freed pointers are
 * ignored (allocation registry), so generated drop glue calls this
 * unconditionally on owned slots. */
void nexa_free_owned(void *ptr);
/* Live registered allocations; backs NEXA_ALLOC_STATS leak checks. */
int64_t nexa_live_allocations(void);

/* Unwind cleanup stack (v1.1): generated code registers every
 * owning local (and transient owning spill slot that is live across
 * a checkpoint) on a thread-local stack, so the cancellation /
 * panic path can drop them before it `longjmp`s out of the task
 * instead of leaking them. The node storage is caller-provided
 * (three pointers, typically a stack slot in the registering frame)
 * and must outlive the registration; `nexa_cleanup_pop_to` removes
 * every entry above `mark` (from `nexa_cleanup_mark`) without
 * dropping, which is how a frame unregisters on normal return.
 * Entries run newest-first; each entry is unlinked before its drop
 * function runs, and generated drop glue nulls heap leaves, so a
 * value is dropped at most once even when a move, an explicit MIR
 * drop and the cleanup stack all name the same slot. */
void *nexa_cleanup_mark(void);
void nexa_cleanup_push(void *node, void (*drop)(void *), void *value);
void nexa_cleanup_pop_to(void *mark);

/* Task lifecycle. The trampoline receives the argument block and
 * stores its result at result_offset inside it. result_glue drops
 * an un-awaited result value when the handle is released. */
void *nexa_task_spawn(void *(*trampoline)(void *), void *args,
                      void (*result_glue)(void *), int64_t result_offset);
/* Join; on panic/cancellation prints NX0702/NX0703 and exits 101.
 * Returns a pointer to the result slot; the caller loads the
 * result, then calls nexa_task_await_finish with the handle. */
void *nexa_task_await(void *task);
/* Like nexa_task_await, but returns NULL on timeout after cancelling
 * the task and releasing the handle (handle must not be reused). */
void *nexa_task_await_timeout(void *task, int64_t timeout_ms);
void nexa_task_await_finish(void *task);
/* Drop a handle without awaiting (detach or join, drop result). */
void nexa_task_release(void *task);
int nexa_task_cancel(void *task);
int nexa_task_is_done(void *task);

void nexa_yield_now(void);
void nexa_sleep_ms(int64_t ms);

/* Panic: in a task, drops registered owning locals (cleanup
 * stack) and unwinds to the task boundary; in main, prints the
 * message, drops registered locals and exits 101. */
void nexa_panic(const char *message);

/* Channels: type-erased elements of `elem_size` bytes, copied by
 * memcpy. capacity < 0 means unbounded. send returns 0 when closed;
 * recv returns 0 when closed and empty. Blocking operations observe
 * cancellation. */
void *nexa_channel_new(int64_t elem_size, int64_t capacity);
int nexa_channel_send(void *channel, const void *value);
int nexa_channel_recv(void *channel, void *out);
/* Non-blocking / timed receive: 1 with a value in `out`, 0 when
 * empty, closed-and-empty, or (timed) the timeout elapsed. */
int nexa_channel_try_recv(void *channel, void *out);
int nexa_channel_recv_timeout(void *channel, void *out, int64_t timeout_ms);
void nexa_channel_close(void *channel);
void *nexa_channel_clone(void *channel);
/* Drop one reference; the last drops queued elements with
 * elem_glue (may be NULL) and frees the channel. */
void nexa_channel_release(void *channel, void (*elem_glue)(void *));

/* Standard-library intrinsics (Milestone 9). Strings are owned,
 * NUL-terminated heap allocations and vectors are heap structs;
 * generated drop glue frees them at scope exit, on reassignment
 * and on early return/break/continue. Fallible operations report
 * through `error_out` (a heap string) or a NULL/-1 return, which
 * the LLVM backend wraps into Result/Option. */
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
char *nexa_bool_to_string(int value);
char *nexa_uint_to_string(uint64_t value);
int nexa_str_parse_float(const char *text, double *out);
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
/* Drop a vector: frees elements (String vectors), storage, struct.
 * push_str/set_str take ownership of the value; pop_str transfers
 * ownership of the element to the caller. */
void nexa_vec_drop_i64(void *vector);
void nexa_vec_drop_str(void *vector);
void *nexa_vec_data(void *vector);
/* Generic Vector<T> (v0.4): opaque elem_size-byte elements. */
void nexa_vec_push_bytes(void *vector, int64_t elem_size, const void *value);
void nexa_vec_pop_bytes(void *vector, int64_t elem_size, void *out);
void nexa_vec_set_bytes(void *vector, int64_t elem_size, int64_t index,
                        const void *value, void (*elem_drop)(void *));
void nexa_vec_swap(void *vector, int64_t elem_size, int64_t i, int64_t j);
void nexa_vec_drop_generic(void *vector, int64_t elem_size,
                           void (*elem_drop)(void *));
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

/* Blocking TCP (BSD sockets / Winsock2); handles are opaque
 * registry ids, not raw fds/SOCKETs. */
int64_t nexa_tcp_connect(const char *host, int64_t port, char **error_out);
int nexa_tcp_send(int64_t handle, const char *data, char **error_out);
char *nexa_tcp_recv(int64_t handle, int64_t max, char **error_out);
int nexa_tcp_close(int64_t handle);
int64_t nexa_tcp_listen(int64_t port, char **error_out);
int64_t nexa_tcp_accept(int64_t handle, char **error_out);
int64_t nexa_tcp_local_port(int64_t handle);
/* Socket timeouts (0 clears), binary TCP byte IO, UDP datagrams and
 * DNS lookup (v0.7.0). Byte vectors hold one byte (0..255) per i64
 * element. `nexa_udp_recv_from` replaces `out` with the datagram
 * bytes and returns the peer as an owned "ip:port" string. */
int nexa_tcp_set_timeout(int64_t handle, int64_t millis, char **error_out);
int nexa_tcp_send_bytes(int64_t handle, void *bytes, char **error_out);
void *nexa_tcp_recv_bytes(int64_t handle, int64_t max, char **error_out);
int64_t nexa_udp_bind(int64_t port, char **error_out);
int nexa_udp_send_to(int64_t handle, const char *host, int64_t port,
                     void *bytes, char **error_out);
char *nexa_udp_recv_from(int64_t handle, int64_t max, void *out,
                         char **error_out);
int nexa_udp_close(int64_t handle);
int64_t nexa_udp_local_port(int64_t handle);
int nexa_udp_set_timeout(int64_t handle, int64_t millis, char **error_out);
void *nexa_dns_lookup(const char *host, char **error_out);
/* TLS, bounded accept, WebSocket broadcast, shared atomic cells
 * (v1.0.0). TLS streams share the TCP handle space and are used
 * with the tcp_* IO functions above. `nexa_tls_connect` mode:
 * 0 = verify against the OS trust store + hostname, 1 = explicitly
 * insecure (local testing only), 2 = verify against the CA PEM
 * text. `nexa_tls_listen` takes certificate-chain and private-key
 * PEM contents. Accept timeouts and socket timeouts report the
 * exact error "timed out". Native TLS loads the system OpenSSL at
 * runtime; without it these fail with a clear error. */
int64_t nexa_tls_connect(const char *host, int64_t port, int64_t mode,
                         const char *ca_pem, char **error_out);
int64_t nexa_tls_listen(int64_t port, const char *cert_pem,
                        const char *key_pem, char **error_out);
int64_t nexa_tcp_accept_timeout(int64_t handle, int64_t millis,
                                char **error_out);
int64_t nexa_tls_accept_timeout(int64_t handle, int64_t millis,
                                char **error_out);
int nexa_ws_register(int64_t handle);
int nexa_ws_unregister(int64_t handle);
int64_t nexa_ws_broadcast(const char *text);
int nexa_ws_send_frame(int64_t handle, int64_t opcode, void *payload,
                       char **error_out);
int64_t nexa_shared_i64_new(int64_t initial);
int64_t nexa_shared_i64_add(int64_t handle, int64_t delta);
int64_t nexa_shared_i64_get(int64_t handle);

/* Binary filesystem, environment, child processes and SQLite
 * (v1.0.0 stdlib completion). Byte vectors hold one byte (0..255)
 * per i64 element. Processes run directly from an argv array —
 * no shell — capturing stdout/stderr; run/wait return the vector
 * [exit_code, stdout, stderr] (code as decimal text, -1 when the
 * child died by signal on POSIX). SQLite loads the system
 * libsqlite3 at runtime like OpenSSL; without it nexa_db_open
 * fails with a clear error. db_exec returns rows changed (-1 on
 * error); db_query returns the encoded row set documented in
 * compiler/semantic/src/intrinsics.rs. Parameters bind as TEXT
 * through prepared statements, never string interpolation. */
void *nexa_fs_read_bytes(const char *path, char **error_out);
int nexa_fs_write_bytes(const char *path, void *bytes, char **error_out);
int nexa_fs_mkdir_all(const char *path, char **error_out);
char *nexa_env_get(const char *name, char **error_out);
void nexa_env_set(const char *name, const char *value);
void nexa_env_remove(const char *name);
char *nexa_env_cwd(char **error_out);
int nexa_env_set_cwd(const char *path, char **error_out);
char *nexa_env_home(char **error_out);
char *nexa_env_os(void);
char *nexa_env_arch(void);
void *nexa_process_run(void *argv, char **error_out);
int64_t nexa_process_spawn(void *argv, char **error_out);
void *nexa_process_wait(int64_t handle, char **error_out);
int nexa_process_kill(int64_t handle);
void nexa_process_exit(int64_t code);
int64_t nexa_db_open(const char *path, char **error_out);
int nexa_db_close(int64_t handle);
int64_t nexa_db_exec(int64_t handle, const char *sql, void *params,
                     char **error_out);
void *nexa_db_query(int64_t handle, const char *sql, void *params,
                    char **error_out);

#ifdef __cplusplus
}
#endif

#endif /* NEXA_RUNTIME_H */
