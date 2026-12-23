idf_component_register(SRCS "atomics.c" "words.c")

# Every call to memcmp and memmove, the C library's own users' too, goes to
# words.c; `-u` links both files whatever the order of the libraries on the
# link line (Rust's atomics call atomics.c by name).
target_link_libraries(${COMPONENT_LIB} INTERFACE
    "-Wl,--wrap=memcmp"
    "-Wl,--wrap=memmove"
    "-u __wrap_memcmp"
    "-u iram_heap_atomics")
