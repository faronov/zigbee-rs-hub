**English** | [Русский](README.ru.md)

# ZRHP version-skew suite

The hub's ZRHP host (`crates/hub-ncp`: the host core and its coordinator
backend) against the zigbee-rs NCP of each pinned revision, end to end over
the wire. CI runs it on every push and pull request (`ci.yml`, job *ZRHP
version skew*); a release reports the result of its commit's run
(`tools/release-gates.py`, the compatibility passport).

## What runs

**The NCP side is the NCP's own code**, built from the pinned zigbee-rs
revision with that revision's `apps/ncp-coordinator/Cargo.lock`: the ZRHP
link and dispatcher (`ncp_coordinator_app::Ncp`), its coordinator port
(`TcPort`) and the Trust Center coordinator (`router_app`), on zigbee-mac's
mock MAC, composed as the revision's own host simulator
(`apps/ncp-coordinator/examples/ncp_sim.rs`) does, one process per NCP on
stdin/stdout. [`ncp/src/main.rs`](ncp/src/main.rs) adds two things outside
the NCP: the stack is stepped as the products' loop steps it (so deferred
confirms, Trust Center decisions and the concentrator run), and a scripted
neighbourhood: once the host opens joining a router associates and announces
itself, then Route Records of an end device behind it arrive, alternating
between two paths. The pinned code is not linked into the hub: the two sides
keep their own `zigbee-zrhp`, as a hub and an NCP of different releases do.

**The host side is the hub's own code** at the commit under test:
[`crates/hub-ncp/tests/zrhp_skew.rs`](../../crates/hub-ncp/tests/zrhp_skew.rs)
starts `Hub` and `ZrhpCoordinator` on the process's pipes and checks what
the engine sees (`hub_coord` events and terminals) and what crossed the link.

| Scenario | Checks |
|---|---|
| `negotiation` | protocol major 1; the NCP negotiates the capabilities its pin `expect`s; the host opts in to child-poll and Route Record events only when the NCP offers them |
| `route_records` | a network forms, the router joins and is authorized; Route Records reach the host as `EVT_ROUTE_RECORD` only when both sides opted in (capability bit 26, `host_caps` bit 5), never otherwise; with bit 26 the concentrator counted them (the check is not vacuous) |
| `install_codes` | without install keys (bit 27) an install code and install-code-only joining are refused and joining stays closed; with them the code is taken and joining opens to install codes only |
| `one_terminal_per_request` | unicasts with and without APS ACK, a broadcast, a groupcast, an unknown destination: exactly one terminal each; an acknowledged unicast the router never ACKs is never `Delivered` |
| `resumed_connection` | the host restarts on the stored network while the NCP keeps running: owned again, same PAN/extended PAN, no forming, requests flow |
| `session_reset_mid_operation` | requests in flight across a host link resynchronisation, then across an NCP power cycle (the process killed and started factory-new): exactly one terminal each; afterwards the hub reports the network `Lost` (or owns the same one) and never forms another on its own |

Expectations follow the negotiated capabilities, not version numbers: when
the hub starts opting in to Route Record events, the same scenario expects
them from an NCP with bit 26 and still none from one without. A scenario
that did not run (an earlier step failed) is reported as *not run* and fails
the job; it is never shown as passed.

Not covered: an NCP reboot that keeps its NV (the mock stores live in RAM:
a restarted process is a replaced NCP), radio timing, hardware transports.
Results here are *simulated* evidence in the compatibility passport, not
hardware qualification.

## Pins

[`pins.json`](pins.json): the previous NCP release (`ncp-v0.1.15`) and the
current candidate (`master`), each a full commit SHA. A pin naming a tag
must still resolve to its SHA (`build-ncps.py` fails otherwise); a branch
pin that has moved on is a note, and the suite keeps running the pinned
SHA. Move `master` forward (and add the next release as `previous`) in a
pull request, so the change in NCP behaviour shows up in review.

## Running it

```sh
tools/zrhp-skew/build-ncps.py          # target/zrhp-skew/bin/<label>-<rev12>, ncps.json
ZRHP_SKEW_NCPS=target/zrhp-skew/ncps.json \
  cargo test -p hub-ncp --test zrhp_skew -- --ignored --nocapture
tools/zrhp-skew/report.py target/zrhp-skew/report.json
```

An NCP change under review: `build-ncps.py --stack pr=../zigbee-rs` also
builds a local zigbee-rs checkout (its HEAD) and runs the suite against it.
Binaries are rebuilt only when a pin, the harness or the toolchain changes
(`<binary>.inputs`); CI caches `target/zrhp-skew/{bin,target}`. Each NCP's
stderr is kept as `target/zrhp-skew/<label>.log`; `ZRHP_SKEW_NCP_LOG=info`
adds the NCP stack's own log to it.
