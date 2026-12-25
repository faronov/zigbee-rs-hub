fn main() {
    embuild::espidf::sysenv::output();
    // The panic recorder (zrh-espapp's cpanic, shared with firmware/hub)
    // records the last ESP-IDF panic before ESP-IDF handles it.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_panic_handler");
    // zrh-espapp's errname: an ESP-IDF error code without a name as hex.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_err_to_name");
    // Kept in the ELF for tools/stack-check.py (an address or a number?); the image is the same.
    println!("cargo:rustc-link-arg=-Wl,--emit-relocs");
    // The PSRAM's bring-up with the chip's reset, and the boot after a
    // failed memory test (components/zbbp_psram/zbbp_psram.c).
    for f in ["esp_psram_impl_enable", "esp_psram_extram_test"] {
        println!("cargo:rustc-link-arg=-Wl,--wrap={f}");
        println!("cargo:rustc-link-arg=-Wl,--undefined=__wrap_{f}");
    }
}
