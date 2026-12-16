#!/usr/bin/env python3
"""Regenerate the web UI screenshots in docs/images/ui/ (README, docs).

The hub runs locally, fully simulated: the Linux daemon (firmware/linux)
with `--radio sim --sim-z2m-devices --sim-ts011f` (the simulated zigbee-rs
NCP and five simulated devices), a fresh data directory under
target/screenshots/, an empty configuration file (no /etc config, no ZRH_*
environment), bound to 127.0.0.1 with a random API token. Nothing comes
from a real hub, network or Home Assistant.

What the script sets up, and what it changes in the page:

- the simulator's random network is replaced by a restored backup with fake
  values: PAN ID 0x1A2B, extended PAN ID 0011223344556677, network key
  00112233445566778899aabbccddeeff (channel 15 and the IEEE addresses are
  the simulator's constants: coordinator 020100000000515a, devices
  00158d000100000x and a4c1380000000001);
- the devices get generic names ("Living room light", "Kitchen plug", ...)
  and a few commands, so the routers have been heard;
- the simulated TS011F plug's metering (the simulator's test values, 120 A
  and 1234 kWh) is replaced in the page by plausible demo values
  (`DEMO_STATES`: 0.42 A, 92 W, 12.3 kWh, 231 V) in every screen;
- map.png: the simulated NCP answers no Mgmt_Lqi, so the page gets a fixed
  demo topology for `network/topology` (WebSocket route below);
- firmware.png: the Linux daemon has no `firmware/*` (its package updates
  it), so the page is told it is an ESP32-S3 hub (Thread BR board, the
  updater layout) and gets a fixed `firmware/status` and releases.json;
  the other Settings cards are hidden with injected CSS;
- setup.png: the setup access point's page (web/setup.html) with a fixed
  `/setup/state` (Wi-Fi networks "demo", "demo-iot", "demo-guest").

Every page's text is checked before it is saved: no host name, user name,
home directory, local IP address, API token, today's date or the
simulator's random network values. The PNGs are then reduced (pngquant and
oxipng when installed, else Pillow's 256-colour palette).

    pip install playwright pillow && python3 -m playwright install chromium
    python3 tools/screenshots.py                    # cargo build, then capture
    python3 tools/screenshots.py --cargo "cargo +stable" --only devices,map
"""

from __future__ import annotations

import argparse
import base64
import datetime
import getpass
import hashlib
import json
import os
import re
import secrets
import shlex
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "target" / "screenshots"
OUT = ROOT / "docs" / "images" / "ui"
VIEW = {"width": 1280, "height": 800}
MAX_BYTES = 150 * 1024

PAN = "1a2b"
EXT_PAN = "0011223344556677"
NWK_KEY = "00112233445566778899aabbccddeeff"
COORD = 0x0000
LIGHT, SENSOR, PLUG, REMOTE, TS011F = (
    "00158d0001000002",
    "00158d0001000001",
    "00158d0001000003",
    "00158d0001000004",
    "a4c1380000000001",
)
NAMES = {
    LIGHT: "Living room light",
    SENSOR: "Bedroom climate",
    PLUG: "Kitchen plug",
    REMOTE: "Hallway remote",
    TS011F: "Washing machine plug",
}
# Entity states the page shows instead of the simulator's (its fixtures stay as the tests need them).
DEMO_STATES = {
    f"zb:{TS011F}:1:current": 0.42,
    f"zb:{TS011F}:1:power": 92.0,
    f"zb:{TS011F}:1:energy": 12.3,
    f"zb:{TS011F}:1:voltage": 231.0,
}
SHOTS = ["devices", "device", "map", "health", "firmware", "setup"]

# The browser side of the API: one session, requests in turn.
RPC_JS = """async ([url, token, reqs]) => {
  const ws = new WebSocket(url), out = [];
  const next = () => new Promise((ok, no) => {
    ws.onmessage = e => ok(JSON.parse(e.data)); ws.onerror = () => no(Error("ws error"));
  });
  await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = () => no(Error("no connection")) });
  let m = await next();
  ws.send(JSON.stringify({type: "auth", token}));
  m = await next();
  if (m.type != "auth_ok") throw Error("auth: " + JSON.stringify(m));
  let id = 0;
  for (const [type, params] of reqs) {
    ws.send(JSON.stringify(Object.assign({id: ++id, type}, params || {})));
    do m = await next(); while (m.id != id);
    out.push(m);
  }
  ws.close();
  return out;
}"""


