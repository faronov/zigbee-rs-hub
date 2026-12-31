#!/usr/bin/env python3
"""Regenerate the web UI screenshots in docs/images/ui/ (README, docs).

The hub is fully simulated: the Linux daemon (firmware/linux) with
`--radio sim --sim-demo` (the simulated zigbee-rs NCP and the ten devices of
a demo home), a fresh data directory under target/screenshots/, an empty
configuration file (no /etc config, no ZRH_* environment), bound to
127.0.0.1 with a random API token. Nothing comes from a real hub, network or
Home Assistant.

What the script sets up, and what it changes in the page:

- the simulator's random network is replaced by a restored backup with fake
  values: PAN ID 0x1A2B, extended PAN ID 0011223344556677, network key
  00112233445566778899aabbccddeeff (the channel and the IEEE addresses are
  the simulator's constants);
- the devices get names ("Living room light", "Front door", ...); their
  values and signal levels are the simulator's (crates/hub-host/src/
  simdev_demo.rs), their pictures the ones the page loads from
  zigbee2mqtt.io (the script waits for them);
- map.png: the simulated NCP answers no Mgmt_Lqi, so the page gets a fixed
  demo topology for `network/topology` (WebSocket route below), cropped to
  the map;
- firmware.png: the page gets a fixed `firmware/status` with one newer
  release; the rest of the
  Settings page is hidden with injected CSS;
- setup.png: the setup access point's page (web/setup.html) with a fixed
  `/setup/state`, before and after the hub joined "My Wi-Fi", in two phone
  frames.

Every page's text is checked before it is saved: no host name, user name,
home directory, local IP address, API token, today's date or the
simulator's random network values, and every device picture has loaded. The
PNGs are then reduced (pngquant and oxipng when installed, else Pillow's
256-colour palette).

    pip install playwright pillow && python3 -m playwright install chromium
    python3 tools/screenshots.py                    # cargo build, then capture
    python3 tools/screenshots.py --cargo "cargo +stable" --only devices,map

The browser and the hub can be on two machines: start the daemon on the
other one with the arguments above and `--token T`, forward its port with
`ssh -L`, then

    python3 tools/screenshots.py --hub-port 18080 --hub-token T
"""

from __future__ import annotations

import argparse
import base64
import datetime
import getpass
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
VIEW = {"width": 1000, "height": 700}
SCALE = 2  # device pixels per CSS pixel
MAX_BYTES = 250 * 1024

PAN = "1a2b"
EXT_PAN = "0011223344556677"
NWK_KEY = "00112233445566778899aabbccddeeff"
COORD = 0x0000
# simdev_demo.rs, in the order of the short addresses (0x1001 and up).
BULB, REMOTE, OUTLET, BLIND, CLIMATE, BUTTON, DOOR, MOTION, PLUG, LAMP = (
    "0ae214fffe100001",
    "0ae214fffe100002",
    "0ae214fffe100003",
    "0ae214fffe100004",
    "0a4b12fffe200001",
    "0a4b12fffe200002",
    "0a158d0001300001",
    "0a158d0001300002",
    "0a4c138001400001",
    "0a17880109500001",
)
NAMES = {
    BULB: "Living room light",
    REMOTE: "Living room remote",
    OUTLET: "Coffee machine",
    BLIND: "Bedroom blind",
    CLIMATE: "Bedroom climate",
    BUTTON: "Bedside button",
    DOOR: "Front door",
    MOTION: "Hallway motion",
    PLUG: "Washing machine",
    LAMP: "Desk lamp",
}
NWK = {ieee: 0x1001 + i for i, ieee in enumerate(NAMES)}
ROUTERS = {BULB, OUTLET, PLUG, LAMP}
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


class Hub:
    """The simulated Linux daemon."""

    proc = None

    def __init__(self, binary: Path | None, port: int, token: str | None = None):
        self.port = port
        self.token = token or secrets.token_hex(16)
        self.url = f"http://127.0.0.1:{port}/"
        if not binary:
            return  # it runs already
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
            "--sim-demo",
            "--data-dir",
            str(self.data),
            "--listen",
            "127.0.0.1",
            "--port",
            str(port),
            "--token",
            self.token,
            "--name",
            "zigbee-rs hub",
            "--ha-discovery",
            "false",
            "--matter",
            "false",
        ]
        self.log = open(WORK / "hub.log", "w")
        self.proc = subprocess.Popen(args, stdout=self.log, stderr=subprocess.STDOUT, env=env)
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
        if not self.proc:
            return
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


