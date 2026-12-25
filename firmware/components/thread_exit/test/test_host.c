/* Host test of thread_exit.c (tools/test_thread_exit.py builds and runs it)
 * over a copy of what ESP-IDF's pthread_local_storage.c does. With "idf" as
 * argument ESP-IDF's function runs alone: the same thread then keeps its
 * handle, which is the fault. */
#include <stdio.h>
#include <string.h>

#include "host_shim.h"

typedef void (*destructor_t)(void *);
typedef struct value {
    pthread_key_t key;
    void *value;
    struct value *next;
} value_t;

static destructor_t keys[100];
static uint32_t last_key;
static value_t **tls;

int __wrap_pthread_key_create(pthread_key_t *key, destructor_t destructor);
int __wrap_pthread_key_delete(pthread_key_t key);
void __wrap_pthread_internal_local_storage_destructor_callback(TaskHandle_t handle);

void *pvTaskGetThreadLocalStoragePointer(TaskHandle_t handle, int index)
{
    (void)handle, (void)index;
    return tls;
}

int __real_pthread_key_create(pthread_key_t *key, destructor_t destructor)
{
    keys[*key = ++last_key] = destructor;
    return 0;
}

int __real_pthread_key_delete(pthread_key_t key)
{
    keys[key] = NULL;
    return 0;
}

void __real_pthread_internal_local_storage_destructor_callback(TaskHandle_t handle)
{
    (void)handle;
    if (tls == NULL) {
        return;
    }
    while (*tls != NULL) {
        value_t *v = *tls;
        *tls = v->next;
        if (keys[v->key] != NULL) {
            keys[v->key](v->value);
        }
        free(v);
    }
    free(tls);
    tls = NULL;
}

static void *get(pthread_key_t key)
{
    for (value_t *v = tls ? *tls : NULL; v; v = v->next) {
        if (v->key == key) {
            return v->value;
        }
    }
    return NULL;
}

static void set(pthread_key_t key, void *value)
{
    if (tls == NULL) {
        tls = calloc(1, sizeof(*tls));
    }
    value_t **at = tls;
    while (*at && (*at)->key != key) {
        at = &(*at)->next;
    }
    if (*at && value) {
        (*at)->value = value;
    } else if (*at) {
        value_t *v = *at;
        *at = v->next;
        free(v);
    } else if (value) {
        *at = malloc(sizeof(value_t));
        **at = (value_t){key, value, NULL};
    }
}

/* Rust's std: the current thread's handle in a key without a destructor,
 * dropped by the clean-up key's destructor in the round after the last other
 * one (library/std/src/sys/thread_local/guard/key.rs, thread/current.rs). */
#define DEFER ((void *)1)
#define RUN ((void *)2)
static pthread_key_t current, cleanup, local, deleted, late;
static int handles, locals, stale, lates;

static void run_cleanup(void *state)
{
    if (state == DEFER) {
        set(cleanup, RUN);
    } else if (get(current) != NULL) {
        handles--;
        set(current, DEFER);
    }
}

static void drop_local(void *value)
{
    (void)value;
    locals--;
    set(cleanup, DEFER);
}

static void drop_stale(void *value)
{
    (void)value;
    stale++;
}

static void drop_late(void *value)
{
    (void)value;
    lates++;
}

static int failures;
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #c); failures++; } } while (0)

int main(int argc, char **argv)
{
    void (*end)(TaskHandle_t) = argc > 1 && strcmp(argv[1], "idf") == 0
        ? __real_pthread_internal_local_storage_destructor_callback
        : __wrap_pthread_internal_local_storage_destructor_callback;
    __wrap_pthread_key_create(&current, NULL);
    __wrap_pthread_key_create(&cleanup, run_cleanup);
    __wrap_pthread_key_create(&local, drop_local);
    __wrap_pthread_key_create(&deleted, drop_stale);

    end(NULL); /* a thread without values */

    for (int i = 0; i < 3; i++) {
        handles++, locals++;
        set(cleanup, DEFER);
        set(current, &handles);
        set(local, &locals);
        end(NULL);
        CHECK(tls == NULL);
        CHECK(locals == 0);
        CHECK(handles == 0);
    }

    /* A deleted key's destructor does not run. */
    set(deleted, &stale);
    __wrap_pthread_key_delete(deleted);
    end(NULL);
    CHECK(stale == 0 && tls == NULL);

    /* A key past the table: ESP-IDF runs its destructor. */
    while (last_key < 70) {
        __wrap_pthread_key_create(&late, drop_late);
    }
    set(late, &lates);
    end(NULL);
    CHECK(lates == 1 && tls == NULL);

    if (failures == 0) {
        puts("ok");
    }
    return failures != 0;
}