def log(*a):
    print("screenshots:", *a, flush=True)


def sdk_version(path: str) -> str:
    text = (ROOT / path).read_text()
    return re.search(r'CONFIG_APP_PROJECT_VER="([^"]+)"', text).group(1)


def release_key_ids() -> list[str]:
    """keys/release-manifest-*.pub.pem: SHA-256 of the raw key, 8 bytes (docs/release-signing.md)."""
    ids = []
    for pem in sorted((ROOT / "keys").glob("release-manifest-ed25519*.pub.pem")):
        der = base64.b64decode("".join(l for l in pem.read_text().splitlines() if "-----" not in l))
        ids.append(hashlib.sha256(der[-32:]).hexdigest()[:16])
    return ids


class Hub:
    """The simulated Linux daemon."""

    def __init__(self, binary: Path, port: int):
        self.port = port
        self.token = secrets.token_hex(16)
        self.data = WORK / "data"
        shutil.rmtree(self.data, ignore_errors=True)
        self.data.mkdir(parents=True)
        config = WORK / "config.toml"
        config.write_text("# tools/screenshots.py: everything on the command line\n")
        env = {k: v for k, v in os.environ.items() if not k.startswith("ZRH_")}
        args = [
            str(binary),
            "--config",
            str(config),
            "--radio",
            "sim",
            "--sim-z2m-devices",
            "--sim-ts011f",
            "--data-dir",
            str(self.data),
            "--listen",
            "127.0.0.1",
            "--port",
            str(port),
            "--token",
            self.token,
            "--name",
            "zigbee-rs-hub demo",
            "--ha-discovery",
            "false",
        ]
        self.log = open(WORK / "hub.log", "w")
        self.proc = subprocess.Popen(args, stdout=self.log, stderr=subprocess.STDOUT, env=env)
        self.url = f"http://127.0.0.1:{port}/"
        for _ in range(100):
            if self.proc.poll() is not None:
                sys.exit(f"the hub exited ({self.proc.returncode}); see {WORK / 'hub.log'}")
            try:
                socket.create_connection(("127.0.0.1", port), 0.2).close()
                return
            except OSError:
                time.sleep(0.2)
        sys.exit("the hub does not listen")

    def stop(self):
        self.proc.terminate()
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        self.log.close()


def rpc(page, hub: Hub, *reqs):
    res = page.evaluate(RPC_JS, [f"ws://127.0.0.1:{hub.port}/api", hub.token, [list(r) for r in reqs]])
    for (t, _), r in zip(reqs, res):
        if not r.get("success"):
            sys.exit(f"{t}: {json.dumps(r)}")
    return [r["result"] for r in res]


def prepare(page, hub: Hub) -> dict:
    """The fake network, the names, some traffic; the values to keep out of the pictures."""
    page.goto(hub.url + "favicon.ico")
    (backup,) = rpc(page, hub, ("network/backup", {}))
    random_net = {backup["pan_id"], backup["extended_pan_id"], backup["network_key"]["key"]}
    backup.update(pan_id=PAN, extended_pan_id=EXT_PAN)
    backup["network_key"]["key"] = NWK_KEY
    rpc(page, hub, ("network/restore", {"backup": backup, "force": True, "skip_backup": True}))
    # The catalog (downloaded by the hub) names the devices; without it they stay generic.
    for _ in range(120):
        (devs,) = rpc(page, hub, ("devices/list", {}))
        if len(devs) >= 5 and all(d.get("definition_model") for d in devs):
            break
        time.sleep(1)
    else:
        log("warning: not every device has its catalog definition (no Internet?)")
    rpc(page, hub, *[("devices/update", {"device": "zb:" + i, "name": n}) for i, n in NAMES.items()])
    rpc(
        page,
        hub,
        ("entities/command", {"uid": f"zb:{LIGHT}:1:light", "command": "turn_on", "params": {"brightness": 200}}),
        ("entities/command", {"uid": f"zb:{PLUG}:1:switch", "command": "turn_on"}),
        ("entities/command", {"uid": f"zb:{TS011F}:1:switch", "command": "turn_on"}),
    )
    time.sleep(2)
    return {"random": random_net}


