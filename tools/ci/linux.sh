#!/usr/bin/env bash
# The CI job `linux` (.github/workflows/ci.yml): zigbee-rs-hub for Linux (static x86_64 binary, smoke test, container image).
# ci.yml runs each step (tools/ci/linux.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_fmt() {
  cargo fmt -p hub-host -p zigbee-rs-hub -- --check
}

step_clippy() {
  cargo clippy -p hub-host -p zigbee-rs-hub --no-deps --all-targets --all-features -- -D warnings
}

# Unit tests and the smoke test on this build (config, data directory,
# TCP radio link, ingress check; the daemon on its simulated radio).
step_test() {
  cargo test -p hub-host -p zigbee-rs-hub
}

step_build_no_sim() {
  cargo build -p zigbee-rs-hub --no-default-features && cargo build -p zigbee-rs-hub --no-default-features --features matter
}

step_static_musl_binary() {
  need_zigbuild
  tools/build-linux.sh x86_64 dist/bin/amd64/zigbee-rs-hub
  file dist/bin/amd64/zigbee-rs-hub | tee /dev/stderr | grep -q "statically linked"
}

step_smoke_static() {
  need_linux "(it runs the Linux binary)"
  [ -x dist/bin/amd64/zigbee-rs-hub ] || need "the static binary (step static-musl-binary)"
  ZRH_SMOKE_BIN="$PWD/dist/bin/amd64/zigbee-rs-hub" cargo test -p zigbee-rs-hub --test smoke
}

step_container_image() {
  need_cmd docker
  [ -x dist/bin/amd64/zigbee-rs-hub ] || need "the static binary (step static-musl-binary)"
  # The base image's pull retried on a registry failure (tools/ci-retry-registry.sh).
  tools/ci-retry-registry.sh docker build -f firmware/linux/Dockerfile --build-arg VERSION=ci -t zigbee-rs-hub:ci dist
  docker run --rm zigbee-rs-hub:ci --version
  docker run --rm zigbee-rs-hub:ci --radio sim --check-config | grep -x "data_dir: /data"
  # As an unprivileged user on a new named volume (docs/linux.md, Docker).
  docker run -d --name zrh-user --user 1000:1000 -v zrh-ci-data:/data zigbee-rs-hub:ci --radio sim
  for _ in $(seq 30); do docker exec zrh-user test -s /data/token && break; sleep 1; done
  docker exec zrh-user test -s /data/token || { docker logs zrh-user; exit 1; }
  docker rm -f zrh-user
}

ci_main "$@"
