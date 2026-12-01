#!/usr/bin/env python3
"""Uploads a hub image to the S3's updater (safeboot) over its USB console
(USB-Serial-JTAG; docs/safeboot.md):

    tools/safeboot-upload.py PORT IMAGE

The updater must be running (console `hub safeboot`, or the hub's
`firmware/safeboot {"for": "upload"}`). Protocol: `UPLOAD <size> <sha256>`,
the answer `READY`, the image, then `OK <version>` (the hub boots) or
`ERR <reason>`. Log lines on the same port (`safeboot …`) are skipped.
Needs pyserial.
"""

import hashlib
import sys
import time


def answer(port, timeout: float) -> str:
    end = time.time() + timeout
    buf = b""
    while time.time() < end:
        buf += port.read(256)
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            text = line.decode(errors="replace").strip()
            if text.startswith(("READY", "OK", "ERR")):
                return text
            if text:
                print(f"  {text}", file=sys.stderr)
    raise SystemExit(f"error: no answer from the updater within {timeout:.0f} s")


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    import serial  # pyserial

    image = open(sys.argv[2], "rb").read()
    if len(image) < 1024 or image[0] != 0xE9:
        raise SystemExit("error: not an ESP app image")
    sha = hashlib.sha256(image).hexdigest()
    # The default open keeps DTR and RTS as they are: no reset of the S3.
    port = serial.Serial(sys.argv[1], 115200, timeout=0.2)
    port.reset_input_buffer()
    port.write(f"UPLOAD {len(image)} {sha}\n".encode())
    ready = answer(port, 10)
    if not ready.startswith("READY"):
        raise SystemExit(f"error: {ready}")
    step = 4096
    for at in range(0, len(image), step):
        port.write(image[at:at + step])
        print(f"\r{min(at + step, len(image)) * 100 // len(image)} %", end="", file=sys.stderr)
    print(file=sys.stderr)
    result = answer(port, 60)
    print(result)
    return 0 if result.startswith("OK") else 1


if __name__ == "__main__":
    sys.exit(main())
