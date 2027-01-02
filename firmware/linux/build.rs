fn main() {
    // Both 32-bit ARM release targets report target_arch = "arm" on stable Rust.
    let target = std::env::var("TARGET").unwrap();
    println!("cargo:rustc-env=ZRH_LINUX_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");
}
