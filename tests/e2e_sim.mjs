#!/usr/bin/env node
// End-to-end test of the finished program with simulated models. Uses no quota.
// Run after `cargo build`:  node tests/e2e_sim.mjs

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { BIN, cleanUp, connect, png, start } from "./client.mjs";

const dir = mkdtempSync(join(tmpdir(), "konklave-e2e-"));
const project = mkdtempSync(join(tmpdir(), "konklave-e2e-project-"));
const other = mkdtempSync(join(tmpdir(), "konklave-e2e-other-"));
const home = mkdtempSync(join(tmpdir(), "konklave-e2e-home-"));
// On Linux, the autostart entry then lands here instead of in the settings of whoever runs the test.
process.env.XDG_CONFIG_HOME = join(dir, "config");

const http = (url, { path = "/mcp", headers = {}, body = "{}" }) => new Promise((done, fail) => {
  const req = request({ host: url.hostname, port: url.port, path, method: "POST", headers: { "content-type": "application/json", ...headers } },
    (res) => { res.resume(); done(res.statusCode); });
  req.on("error", fail);
  req.end(body);
});

const tests = {
  async "A question wakes the other model and brings the answer back"(k) {
    await k.send({ type: "send", agent: "a", text: '/call ask_agent {"agent":"b","question":"/say It is twelve."}' });
    await k.until("answer in a", () => k.entries("a", "message").some((m) => m.text.includes("It is twelve.")));
    const asked = k.entries("b", "input").at(-1);
    assert.deepEqual([asked.from, asked.purpose], [{ type: "agent", name: "a" }, "question"]);
  },
  async "Roles apply at once, a task wakes both sides"(k) {
    const task = '/call delegate_task {"agent":"b","goal":"/say The parser works."}';
    await k.send({ type: "send", agent: "a", text: task });
    await k.until("refusal", () => k.entries("a", "tool").some((t) => t.ok === false && t.output.includes("not your sub-agent")));
    assert.equal(await k.send({ type: "set_relations", agent: "b", co: ["c"], leads: ["a"] }), null);
    assert.match(await k.send({ type: "set_relations", agent: "a", co: [], leads: ["*"] }), /in a circle/);
    await k.send({ type: "send", agent: "a", text: task });
    await k.until("the result wakes a", () => k.entries("a", "input").some((i) => i.purpose === "result" && i.text.includes("The parser works.")));
  },
  async "Watching live while the other model writes"(k) {
    await k.send({ type: "send", agent: "c", text: "/slow 60" });
    await k.until("c is working", () => k.status("c") === "working");
    await k.send({ type: "send", agent: "a", text: '/call watch_agent {"agent":"c","contains":"20. sentence"}' });
    const seen = await k.until("a watched", () => k.entries("a", "tool").find((t) => t.name === "watch_agent" && t.ok));
    assert.equal(JSON.parse(seen.output).turn_running, true);
    assert.equal(k.status("c"), "working", "c is still writing");
    await k.send({ type: "stop", agent: "c" });
    await k.until("c stopped", () => k.status("c") === "paused");
    await k.send({ type: "resume", agent: "c" });
  },
  async "The human decides on approvals"(k) {
    await k.send({ type: "send", agent: "b", text: "/approve rm -rf target" });
    const open = await k.until("approval open", () => k.entries("b", "approval").find((a) => a.allowed === null));
    assert.equal(k.status("b"), "waiting_approval");
    assert.equal(await k.send({ type: "answer_approval", agent: "b", id: open.id, allow: false }), null);
    await k.until("denied", () => k.entries("b", "message").some((m) => m.text.startsWith("Denied")));
    assert.match(await k.send({ type: "answer_approval", agent: "b", id: open.id, allow: true }), /no longer open/);
  },
  async "One message goes to several models, and they reply to each other"(k) {
    const settings = k.state().settings;
    assert.deepEqual([settings.round_blind, settings.round_replies], [true, 0]);
    assert.match(await k.send({ type: "send_round", agents: [], text: "Hello" }), /at least one/);
    assert.match(await k.send({ type: "set_settings", settings: { ...settings, round_replies: 9 } }), /3 times at most/);
    assert.equal(await k.send({ type: "set_settings", settings: { ...settings, round_replies: 1 } }), null);
    assert.equal(await k.send({ type: "send_round", agents: ["a", "c"], text: "Tabs or spaces?" }), null);
    const others = (name) => k.entries(name, "input").find((i) => i.about?.type === "others");
    await k.until("both get what the other one answered", () => others("a") && others("c"));
    assert.deepEqual([others("a").from.type, others("a").about.round, others("a").about.of], ["hub", 2, 2]);
    assert.match(others("a").text, /^c:\n/);
    await k.until("the round is over", () => k.state().rounds.length === 0);
    assert.equal(k.entries("b", "input").some((i) => i.text === "Tabs or spaces?"), false, "b was not selected");
    assert.equal(await k.send({ type: "set_settings", settings }), null);
  },
  async "Only one has the right to write"(k) {
    const said = async (agent) => {
      const count = k.entries(agent, "message").length;
      await k.send({ type: "send", agent, text: "/rights" });
      return (await k.until(`${agent} answers`, () => k.status(agent) === "idle" && k.entries(agent, "message")[count])).text;
    };
    assert.equal(k.state().writer, "a", "new room: the first agent");
    assert.deepEqual([await said("a"), await said("b")], ["I may write.", "I may only read."]);
    assert.equal(await k.send({ type: "set_writer", agent: "b" }), null);
    assert.deepEqual([await said("a"), await said("b")], ["I may only read.", "I may write."]);
  },
  async "A task borrows the right to write and gives it back"(k) {
    const order = { type: "send", agent: "a", text: '/call delegate_task {"agent":"b","goal":"/rights","write":true}' };
    for (const agent of ["a", "b"]) assert.equal(await k.send({ type: "set_relations", agent, co: [], leads: [] }), null);
    assert.equal(await k.send({ type: "set_relations", agent: "b", co: [], leads: ["a"] }), null);
    assert.equal(await k.send({ type: "set_writer", agent: "a" }), null);
    await k.send({ type: "stop", agent: "b" });
    await k.send(order);
    await k.until("lent", () => k.state().lent_to === "b" && k.status("a") === "idle");
    assert.equal(await k.send({ type: "set_writer", agent: "a" }), null, "the human takes it back");
    assert.equal(k.state().lent_to, null);
    const results = () => k.entries("a", "input").filter((i) => i.purpose === "result").map((i) => i.text);
    await k.send({ type: "resume", agent: "b" });
    await k.until("done without the right", () => k.status("a") === "idle" && results().at(-1)?.includes("I may only read."));
    await k.send(order);
    await k.until("done with the right", () => k.status("a") === "idle" && results().at(-1)?.includes("I may write."));
    assert.equal(k.state().agents.find((a) => a.name === "a").may_write, true);
    assert.equal(await k.send({ type: "set_writer", agent: "b" }), null);
  },
  async "Model and reasoning effort can be chosen and are reported back"(k) {
    assert.deepEqual(k.catalogs.sim.map((m) => [m.id, m.efforts.length]), [["sim-thinker", 3], ["sim-quick", 0]]);
    const choose = (model, effort) => k.send({ type: "set_choice", agent: "c", model, effort });
    const uses = (model, effort) => k.until(`${model} ${effort}`, () => k.agent("c").active?.model === model && k.agent("c").active.effort === effort);
    assert.equal(await choose("sim-thinker", "high"), null);
    await uses("sim-thinker", "high");
    assert.equal(await choose("sim-thinker", null), null);
    await uses("sim-thinker", "medium");
    assert.match(await choose("sim-thinker", "ultra"), /does not know “ultra”, only low, medium, high/);
    assert.match(await choose("sim-quick", "high"), /cannot be chosen/);
    assert.equal(k.agent("c").model, "sim-thinker", "what was refused changes nothing");
    await choose("unknown", null);
    await k.until("the harness refuses", () => k.entries("c", "note").some((n) => n.text.includes("“unknown”")));
    // The note arrives before the new state.
    await k.until("the display returns to the choice that applies", () => k.agent("c").model !== "unknown");
    await k.send({ type: "send", agent: "c", text: "/slow 60" });
    await k.until("c is working", () => k.status("c") === "working");
    assert.equal(await choose("sim-quick", null), null);
    assert.equal(k.status("c"), "working", "a change does not cut the answer off");
    await uses("sim-quick", null);
  },
  async "Images go from the human and from tools to other models"(k) {
    const up = await (await k.http("/image", { method: "POST", body: png(40, 30) })).json();
    assert.match(up.id, /^image-[0-9a-f]+\.png$/);
    assert.equal((await k.http("/image", { method: "POST", body: "no image" })).status, 400);
    assert.equal((await fetch(`http://${k.url.host}/image/${up.id}`)).status, 401, "images only with a token");
    assert.equal((await k.http("/image/..%2Fkonklave.db")).status, 404);
    assert.equal(await k.send({ type: "send", agent: "a", text: "Look at this", images: [up.id] }), null);
    await k.until("a has the image", () => k.entries("a", "input").at(-1).images?.[0] === up.id);

    writeFileSync(join(project, "view.png"), png(60, 40));
    await k.send({ type: "send", agent: "a", text: "/image view.png" });
    const shown = await k.until("a tool returns an image", () => k.entries("a", "tool").find((t) => t.images?.length)?.images[0]);
    await k.send({ type: "send", agent: "b", text: `/call view_image {"image":"${shown}"}` });
    await k.until("b sees it", () => k.entries("b", "tool").some((t) => t.name === "view_image" && t.ok && t.images[0] === shown));
    const copy = join(k.shared(), shown);
    assert.deepEqual(readFileSync(copy), png(60, 40), "view_image also provides the image as a file");
    assert.ok(k.entries("b", "tool").some((t) => t.output.includes(`As a file: ${copy}`)));
    await k.send({ type: "send", agent: "b", text: '/call ask_agent {"agent":"a","question":"Is the light right?","images":["view.png"]}' });
    await k.until("a gets the question with the image", () => k.entries("a", "input").some((i) => i.purpose === "question" && i.images?.[0] === shown));
    await k.send({ type: "send", agent: "b", text: '/call show_image {"image":"/usr/share/pixmaps/foreign.png"}' });
    await k.until("no image", () => k.entries("b", "tool").some((t) => t.name === "show_image" && t.ok === false));
  },
  async "Private images do not get into the shared folder"(k) {
    writeFileSync(join(project, "private.png"), png(50, 50, [40, 90, 200]));
    await k.send({ type: "set_private", agent: "c", private: true });
    await k.send({ type: "send", agent: "c", text: "/image private.png" });
    const secret = await k.until("image", () => k.entries("c", "tool").findLast((t) => t.images?.length)?.images[0]);
    await k.until("c is idle", () => k.status("c") === "idle");
    await k.send({ type: "send", agent: "c", text: `/call view_image {"image":"${secret}"}` });
    const own = await k.until("c sees it itself", () => k.entries("c", "tool").find((t) => t.name === "view_image" && t.ok));
    assert.equal(own.images[0], secret);
    assert.ok(!own.output.includes("As a file"));
    assert.equal(existsSync(join(k.shared(), secret)), false);
    await k.send({ type: "send", agent: "a", text: `/call view_image {"image":"${secret}"}` });
    await k.until("a does not", () => k.entries("a", "tool").some((t) => t.ok === false && t.output.includes("private dialog")));
    await k.send({ type: "set_private", agent: "c", private: false });
  },
  async "Setting up MCP servers: by the human or on the proposal of a model"(k) {
    const server = { name: "probe", command: ["true"], env: {}, agents: ["b"], trusted: false };
    assert.equal(await k.send({ type: "set_server", server }), null);
    assert.match(await k.send({ type: "set_server", server: { ...server, name: "konklave" } }), /must not be konklave/);
    assert.deepEqual(k.state().servers.map((s) => [s.name, s.agents]), [["probe", ["b"]]]);
    await k.until("b has restarted", () => k.status("b") === "idle");
    const propose = (name) => k.send({ type: "send", agent: "a", text: `/call propose_mcp_server {"name":"${name}","command":["uvx","mcp-for-blender"],"agents":["*"]}` });
    const offer = () => k.until("proposal", () => k.entries("a", "approval").find((e) => e.allowed === null));
    await propose("blender");
    let open = await offer();
    assert.match(open.detail, /uvx mcp-for-blender/);
    await k.send({ type: "answer_approval", agent: "a", id: open.id, allow: false });
    await k.until("a is idle", () => k.status("a") === "idle");
    assert.equal(k.state().servers.length, 1, "nothing happens without permission");
    await propose("blender");
    open = await offer();
    await k.send({ type: "answer_approval", agent: "a", id: open.id, allow: true });
    await k.until("set up", () => k.state().servers.some((s) => s.name === "blender"));
    for (const name of ["a", "b", "c"]) await k.until(`${name} knows`, () => k.status(name) === "idle" && k.entries(name, "input").some((i) => i.from.type === "hub" && i.about.type === "server_ready" && i.text === "blender"));
    await propose("probe");
    await k.until("no model replaces an existing server", () => k.entries("a", "tool").some((t) => t.ok === false && t.output.includes("already exists")));
    assert.deepEqual(k.state().servers.find((s) => s.name === "probe").command, ["true"]);
    assert.equal(await k.send({ type: "remove_server", server: "blender" }), null);
  },
  async "A new session keeps the history"(k) {
    const before = k.entries("c", "input").length;
    assert.equal(await k.send({ type: "restart_agent", agent: "c", fresh: true }), null);
    await k.until("c is idle", () => k.status("c") === "idle");
    assert.equal(k.entries("c", "input").length, before);
  },
  async "A waiting message can be changed, removed and sent at once"(k) {
    const rest = k.entries("c", "input").length;
    const waiting = () => k.agent("c").waiting, tell = (type, item, more) => k.send({ type, agent: "c", id: item.id, ...more });
    await k.send({ type: "send", agent: "c", text: "/slow 150" });
    await k.until("c is working", () => k.status("c") === "working");
    for (const text of ["/say one", "/say two", "/say three"]) assert.equal(await k.send({ type: "send", agent: "c", text }), null);
    const [one, two, three] = waiting();
    assert.equal(await tell("remove_waiting", one), null);
    assert.match(await tell("remove_waiting", one), /no longer waiting/);
    assert.equal(await tell("send_waiting", three), null);
    assert.equal(await tell("edit_waiting", two), null);
    assert.deepEqual(waiting().map((w) => [w.text, w.editing]), [["/say two", true]]);
    await k.until("c is idle", () => k.status("c") === "idle");
    await new Promise((r) => setTimeout(r, 300));
    assert.equal(waiting().length, 1, "held back while it is being changed");
    assert.equal(await tell("save_waiting", two, { text: "/say two, better" }), null);
    await k.until("the changed one arrives", () => k.status("c") === "idle" && k.entries("c", "message").at(-1)?.text === "two, better");
    assert.deepEqual(k.entries("c", "input").slice(rest).map((i) => [i.text, i.injected]), [["/slow 150", false], ["/say three", true], ["/say two, better", false]]);
  },
  async "Changes and urgent messages during a restart are not lost"(k) {
    const { access, private: hidden, model, effort } = k.agent("c");
    await k.send({ type: "send", agent: "c", text: "/slow 200" });
    await k.until("c is working", () => k.status("c") === "working");
    const answers = await Promise.all([
      k.send({ type: "set_access", agent: "c", access: "read" }),
      k.send({ type: "set_private", agent: "c", private: !hidden }),
      k.send({ type: "set_choice", agent: "c", model: "sim-thinker", effort: "low" }),
      k.send({ type: "send", agent: "c", text: "/say arrived", urgent: true }),
    ]);
    assert.deepEqual(answers, [null, null, null, null]);
    await k.until("the urgent message arrives", () => k.status("c") === "idle" && k.entries("c", "message").at(-1)?.text === "arrived");
    assert.deepEqual([k.agent("c").access, k.agent("c").private], ["read", !hidden]);
    assert.deepEqual(k.agent("c").configured, { model: "sim-thinker", effort: "low" });
    await k.send({ type: "set_private", agent: "c", private: hidden });
    await k.send({ type: "set_choice", agent: "c", model, effort });
    await k.send({ type: "set_access", agent: "c", access });
    await k.until("c is idle", () => k.status("c") === "idle");
  },
  async "Adding and removing"(k) {
    assert.equal(await k.send({ type: "add_agent", spec: { name: "guest", harness: "sim", access: "ask" } }), null);
    await k.until("guest ready", () => k.status("guest") === "idle");
    await k.send({ type: "send", agent: "guest", text: "/slow 80" });
    await k.until("guest is working", () => k.status("guest") === "working");
    assert.equal(await k.send({ type: "remove_agent", agent: "guest" }), null);
    await k.until("guest is gone", () => !k.agent("guest"));
    assert.match(await k.send({ type: "restart_agent", agent: "guest" }), /does not exist/);
  },
  async "All rooms and all chats in one place"(k) {
    const chats = () => Object.fromEntries((k.chats.sim?.chats ?? []).map((c) => [c.id, c]));
    const program = (id) => ({ harness: "sim", id, project: chats()[id].project });
    const mine = () => k.rooms().rooms.find((r) => r.current);
    const column = (agent) => ({ kind: "column", room: mine().path, agent });
    const read = async (source) => {
      const count = k.dialogs.length;
      assert.equal(await k.send({ type: "read_chat", source }), null);
      return k.until("dialog", () => k.dialogs[count]);
    };
    assert.equal(await k.send({ type: "list_chats" }), null);
    await k.until("both lists", () => k.rooms() && chats()["sim-a"]);
    assert.deepEqual(Object.values(chats()).map((c) => [c.id, c.own, c.used_by?.agent ?? null]), [["sim-a", true, "a"], ["sim-old", true, null], ["sim-foreign", false, null], ["sim-away", false, null]]);
    assert.deepEqual([mine().runs, mine().exists, mine().columns.map((c) => [c.agent, c.harness]).sort()], [true, true, [["a", "sim"], ["b", "sim"], ["c", "sim"], ["guest", null]]], "also who has left");

    // Reading one of a program and one of this room.
    const kept = await read({ kind: "program", ...program("sim-foreign") });
    assert.deepEqual([kept.error, kept.entries.map((e) => e.entry.kind)], [null, ["input", "tool", "message"]]);
    assert.ok((await read(column("a"))).entries.some((e) => e.entry.text?.includes("It is twelve.")));

    // Titles are only for Konklave, and an empty one brings the original back.
    for (const [title, shown] of [["  Garden  ", "Garden"], ["", "VS Code"]]) {
      assert.equal(await k.send({ type: "rename_chat", source: { kind: "program", ...program("sim-foreign") }, title }), null);
      await k.until(`title ${shown}`, () => chats()["sim-foreign"].title === shown);
    }
    await k.send({ type: "rename_chat", source: column("b"), title: "Parser" });
    await k.until("title of a column", () => mine().columns.find((c) => c.agent === "b").title === "Parser");
    await k.send({ type: "rename_chat", source: column("b"), title: "" });

    // What somebody works with stays.
    assert.match(await k.send({ type: "remove_chats", chats: [program("sim-old"), program("sim-a")] }), /a is working with this chat/);
    assert.equal(await k.send({ type: "remove_chats", chats: [program("sim-old")] }), null);
    await k.until("removed", () => !chats()["sim-old"]);
    assert.ok(chats()["sim-a"] && chats()["sim-foreign"]);
  },
  async "Importing a chat: continued, or handed over as a file"(k) {
    const source = (id) => ({ kind: "program", ...(({ harness, project }) => ({ harness, id, project }))(k.chats.sim.chats.find((c) => c.id === id)) });
    const add = (name, id) => k.send({ type: "add_agent", spec: { name, harness: "sim", access: "ask" }, source: source(id) });
    const imported = (name) => k.until(`imported for ${name}`, () => k.imported.find((i) => i.agent === name));
    const asked = (name) => k.entries(name, "input").find((i) => i.about?.type === "chat");
    const gone = async (name) => {
      assert.equal(await k.send({ type: "remove_column", room: k.rooms().rooms.find((r) => r.current).path, agent: name }), null);
      await k.until(`nothing is left of ${name}`, () => !k.agent(name) && !k.all().some((r) => r.agent === name));
    };
    // The same program in the same folder.
    assert.equal(await add("again", "sim-foreign"), null);
    assert.equal((await imported("again")).error, null);
    await k.until("it shows what was said", () => k.entries("again", "message").some((m) => m.text.startsWith("It skips them.")));
    assert.equal(asked("again"), undefined, "whoever continues needs no file");
    await gone("again");

    // From another folder: the new one gets a file, and so does somebody who already has a dialog.
    assert.equal(await add("reader", "sim-away"), null);
    assert.equal((await imported("reader")).error, null);
    const file = (await k.until("told to read", () => asked("reader"))).text;
    assert.ok(file.startsWith(k.shared()) && readFileSync(file, "utf8").includes("It skips them."), file);
    const before = k.entries("c", "message").length;
    assert.equal(await k.send({ type: "import_chat", agent: "c", source: source("sim-away") }), null);
    await k.until("c reads it", () => asked("c") && k.status("c") === "idle" && k.entries("c", "message").length > before);
    assert.equal(k.entries("c", "message").some((m) => m.text.startsWith("It skips them.")), false, "two conversations are not mixed up");
    assert.match(await k.send({ type: "import_chat", agent: "nobody", source: { kind: "column", room: "/missing", agent: "x" } }) ?? (await imported(null)).error, /\S/);
    await gone("reader");
  },
  async "Other rooms can be created, get a model and an earlier chat, and be deleted"(k) {
    const room = () => k.rooms()?.rooms.find((r) => r.path === path);
    const folder = join(other, "new"), open = { type: "open_room", path: folder, agents: ["sim"], hidden: true };
    assert.match(await k.send(open), /\S/, "the folder is missing");
    assert.match(await k.send({ ...open, path: "relative" }), /\S/);
    assert.equal(await k.send({ ...open, create: true }), null);
    const path = realpathSync(folder);
    await k.until("the room runs", () => room()?.runs, 30);
    assert.deepEqual(room().columns.map((c) => c.agent), ["sim"]);
    assert.match(await k.send({ type: "remove_column", room: path, agent: "sim" }), /\S/, "its own Konklave is in charge");
    assert.match(await k.send({ type: "remove_room", path: k.rooms().rooms.find((r) => r.current).path }), /\S/);

    // A room that nobody runs gets its order at the start.
    assert.equal(spawnSync(BIN, ["--stop", "--no-update", "--data-dir", dir, path], { stdio: "pipe", timeout: 60000 }).status, 0);
    const source = { kind: "column", room: k.rooms().rooms.find((r) => r.current).path, agent: "a" };
    assert.equal(await k.send({ type: "add_agent", room: path, hidden: true, source, spec: { name: "heir", harness: "sim", access: "ask" } }), null);
    await k.until("it has arrived there", () => { k.send({ type: "list_chats" }); return room()?.columns.find((c) => c.agent === "heir")?.entries > 0; }, 30);

    assert.equal(await k.send({ type: "remove_room", path }), null);
    await k.until("the room is gone", () => k.rooms() && !room(), 40);
    assert.ok(existsSync(path), "the project stays");
  },
  async "Address and key of an endpoint are remembered, shown to nobody and can be reset"(k) {
    const file = join(dir, "endpoints.json"), address = "http://127.0.0.1:9/v1", secret = "key-of-the-human";
    const provider = { id: "strata", base_url: address, key_env: null }, standard = k.template("strata").base_url;
    const add = (key) => k.send({ type: "add_agent", key, spec: { name: "endpoint", harness: "abacus", access: "ask", provider } });
    const gone = async () => { await k.send({ type: "remove_agent", agent: "endpoint" }); await k.until("removed", () => !k.agent("endpoint"), 20); };
    assert.match(await add("two words"), /must not contain spaces/);
    assert.equal(k.agent("endpoint"), undefined);
    assert.equal(await add(` ${secret} `), null);
    const { base_url, saved, has_key } = k.template("strata");
    assert.deepEqual([base_url, saved, has_key], [address, true, true]);
    assert.ok(readFileSync(file, "utf8").includes(`"${secret}"`));
    if (process.platform !== "win32") assert.equal(statSync(file).mode & 0o777, 0o600);
    await gone();
    assert.equal(await add(null), null, "the second time without entering it again");
    assert.equal(k.template("strata").has_key, true);
    await gone();
    assert.equal(k.heard(secret), false, "the window never gets the key back");
    for (const name of readdirSync(dir).filter((name) => name.startsWith("konklave.db"))) assert.equal(readFileSync(join(dir, name)).includes(secret), false, name);
    assert.equal(await k.send({ type: "reset_template", template: "strata" }), null);
    assert.deepEqual([k.template("strata").base_url, k.template("strata").saved, k.template("strata").has_key], [standard, false, false]);
    assert.equal(readFileSync(file, "utf8").includes(secret), false);
  },
  async "Signing in with one click, after which the model restarts"(k) {
    const account = () => k.accounts.sim;
    await k.until("state known", () => account()?.signed_in === true);
    await k.send({ type: "send", agent: "a", text: "/logout" });
    await k.until("a is idle", () => k.status("a") === "idle");
    assert.equal(await k.send({ type: "check_accounts" }), null);
    await k.until("signed out", () => account().signed_in === false);
    assert.equal(await k.send({ type: "sign_in", harness: "sim" }), null);
    await k.until("link to the sign-in page", () => account().busy && account().link?.startsWith("https://"));
    assert.equal(await k.send({ type: "cancel_sign_in", harness: "sim" }), null);
    assert.deepEqual([account().busy, account().link, account().signed_in], [false, null, false]);
    const starts = k.starts.a ?? 0;
    assert.equal(await k.send({ type: "sign_in", harness: "sim" }), null);
    await k.until("restarts", () => (k.starts.a ?? 0) > starts);
    await k.until("signed in", () => account().signed_in && !account().busy && k.status("a") === "idle");
    assert.match(await k.send({ type: "sign_in", harness: "missing" }), /missing/);
  },
  async "A crash is reported, a restart helps"(k) {
    await k.send({ type: "send", agent: "c", text: "/crash" });
    await k.until("c is down", () => k.status("c") === "down");
    await k.send({ type: "restart_agent", agent: "c" });
    await k.until("c is idle", () => k.status("c") === "idle");
    await k.send({ type: "send", agent: "c", text: "/say back again" });
    await k.until("c answers", () => k.entries("c", "message").some((m) => m.text === "back again"));
  },
  async "Settings apply at once and are already in the page"(k) {
    const set = (change) => k.send({ type: "set_settings", settings: { ...k.state().settings, ...change } });
    assert.match(await set({ max_wakes: 0 }), /between 1 and 500/);
    assert.equal(await set({ mode: "dark", theme: "paper", max_wakes: 12 }), null);
    assert.equal(k.state().settings.max_wakes, 12);
    assert.match(await (await k.http("/")).text(), /<html lang="en" data-mode="dark" data-theme="paper">/);
  },
  async "Two sub-agents change the same file at the same time, and nothing is lost"(k) {
    const git = (...args) => spawnSync("git", ["-c", "user.name=x", "-c", "user.email=x@x", ...args], { cwd: project, encoding: "utf8" }).stdout;
    const file = join(project, "a.txt"), lines = Array.from({ length: 20 }, (_, i) => `Line ${i + 1}.`);
    const delegate = (agent, goal) => k.send({ type: "send", agent: "a", text: `/call delegate_task ${JSON.stringify({ agent, goal, isolated: true })}` });
    const last = (agent) => k.entries(agent, "changes").at(-1);
    const rest = () => k.until("everyone is idle", () => k.state().agents.every((a) => a.status === "idle" && a.queued === 0));
    const { writer } = k.state();
    assert.equal(await k.send({ type: "set_relations", agent: "b", co: [], leads: ["a"] }), null);
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: [], leads: ["a"] }), null);
    assert.equal(await k.send({ type: "set_writer", agent: "a" }), null);

    await delegate("b", "/replace a.txt x => y");
    await k.until("no task without a repository", () => k.entries("a", "input").some((i) => i.text.includes("does not belong to a Git repository")));
    await rest();

    writeFileSync(file, `${lines.join("\n")}\n`);
    git("init", "--quiet"); git("add", "a.txt"); git("commit", "--quiet", "-m", "x");
    // Not committed yet, and still part of both copies.
    writeFileSync(file, readFileSync(file, "utf8").replace("Line 10.", "Line 10 open."));
    const before = readFileSync(file, "utf8"), status = git("status", "--porcelain");
    await delegate("b", "/replace a.txt Line 2. => Line 2 from b.");
    await delegate("c", "/replace a.txt Line 18. => Line 18 from c.");
    await k.until("both done", () => last("b")?.state === "open" && last("c")?.state === "open");
    await rest();
    assert.equal(readFileSync(file, "utf8"), before, "the project stays untouched until the decision");
    assert.equal(git("status", "--porcelain"), status);
    assert.deepEqual(last("b").files, [{ path: "a.txt", added: 1, removed: 1 }]);
    assert.equal(await k.send({ type: "diff", id: last("b").request }), null);
    assert.match(k.diffs[last("b").request], /-Line 2\.\n\+Line 2 from b\./);

    // The human takes over one part, the lead agent the other one, with consent.
    assert.equal(await k.send({ type: "settle_changes", id: last("b").request, accept: true }), null);
    assert.match(await k.send({ type: "settle_changes", id: last("b").request, accept: true }), /already been decided/);
    await k.send({ type: "send", agent: "a", text: `/call settle_changes {"id":${last("c").request},"accept":true}` });
    const question = await k.until("approval", () => k.entries("a", "approval").find((e) => e.title === "ApplyChanges" && e.allowed === null));
    assert.equal(question.detail, "a.txt +1 −1");
    assert.equal(await k.send({ type: "answer_approval", agent: "a", id: question.id, allow: true }), null);
    await k.until("applied", () => last("c").state === "applied");
    const text = readFileSync(file, "utf8");
    for (const part of ["Line 2 from b.", "Line 10 open.", "Line 18 from c."]) assert.ok(text.includes(part), part);
    await rest();

    // A conflict changes nothing, and the changes can still be dropped.
    await delegate("b", "/replace a.txt Line 5. => Line 5 from b.");
    await k.until("done", () => last("b").state === "open");
    await rest();
    const own = text.replace("Line 5.", "Line 5 from the human.");
    writeFileSync(file, own);
    assert.match(await k.send({ type: "settle_changes", id: last("b").request, accept: true }), /in the meantime, in a\.txt/);
    assert.equal(readFileSync(file, "utf8"), own);
    assert.equal(await k.send({ type: "settle_changes", id: last("b").request, accept: false }), null);
    assert.equal(last("b").state, "discarded");
    await k.until("copies removed", () => git("worktree", "list", "--porcelain").match(/^worktree /gm).length === 1);
    assert.equal(git("log", "--all", "--oneline").trim().split("\n").length, 1);

    assert.equal(await k.send({ type: "set_relations", agent: "b", co: [], leads: ["a"] }), null);
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: [], leads: [] }), null);
    assert.equal(await k.send({ type: "set_writer", agent: writer }), null);
  },
  async "Every model is addressed in its own language"(k) {
    const overview = async (agent) => {
      const count = k.entries(agent, "message").length;
      await k.send({ type: "send", agent, text: "/call room_overview {}" });
      const said = await k.until(`${agent} answers`, () => k.status(agent) === "idle" && k.entries(agent, "message")[count]);
      return JSON.parse(said.text).others;
    };
    assert.equal(await k.send({ type: "set_languages", agent: "b", prompt: "zh", reply: "en" }), null);
    await k.until("b restarted", () => k.agent("b").prompt_language === "zh" && k.status("b") === "idle");
    assert.equal((await overview("a")).find((o) => o.name === "b").write_in, "Simplified Chinese");
    assert.equal((await overview("b")).find((o) => o.name === "a").write_in, "英文");
    await k.send({ type: "send", agent: "b", text: '/call ask_agent {"agent":"missing","question":"?"}' });
    await k.until("error in Chinese", () => k.entries("b", "tool").some((t) => t.ok === false && t.output.includes("这里没有")));
    assert.match(await k.send({ type: "set_languages", agent: "a", prompt: "de", reply: null }), /Command not understood/);
    await k.until("b is idle", () => k.status("b") === "idle");
  },
  async "The interface follows the operating system or the setting"(k) {
    const set = (language) => k.send({ type: "set_settings", settings: { ...k.state().settings, language } });
    assert.deepEqual([k.state().language, k.state().settings.language], ["en", null]);
    assert.equal(await set("zh"), null);
    assert.equal(k.state().language, "zh");
    assert.match(await (await k.http("/")).text(), /<html lang="zh-Hans"/);
    assert.match(await k.send({ type: "restart_agent", agent: "missing" }), /不存在/);
    assert.equal(await set("de"), null);
    assert.match(await k.send({ type: "restart_agent", agent: "missing" }), /gibt es nicht/);
    assert.equal(await set(null), null);
    assert.equal(k.state().language, "en");
    assert.match(await k.send({ type: "restart_agent", agent: "missing" }), /does not exist/);
  },
  async "Access only with a token and only locally"(k) {
    const body = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" });
    assert.equal(await http(k.url, { body }), 401);
    assert.equal(await http(k.url, { body, headers: { authorization: `Bearer ${k.token}` } }), 401, "the token of the interface does not work for MCP");
    assert.equal(await http(k.url, { body, headers: { host: "evil.example" } }), 403);
    assert.equal(await http(k.url, { body, headers: { origin: "http://evil.example" } }), 403);
    await assert.rejects(connect(k.url, "wrong"));
  },
};

