idf_component_register(SRCS "modem_reset.c"
                       PRIV_REQUIRES hal soc esp_hal_clock esp_hal_regi2c)

# esp_system's call of esp_perip_clk_init (cpu_start.c) goes to the wrapper;
# `-u` links it whatever the order of the libraries on the link line.
target_link_libraries(${COMPONENT_LIB} INTERFACE
    "-Wl,--wrap=esp_perip_clk_init"
    "-u __wrap_esp_perip_clk_init")