def prepare(page, hub: Hub, settle: int) -> dict:
    """The fake network, the names, some traffic; the values to keep out of the pictures."""
    page.goto(hub.url + "favicon.ico")
    (system,) = rpc(page, hub, ("hub/system", {}))
    if not str(system["ncp"]["fw"]).startswith("sim-ncp"):
        sys.exit("not a hub on the simulated radio: nothing changed")
    (backup,) = rpc(page, hub, ("network/backup", {}))
    random_net = {backup["pan_id"], backup["extended_pan_id"], backup["network_key"]["key"]} - {PAN, EXT_PAN, NWK_KEY}
    backup.update(pan_id=PAN, extended_pan_id=EXT_PAN)
    backup["network_key"]["key"] = NWK_KEY
    rpc(page, hub, ("network/restore", {"backup": backup, "force": True, "skip_backup": True}))
    # The catalog (downloaded by the hub) names the devices; without it they stay generic.
    for _ in range(120):
        (devs,) = rpc(page, hub, ("devices/list", {}))
        if len(devs) >= len(NAMES) and all(d.get("definition_model") for d in devs):
            break
        time.sleep(1)
    else:
        log("warning: not every device has its catalog definition (no Internet?)")
    rpc(page, hub, *[("devices/update", {"device": "zb:" + i, "name": n}) for i, n in NAMES.items()])
    rpc(
        page,
        hub,
        *[("entities/command", {"uid": f"zb:{i}:1:light", "command": "turn_on"}) for i in (BULB, LAMP)],
        ("entities/command", {"uid": f"zb:{PLUG}:1:switch", "command": "turn_on"}),
        ("entities/command", {"uid": f"zb:{OUTLET}:1:switch", "command": "turn_off"}),
    )
    # Three reports or button presses of every device, read with its definition.
    time.sleep(settle)
    return {"random": random_net}


def topology(now: float) -> dict:
    """A demo map: two routers at the coordinator, two more behind them, the end devices around."""
    nodes = [{"nwk": COORD, "ieee": "020100000000515a", "type": "coordinator", "scanned": True, "origin": "active"}]
    for i, n in NWK.items():
        nodes.append(
            {
                "nwk": n,
                "ieee": i,
                "type": "router" if i in ROUTERS else "end_device",
                "device": "zb:" + i,
                "name": NAMES[i],
                "scanned": i in ROUTERS,
                "origin": "active",
            }
        )
    links = []

    def link(a, b, *lqi):
        """How `a` hears `b`, then how `b` hears `a` (not for an end device: it is not asked)."""
        rel = "sibling" if len(lqi) == 2 else "child"
        for (x, y), q in zip(((a, b), (b, a)), lqi):
            links.append({"source": x, "target": y, "lqi": q, "relationship": rel, "depth": None, "origin": "active"})

    link(COORD, NWK[LAMP], 196, 196)
    link(COORD, NWK[BULB], 236, 236)
    for a, b, *lqi in (
        (BULB, LAMP, 158, 163),
        (BULB, OUTLET, 212, 205),
        (BULB, REMOTE, 222),
        (BULB, BLIND, 122),
        (BULB, MOTION, 184),
        (LAMP, PLUG, 104, 98),
        (LAMP, BUTTON, 143),
        (LAMP, CLIMATE, 207),
        (LAMP, DOOR, 62),
    ):
        link(NWK[a], NWK[b], *lqi)
    return {"time": now - 40, "duration_ms": 6400, "nodes": nodes, "links": links, "routes": [], "notes": []}


def next_patch(version: str) -> str:
    head, _, patch = version.rpartition(".")
    return f"{head}.{int(patch) + 1}"


def firmware_status(version: str) -> dict:
    return {
        "version": version,
        "allowed": True,
        "online": True,
        "latest": {"tag": "hub-v" + next_patch(version), "newer": True, "signature": "verified"},
        "job": None,
    }


def mock_ws(context, mocks: dict, maintenance_add=()):
    """Answers the requests in `mocks` (type -> result) in the page; passes the rest to the hub."""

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
            ws.send(json.dumps(j) if changed else m)

        ws.on_message(from_page)
        server.on_message(from_hub)

    context.route_web_socket(re.compile(r".*/api$"), handler)


