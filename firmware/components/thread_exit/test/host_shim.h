/* What thread_exit.c takes from ESP-IDF, for its host test
 * (tools/test_thread_exit.py). */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define pthread_key_t uint32_t
typedef void *TaskHandle_t;

void *pvTaskGetThreadLocalStoragePointer(TaskHandle_t handle, int index);
