fn main() {
    embuild::espidf::sysenv::output();
    // The commit the image is built from (crash records): ZRH_GIT_COMMIT
    // if set, else git's HEAD with `-dirty` for a modified tree (empty
    // outside a git tree). ZRH_RELEASE=1: the release workflow's build,
    // whose ELF the release publishes.
    println!("cargo:rerun-if-env-changed=ZRH_GIT_COMMIT");
    println!("cargo:rerun-if-env-changed=ZRH_RELEASE");
    println!("cargo::rustc-check-cfg=cfg(zrh_release)");
    if std::env::var("ZRH_RELEASE").is_ok_and(|v| v == "1") {
        println!("cargo:rustc-cfg=zrh_release");
    }
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    // The full hash (no tag names), `-dirty` with uncommitted changes.
    let describe = || git(&["describe", "--always", "--dirty", "--abbrev=40", "--exclude=*"]);
    let commit = std::env::var("ZRH_GIT_COMMIT").ok().filter(|c| !c.is_empty()).or_else(describe).unwrap_or_default();
    println!("cargo:rustc-env=ZRH_GIT_COMMIT={commit}");
    // Again when HEAD moves (a commit, a checkout) or the index changes
    // (staging, `git status` refreshing it), and when the sources the
    // images are built from change (`-dirty`).
    let head = git(&["symbolic-ref", "-q", "HEAD"]);
    for p in ["HEAD", "packed-refs", "index"].into_iter().map(str::to_string).chain(head) {
        if let Some(path) = git(&["rev-parse", "--git-path", &p]).filter(|p| std::path::Path::new(p).exists()) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(top) = git(&["rev-parse", "--show-toplevel"]) {
        for d in ["crates", "firmware", "Cargo.lock"] {
            println!("cargo:rerun-if-changed={top}/{d}");
        }
    }
}
