#!/usr/bin/env node
// The way in for the app: encrypted, paired, one port for all rooms. Talks to it like the app does.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, statSync } from "node:fs";
import { request } from "node:https";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { connect as tls } from "node:tls";
import { cleanUp, png, start } from "./client.mjs";

// The certificate is checked by its fingerprint, like in the app.
process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
process.removeAllListeners("warning");

const dir = mkdtempSync(join(tmpdir(), "konklave-app-")), one = mkdtempSync(join(tmpdir(), "konklave-app-one-")), two = mkdtempSync(join(tmpdir(), "konklave-app-two-"));
const freePort = () => new Promise((done) => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => done(port)); }); });
const until = async (what, check, seconds = 10) => {
  for (let i = 0; i < seconds * 50; i++) { const hit = await check(); if (hit) return hit; await new Promise((r) => setTimeout(r, 20)); }
  throw new Error(`Did not happen: ${what}`);
};
const port = await freePort();

function ask(method, path, { token, body, type = "application/json", headers = {} } = {}) {
  return new Promise((done, fail) => {
    const r = request({ host: "127.0.0.1", port, method, path, headers: { ...token && { authorization: `Bearer ${token}` }, ...body && { "content-type": type, "content-length": Buffer.byteLength(body) }, ...headers } }, (answer) => {
      const parts = [];
      answer.on("data", (d) => parts.push(d)).on("end", () => done({ status: answer.statusCode, type: answer.headers["content-type"], body: Buffer.concat(parts) }));
    });
    r.on("error", fail).end(body);
  });
}

function follow(path, token) {
  const ws = new WebSocket(`wss://127.0.0.1:${port}${path}`, { headers: { authorization: `Bearer ${token}` } });
  const it = { all: [], state: {}, records: new Map(), closed: false, opened: false, replies: new Map() };
  let last = 0;
  ws.onopen = () => { it.opened = true; };
  ws.onclose = () => { it.closed = true; };
  ws.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    it.all.push(m);
    if (m.type === "snapshot" || m.type === "state") Object.assign(it.state, m.state);
    if (m.type === "snapshot") m.records.forEach((r) => it.records.set(r.seq, r));
    if (m.type === "record") it.records.set(m.record.seq, m.record);
    if (m.type === "reply") it.replies.get(m.request)?.(m.error);
  };
  it.send = (command) => new Promise((done) => { it.replies.set(++last, done); ws.send(JSON.stringify({ ...command, request: last })); });
  it.of = (type) => it.all.filter((m) => m.type === type);
  it.entries = (agent, kind) => [...it.records.values()].filter((r) => r.agent === agent && r.entry.kind === kind).map((r) => r.entry);
  it.close = () => ws.close();
  return it;
}