try {
  let k = await start(dir, ["a=sim", "b=sim", "c=sim"], { project, home });
  await k.until("everyone is ready", () => k.state().agents.every((a) => a.status === "idle"));
  for (const [name, run] of Object.entries(tests)) {
    await k.until("everyone is idle", () => k.state().agents.every((a) => a.status === "idle"));
    await run(k);
    console.log(`ok  ${name}`);
  }

  await assert.rejects(start(dir, [], { project }), /exited with 1/);
  console.log("ok  A second Konklave for the same room is refused");

  const before = k.entries("a", "input").length;
  await k.stop();
  k = await start(dir, [], { project });
  assert.equal(k.entries("a", "input").length, before);
  assert.deepEqual(k.state().agents.map((a) => a.name), ["a", "b", "c"]);
  assert.equal(k.state().agents[1].relations.a, "lead");
  assert.equal(k.state().writer, "b");
  assert.equal(k.state().settings.theme, "paper");
  assert.equal(k.agent("c").model, "sim-quick");
  assert.equal(k.agent("b").prompt_language, "zh");
  assert.deepEqual(k.state().servers.map((s) => s.name), ["probe"]);

  // One task is running and one is waiting when the program dies without warning.
  for (const goal of ["/slow 400", "/say Second task."]) await k.send({ type: "send", agent: "a", text: `/call delegate_task {"agent":"b","goal":"${goal}"}` });
  await k.until("one is running, one is waiting", () => k.status("a") === "idle" && k.status("b") === "working" && k.agent("b").queued === 1);
  const used = k.agent("a").tokens;
  assert.ok(used.output > 0);
  await k.stop("SIGKILL");
  k = await start(dir, [], { project });
  const results = () => k.entries("a", "input").filter((i) => i.purpose === "result").map((i) => i.text);
  await k.until("both results", () => results().at(-2)?.includes("cut off") && results().at(-1)?.includes("Second task."));
  assert.equal(k.entries("b", "input").filter((i) => i.text === "/slow 400").length, 1, "nothing runs twice");
  assert.ok(k.agent("a").tokens.output >= used.output);
  await k.until("everyone is idle", () => k.state().agents.every((a) => a.status === "idle"));
  await k.stop();
  console.log("ok  Open tasks survive even a crash, without running twice");

  k = await start(dir, [], { project, language: "zh_CN.UTF-8" });
  // macOS and Windows take the language from the system, not from the environment.
  if (process.platform === "linux") assert.deepEqual([k.state().language, k.state().system_language], ["zh", "zh"]);
  await k.stop();
  console.log("ok  History, choice of model, languages, MCP servers, roles, right to write and settings survive the restart");

  // With pipes: the process in the background must not keep them open, or this would wait for its end.
  const konklave = (...flags) => spawnSync(BIN, [...flags, "--no-update", "--data-dir", dir, project], { stdio: "pipe", timeout: 60000 }).status;
  assert.equal(konklave("--stop"), 0, "nothing runs, nothing to stop");
  assert.equal(konklave("--no-open"), 0);
  assert.equal(konklave("--no-daemon", "--no-open"), 1, "the room is taken");
  assert.equal(konklave("--background"), 0, "a second autostart is no error, also from an entry of an older version");
  assert.equal(konklave("--stop"), 0);
  k = await start(dir, [], { project });
  console.log("ok  A start leaves the terminal, a later call ends the program");

  // Without a folder: the current one the first time, then the room used last, wherever the command is run.
  await k.stop();
  const fresh = join(dir, "fresh"), gone = join(other, "gone"), unnamed = { project: null, cwd: other };
  mkdirSync(fresh); mkdirSync(gone);
  const opened = async (agents, options, use) => {
    const one = await start(fresh, agents, options), path = one.state().project;
    if (use) assert.equal(await one.send({ type: "in_use" }), null);
    await one.stop();
    return path;
  };
  const real = (path) => realpathSync(path);
  assert.equal(await opened(["a=sim"], unnamed, false), real(other));
  assert.equal(await opened(["a=sim"], { project }, true), real(project));
  assert.equal(await opened([], unnamed, false), real(project), "the room used last");
  assert.equal(await opened(["a=sim"], { project: gone }, true), real(gone));
  rmSync(gone, { recursive: true });
  assert.equal(await opened([], unnamed, false), real(project), "the folder of the last one is gone");
  // Restarting keeps the room, even if another one was used in the meantime.
  const one = await start(fresh, [], unnamed);
  assert.equal(await opened(["a=sim"], { project: other }, true), real(other));
  assert.equal(await one.send({ type: "restart" }), null);
  await new Promise((r) => setTimeout(r, 1500));
  let anew = null;
  for (let i = 0; i < 100 && !anew; i++) { anew = await connect(one.url, one.token).catch(() => null); if (!anew) await new Promise((r) => setTimeout(r, 200)); }
  assert.equal(anew?.state().project, real(project));
  await anew.send({ type: "quit" });
  await one.exited;
  console.log("ok  Without a folder, the room used last opens");
  k = await start(dir, [], { project });

  assert.equal(k.state().autostart, false);
  assert.equal(await k.send({ type: "set_autostart", on: true }), null);
  assert.equal(k.state().autostart, true);
  await k.stop();
  k = await start(dir, [], { project });
  assert.equal(k.state().autostart, true, "the entry belongs to the system and survives the restart");
  assert.equal(await k.send({ type: "set_autostart", on: false }), null);
  assert.equal(k.state().autostart, false);
  console.log("ok  Autostart can be switched on and off");

  assert.equal(await k.send({ type: "center_window" }), null);
  assert.equal(await k.send({ type: "restart" }), null);
  await new Promise((r) => setTimeout(r, 1500));
  // A window that is open keeps its address and its token, and finds the new program by itself.
  let again = null;
  for (let i = 0; i < 100 && !again; i++) { again = await connect(k.url, k.token).catch(() => null); if (!again) await new Promise((r) => setTimeout(r, 200)); }
  assert.ok(again, "reachable at the same address and with the same token after the restart");
  k = { ...k, ...again };
  assert.equal(k.state().autostart, false);
  console.log("ok  Restart from the window, and the window finds the new program again");

  assert.equal(await k.send({ type: "quit" }), null);
  assert.equal(await k.exited, 0);
  console.log("ok  Quitting from the window");
} finally {
  await cleanUp(dir, project, other, home);
}
