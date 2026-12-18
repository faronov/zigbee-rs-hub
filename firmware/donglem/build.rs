fn main() {
    embuild::espidf::sysenv::output();
    // The panic recorder (zrh-espapp's cpanic, shared with firmware/hub)
    // records the last ESP-IDF panic before ESP-IDF handles it.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_panic_handler");
    // zrh-espapp's errname: an ESP-IDF error code without a name as hex.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_err_to_name");
}
