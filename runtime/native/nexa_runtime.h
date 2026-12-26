/* NEXA native runtime (Milestone 8).
 *
 * Linked into native executables by the LLVM backend driver when a
 * program uses tasks, channels, sleep/yield, or a resource contract.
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

#ifdef __cplusplus
}
#endif

#endif /* NEXA_RUNTIME_H */