def topology(now: float) -> dict:
    """A demo map: three routers around the coordinator, two end devices behind them."""
    nwk = {LIGHT: 0x1002, SENSOR: 0x1001, PLUG: 0x1003, REMOTE: 0x1004, TS011F: 0x1005}
    kind = {LIGHT: "router", PLUG: "router", TS011F: "router", SENSOR: "end_device", REMOTE: "end_device"}
    nodes = [{"nwk": COORD, "ieee": "020100000000515a", "type": "coordinator", "scanned": True, "origin": "active"}]
    for i, n in nwk.items():
        nodes.append(
            {
                "nwk": n,
                "ieee": i,
                "type": kind[i],
                "device": "zb:" + i,
                "name": NAMES[i],
                "scanned": kind[i] == "router",
                "origin": "active",
            }
        )

    def link(a, b, lqi, rel):
        return {"source": a, "target": b, "lqi": lqi, "relationship": rel, "depth": None, "origin": "active"}

    links = [
        link(COORD, 0x1002, 228, "child"),
        link(0x1002, COORD, 224, "parent"),
        link(COORD, 0x1003, 190, "child"),
        link(0x1003, COORD, 186, "parent"),
        link(COORD, 0x1005, 132, "sibling"),
        link(0x1005, COORD, 118, "sibling"),
        link(0x1002, 0x1003, 168, "sibling"),
        link(0x1003, 0x1002, 171, "sibling"),
        link(0x1002, 0x1005, 96, "sibling"),
        link(0x1005, 0x1002, 104, "sibling"),
        link(0x1002, 0x1001, 205, "child"),
        link(0x1003, 0x1004, 162, "child"),
    ]
    return {"time": now - 40, "duration_ms": 6400, "nodes": nodes, "links": links, "routes": [], "notes": []}


def firmware_status() -> dict:
    keys = release_key_ids()
    return {
        "method": "safeboot",
        "running": "app",
        "version": sdk_version("firmware/hub/sdkconfig.defaults"),
        "trial": "confirmed",
        "board": "thread-br-s3-hub-8mb",
        "safeboot": sdk_version("firmware/safeboot/sdkconfig.defaults"),
        "trust": {
            "release_keys": keys,
            "updater_keys": keys,
            "updater_marker": True,
            "updater": "keyed",
            "reflash": False,
        },
        "last_good_board": "thread-br-s3-hub-8mb",
        "last_good": sdk_version("firmware/hub/sdkconfig.defaults").rsplit("-", 1)[-1],
        "last_update": None,
    }


def releases(version: str) -> dict:
    app = {"role": "app", "name": "tbr-hub-8mb.bin", "size": 1}
    board = {"id": "thread-br-s3-hub-8mb", "files": [app]}
    rel = {"tag": "hub-v" + version, "version": version, "prerelease": False, "boards": [board]}
    return {"products": [{"product": "zigbee-rs-hub", "releases": [rel]}]}


def demo_states(v) -> int:
    """`DEMO_STATES` over every entity state in a message from the hub (results and events): how many it set."""
    if isinstance(v, list):
        return sum(demo_states(x) for x in v)
    if not isinstance(v, dict):
        return 0
    hit = int(v.get("uid") in DEMO_STATES and "state" in v)
    if hit:
        v["state"] = DEMO_STATES[v["uid"]]
    return hit + sum(demo_states(x) for x in v.values())


def mock_ws(context, mocks: dict, maintenance_add=()):
    """Answers the requests in `mocks` (type -> result) in the page, shows `DEMO_STATES`; passes the rest to the hub."""

    def handler(ws):
        server = ws.connect_to_server()
        info_ids = set()

        def from_page(m):
            j = json.loads(m) if isinstance(m, str) else None
            if j and j.get("type") in mocks and "id" in j:
                ws.send(json.dumps({"id": j["id"], "type": "result", "success": True, "result": mocks[j["type"]]}))
                return
            if j and j.get("type") == "hub/info":
                info_ids.add(j.get("id"))
            server.send(m)

        def from_hub(m):
            if not isinstance(m, str):
                return ws.send(m)
            j, changed = json.loads(m), False
            if maintenance_add and j.get("id") in info_ids and isinstance(j.get("result"), dict):
                j["result"]["maintenance"] = list(j["result"].get("maintenance", [])) + list(maintenance_add)
                changed = True
            if TS011F in m and demo_states(j):
                changed = True
            ws.send(json.dumps(j) if changed else m)

        ws.on_message(from_page)
        server.on_message(from_hub)

    context.route_web_socket(re.compile(r".*/api$"), handler)


