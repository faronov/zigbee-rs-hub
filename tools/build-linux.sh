#!/usr/bin/env bash
# The static Linux binary of zigbee-rs-hub (firmware/linux) for one
# architecture: musl, cargo-zigbuild (zig as the C toolchain and linker),
# profile `linux` (size-optimised, stripped, panic = abort).
#
#   tools/build-linux.sh ARCH OUT      ARCH: x86_64 aarch64 armv6 armv7 mips mipsel
#
# Needs rustup, cargo-zigbuild and zig (`pip install ziglang cargo-zigbuild`).
# MIPS is a tier-3 Rust target (no prebuilt standard library): a pinned
# nightly builds it (`-Zbuild-std`, rust-src), soft-float as OpenWrt, with
# the Matter bridge but without the simulated radio (its EZSP simulator
# needs 64-bit atomics) and the hub's own HTTPS client;
# not position-independent (the target's default static-pie, linked by zig,
# crashed once the daemon started its threads).
set -euo pipefail
arch=${1:?ARCH} out=${2:?OUT}
nightly=${ZRH_MIPS_TOOLCHAIN:-nightly-2026-11-01}
case "$arch" in
  x86_64) target=x86_64-unknown-linux-musl ;;
  aarch64) target=aarch64-unknown-linux-musl ;;
  armv6) target=arm-unknown-linux-musleabihf ;;
  armv7) target=armv7-unknown-linux-musleabihf ;;
  mips) target=mips-unknown-linux-musl ;;
  mipsel) target=mipsel-unknown-linux-musl ;;
  *) echo "unknown architecture $arch (x86_64 aarch64 armv6 armv7 mips mipsel)" >&2; exit 2 ;;
esac
cd "$(dirname "$0")/.."
# rs-matter puts its build time into the image (Matter's "last known good" time, seconds since 2000): with
# SOURCE_DATE_EPOCH, as in a release, that time, so that the same commit gives the same bytes.
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  export RS_MATTER_BUILD_MATTER_SECS="${RS_MATTER_BUILD_MATTER_SECS:-$((SOURCE_DATE_EPOCH - 946684800))}"
fi
case "$arch" in
  mips*)
    rustup toolchain install "$nightly" --profile minimal --component rust-src >/dev/null
    RUSTFLAGS="${RUSTFLAGS:-} -C relocation-model=static" \
      cargo "+$nightly" zigbuild -p zigbee-rs-hub --profile linux --locked --no-default-features --features matter \
      --target "$target" -Zbuild-std=std,panic_abort
    ;;
  *)
    rustup target add "$target" >/dev/null
    cargo zigbuild -p zigbee-rs-hub --profile linux --locked --target "$target"
    ;;
esac
mkdir -p "$(dirname "$out")"
cp "target/$target/linux/zigbee-rs-hub" "$out"
ls -l "$out"
