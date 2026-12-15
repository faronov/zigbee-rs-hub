fn main() {
    embuild::espidf::sysenv::output();
    // zrh_espapp::cpanic records the last ESP-IDF panic before ESP-IDF
    // handles it.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_panic_handler");
}