def leak_check(name: str, text: str, hub: Hub, extra: set[str]):
    """Refuses a page that shows anything of this machine or the run."""
    banned = {socket.gethostname(), socket.gethostname().split(".")[0], getpass.getuser(), str(Path.home()), hub.token}
    banned |= {x for x in extra if x}
    try:
        banned.add(socket.gethostbyname(socket.gethostname()))
    except OSError:
        pass
    today = datetime.date.today()
    banned |= {today.isoformat(), today.strftime("%d.%m.%Y"), today.strftime("%b %-d, %Y")}
    low = text.lower()
    found = sorted(b for b in banned if len(b) >= 4 and b.lower() in low)
    ips = [ip for ip in re.findall(r"\b\d{1,3}(?:\.\d{1,3}){3}\b", text) if not ip.startswith(("192.0.2.", "127."))]
    if found or ips:
        sys.exit(f"{name}: the page shows {found + ips}; not saved")


def shrink(path: Path):
    """pngquant + oxipng when installed, else Pillow's adaptive palette."""
    if shutil.which("pngquant"):
        subprocess.run(
            [
                "pngquant",
                "--force",
                "--skip-if-larger",
                "--strip",
                "--quality",
                "70-95",
                "--output",
                str(path),
                str(path),
            ],
            check=False,
        )
    else:
        from PIL import Image

        img = Image.open(path).convert("RGB")
        img.quantize(colors=256, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE).save(path, optimize=True)
    if shutil.which("oxipng"):
        subprocess.run(["oxipng", "-q", "-o", "4", "--strip", "safe", str(path)], check=False)
    size = path.stat().st_size
    log(f"{path}: {size // 1024} KiB")
    if size > MAX_BYTES:
        log(f"warning: {path.name} is over {MAX_BYTES // 1024} KiB")


def bottom(page, selector: str) -> int:
    return int(
        page.eval_on_selector_all(
            selector, "els => Math.max(...els.map(e => e.getBoundingClientRect().bottom + scrollY))"
        )
    )


