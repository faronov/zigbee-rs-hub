# Instructions for coding agents

Follow [CONTRIBUTING.md](CONTRIBUTING.md). In short:

- Before every push, run `tools/precheck` from your worktree (it checks the
  committed `HEAD`, so commit first) and paste the summary it prints into
  the pull request's description; update it when you push again. Use
  `tools/precheck --quick` while iterating. It runs the commands of CI's
  jobs (`tools/ci/<job>.sh`), one image build at a time on the machine,
  in its own worktrees under `.precheck-target/`: do not build the images
  in your worktree as well ([docs/ci.md](docs/ci.md#before-pushing-toolsprecheck)).
- A job that failed here fails in CI: fix it before pushing. A step
  *skipped here* (Linux, Docker, zig) runs only in CI.
- Host Rust needs the stable toolchain (`cargo +stable ...`); `tools/precheck`
  selects every job's toolchain itself.
- Documentation in English and Russian pairs; no network or lab
  identifiers in commits, pull requests or documentation.
