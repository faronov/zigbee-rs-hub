fn main() {
    embuild::espidf::sysenv::output();
    // The commit the image is built from (crash records): ZRH_GIT_COMMIT
    // if set, else git's HEAD (empty outside a git tree).
    println!("cargo:rerun-if-env-changed=ZRH_GIT_COMMIT");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let commit = std::env::var("ZRH_GIT_COMMIT").ok().filter(|c| !c.is_empty()).or_else(|| git(&["rev-parse", "HEAD"])).unwrap_or_default();
    println!("cargo:rustc-env=ZRH_GIT_COMMIT={commit}");
    // Again when HEAD moves (a commit, a checkout).
    let head = git(&["symbolic-ref", "-q", "HEAD"]);
    for p in ["HEAD", "packed-refs"].into_iter().map(str::to_string).chain(head) {
        if let Some(path) = git(&["rev-parse", "--git-path", &p]).filter(|p| std::path::Path::new(p).exists()) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}
