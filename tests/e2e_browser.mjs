#!/usr/bin/env node
// The way in for ordinary browsers: off at first, one port for all rooms, with and without a login, foreign websites.
// Run after `cargo build`:  node tests/e2e_browser.mjs

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, statSync } from "node:fs";
import { request } from "node:http";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { BIN, cleanUp, homeOf, png, start } from "./client.mjs";

const [dir, one, two, home] = ["", "one-", "two-", "home-"].map((name) => mkdtempSync(join(tmpdir(), `konklave-browser-${name}`)));
const freePort = () => new Promise((done) => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => done(port)); }); });
const until = async (what, check, seconds = 10) => {
  for (let i = 0; i < seconds * 20; i++) { const hit = await check(); if (hit) return hit; await new Promise((r) => setTimeout(r, 50)); }
  throw new Error(`Did not happen: ${what}`);
};
let port = await freePort();

function ask(method, path, { cookie, body, type = "application/json", headers = {} } = {}) {
  return new Promise((done, fail) => {
    const r = request({ host: "127.0.0.1", port, method, path, agent: false, headers: { ...cookie && { cookie }, ...body && { "content-type": type, "content-length": Buffer.byteLength(body) }, ...headers } }, (answer) => {
      const parts = [];
      answer.on("data", (d) => parts.push(d)).on("end", () => done({ status: answer.statusCode, headers: answer.headers, body: Buffer.concat(parts) }));
    });
    r.on("error", fail).end(body);
  });
}
const there = () => ask("GET", "/app.css").then((r) => r.status === 200, () => false);
const signIn = (user, password) => ask("POST", "/login", { body: JSON.stringify({ user, password }) });

function follow(room, { cookie, origin = `http://127.0.0.1:${port}` } = {}) {
  const ws = new WebSocket(`ws://127.0.0.1:${port}${room}ws`, { headers: { ...cookie && { cookie }, origin } });
  const it = { all: [], closed: false, replies: new Map() };
  let last = 0;
  ws.onopen = () => ws.send(JSON.stringify({ code: null }));
  ws.onerror = () => {};
  ws.onclose = () => { it.closed = true; };
  ws.onmessage = ({ data }) => { const m = JSON.parse(data); it.all.push(m); if (m.type === "reply") it.replies.get(m.request)?.(m.error); };
  it.send = (command) => new Promise((done) => { it.replies.set(++last, done); ws.send(JSON.stringify({ ...command, request: last })); });
  it.of = (type) => it.all.filter((m) => m.type === type);
  it.close = () => ws.close();
  return it;
}

