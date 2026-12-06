# zrh-zbbp only (firmware/zbbp/Cargo.toml, extra_components): the board's PSRAM brought up from a
# known state at every boot (zbbp_psram.c). The --wrap link options that route ESP-IDF's calls
# here are in firmware/zbbp/build.rs.
idf_component_register(SRCS "zbbp_psram.c"
                       PRIV_REQUIRES esp_hw_support esp_rom log soc
                       WHOLE_ARCHIVE)