def leak_check(name: str, text: str, hub: Hub, extra: set[str]):
    """Refuses a page that shows anything of this machine or the run."""
    banned = {socket.gethostname(), socket.gethostname().split(".")[0], getpass.getuser(), str(Path.home()), hub.token}
    banned |= {"/home/", "/Users/"} | {x for x in extra if x}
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


# One card alone, without the menu and the header.
CARD_CSS = """#tabs,header{display:none!important} body.in{padding:0} main{max-width:none;padding:0}
.card{zoom:ZOOM;border:0!important;border-radius:0!important;padding:1em 1.2em!important}"""
# The map: the drawing is cut to its nodes, the explanation and the table are left out.
MAP_CSS = CARD_CSS.replace("ZOOM", "1") + "[data-tab=map] p,#mpd,#mpl{display:none!important}"
MAP_FIT = """() => {
  const s = document.querySelector("#mp svg"), b = s.getBBox(), m = 12;
  s.setAttribute("viewBox", [b.x - m, b.y - m, b.width + 2 * m, b.height + 2 * m].join(" "));
  s.style.height = "610px";
}"""


def pictures_loaded(page):
    """Every device picture is there, none is the placeholder icon."""
    page.wait_for_function(
        """() => [...document.querySelectorAll("img.pic")].filter(i => i.offsetParent).every(i => {
             i.loading = "eager"; return i.dataset.u && i.complete && i.naturalWidth })""",
        timeout=60000,
    )


def capture(args, hub: Hub, out: Path):
    from playwright.sync_api import sync_playwright

    only = set(args.only.split(",")) if args.only else set(SHOTS)
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        opts = {
            "viewport": VIEW,
            "device_scale_factor": SCALE,
            "color_scheme": "light",
            "locale": "en-US",
            "timezone_id": "UTC",
            "reduced_motion": "reduce",
        }
        boot = browser.new_context(**opts)
        state = prepare(boot.new_page(), hub, args.settle)
        boot.close()
        version = sdk_version("firmware/hub/sdkconfig.defaults").rsplit("-", 1)[-1]
        login = f"localStorage.setItem('zrhToken', {json.dumps(hub.token)});"

        def session(mocks=None, add=()):
            ctx = browser.new_context(**opts)
            ctx.add_init_script(login)
            mock_ws(ctx, mocks or {}, add)
            page = ctx.new_page()
            page.goto(hub.url)
            page.wait_for_selector("text=connected")
            page.wait_for_load_state("networkidle")
            return ctx, page

        def save(page, name, last, top=None, pad=0):
            """The window scrolled to `top`; down to the last `last` that fits it."""
            # A tall window rather than a full-page shot: the sidebar and the header stay as on screen.
            page.set_viewport_size({"width": VIEW["width"], "height": 2400})
            pictures_loaded(page)
            leak_check(name, page.inner_text("body"), hub, state["random"])
            if top:
                # Room below, so that the page scrolls that far.
                page.add_style_tag(content="body{padding-bottom:2400px}")
            page.evaluate(
                "s => scrollTo(0, s ? document.querySelector(s).getBoundingClientRect().top + scrollY - 60 : 0)", top
            )
            page.wait_for_timeout(500)
            height = page.evaluate(
                """([s, h, pad]) => Math.ceil(Math.max(...[...document.querySelectorAll(s)]
                     .map(e => e.getBoundingClientRect().bottom + pad).filter(b => b <= h)))""",
                [last, VIEW["height"], pad],
            )
            path = out / f"{name}.png"
            page.screenshot(path=str(path), clip={"x": 0, "y": 0, "width": VIEW["width"], "height": height})
            page.set_viewport_size(VIEW)
            shrink(path)

        def go(page, route, wait=2000):
            page.goto(hub.url + route)
            page.wait_for_load_state("networkidle")
            page.wait_for_timeout(wait)

        ctx, page = session()
        if "devices" in only:
            go(page, "#/devices")
            save(page, "devices", "#devs > .dev", top="section:has(> .row #nd)", pad=14)
        if "device" in only:
            go(page, f"#/device/zb:{PLUG}")
            save(page, "device", "main .tab:not(.hide) .ents li")
        if "health" in only:
            go(page, "#/health")
            for label in ("Refresh", "Scan channels"):
                b = page.get_by_role("button", name=label)
                if b.count():
                    b.first.click()
            page.wait_for_timeout(15000)
            save(page, "health", "main .tab:not(.hide) tr")
        ctx.close()

        if "map" in only:
            ctx, page = session({"network/topology": topology(time.time())})
            go(page, "#/map", 3000)
            page.add_style_tag(content=MAP_CSS)
            page.evaluate(MAP_FIT)
            save(page, "map", "#mp svg")
            ctx.close()

        if "firmware" in only:
            ctx, page = session({"firmware/status": firmware_status(version)}, ("firmware",))
            go(page, "#/settings")
            page.add_style_tag(
                content=CARD_CSS.replace("ZOOM", "1.6")
                + "[data-tab=settings] > section.card:not(:has(#gfw)){display:none!important}"
            )
            page.wait_for_selector("#gfi:not(.hide)")
            page.wait_for_timeout(500)
            save(page, "firmware", "section.card:has(#gfw)")
            ctx.close()

        if "setup" in only:
            setup_capture(browser, hub, out)
        browser.close()


