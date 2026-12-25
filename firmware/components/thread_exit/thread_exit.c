/*
 * The end of a thread: its thread-local values in the order POSIX gives.
 *
 * ESP-IDF (components/pthread/pthread_local_storage.c) walks a thread's
 * values once from the first and frees each, also one whose key has no
 * destructor. A destructor that runs later finds such a value gone. Rust's
 * std keeps the thread's handle in one of them and drops it in a destructor
 * that puts itself off to the end of the list: it found nothing, so every
 * thread that ended left its handle behind (name, park lock and condition
 * variable: about 190 bytes of internal RAM).
 *
 * Here the values with a destructor go first, until none is left (a
 * destructor may set new ones), and the others stay readable meanwhile, as
 * in POSIX. ESP-IDF's own function then frees the rest and the list.
 *
 * The keys' destructors are private to ESP-IDF, so they are noted here when a
 * key is made. The list's layout is copied; CMakeLists.txt refuses to build
 * with another version of that file.
 */

#ifdef THREAD_EXIT_HOST_TEST
#include "host_shim.h"
#else
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>

#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#endif

typedef void (*destructor_t)(void *);

/* pthread_local_storage.c: value_entry_t, values_list_t, PTHREAD_TLS_INDEX. */
typedef struct value {
    pthread_key_t key;
    void *value;
    struct value *next;
} value_t;
#define PTHREAD_TLS_INDEX 0

/* ESP-IDF numbers its keys from 1. An image has about 20 (one for each
 * thread_local! that is used, and a few of ESP-IDF's). */
#define KEYS 64
static destructor_t s_destructors[KEYS];

int __real_pthread_key_create(pthread_key_t *key, destructor_t destructor);
int __real_pthread_key_delete(pthread_key_t key);
void __real_pthread_internal_local_storage_destructor_callback(TaskHandle_t handle);

int __wrap_pthread_key_create(pthread_key_t *key, destructor_t destructor)
{
    int r = __real_pthread_key_create(key, destructor);
    /* No value has this key before the caller got it. */
    if (r == 0 && *key < KEYS) {
        s_destructors[*key] = destructor;
    }
    return r;
}

int __wrap_pthread_key_delete(pthread_key_t key)
{
    if (key < KEYS) {
        s_destructors[key] = NULL;
    }
    return __real_pthread_key_delete(key);
}

void __wrap_pthread_internal_local_storage_destructor_callback(TaskHandle_t handle)
{
    value_t **list = pvTaskGetThreadLocalStoragePointer(handle, PTHREAD_TLS_INDEX);
    while (list != NULL) {
        value_t **at = list;
        while (*at != NULL && ((*at)->key >= KEYS || s_destructors[(*at)->key] == NULL)) {
            at = &(*at)->next;
        }
        value_t *v = *at;
        if (v == NULL) {
            break;
        }
        *at = v->next;
        s_destructors[v->key](v->value);
        free(v);
    }
    /* What is left: values without a destructor, and of keys not noted here,
     * whose destructors ESP-IDF runs. */
    __real_pthread_internal_local_storage_destructor_callback(handle);
}
