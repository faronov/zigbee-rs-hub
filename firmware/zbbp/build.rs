fn main() {
    embuild::espidf::sysenv::output();
    // The panic recorder (zrh-espapp's cpanic, shared with firmware/hub)
    // records the last ESP-IDF panic before ESP-IDF handles it.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_panic_handler");
    // The PSRAM's bring-up with the chip's reset, and the boot after a
    // failed memory test (components/zbbp_psram/zbbp_psram.c).
    for f in ["esp_psram_impl_enable", "esp_psram_extram_test"] {
        println!("cargo:rustc-link-arg=-Wl,--wrap={f}");
        println!("cargo:rustc-link-arg=-Wl,--undefined=__wrap_{f}");
    }
}
