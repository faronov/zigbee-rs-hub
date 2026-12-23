# Licence texts for kit notices

Inputs of `tools/kit/third_party_notices.py` that the packages themselves do not provide:

- `overrides.json` and the files it names: texts for crates whose published package ships no licence file, each with its upstream source.
- `musl-1.2.5-COPYRIGHT`: the musl C library's COPYRIGHT at tag v1.2.5 (https://git.musl-libc.org/cgit/musl/plain/COPYRIGHT?h=v1.2.5), the musl the Rust `*-linux-musl*` targets link statically. Pass it with `--runtime`.
