// Starts the built program and operates it like the interface does.

import { spawn, spawnSync } from "node:child_process";
import { rmSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { crc32, deflateSync } from "node:zlib";

/** Tests the development build, or with KONKLAVE_BIN a finished program from `dist/`. */
export const BIN = process.env.KONKLAVE_BIN ?? fileURLToPath(new URL("../target/debug/konklave", import.meta.url));
/** Running programs, for cleaning up after errors. */
export const running = new Set();

/** After an update on Windows, the new program is a child of the one that was started. */
export function end(process_, signal = "SIGTERM") {
  if (process.platform === "win32") spawnSync("taskkill", ["/pid", process_.pid, "/t", "/f"]);
  else process_.kill(signal);
}

/** Ends what is still running, then deletes the folders. Windows only deletes files that nobody has open. */
export async function cleanUp(...dirs) {
  await Promise.all([...running].map((p) => new Promise((done) => { p.on("exit", done); end(p); })));
  for (const dir of dirs) rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}

/** Environment for a home folder of its own. */
export const homeOf = (home) => ({ HOME: home, USERPROFILE: home, CODEX_HOME: undefined, CLAUDE_CONFIG_DIR: undefined, XDG_DATA_HOME: undefined, XDG_CONFIG_HOME: undefined });

/** With `home`, the programs find an empty home folder, and no chats of whoever runs the test. */
export async function start(dataDir, agents, { project = dataDir, cwd, language = "en_US.UTF-8", bin = BIN, update = false, home = null } = {}) {
  const args = ["--no-daemon", "--no-open", ...update ? [] : ["--no-update"], "--data-dir", dataDir, ...project ? [project] : [], ...agents.flatMap((a) => ["--agent", a])];
  const process_ = spawn(bin, args, { cwd, stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, LANGUAGE: "", LC_ALL: language, ...home ? homeOf(home) : {} } });
  running.add(process_);
  process_.on("exit", () => running.delete(process_));
  let text = "";
  const url = await new Promise((done, fail) => {
    process_.stdout.on("data", (d) => { text += d; const m = text.match(/http:[^\s，。]+/); if (m) done(new URL(m[0])); });
    process_.on("exit", (code) => fail(new Error(`exited with ${code}`)));
  });
  const token = new URLSearchParams(url.hash.slice(1)).get("token");
  const client = await connect(url, token);
  const exited = new Promise((done) => process_.on("exit", done));
  const stop = (signal) => { end(process_, signal); return exited; };
  return { ...client, url, token, stop, exited, output: () => text };
}

export async function connect(url, token) {
  const ws = new WebSocket(`ws://${url.host}/ws`);
  const records = new Map();
  let state, earlier, shared, version, templates, rooms, request_ = 0;
  const seen = [];
  const catalogs = {}, chats = {}, diffs = {}, accounts = {}, starts = {}, dialogs = [], imported = [];
  const replies = new Map();
  await new Promise((done, fail) => {
    ws.onopen = () => ws.send(JSON.stringify({ token }));
    ws.onclose = () => fail(new Error("access denied"));
    ws.onmessage = ({ data }) => {
      const m = JSON.parse(data);
      seen.push(data);
      if (m.templates) templates = m.templates;
      if (m.type === "snapshot") { state = m.state; earlier = m.earlier; shared = m.shared; version = m.version; Object.assign(catalogs, m.catalogs); Object.assign(accounts, m.accounts); records.clear(); m.records.forEach((r) => records.set(r.seq, r)); done(); }
      if (m.type === "state") {
        state = m.state;
        for (const a of state.agents) if (a.status === "starting") starts[a.name] = (starts[a.name] ?? 0) + 1;
      }
      if (m.type === "catalog") catalogs[m.source] = m.error ?? m.models;
      if (m.type === "chats") chats[m.harness] = m;
      if (m.type === "rooms") rooms = m;
      if (m.type === "dialog") dialogs.push(m);
      if (m.type === "imported") imported.push(m);
      if (m.type === "account") accounts[m.harness] = m.account;
      if (m.type === "diff") diffs[m.id] = m.text;
      if (m.type === "record") records.set(m.record.seq, m.record);
      if (m.type === "forget") for (const [seq, r] of records) if (r.agent === m.agent) records.delete(seq);
      if (m.type === "earlier") { m.records.forEach((r) => records.set(r.seq, r)); earlier = { ...earlier, [m.agent]: m.earlier ?? undefined }; }
      if (m.type === "reply") replies.get(m.request)(m.error);
    };
  });
  const send = (command) => new Promise((done) => { replies.set(++request_, done); ws.send(JSON.stringify({ ...command, request: request_ })); });
  const until = async (what, check, seconds = 8) => {
    for (let i = 0; i < seconds * 50; i++) { const hit = check(); if (hit) return hit; await new Promise((r) => setTimeout(r, 20)); }
    throw new Error(`Did not happen: ${what}\n${JSON.stringify([...records.values()].slice(-6), null, 1)}`);
  };
  // Earlier entries arrive later, so the order they came in says nothing.
  const all = () => [...records.values()].sort((a, b) => a.seq - b.seq);
  const entries = (agent, kind) => all().filter((r) => r.agent === agent && r.entry.kind === kind).map((r) => r.entry);
  const status = (agent) => state.agents.find((a) => a.name === agent)?.status;
  const agent = (name) => state.agents.find((a) => a.name === name);
  const http = (path, options) => fetch(`http://${url.host}${path}`, { headers: { authorization: `Bearer ${token}` }, ...options });
  return { send, until, entries, status, all, agent, catalogs, chats, diffs, accounts, starts, dialogs, imported, rooms: () => rooms, http, state: () => state, earlier: () => earlier, shared: () => shared, version: () => version, template: (id) => templates.find((t) => t.id === id), heard: (text) => seen.some((data) => data.includes(text)) };
}

/** A small PNG with a lit sphere, as if it were a view from Blender. */
export function png(width = 480, height = 300, [red, green, blue] = [214, 122, 72]) {
  const rows = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    const u = (x - width / 2) / (height * 0.38), v = (y - height / 2) / (height * 0.38), z = 1 - u * u - v * v;
    const light = z > 0 ? 0.15 + 0.85 * Math.max(0, (-0.5 * u - 0.6 * v + 0.62 * Math.sqrt(z))) : 0;
    const colour = z > 0 ? [red * light, green * light, blue * light] : [58 + y / 12, 60 + y / 12, 64 + y / 12];
    colour.forEach((c, i) => { rows[y * (width * 3 + 1) + 1 + x * 3 + i] = Math.min(255, c); });
  }
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]), out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length); body.copy(out, 4); out.writeUInt32BE(crc32(body), body.length + 4);
    return out;
  };
  const head = Buffer.alloc(13); head.writeUInt32BE(width); head.writeUInt32BE(height, 4); head.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", head), chunk("IDAT", deflateSync(rows)), chunk("IEND", Buffer.alloc(0))]);
}
