**English** | [Русский](short-calls.ru.md)

# Short calls in the 4 MB images

`tbr-hub-4mb` and `tbr-hub-4mb-opi` have a slot of 2,944 KiB. Their Rust
code is therefore built with one more step, which makes these images about
96 KB smaller and changes nothing they do. No other image has the step.

## What it does

LLVM calls every function on Xtensa through a register:

```asm
    l32r    a8, .LCPI5_0        # 3 bytes, and 4 for the address
    ...
    callx8  a8                  # 3 bytes
```

`call8 function` does the same in 3 bytes when the function is at most
512 KiB away. ESP-IDF's C code has it: GNU as writes a long call for
`call8`, and the linker shortens it wherever the distance allows. LLVM's own
assembler has no such form, so the Rust code takes the same way:

1. rustc writes the image's code as assembly too (`--emit=asm,link`; with
   `lto = "fat"` all Rust code is one object).
2. `tools/short_calls.py` turns the pair above into `call8 function`.
3. GNU as makes the object, and the linker gets it instead of rustc's.
4. The linked image is compared with one that LLVM's own assembler made of the
   same assembly.

`tools/cargo-4mb.sh` starts cargo this way, `tools/short-calls-ldproxy` is the
linker it names.

## What it changes, and what it refuses

Only a load of a function's address into `a8` or `a9` with the call through
the same register behind it. Between the two there may be no label a jump
can go to, no jump, no other call, no inline assembly and no instruction
that names the register. Everything else stays as LLVM wrote it: about one
call in eight.

After such a call nobody can read the register: the called function has the
caller's `a8` and `a9` as its own `a0` and `a1`, the call writes the return
address into the one and the function's `entry` its stack pointer into the
other. `a10` to `a15` are its arguments; calls through them stay.

The script knows the instructions, directives and literals LLVM writes
today. Any other ends the build with the line in question: a new compiler
needs a look at the script first.

## The comparison

At the end of every link, in CI, in a release and on a developer's machine,
the script links the image twice more, with the same linker and the same
arguments, and compares:

- **The reference** is rustc's assembly, untouched but for debug
  information, as LLVM's own assembler makes it (the clang that this
  ESP-IDF's `tools.json` asks for). Neither the script's rewriting nor GNU
  as had a hand in it. The image must be the same program: the same start,
  the same sections of the same kind, alignment and size (but for the
  code's), each in the same kind of the ESP32-S3's memory, the same symbols
  with their binding, the variables at the same places in the same memory,
  the same data, and every function, ESP-IDF's too, instruction by
  instruction. The linker's relocations tell which words are addresses; each
  has to mean the same function, instruction or variable, and one of a
  function in ROM has to be that function's.
- **rustc's own object** is no exact twin. rustc makes the assembly from a
  copy of its module, and LLVM then compiles some functions otherwise, for
  example a loop that counts down instead of up (about 120 of 13,000). The
  image of it has to agree in everything else, but for the places in such a
  function its own jump tables name; how many functions differ is counted.
  This is also the image `ZRH_SHORT_CALLS=0` gives.

A load and a call through it count as the `call8` they mean. Every byte of
every function has to be read; only the zeros and the "no operation" the
linker leaves where it shortened something are skipped, and only where
nothing can run them or they do nothing. Any difference is printed and ends
the build, and the ELF is deleted. The counts are in `deps/*.short-calls.json`
next to the ELF's SHA-256; the CI step *Short calls* finds the images' ELFs
by it and tests the comparison with changed programs
(`tools/test_short_calls.py`), each of which must be refused.

One limit: ESP-IDF's assembly routines (interrupt vectors, register window
handlers) and the functions of Espressif's Wi-Fi libraries have no symbol
with a size. Such code is read from each place something refers to up to its
end, and compared like a function; the bytes left over but zeros (2,900, with
literals between them) have to be the same bytes in the same order, but the
script does not say whether they are code. They come from the same object
files in all three images, and the step never touches them.

It does not compare debug information, which is in no image. `addr2line`
finds the lines and the inlined functions of a crash report as before: an
assembly text has one line table for all crates, and the script gives each
its own again. GNU as knows no `.cfi_*` for Xtensa, so the Rust code has no
`.debug_frame`; a debugger and the panic handler follow the register
windows, as in the C code.

## Without the step

```console
$ ZRH_SHORT_CALLS=0 tools/build-hub-firmware.sh --layout 4mb
```

builds the images with rustc's own object, as before. **The step can be
turned off only while the image without it fits the slot**: it is about
96 KB larger. CI links it as well and shows its size and what it leaves of
the slot in the size summary of every pull request; it warns when the image
no longer fits and this way back is lost.

`ZRH_SHORT_CALLS_KEEP=1` keeps the assembly and the objects beside the ELF
in `deps/`.
