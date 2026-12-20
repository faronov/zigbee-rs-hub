idf_component_register(SRCS "wifi_timer_guard.c"
                       PRIV_REQUIRES esp_rom esp_timer freertos log spi_flash)

# Every call to ets_timer_arm/ets_timer_arm_us from another object file (the
# Wi-Fi and coexistence adapters) goes to the guard; `-u` links it whatever
# the order of the libraries on the link line.
target_link_libraries(${COMPONENT_LIB} INTERFACE
    "-Wl,--wrap=ets_timer_arm"
    "-Wl,--wrap=ets_timer_arm_us"
    "-u __wrap_ets_timer_arm"
    "-u __wrap_ets_timer_arm_us")
