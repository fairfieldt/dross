#ifndef DROSS_PTHREAD_H
#define DROSS_PTHREAD_H
#include <stddef.h>
#include <stdint.h>
#include <time.h>
/* pthread_condattr_setclock exposes this type even in strict C11 mode. */
#define __NEED_clockid_t
#include <bits/alltypes.h>
#define __DEFINED_pthread_barrier_t 1
#define __DEFINED_pthread_barrierattr_t 1
#define __DEFINED_pthread_t 1
#define __DEFINED_pthread_key_t 1
#define __DEFINED_pthread_mutex_t 1
#define __DEFINED_pthread_cond_t 1
#define __DEFINED_pthread_rwlock_t 1
#define __DEFINED_pthread_once_t 1
#define __DEFINED_pthread_attr_t 1
#define __DEFINED_pthread_mutexattr_t 1
#define __DEFINED_pthread_condattr_t 1
#define __DEFINED_pthread_rwlockattr_t 1
typedef uintptr_t pthread_t;
typedef unsigned int pthread_key_t;
typedef struct {
  unsigned state, kind;
  uint64_t owner;
  unsigned depth, reserved;
} pthread_mutex_t;
typedef struct {
  unsigned sequence, clock;
} pthread_cond_t;
typedef struct {
  unsigned state;
} pthread_rwlock_t;
typedef struct {
  unsigned state;
} pthread_once_t;
typedef struct {
  unsigned arrived, epoch, count;
} pthread_barrier_t;
typedef unsigned pthread_barrierattr_t;
#define PTHREAD_BARRIER_SERIAL_THREAD -1
typedef struct {
  size_t stack;
  int detached;
} pthread_attr_t;
typedef struct {
  unsigned kind;
} pthread_mutexattr_t;
typedef struct {
  unsigned clock;
} pthread_condattr_t;
typedef struct {
  unsigned unused;
} pthread_rwlockattr_t;
#define PTHREAD_MUTEX_INITIALIZER {0}
#define PTHREAD_COND_INITIALIZER {0}
#define PTHREAD_RWLOCK_INITIALIZER {0}
#define PTHREAD_ONCE_INIT {0}
#define PTHREAD_MUTEX_NORMAL 0
#define PTHREAD_MUTEX_DEFAULT 0
#define PTHREAD_MUTEX_RECURSIVE 1
#define PTHREAD_MUTEX_ERRORCHECK 2
#define PTHREAD_CREATE_JOINABLE 0
#define PTHREAD_CREATE_DETACHED 1
#define PTHREAD_PROCESS_PRIVATE 0
#define PTHREAD_STACK_MIN 16384
#ifdef __cplusplus
extern "C" {
#ifndef _Noreturn
#define _Noreturn [[noreturn]]
#endif
#endif
int pthread_barrier_init(pthread_barrier_t *, const pthread_barrierattr_t *,
                         unsigned);
int pthread_barrier_wait(pthread_barrier_t *);
int pthread_barrier_destroy(pthread_barrier_t *);
int pthread_create(pthread_t *, const pthread_attr_t *, void *(*)(void *),
                   void *);
int pthread_join(pthread_t, void **);
int pthread_detach(pthread_t);
pthread_t pthread_self(void);
int pthread_equal(pthread_t, pthread_t);
_Noreturn void pthread_exit(void *);
int pthread_attr_init(pthread_attr_t *);
int pthread_attr_destroy(pthread_attr_t *);
int pthread_attr_setstacksize(pthread_attr_t *, size_t);
int pthread_attr_setdetachstate(pthread_attr_t *, int);
int pthread_mutex_init(pthread_mutex_t *, const pthread_mutexattr_t *);
int pthread_mutex_destroy(pthread_mutex_t *);
int pthread_mutex_lock(pthread_mutex_t *);
int pthread_mutex_timedlock(pthread_mutex_t *, const struct timespec *);
int pthread_mutex_trylock(pthread_mutex_t *);
int pthread_mutex_unlock(pthread_mutex_t *);
int pthread_mutexattr_init(pthread_mutexattr_t *);
int pthread_mutexattr_settype(pthread_mutexattr_t *, int);
int pthread_mutexattr_destroy(pthread_mutexattr_t *);
int pthread_cond_init(pthread_cond_t *, const pthread_condattr_t *);
int pthread_cond_destroy(pthread_cond_t *);
int pthread_cond_wait(pthread_cond_t *, pthread_mutex_t *);
int pthread_cond_timedwait(pthread_cond_t *, pthread_mutex_t *,
                           const struct timespec *);
int pthread_cond_signal(pthread_cond_t *);
int pthread_cond_broadcast(pthread_cond_t *);
int pthread_condattr_init(pthread_condattr_t *);
int pthread_condattr_setclock(pthread_condattr_t *, clockid_t);
int pthread_condattr_destroy(pthread_condattr_t *);
int pthread_rwlock_init(pthread_rwlock_t *, const pthread_rwlockattr_t *);
int pthread_rwlock_destroy(pthread_rwlock_t *);
int pthread_rwlock_rdlock(pthread_rwlock_t *);
int pthread_rwlock_wrlock(pthread_rwlock_t *);
int pthread_rwlock_tryrdlock(pthread_rwlock_t *);
int pthread_rwlock_trywrlock(pthread_rwlock_t *);
int pthread_rwlock_unlock(pthread_rwlock_t *);
int pthread_once(pthread_once_t *, void (*)(void));
int pthread_key_create(pthread_key_t *, void (*)(void *));
int pthread_key_delete(pthread_key_t);
void *pthread_getspecific(pthread_key_t);
int pthread_setspecific(pthread_key_t, const void *);
#ifdef __cplusplus
}
#endif
#endif
