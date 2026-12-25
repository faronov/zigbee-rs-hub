idf_component_register(SRCS "thread_exit.c"
                       PRIV_REQUIRES freertos pthread)

# thread_exit.c walks the private list of pthread_local_storage.c (the same
# file in ESP-IDF v5.5.6 and v6.1.1). Another version: read it, then change
# the sum here.
file(MD5 "${IDF_PATH}/components/pthread/pthread_local_storage.c" pthread_tls_md5)
if(NOT pthread_tls_md5 STREQUAL "a322dd6bb9ba235943d487ac253885e7")
    message(FATAL_ERROR "ESP-IDF's pthread_local_storage.c changed (${pthread_tls_md5}): "
                        "review firmware/components/thread_exit/thread_exit.c against it")
endif()

# Calls from other object files (pthread.c, Rust's std) go to thread_exit.c;
# `-u` links it whatever the order of the libraries on the link line.
target_link_libraries(${COMPONENT_LIB} INTERFACE
    "-Wl,--wrap=pthread_key_create"
    "-Wl,--wrap=pthread_key_delete"
    "-Wl,--wrap=pthread_internal_local_storage_destructor_callback"
    "-u __wrap_pthread_key_create"
    "-u __wrap_pthread_key_delete"
    "-u __wrap_pthread_internal_local_storage_destructor_callback")
