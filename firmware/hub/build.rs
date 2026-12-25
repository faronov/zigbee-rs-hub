fn main() {
    embuild::espidf::sysenv::output();
    // cpanic.rs records the last ESP-IDF panic before ESP-IDF handles it.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_panic_handler");
    // zrh-espapp's errname: an ESP-IDF error code without a name as hex.
    println!("cargo:rustc-link-arg=-Wl,--wrap=esp_err_to_name");
    // Kept in the ELF for tools/stack-check.py (an address or a number?); the image is the same.
    println!("cargo:rustc-link-arg=-Wl,--emit-relocs");
    println!("cargo::rustc-check-cfg=cfg(esp_idf_spiram_mode_oct)");
    println!("cargo::rustc-check-cfg=cfg(esp_idf_esp_coredump_enable_to_flash)");
    // The image's features for `resources::BUILD` (default, app, the
    // remote radio, the health extras, the full catalog, the problem reports
    // and the board's one coordinator backend are implied).
    let mut features: Vec<String> = std::env::vars()
        .filter_map(|(k, _)| k.strip_prefix("CARGO_FEATURE_").map(|f| f.to_ascii_lowercase().replace('_', "-")))
        .filter(|f| !matches!(f.as_str(), "default" | "app" | "zrhp" | "remote-radio" | "health-extras" | "catalog-full" | "report"))
        .collect();
    features.sort();
    println!("cargo:rustc-env=TBR_HUB_FEATURES={}", features.join(","));
}