let a, b;
try {
  a = await start(dir, ["claude=sim", "codex=sim"], { project: one });
  const share = (change = {}) => a.send({ type: "set_sharing", on: true, address: "127.0.0.1", port, public: "", ...change });
  const sharing = () => a.state().sharing;
  await until("the hub knows how sharing is set", () => sharing());
  assert.equal(sharing().on, false, "off unless the human switches it on");
  assert.match(await a.send({ type: "invite_device" }), /switched off/);
  assert.match(await share({ address: "nowhere" }), /no IP address/);
  assert.equal(await share({ public: "phone.example:9" }), null);
  await until("the door is open", () => ask("GET", "/rooms").then((r) => r.status === 400 || r.status === 401 || r.status === 426, () => false));

  // Nobody comes in without a token, and no website at all.
  for (const path of ["/rooms", "/room/x/ws"]) { const w = follow(path, "0".repeat(48)); await until("refused", () => w.closed); assert.equal(w.opened, false); }
  assert.equal((await ask("GET", "/room/x/image/y", { token: "wrong" })).status, 401);
  assert.equal((await ask("GET", "/rooms", { headers: { origin: "https://example.org" } })).status, 403);
  assert.equal((await ask("GET", "/")).status, 404, "the window is not served here");

  const invitations = [];
  const ws = new WebSocket(`ws://${a.url.host}/ws`);
  // The invitation goes to the windows that are open, so this one has to be.
  await new Promise((done) => {
    ws.onopen = () => ws.send(JSON.stringify({ token: a.token }));
    ws.onmessage = ({ data }) => { const m = JSON.parse(data); if (m.type === "snapshot") done(); if (m.type === "pairing") invitations.push(m); };
  });
  assert.equal(await a.send({ type: "invite_device" }), null);
  const { link, code } = await until("an invitation", () => invitations[0]);
  const asked = new URL(link).searchParams;
  assert.deepEqual([asked.get("p"), asked.getAll("h"), code.length > 20], [String(port), ["127.0.0.1", "phone.example:9"], true]);
  const certificate = await new Promise((done) => { const s = tls({ host: "127.0.0.1", port, rejectUnauthorized: false }, () => { done(s.getPeerCertificate().raw); s.destroy(); }); });
  assert.equal(createHash("sha256").update(certificate).digest("hex"), asked.get("f"), "the fingerprint in the code is that of the door");
  const pair = (code) => ask("POST", "/pair", { body: JSON.stringify({ code, id: "phone-1", name: "Phone" }) });
  assert.equal((await pair("wrong")).status, 403);
  const paired = await pair(asked.get("c"));
  assert.equal(paired.status, 200);
  const { token, host } = JSON.parse(paired.body);
  assert.ok(token.length === 48 && host);
  assert.equal((await ask("GET", "/room/x/image/y", { token })).status, 404, "the token counts at once");
  assert.equal((await pair(asked.get("c"))).status, 403, "a code works once");
  await until("the window shows the phone", () => sharing().devices[0]?.name === "Phone");
  assert.equal(JSON.stringify(a.state()).includes(token), false);
  if (process.platform !== "win32") assert.equal(statSync(join(dir, "remote.json")).mode & 0o777, 0o600);
  assert.equal(readFileSync(join(dir, "remote.json"), "utf8").includes(token), false);
  console.log("ok  A phone comes in with a code from the window, once, and nobody else does");

  const list = follow("/rooms", token);
  const rooms = () => list.of("rooms").at(-1)?.rooms ?? [];
  await until("the room is listed", () => rooms().length === 1);
  assert.equal(rooms()[0].path, one);
  const room = follow(`/room/${rooms()[0].id}/ws`, token);
  await until("the room", () => room.state.agents?.length === 2);
  assert.equal(room.state.sharing, undefined);
  assert.equal(JSON.stringify(room.all).includes('"live"'), false);
  await until("both are idle", () => room.state.agents.every((x) => x.status === "idle"));

  assert.equal(await room.send({ type: "watch", agent: "claude" }), null);
  assert.equal(await room.send({ type: "send", agent: "claude", text: "/say Hello from the phone.\n/slow 10" }), null);
  await until("the answer", () => room.entries("claude", "message").some((e) => e.text === "Hello from the phone."));
  await until("claude rests", () => room.state.agents[0].status === "idle");
  assert.equal(a.entries("claude", "input").at(-1).from.type, "human");
  assert.equal(await room.send({ type: "set_choice", agent: "codex", model: "sim-quick", effort: null }), null);
  await until("the window sees the other model", () => a.agent("codex").model === "sim-quick");
  assert.equal(await room.send({ type: "set_settings", settings: { ...room.state.settings, max_wakes: 12 } }), null);
  assert.equal(a.state().settings.max_wakes, 12);
  for (const no of [{ type: "quit" }, { type: "invite_device" }, { type: "set_sharing", on: false, address: "0.0.0.0", port, public: "" }, { type: "set_server", server: { name: "x", command: ["true"] } }, { type: "remove_room", path: one }]) {
    assert.match(await room.send(no), /only possible at the computer/, no.type);
  }
  console.log("ok  The app reads, answers and changes models and settings, but not the computer");

  assert.equal(await room.send({ type: "send", agent: "codex", text: "/approve cargo test" }), null);
  const approval = await until("an approval", () => room.entries("codex", "approval").find((e) => e.allowed === null));
  assert.equal(await room.send({ type: "answer_approval", agent: "codex", id: approval.id, allow: true }), null);
  await until("approved", () => a.entries("codex", "approval").at(-1).allowed === true);
  const wanted = { question: "Which format?", why: "Hard to change.", options: [{ label: "JSON" }, { label: "TOML" }], recommended: 1 };
  assert.equal(await room.send({ type: "send", agent: "claude", text: `/call request_decision ${JSON.stringify(wanted)}` }), null);
  const decision = await until("a decision", () => room.entries("claude", "decision").at(-1));
  assert.equal(await room.send({ type: "decide", id: decision.id, option: 1, comment: "from the phone" }), null);
  await until("decided", () => a.entries("claude", "decision").at(-1).verdict?.comment === "from the phone");
  await until("everyone rests", () => room.state.agents.every((x) => x.status === "idle"));

  const added = await ask("POST", `/room/${rooms()[0].id}/image`, { token, body: png(), type: "image/png" });
  const { id } = JSON.parse(added.body);
  const back = await ask("GET", `/room/${rooms()[0].id}/image/${id}`, { token });
  assert.deepEqual([added.status, back.status, back.type], [200, 200, "image/png"]);
  assert.ok(back.body.equals(Buffer.from(png())));
  assert.equal((await ask("GET", `/room/${rooms()[0].id}/image/..%2F..%2Fremote.json`, { token })).status, 404);

  // A long history: only its end at first, the rest on request and only for whoever asked.
  await room.send({ type: "send", agent: "codex", text: Array.from({ length: 90 }, (_, i) => `/say line ${i}`).join("\n") });
  await until("codex is done", () => room.entries("codex", "message").some((e) => e.text === "line 89"));
  const late = follow(`/room/${rooms()[0].id}/ws`, token);
  await until("the late one", () => late.state.agents);
  const { earlier, records } = late.of("snapshot")[0];
  assert.equal(records.filter((r) => r.agent === "codex").length, 40);
  assert.equal(await late.send({ type: "earlier", agent: "codex", before: earlier.codex }), null);
  assert.ok(late.of("earlier")[0].records.length > 20);
  assert.equal(room.of("earlier").length, 0);
  late.close();
  console.log("ok  Approvals, decisions, images and earlier entries work from the phone");

  // A second room uses the same door, and takes care of it when the first one ends.
  b = await start(dir, ["gemini=sim"], { project: two });
  await until("both rooms are listed", () => rooms().length === 2);
  const second = follow(`/room/${rooms().find((r) => r.path === two).id}/ws`, token);
  await until("the second room", () => second.state.agents?.[0].name === "gemini");
  assert.equal(b.state().sharing.on && b.state().sharing.error, null);
  await a.stop();
  await until("the app notices", () => list.closed && room.closed && second.closed, 20);
  const next = await until("the other room opens the door", async () => { const l = follow("/rooms", token); await until("an end", () => l.closed || l.of("rooms").length).catch(() => {}); return l.of("rooms").length ? l : null; }, 20);
  assert.deepEqual(next.of("rooms").at(-1).rooms.map((r) => r.path), [two]);
  console.log("ok  One port for all rooms, whichever of them runs");

  // Whoever is removed is out at once, and switching off closes the door.
  assert.equal(await b.send({ type: "remove_device", id: "phone-1" }), null);
  await until("disconnected", () => next.closed);
  const again = follow("/rooms", token);
  await until("refused", () => again.closed);
  assert.equal(again.opened, false);
  assert.equal(await b.send({ type: "set_sharing", on: false, address: "127.0.0.1", port, public: "" }), null);
  await until("the door is closed", () => ask("GET", "/rooms").then(() => false, () => true));
  console.log("ok  A removed phone is out at once, and switching off closes the door");
} catch (e) {
  console.error(e);
  process.exitCode = 1;
} finally {
  await cleanUp(dir, one, two);
}
process.exit();