let a, b;
try {
  a = await start(dir, ["claude=sim"], { project: one, home });
  await until("the settings", () => a.state().browser);
  assert.deepEqual([a.state().browser.on, a.state().browser.address, a.state().browser.port], [false, "0.0.0.0", 7480]);
  assert.equal(await there(), false);
  const set = (change = {}) => a.send({ type: "set_browser", on: true, address: "127.0.0.1", port, names: "", ...change });
  assert.match(await set({ address: "nowhere" }), /no IP address|not an IP address/i);
  assert.equal(await set(), null);
  await until("the door", there);
  console.log("ok  off at first, then open");

  // Without a login. Foreign websites stay outside all the same.
  const first = await ask("GET", "/");
  assert.equal(first.status, 303);
  const room = first.headers.location;
  assert.match(room, /^\/r\/.+\/$/);
  const page = await ask("GET", room);
  assert.ok(page.status === 200 && page.body.includes("/app.js") && page.headers["content-security-policy"].includes("default-src 'none'"));
  assert.equal((await ask("GET", room, { headers: { host: "evil.example" } })).status, 403);
  assert.equal((await ask("GET", room, { headers: { host: "konklave.example.org" } })).status, 403);
  assert.equal((await ask("GET", room, { headers: { origin: "http://evil.example" } })).status, 403);
  assert.equal((await ask("GET", "/mcp")).status, 404);
  assert.equal((await ask("POST", "/control/stop")).status, 404);
  const foreign = follow(room, { origin: "http://evil.example" });
  await until("the foreign page is refused", () => foreign.closed);
  assert.equal(foreign.all.length, 0);
  const free = follow(room);
  await until("the room", () => free.of("snapshot").length);
  assert.equal(await free.send({ type: "send", agent: "claude", text: "/say Hello" }), null);
  await until("the answer", () => a.entries("claude", "message").some((e) => e.text.includes("Hello")));
  const image = await ask("POST", `${room}image`, { body: png(), type: "image/png" });
  assert.equal(image.status, 200);
  assert.equal((await ask("GET", `${room}image/${JSON.parse(image.body).id}`)).headers["content-type"], "image/png");
  assert.equal(await set({ names: "konklave.example.org" }), null);
  await until("the further name", async () => (await ask("GET", room, { headers: { host: "konklave.example.org", origin: "https://konklave.example.org" } })).status === 200);
  console.log("ok  the whole window without a login, foreign names and websites refused");

  // A login ends what is connected without one.
  assert.match(await a.send({ type: "set_browser_login", user: "", password: "x" }), /both/i);
  assert.equal(await a.send({ type: "set_browser_login", user: "ann", password: "tangerine-7" }), null);
  await until("the open connection ends", () => free.closed);
  const away = await ask("GET", room);
  assert.deepEqual([away.status, away.headers.location], [303, `/login?next=${encodeURIComponent(room)}`]);
  for (const path of [`${room}session`, `${room}image/x`]) assert.equal((await ask("GET", path)).status, 401, path);
  assert.equal((await ask("GET", "/login")).status, 200);
  assert.equal((await signIn("ann", "wrong")).status, 403);
  assert.equal((await signIn("bob", "tangerine-7")).status, 403);
  assert.equal((await ask("POST", "/login", { body: JSON.stringify({ user: "ann", password: "tangerine-7" }), headers: { origin: "http://evil.example" } })).status, 403);
  const welcome = await signIn("ann", "tangerine-7");
  assert.equal(welcome.status, 204);
  const line = welcome.headers["set-cookie"][0], cookie = line.split(";")[0];
  assert.ok(line.includes("HttpOnly") && line.includes("SameSite=Strict"));
  assert.equal((await ask("GET", `${room}session`, { cookie })).status, 204);
  assert.equal((await ask("GET", `${room}session`, { cookie: "konklave=guess" })).status, 401);
  const stranger = follow(room), known = follow(room, { cookie });
  await until("the room with a session", () => known.of("snapshot").length);
  await until("no room without one", () => stranger.closed);
  assert.equal(stranger.all.length, 0);
  const seen = JSON.stringify(known.all);
  assert.ok(!seen.includes("tangerine-7") && known.of("snapshot")[0].state.browser.user === "ann");
  const file = join(dir, "browser.json");
  assert.ok(!readFileSync(file, "utf8").includes("tangerine-7") && !readFileSync(file, "utf8").includes(cookie.split("=")[1]));
  if (process.platform !== "win32") assert.equal(statSync(file).mode & 0o777, 0o600);
  console.log("ok  login: wrong ones refused, the right one gets a session, nothing secret in files or window");

  // Another room, opened from the browser, through the same port.
  assert.equal(await known.send({ type: "open_room", path: two, agents: ["sim"], hidden: true }), null);
  const opened = await until("the second room", () => known.of("opened")[0], 40);
  const second = `/r/${encodeURIComponent(opened.id)}/`;
  assert.notEqual(second, room);
  b = follow(second, { cookie });
  await until("the second room answers", () => b.of("snapshot").length);
  assert.equal(b.of("snapshot")[0].state.project, two);

  // When the room that takes care of the door ends, the other one takes over, and the session stays.
  await a.stop();
  await until("the door is back", async () => (await ask("GET", `${second}session`, { cookie }).catch(() => null))?.status === 204, 20);
  assert.equal((await ask("GET", room, { cookie })).status, 404);
  assert.equal((await ask("POST", "/logout", { cookie })).status, 204);
  await until("signed out", async () => (await ask("GET", `${second}session`, { cookie })).status === 401);
  console.log("ok  several rooms, change of the door, sign out");

  // The command line, as on a server.
  const env = { ...process.env, ...homeOf(home), LC_ALL: "en_US.UTF-8", LANGUAGE: "" };
  const run = (...args) => execFileSync(BIN, ["--data-dir", dir, "--no-update", ...args, two], { env, encoding: "utf8" });
  run("--stop");
  const old = port;
  port = await freePort();
  const said = run("--no-open", "--no-login", "--web", "--listen", "127.0.0.1", "--web-port", String(port));
  assert.ok(said.includes(`http://127.0.0.1:${port}`) && !said.includes("Warning"), said);
  await until("the new port", there);
  assert.equal((await ask("GET", second)).status, 200, "without the login");
  run("--stop");
  assert.notEqual(old, port);
  const plain = run("--no-open", "--no-web");
  assert.ok(!plain.includes(String(port)), plain);
  await new Promise((r) => setTimeout(r, 1500));
  assert.equal(await there(), false);
  console.log("ok  options of the command line");
} finally {
  try { execFileSync(BIN, ["--data-dir", dir, "--stop", two], { env: { ...process.env, ...homeOf(home) }, stdio: "ignore" }); } catch { /* It has ended already. */ }
  await cleanUp(dir, one, two, home);
}
