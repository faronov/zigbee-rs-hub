// The Restore card's upload (`upload` in web/index.html): every request
// fits the hub's largest frame (WS_MAX_FRAME, 16 KiB) in bytes, all records
// arrive once and in order, and one too big for a frame is refused before
// anything is sent. Run by tools/ci/hub-devices.sh.
import assert from "node:assert";
import fs from "node:fs";

const html = fs.readFileSync(new URL("../web/index.html", import.meta.url), "utf8");
const cut = (from, to) => {
  const i = html.indexOf(from);
  const j = html.indexOf(to, i);
  assert(i >= 0 && j > i, from);
  return html.slice(i, j + to.length);
};
const MAX = 16384;
let sent = [];
const call = async (type, p) => {
  const text = JSON.stringify({ id: 4294967295, type, ...p });
  assert(Buffer.byteLength(text) <= MAX, "a request of " + Buffer.byteLength(text) + " bytes");
  sent.push(JSON.parse(text));
};
const upload = new Function("call", cut("const zrs=", ";\n") + cut("async function upload", "return r}") + ";return upload")(call);

const list = (n, x) => [...Array(n).keys()].map(id => ({ id, x }));
const file = (devices, groups, gp_bindings) => ({ devices, metadata: { internal: { zigbee_rs: { groups, gp_bindings } } } });
const LONG = "y".repeat(300);
const CYRILLIC = "я".repeat(300); // two bytes a letter
for (const f of [
  file([], [], []),
  file(list(1, LONG), [], []),
  file(list(200, LONG), list(40, LONG), list(64, LONG)),
  file([], list(60, CYRILLIC), list(64, CYRILLIC)),
  file([], list(3, "я".repeat(7900)), undefined),
]) {
  sent = [];
  const before = structuredClone(f);
  await upload(f, { force: true });
  assert.deepEqual(f, before, "the file is changed");
  const z = f.metadata.internal.zigbee_rs;
  for (const [k, want] of [["devices", f.devices], ["groups", z.groups], ["gp_bindings", z.gp_bindings]])
    assert.deepEqual(sent.flatMap(s => s[k] || []), want || []);
  assert(sent[0].backup && sent.every((s, i) => s.more === i < sent.length - 1));
}
sent = [];
await assert.rejects(upload(file([], [...list(5, ""), { id: 9, x: "я".repeat(8200) }], []), {}), /groups/);
assert.equal(sent.length, 0);
console.log("upload: ok");