# The upper part of two phones; the page is cut below its Wi-Fi card.
PHONES = """<!doctype html><style>
body{margin:0;height:HEIGHTpx;overflow:hidden;display:flex;justify-content:center;gap:60px;
 background:linear-gradient(160deg,#d5e0f2,#f4f5f7)}
div{margin-top:44px;border:10px solid #1d2228;border-bottom:0;border-radius:44px 44px 0 0;overflow:hidden;
 box-shadow:0 14px 34px #1d222840}
img{display:block;width:400px}</style>
<div><img src="data:image/png;base64,FIRST"></div><div><img src="data:image/png;base64,SECOND"></div>"""


def setup_capture(browser, hub: Hub, out: Path):
    html = (ROOT / "crates/hub-web/web/setup.html").read_text()
    ap = {"ssid": "zrh-thread-br-5566", "ip": "192.0.2.1"}
    before = {
        "wifi": {"state": "setup", "setup_ap": ap},
        "version": sdk_version("firmware/hub/sdkconfig.defaults"),
        "board": "Hub",
        "press": "the hub's button",
        "ethernet": False,
        "networks": [["My Wi-Fi", -48, False], ["My guests", -61, False], ["Neighbour", -74, False]],
        "proof": "none",
    }
    joined = {"state": "up", "ssid": "My Wi-Fi", "ip": "192.0.2.40", "setup_ap": ap}
    after = {**before, "wifi": joined, "closes_s": 118}

    def phone(state: dict) -> str:
        ctx = browser.new_context(
            viewport={"width": 390, "height": 600}, device_scale_factor=SCALE, color_scheme="light", locale="en-US"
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
        if state is before:
            page.select_option("#l", "My Wi-Fi")
            page.fill("#p", "password")
        page.wait_for_timeout(500)
        leak_check("setup", page.inner_text("body"), hub, set())
        cut = {"x": 0, "y": 0, "width": 390, "height": 495}
        png = base64.b64encode(page.screenshot(clip=cut)).decode()
        ctx.close()
        return png

    height = 44 + 10 + 495 * 400 // 390
    ctx = browser.new_context(viewport={**VIEW, "height": height}, device_scale_factor=SCALE)
    page = ctx.new_page()
    phones = PHONES.replace("HEIGHT", str(height)).replace("FIRST", phone(before)).replace("SECOND", phone(after))
    page.set_content(phones)
    page.wait_for_timeout(300)
    path = out / "setup.png"
    page.screenshot(path=str(path))
    shrink(path)
    ctx.close()


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--cargo", default=os.environ.get("CARGO", "cargo"), help='the cargo command, e.g. "cargo +stable"')
    ap.add_argument("--bin", type=Path, help="a built zigbee-rs-hub (skips cargo build)")
    ap.add_argument("--port", type=int, default=18080)
    ap.add_argument("--hub-port", type=int, help="a simulated hub that runs already, on this port of 127.0.0.1")
    ap.add_argument("--hub-token", help="its API token")
    ap.add_argument("--settle", type=int, default=280, help="seconds for three reports of every device (default 280)")
    ap.add_argument("--out", type=Path, default=OUT)
    ap.add_argument("--only", help=f"comma-separated: {','.join(SHOTS)}")
    args = ap.parse_args()
    args.out = args.out.resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    args.out.mkdir(parents=True, exist_ok=True)
    if args.hub_port:
        return capture(args, Hub(None, args.hub_port, args.hub_token), args.out)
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