def capture(args, hub: Hub, out: Path):
    from playwright.sync_api import sync_playwright

    only = set(args.only.split(",")) if args.only else set(SHOTS)
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        opts = {
            "viewport": VIEW,
            "color_scheme": "light",
            "locale": "en-US",
            "timezone_id": "UTC",
            "reduced_motion": "reduce",
        }
        boot = browser.new_context(**opts)
        state = prepare(boot.new_page(), hub)
        boot.close()
        version = sdk_version("firmware/hub/sdkconfig.defaults").rsplit("-", 1)[-1]
        login = f"localStorage.setItem('zrhToken', {json.dumps(hub.token)}); localStorage.setItem('zrhPics', '0');"

        def session(mocks=None, add=()):
            ctx = browser.new_context(**opts)
            ctx.add_init_script(login)
            mock_ws(ctx, mocks or {}, add)
            page = ctx.new_page()
            page.goto(hub.url)
            page.wait_for_selector("text=connected")
            page.wait_for_load_state("networkidle")
            return ctx, page

        def save(page, name, height=None):
            leak_check(name, page.inner_text("body"), hub, state["random"])
            path = out / f"{name}.png"
            # A taller window rather than a full-page shot: the sidebar and the header stay as on screen.
            page.set_viewport_size({"width": VIEW["width"], "height": height or VIEW["height"]})
            page.evaluate("scrollTo(0, 0)")
            page.wait_for_timeout(500)
            page.screenshot(path=str(path))
            page.set_viewport_size(VIEW)
            shrink(path)

        def go(page, route, wait=2000):
            page.goto(hub.url + route)
            page.wait_for_load_state("networkidle")
            page.wait_for_timeout(wait)

        ctx, page = session()
        if "devices" in only:
            go(page, "#/devices")
            save(page, "devices")
        if "device" in only:
            go(page, f"#/device/zb:{LIGHT}")
            save(page, "device", max(VIEW["height"] // 2, bottom(page, "main .tab:not(.hide) > *") + 16))
        if "health" in only:
            go(page, "#/health")
            for label in ("Refresh", "Scan channels"):
                b = page.get_by_role("button", name=label)
                if b.count():
                    b.first.click()
            page.wait_for_timeout(15000)
            save(page, "health", bottom(page, "main .tab:not(.hide) > *") + 16)
        ctx.close()

        if "map" in only:
            ctx, page = session({"network/topology": topology(time.time())})
            go(page, "#/map", 3000)
            save(page, "map", bottom(page, "main .tab:not(.hide) > *") + 16)
            ctx.close()

        if "firmware" in only:
            ctx, page = session({"firmware/status": firmware_status()}, ("firmware",))
            ctx.route(re.compile(r".*/releases\.json.*"), lambda r: r.fulfill(json=releases(version)))
            go(page, "#/settings")
            page.add_style_tag(content="[data-tab=settings] > section.card:not(:has(#gfw)){display:none!important}")
            page.click("#gfc")
            page.wait_for_selector("#gfo:not(:empty)")
            page.wait_for_timeout(500)
            save(page, "firmware", max(VIEW["height"] // 2, bottom(page, "#gfw") + 120))
            ctx.close()

        if "setup" in only:
            setup_capture(browser, hub, out, version)
        browser.close()


def setup_capture(browser, hub: Hub, out: Path, version: str):
    html = (ROOT / "crates/hub-web/web/setup.html").read_text()
    state = {
        "wifi": {"state": "setup", "setup_ap": {"ssid": "zrh-thread-br-5566", "ip": "192.0.2.1"}},
        "version": sdk_version("firmware/hub/sdkconfig.defaults"),
        "board": "Espressif Thread BR / Zigbee Gateway",
        "press": "the S3's BOOT button",
        "ethernet": False,
        "networks": [["demo", -48, False], ["demo-iot", -61, False], ["demo-guest", -74, True]],
        "proof": "none",
    }
    ctx = browser.new_context(
        viewport={"width": 420, "height": 860}, device_scale_factor=2, color_scheme="light", locale="en-US"
    )

    def route(r):
        if "/setup/state" in r.request.url:
            r.fulfill(json=state)
        elif r.request.url.rstrip("/").endswith("192.0.2.1"):
            r.fulfill(body=html, content_type="text/html")
        else:
            r.fulfill(status=404, body="")

    ctx.route("**/*", route)
    page = ctx.new_page()
    page.goto("http://192.0.2.1/")
    page.wait_for_selector("#l option:nth-child(2)", state="attached")
    page.select_option("#l", "demo")
    page.wait_for_timeout(500)
    leak_check("setup", page.inner_text("body"), hub, set())
    path = out / "setup.png"
    height = page.evaluate(
        "Math.ceil(Math.max(...[...document.body.children].filter(e => !e.hidden && e.tagName != 'SCRIPT').map(e => e.getBoundingClientRect().bottom))) + 24"
    )
    page.screenshot(path=str(path), clip={"x": 0, "y": 0, "width": 420, "height": height})
    shrink(path)
    ctx.close()


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--cargo", default=os.environ.get("CARGO", "cargo"), help='the cargo command, e.g. "cargo +stable"')
    ap.add_argument("--bin", type=Path, help="a built zigbee-rs-hub (skips cargo build)")
    ap.add_argument("--port", type=int, default=18080)
    ap.add_argument("--out", type=Path, default=OUT)
    ap.add_argument("--only", help=f"comma-separated: {','.join(SHOTS)}")
    args = ap.parse_args()
    args.out = args.out.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    args.out.mkdir(parents=True, exist_ok=True)
    binary = args.bin
    if not binary:
        subprocess.run([*shlex.split(args.cargo), "build", "-p", "zigbee-rs-hub"], cwd=ROOT, check=True)
        binary = ROOT / "target" / "debug" / "zigbee-rs-hub"
    hub = Hub(binary, args.port)
    try:
        capture(args, hub, args.out)
    finally:
        hub.stop()


if __name__ == "__main__":
    main()
