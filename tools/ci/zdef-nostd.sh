#!/usr/bin/env bash
# The CI job `zdef-nostd` (.github/workflows/ci.yml): zdef no_std (thumbv7em proxy, xtensa-esp32s3) + code size.
# ci.yml runs each step (tools/ci/zdef-nostd.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_build_thumbv7em() {
  cargo build -p zdef --release --target thumbv7em-none-eabihf
}

step_feature_subsets() {
  for f in "" bank sign "bank,sign" "bank,sign,miniz" "soft-sha256"; do
    echo "features: [$f]"
    cargo build -q -p zdef --release --target thumbv7em-none-eabihf --no-default-features --features "$f"
  done
}

step_build_xtensa_esp32s3() {
  cd crates/zdef
  cargo +"$ESP_TOOLCHAIN" build --release --target xtensa-esp32s3-none-elf -Zbuild-std=core,alloc
}

step_code_size() {
  export PATH="$(dirname "$(find "$(rustc +stable --print sysroot)" -name llvm-size | head -1)"):$PATH"
  # espup's GCC, with its toolchain (a local toolchain built without it: ESP-IDF's).
  XTENSA_GCC="$(find "$HOME/.rustup/toolchains/$ESP_TOOLCHAIN/" "$HOME/.rustup/toolchains/esp/" -name xtensa-esp32s3-elf-gcc -type f 2>/dev/null | head -1)"
  [ -n "$XTENSA_GCC" ] || XTENSA_GCC="$(find .embuild/espressif/tools "$HOME/.espressif/tools" -name xtensa-esp32s3-elf-gcc -type f 2>/dev/null | head -1)"
  [ -n "$XTENSA_GCC" ] || need "xtensa-esp32s3-elf-gcc (espup's or ESP-IDF's)"
  # Absolute: measure.sh builds from its own directory.
  XTENSA_GCC="$(cd "$(dirname "$XTENSA_GCC")" && pwd)/$(basename "$XTENSA_GCC")"
  echo "xtensa gcc: $XTENSA_GCC"
  XTENSA_GCC="$XTENSA_GCC" ESP_TOOLCHAIN="$ESP_TOOLCHAIN" RUSTUP_TOOLCHAIN=stable tools/zdef-size/measure.sh
}

ci_main "$@"
