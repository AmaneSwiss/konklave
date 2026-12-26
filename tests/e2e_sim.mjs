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
  async "A new installation starts with the documented settings, light or dark like the system"(k) {
    const { mode, max_wakes, max_depth, posting, new_access, reply_language } = k.state().settings;
    assert.deepEqual([mode, max_wakes, max_depth, posting, new_access, reply_language], ["system", null, null, "direct", "ask", "en"]);
    const page = async () => (await (await fetch(k.url.origin)).text()).match(/data-mode="(\w+)"/)[1];
    assert.ok(["system", "light", "dark"].includes(k.state().system_mode));
    assert.equal(await page(), k.state().system_mode, "the first frame already has it");
    const set = (mode) => k.send({ type: "set_settings", settings: { ...k.state().settings, mode } });
    for (const mode of ["light", "dark"]) { assert.equal(await set(mode), null); assert.equal(await page(), mode, "the choice of the human wins"); }
    assert.equal(await set("system"), null);
  },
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
  async "Roles reach the model after a restart, and the others learn of them"(k) {
    const told = async (agent) => {
      const turns = k.entries(agent, "turn_ended").length;
      await k.send({ type: "send", agent, text: "/roles" });
      // The simulated model types the whole role text word by word.
      await k.until("roles told", () => k.entries(agent, "turn_ended").length > turns, 30);
      return k.entries(agent, "message").at(-1).text;
    };
    const restarted = async (command) => {
      assert.equal(await k.send(command), null);
      // The restart of a simulated model is over too quickly to see it.
      await new Promise((r) => setTimeout(r, 500));
      await k.until("ready", () => k.status("b") === "idle");
    };
    assert.match(await told("b"), /- Planner: [^]*- Tester: [^]*- Runner: /, "all of them without a choice");
    await restarted({ type: "set_roles", agent: "b", roles: ["reviewer"] });
    const one = await told("b");
    assert.ok(one.includes("- Reviewer: ") && one.includes("Do not fix the findings yourself") && !one.includes("Keep to the plan"), one);
    assert.ok(one.includes("- Coder: Implement what was agreed.\n") && one.includes("- Sound designer: "), "the others in short");
    await k.send({ type: "send", agent: "a", text: "/call room_overview {}" });
    await k.until("a knows", () => k.entries("a", "tool").some((t) => t.name === "room_overview" && t.output.includes('"roles":["Reviewer"]')));
    const { settings } = k.state(), role = { id: "own-1", name: "Writer", text: "Write the manual." };
    assert.match(await k.send({ type: "set_settings", settings: { ...settings, roles: [{ ...role, name: " " }] } }), /needs a name/);
    assert.equal(await k.send({ type: "set_settings", settings: { ...settings, roles: [role] } }), null);
    await restarted({ type: "set_roles", agent: "b", roles: ["reviewer", "own-1"] });
    assert.match(await told("b"), /- Writer: Write the manual\./);
    assert.deepEqual(k.state().roles.at(-1), { ...role, built_in: false, changed: false });
  },
  async "The columns can be put in another order"(k) {
    const names = () => k.state().agents.map((a) => a.name).join();
    assert.equal(await k.send({ type: "move_agent", agent: "c", before: "a" }), null);
    await k.until("c in front", () => names() === "c,a,b");
    assert.match(await k.send({ type: "move_agent", agent: "c", before: "nobody" }), /nobody/);
    assert.equal(await k.send({ type: "move_agent", agent: "c" }), null);
    await k.until("c at the end", () => names() === "a,b,c");
  },
  async "A language server of a model shows while it reads the workspace"(k) {
    if (process.platform !== "linux") return; // Only Linux tells which processes run below Konklave.
    assert.equal(await k.send({ type: "send", agent: "b", text: "/server 5" }), null);
    const reading = await k.until("it reads", () => k.state().indexing?.reading.includes("rust-analyzer") && k.state().indexing, 15);
    assert.equal(reading.ready, 0);
    await k.until("it has read", () => k.state().indexing.reading.length === 0, 30);
    await k.until("b is idle", () => k.status("b") === "idle");
  },
  async "The context can be compacted, after the running turn"(k) {
    assert.equal(k.agent("a").has_session, true);
    await k.send({ type: "send", agent: "a", text: "/slow 10" });
    await k.until("a is working", () => k.status("a") === "working");
    await k.send({ type: "send", agent: "a", text: "/compact" });
    assert.equal(k.agent("a").waiting.at(-1).text, "/compact");
    const entry = await k.until("compacted", () => k.entries("a", "tool").find((t) => t.name === "Compact" && t.ok));
    assert.equal(entry.output, "48000 → 4000 tokens");
    await k.until("a done", () => k.status("a") === "idle" && k.agent("a").context_percent === 4);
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
    assert.deepEqual([settings.round_blind, settings.round_replies], [false, 0]);
    assert.match(await k.send({ type: "send_round", agents: [], text: "Hello" }), /at least one/);
    assert.match(await k.send({ type: "set_settings", settings: { ...settings, round_replies: 9 } }), /3 times at most/);
    assert.match(await k.send({ type: "set_settings", settings: { ...settings, max_depth: 0 } }), /between 1 and 100/);
    assert.equal(await k.send({ type: "set_settings", settings: { ...settings, round_blind: true, round_replies: 1 } }), null);
    assert.equal(await k.send({ type: "send_round", agents: ["a", "c"], text: "Tabs or spaces?" }), null);
    const others = (name) => k.entries(name, "input").find((i) => i.about?.type === "others");
    await k.until("both get what the other one answered", () => others("a") && others("c"));
    assert.deepEqual([others("a").from.type, others("a").about.round, others("a").about.of], ["hub", 2, 2]);
    assert.match(others("a").text, /^c:\n/);
    await k.until("the round is over", () => k.state().rounds.length === 0);
    assert.equal(k.entries("b", "input").some((i) => i.text === "Tabs or spaces?"), false, "b was not selected");
    assert.equal(await k.send({ type: "set_settings", settings }), null);
  },
  async "A new window gets the end of a long history, and the rest on request"(k) {
    await k.send({ type: "send", agent: "b", text: Array.from({ length: 450 }, (_, i) => `/say line ${i}`).join("\n") });
    await k.until("everything is said", () => k.status("b") === "idle" && k.entries("b", "message").at(-1)?.text === "line 449", 20);
    const late = await connect(k.url, k.token), of = (c) => c.all().filter((r) => r.agent === "b").map((r) => r.seq);
    assert.equal(of(late).length, 50);
    assert.deepEqual(of(late), of(k).slice(-50));
    assert.equal(late.earlier().b, of(late)[0]);
    for (let i = 0; i < 20 && late.earlier().b; i++) {
      const before = late.earlier().b;
      assert.equal(await late.send({ type: "earlier", agent: "b", before }), null);
      await late.until("more arrives", () => late.earlier().b !== before);
    }
    assert.deepEqual(of(late), of(k), "nothing is missing, nothing is there twice");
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
  async "Messages between models wake the recipient or are left for its next turn"(k) {
    const write = (text) => k.send({ type: "send", agent: "a", text: `/call send_message ${JSON.stringify({ agent: "c", text })}` });
    const got = () => k.entries("c", "input").filter((i) => i.from.name === "a").map((i) => i.text);
    const rest = () => k.until("both are idle", () => ["a", "c"].every((name) => k.status(name) === "idle"));
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: ["a"], leads: [] }), null);
    await rest();
    await write("by default");
    await k.until("c is woken", () => got().at(-1) === "by default");
    await rest();
    const set = (to, posting) => k.send({ type: "set_posting", agent: "a", to, posting });
    assert.match(await set("nobody", "leave"), /nobody/);
    // The default of all rooms, then the model, then the single recipient.
    const everywhere = (posting) => k.send({ type: "set_settings", settings: { ...k.state().settings, posting } });
    assert.equal(await everywhere("leave"), null);
    assert.equal(await set(null, "direct"), null);
    // Directly into a running turn, or after it.
    for (const [posting, injected] of [["direct", true], ["auto", false]]) {
      assert.equal(await set("c", posting), null);
      await k.send({ type: "send", agent: "c", text: "/slow 60" });
      await k.until("c is working", () => k.status("c") === "working");
      await write(`as ${posting}`);
      await k.until("it arrives", () => got().at(-1) === `as ${posting}`);
      await rest();
      assert.equal(k.entries("c", "input").at(-1).injected, injected, posting);
    }
    assert.equal(await set("c", "leave"), null);
    await write("for later");
    await k.until("it waits", () => k.agent("c").mail.length === 1);
    await rest();
    await new Promise((r) => setTimeout(r, 300));
    assert.deepEqual([got().at(-1), k.agent("c").mail[0].text, k.agent("c").mail[0].posting, k.agent("c").waiting.length], ["as auto", "for later", "leave", 0]);
    await k.send({ type: "send", agent: "c", text: "Anything new?" });
    await k.until("it came along", () => k.agent("c").mail.length === 0 && got().at(-1) === "for later");
    await rest();
    assert.equal(k.entries("c", "input").at(-1).text, "Anything new?", "one turn for both, the human last");
    await write("left again");
    await k.until("it waits", () => k.agent("c").mail.length === 1);
    assert.equal(await set("c", null), null);
    await k.until("the new choice delivers it", () => got().at(-1) === "left again");
    await rest();
    assert.equal(await set("b", "leave"), null);
    // The result of a task: waiting in sight, or directly into the running turn.
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: [], leads: ["a"] }), null);
    for (const posting of ["auto", "direct"]) {
      assert.equal(await everywhere(posting), null);
      await k.send({ type: "send", agent: "a", text: `/call delegate_task ${JSON.stringify({ agent: "c", goal: `/say result ${posting}` })}\n/slow 60` });
      if (posting === "auto") {
        const item = await k.until("the result waits", () => k.agent("a").mail[0]);
        assert.deepEqual([item.from, item.purpose, item.about.type, item.text, k.status("a")], ["c", "result", "task_done", "result auto", "working"]);
      }
      const result = await k.until("the result arrives", () => k.entries("a", "input").find((i) => i.text === `result ${posting}`));
      assert.equal(result.injected, posting === "direct", posting);
      assert.equal(k.agent("a").mail.length, 0);
      await rest();
    }
    assert.equal(await everywhere("auto"), null);
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: [], leads: [] }), null);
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
    assert.deepEqual(k.agent("guest").relations, { a: "co", b: "co", c: "co" }, "a new model exchanges with everyone");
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
  async "A dialog can be cleared: the model stays with its settings and starts again"(k) {
    const room = k.rooms().rooms.find((r) => r.current).path, mine = () => k.all().filter((r) => r.agent === "blank");
    assert.equal(await k.send({ type: "add_agent", spec: { name: "blank", harness: "sim", access: "read", roles: ["tester"] } }), null);
    await k.until("blank is there", () => k.status("blank") === "idle");
    assert.equal(await k.send({ type: "send", agent: "blank", text: "/say hello" }), null);
    await k.until("blank answered", () => k.status("blank") === "idle" && k.agent("blank").has_session && k.entries("blank", "message").some((m) => m.text === "hello"));
    const others = k.all().filter((r) => r.agent !== "blank").length;
    assert.equal(await k.send({ type: "clear_column", room, agent: "blank" }), null);
    await k.until("only the note about the new session is left", () => mine().length === 1 && mine()[0].entry.kind === "note");
    await k.until("blank is back", () => k.status("blank") === "idle");
    assert.deepEqual([k.agent("blank").access, k.agent("blank").roles, k.agent("blank").has_session], ["read", ["tester"], false]);
    assert.equal(k.all().filter((r) => r.agent !== "blank").length, others, "the others keep theirs");
    assert.match(await k.send({ type: "clear_column", room, agent: "nobody" }), /\S/);
    assert.equal(await k.send({ type: "remove_column", room, agent: "blank" }), null);
    await k.until("blank is gone", () => !k.agent("blank") && !mine().length);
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
    assert.match(await k.send({ type: "clear_room", path }), /\S/, "the same for clearing");
    assert.match(await k.send({ type: "remove_room", path: k.rooms().rooms.find((r) => r.current).path }), /\S/);

    // A room that nobody runs gets its order at the start.
    assert.equal(spawnSync(BIN, ["--stop", "--no-update", "--data-dir", dir, path], { stdio: "pipe", timeout: 60000 }).status, 0);
    assert.equal(await k.send({ type: "clear_room", path }), null);
    await k.until("emptied, and the model stays without its session", () => JSON.stringify(room().columns.map((c) => [c.agent, c.entries, c.session_id])) === '[["sim",0,null]]');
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
  async "A model changes its provider and its color, and keeps name, history and roles"(k) {
    const me = () => k.agent("mover"), said = (text) => k.entries("mover", "message").some((m) => m.text === text);
    const provider = { id: "strata", base_url: "http://127.0.0.1:9/v1", key_env: null };
    const change = (more) => k.send({ type: "change_program", agent: "mover", ...more });
    const next = k.state().next_color;
    assert.equal(await k.send({ type: "add_agent", spec: { name: "mover", harness: "sim", access: "read", roles: ["tester"] } }), null);
    await k.until("mover is there", () => k.status("mover") === "idle");
    assert.equal(me().color, next, "a new model gets the color that was announced");
    assert.equal(k.state().agents.filter((a) => a.color === next).length, 1);
    assert.equal(await k.send({ type: "set_color", agent: "mover", color: 11 }), null);
    await k.until("another color", () => me().color === 11);
    assert.match(await k.send({ type: "set_color", agent: "mover", color: 12 }), /no such color/);

    assert.match(await change({ harness: "nothing" }), /nothing/);
    assert.match(await change({ harness: "sim", provider }), /\S/, "this program takes no address");
    await k.send({ type: "send", agent: "mover", text: "/say the secret word is plum" });
    await k.until("said", () => k.status("mover") === "idle" && said("the secret word is plum"));
    await k.send({ type: "send", agent: "mover", text: "/slow 30" });
    await k.until("mover works", () => k.status("mover") === "working");
    assert.equal(await change({ harness: "abacus", provider, model: "some-model" }), null);
    await k.until("announced", () => me().next_program?.harness === "abacus");
    assert.deepEqual([me().harness, k.status("mover")], ["sim", "working"], "the answer is finished first");
    await k.until("changed", () => me().harness === "abacus" && !me().next_program, 20);
    assert.ok(k.entries("mover", "message").some((m) => m.text.includes("30")), "the answer is complete");
    assert.deepEqual([me().provider.id, me().model, me().roles, me().access, me().color, me().has_session], ["strata", "some-model", ["tester"], "read", 11, false]);
    assert.ok(said("the secret word is plum"), "the history stays");

    // Back again, this time with the dialog as something to read.
    assert.equal(await change({ harness: "sim", handover: true }), null);
    await k.until("back", () => me().harness === "sim" && me().provider == null, 20);
    const file = (await k.until("told to read", () => k.entries("mover", "input").find((i) => i.about?.type === "chat"), 20)).text;
    assert.ok(file.startsWith(k.shared()) && readFileSync(file, "utf8").includes("the secret word is plum"), file);
    await k.until("mover is idle", () => k.status("mover") === "idle");
    await k.send({ type: "remove_agent", agent: "mover" });
    await k.until("removed", () => !me(), 20);
    assert.equal(await k.send({ type: "reset_template", template: "strata" }), null);
  },
  async "An adviser starts helpers in its own chat, and they clean up after themselves"(k) {
    const lead = () => k.agent("lead"), helpers = () => k.state().agents.filter((a) => a.helps === "lead"), named = (n) => `lead-helper-${n}`;
    const task = (goal, more = {}) => `/call delegate_task ${JSON.stringify({ agent: "helper", goal, ...more })}`;
    const ask = (text) => k.send({ type: "send", agent: "lead", text });
    assert.equal(await k.send({ type: "add_agent", spec: { name: "lead", harness: "sim", access: "ask" } }), null);
    await k.until("lead is there", () => k.status("lead") === "idle");
    assert.match(await k.send({ type: "set_advisor", agent: "lead", advisor: { harness: "nothing" } }), /nothing/);
    assert.match(await k.send({ type: "set_advisor", agent: "lead", advisor: { harness: "sim", count: 9 } }), /1 to 8/);
    assert.equal(await k.send({ type: "set_advisor", agent: "lead", advisor: { harness: "sim", model: "sim-quick" } }), null);
    await k.until("on", () => lead().advisor?.count === 3 && k.status("lead") === "idle");
    const color = k.state().next_color;

    await ask([task("/slow 200"), task("/approve one"), task("/approve two"), task("/say too much")].join("\n"));
    await k.until("three at once", () => helpers().length === 3, 20);
    assert.deepEqual(helpers().map((a) => [a.model, a.access, a.color]), Array(3).fill(["sim-quick", "ask", lead().color]));
    assert.equal(k.state().next_color, color, "helpers take no color away");
    await k.until("the fourth is refused", () => k.entries("lead", "tool").some((e) => /3 helpers are working already/.test(e.output)), 20);
    for (const n of [2, 3]) {
      const open = await k.until("approval of a helper", () => k.entries(named(n), "approval").find((e) => e.allowed === null), 20);
      assert.equal(open.on_behalf_of, "lead");
      assert.equal(await k.send({ type: "answer_approval", agent: named(n), id: open.id, allow: true }), null);
      await k.until("it is gone with its dialog", () => !k.agent(named(n)) && !k.all().some((r) => r.agent === named(n)), 20);
    }
    await k.until("all are gone", () => helpers().length === 0 && k.status("lead") === "idle", 30);
    await k.until("all results", () => k.entries("lead", "input").filter((i) => i.purpose === "result").length === 3, 20);

    // Whoever may do everything without asking leads helpers that may too, as long as it may write itself.
    const results = () => k.entries("lead", "input").filter((i) => i.purpose === "result");
    const before = results().length, { writer } = k.state();
    assert.equal(await k.send({ type: "set_writer", agent: "lead" }), null);
    assert.equal(await k.send({ type: "set_access", agent: "lead", access: "full" }), null);
    await k.until("full", () => lead().access === "full" && k.status("lead") === "idle", 20);
    await ask([task("/approve three"), task("/approve four")].join("\n"));
    await k.until("done without a question", () => results().length === before + 2 && !helpers().length && k.status("lead") === "idle", 30);
    assert.ok(results().slice(-2).every((r) => /Allowed, done/.test(r.text)), JSON.stringify(results().slice(-2)));
    assert.equal(await k.send({ type: "set_writer", agent: writer }), null);

    // Ended by the human: the lead learns of it.
    await ask(task("/slow 400"));
    await k.until("another one", () => k.status(named(1)) === "working", 20);
    assert.equal(await k.send({ type: "remove_agent", agent: named(1) }), null);
    await k.until("the lead knows", () => k.entries("lead", "input").filter((i) => i.purpose === "result").length === before + 3 && !helpers().length, 20);
    assert.match(k.entries("lead", "input").filter((i) => i.purpose === "result").at(-1).text, /was ended before it was done/);
    assert.equal(await k.send({ type: "set_advisor", agent: "lead" }), null);
    await k.until("off", () => !lead().advisor && k.status("lead") === "idle");
    await k.send({ type: "list_chats" });
    await k.until("no traces among the chats", () => k.rooms()?.rooms.find((r) => r.current).columns.every((c) => !c.agent.includes("-helper-")));
    await k.send({ type: "remove_agent", agent: "lead" });
    await k.until("removed", () => !lead(), 20);
  },
  async "Decisions go to whoever can make them, and the work goes on meanwhile"(k) {
    const ask = (more = {}) => `/call request_decision ${JSON.stringify({ question: "Which format?", why: "Hard to change.", options: [{ label: "JSON" }, { label: "TOML" }], recommended: 1, ...more })}`;
    const mine = () => k.entries("a", "decision"), send = (agent, text) => k.send({ type: "send", agent, text });
    const idle = () => k.until("everyone is idle", () => k.state().agents.every((a) => a.status === "idle"));
    assert.equal(k.state().decider, null);
    await send("a", `${ask()}\n/say Going on.`);
    await k.until("it goes on", () => k.entries("a", "message").some((m) => m.text === "Going on.") && k.status("a") === "idle");
    assert.equal(mine().at(-1).to.type, "human");
    assert.match(await k.send({ type: "decide", id: mine().at(-1).id }), /Choose an option/);
    assert.equal(await k.send({ type: "decide", id: mine().at(-1).id, option: 1, comment: "with comments" }), null);
    await k.until("it learns of it", () => k.entries("a", "input").some((i) => i.about?.type === "decided" && /TOML/.test(i.text) && /with comments/.test(i.text)));
    assert.deepEqual(mine().at(-1).verdict, { option: 1, comment: "with comments", by: { type: "human" } });
    assert.match(await k.send({ type: "decide", id: mine().at(-1).id, option: 1 }), /no longer open/);
    await idle();

    // A model in place of the human, for approvals too. It leaves this one open, so it gets it twice and then the human.
    assert.match(await k.send({ type: "set_decider", agent: "nobody" }), /nobody/);
    assert.equal(await k.send({ type: "set_decider", agent: "c" }), null);
    await idle();
    assert.equal(k.state().decider, "c");
    await send("a", "/approve cargo test");
    const open = () => k.entries("a", "approval").at(-1);
    await k.until("the model is asked", () => k.entries("c", "input").filter((i) => i.about?.type === "approval_wanted").length === 2, 20);
    await k.until("then the human", () => k.status("c") === "idle" && open().allowed === null && !open().to, 20);
    assert.equal(await k.send({ type: "answer_approval", agent: "a", id: open().id, allow: true }), null);
    await idle();
    // This time it decides itself.
    await send("c", "/slow 60");
    await send("a", "/approve cargo build");
    await k.until("asked again", () => open().detail === "cargo build" && open().to === "c");
    const id = await k.until("delivered", () => k.entries("c", "input").findLast((i) => i.about?.type === "approval_wanted" && /cargo build/.test(i.text))?.about.id, 20);
    await send("c", `/call decide ${JSON.stringify({ id, option: 1, comment: "fits the task" })}`);
    await k.until("allowed by the model", () => open().allowed === true && open().decided_by?.[0] === "c", 20);
    await idle();
    assert.equal(await k.send({ type: "set_decider", agent: null }), null);
    await idle();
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
    assert.equal(await set({ max_wakes: null }), null);
    assert.equal(k.state().settings.max_wakes, null);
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
    // Only once the client rests without a decision, the human is asked.
    assert.deepEqual([last("b").left, last("c").left], [true, true]);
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
    // A helper in its own copy runs commands without asking, like its adviser.
    assert.equal(await k.send({ type: "add_agent", spec: { name: "boss", harness: "sim", access: "full" } }), null);
    await k.until("boss is there", () => k.status("boss") === "idle");
    assert.equal(await k.send({ type: "set_advisor", agent: "boss", advisor: { harness: "sim" } }), null);
    await k.until("adviser", () => k.agent("boss").advisor && k.status("boss") === "idle");
    assert.equal(await k.send({ type: "set_writer", agent: "boss" }), null);
    await k.send({ type: "send", agent: "boss", text: `/call delegate_task ${JSON.stringify({ agent: "helper", goal: "/approve cargo test", isolated: true })}` });
    await k.until("done without a question", () => k.entries("boss", "input").some((i) => i.purpose === "result" && /Allowed, done/.test(i.text)), 20);
    await k.until("the helper has left", () => k.state().agents.every((a) => !a.helps) && k.status("boss") === "idle", 20);
    assert.equal(await k.send({ type: "set_writer", agent: "a" }), null);
    await k.send({ type: "remove_agent", agent: "boss" });
    await k.until("removed", () => !k.agent("boss"), 20);
    await k.until("copies removed", () => git("worktree", "list", "--porcelain").match(/^worktree /gm).length === 1);
    assert.equal(git("log", "--all", "--oneline").trim().split("\n").length, 1);

    assert.equal(await k.send({ type: "set_relations", agent: "b", co: [], leads: ["a"] }), null);
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: [], leads: [] }), null);
    assert.equal(await k.send({ type: "set_writer", agent: writer }), null);
  },
  async "A worker reports on its task, the human pauses it, and it goes on once"(k) {
    const goal = '/call report_progress {"text":"Half way."}\n/slow 300';
    await k.send({ type: "send", agent: "a", text: `/call delegate_task ${JSON.stringify({ agent: "b", goal })}` });
    const task = await k.until("b works on it", () => k.state().requests.find((r) => r.from === "a" && r.to === "b" && r.state === "running"));
    const about = (agent, type) => k.entries(agent, "input").filter((i) => i.about?.type === type && i.about.id === task.id);
    await k.until("the note reaches a", () => about("a", "progress").some((i) => i.from.name === "b" && i.text === "Half way."));
    assert.equal(k.status("b"), "working", "the note does not end the work");
    assert.equal(await k.send({ type: "pause_request", id: task.id }), null);
    assert.match(await k.send({ type: "pause_request", id: task.id }), /already paused/);
    await k.until("b is asked to stop at a safe point", () => about("b", "pause_wanted").some((i) => i.from.type === "hub" && i.injected));
    const rests = await k.until("it rests", () => k.state().requests.find((r) => r.id === task.id && r.state === "paused"), 20);
    assert.deepEqual([rests.paused_by, rests.pausing], ["human", false]);
    await k.until("a and b are idle", () => ["a", "b"].every((name) => k.status(name) === "idle"));
    await new Promise((r) => setTimeout(r, 500));
    assert.equal(k.status("a"), "idle", "a is not woken for what the human decided");
    assert.equal(about("a", "task_held").length + about("a", "task_paused").length, 0);
    assert.equal(about("a", "task_done").length, 0, "a pause is no result");

    // The client learns it with its next turn, which is no command, and cannot lift a pause of the human.
    await k.send({ type: "send", agent: "a", text: "How far is b?" });
    await k.until("a learns that it rests", () => about("a", "task_held").length === 1);
    await k.until("a is idle", () => k.status("a") === "idle");
    await k.send({ type: "send", agent: "a", text: `/call pause_request {"id":${task.id},"resume":true}` });
    await k.until("refused",() => k.entries("a", "tool").some((t) => t.name === "pause_request" && t.ok === false && t.output.includes("Only the human continues it")));
    await k.until("a and b are idle", () => ["a", "b"].every((name) => k.status(name) === "idle"));
    const turns = () => k.entries("b", "input").filter((i) => i.request === task.id).length;
    assert.equal(turns(), 1);
    assert.equal(await k.send({ type: "resume_request", id: task.id }), null);
    assert.match(await k.send({ type: "resume_request", id: task.id }), /not paused/, "never twice");
    await k.until("the result arrives", () => about("a", "task_done").length === 1, 30);
    assert.equal(turns(), 2, "the same number, one more turn");
    // The task comes along again, so b writes all of it once more, and a repeats that slowly.
    await k.until("a and b are idle", () => ["a", "b"].every((name) => k.status(name) === "idle"), 40);
    assert.equal(about("a", "task_done").length, 1);
    assert.equal(k.state().requests.some((r) => r.id === task.id), false);
  },
  async "The machine goes to one heavy job at a time, and the human can reserve it"(k) {
    const claims = () => k.state().resources.map((c) => [c.owner, c.resource, c.granted]);
    const call = async (agent, tool, args) => {
      const count = k.entries(agent, "tool").length;
      await k.send({ type: "send", agent, text: `/call ${tool} ${JSON.stringify(args)}` });
      const done = await k.until(`${agent} calls ${tool}`, () => { const t = k.entries(agent, "tool")[count]; return t?.ok != null && t; });
      await k.until(`${agent} is idle`, () => k.status(agent) === "idle");
      return done;
    };
    assert.match(await k.send({ type: "reserve_resource", resource: "C P U" }), /a–z/);
    assert.equal(await k.send({ type: "reserve_resource", resource: "cpu", purpose: "My own build" }), null);
    await k.until("reserved", () => JSON.stringify(claims()) === JSON.stringify([[null, "cpu", true]]));
    const first = JSON.parse((await call("a", "claim_resource", { resource: "cpu", purpose: "cargo build" })).output);
    assert.deepEqual([first.state, first.ahead], ["waiting", ["human"]]);
    const second = JSON.parse((await call("c", "claim_resource", { resource: "gpu", purpose: "render" })).output);
    assert.deepEqual([second.state, second.ahead], ["waiting", ["human", "a"]], "a heavy job waits for any other heavy one");
    const foreign = await call("b", "release_resource", { id: first.claim });
    assert.equal(foreign.ok, false, "only the owner gives a claim back");
    assert.deepEqual(claims(), [[null, "cpu", true], ["a", "cpu", false], ["c", "gpu", false]]);

    const own = k.state().resources.find((c) => c.owner === null).id;
    assert.equal(await k.send({ type: "release_resource", id: own }), null);
    const ready = (agent, id) => k.entries(agent, "input").some((i) => i.from.type === "hub" && i.about?.type === "resource_ready" && i.about.id === id);
    await k.until("a is told", () => ready("a", first.claim));
    assert.deepEqual(claims(), [["a", "cpu", true], ["c", "gpu", false]]);
    assert.equal(ready("c", second.claim), false);
    await k.until("a is idle", () => k.status("a") === "idle");
    const status = JSON.parse((await call("c", "resource_status", {})).output);
    assert.deepEqual(status.claims.map((c) => [c.owner, c.state, c.yours, c.purpose]), [["a", "granted", false, "cargo build"], ["c", "waiting", true, "render"]]);
    await call("a", "release_resource", { id: first.claim });
    await k.until("c is told", () => ready("c", second.claim));
    await k.until("c is idle", () => k.status("c") === "idle");
    await call("c", "release_resource", { id: second.claim });
    await k.until("everything is free", () => claims().length === 0);
    assert.match(await k.send({ type: "release_resource", id: own }), /no longer exists/);
  },
  async "A wake-up fires once at its time and can be cancelled"(k) {
    const before = k.entries("a", "tool").length;
    const lines = [
      '/call wake_me {"in_seconds":10,"note":"Look again."}',
      '/call wake_me {"in_seconds":600,"note":"Never."}',
      '/call wake_me {"at":"2026-12-22T15:30:00"}',
      "/call room_overview {}",
    ];
    await k.send({ type: "send", agent: "a", text: lines.join("\n") });
    const [soon, later, bare, overview] = await k.until("all four answered", () => { const t = k.entries("a", "tool").slice(before); return t.length === 4 && t.every((x) => x.ok != null) && t; });
    assert.deepEqual([soon.ok, later.ok, bare.ok], [true, true, false]);
    assert.match(bare.output, /offset/, "a time without a zone is not guessed");
    const [wake, never] = [JSON.parse(soon.output), JSON.parse(later.output)];
    assert.deepEqual(JSON.parse(overview.output).your_wake_ups.map((w) => [w.wake, w.note]), [[wake.wake, "Look again."], [never.wake, "Never."]]);
    assert.deepEqual(k.state().wake_ups.map((w) => [w.agent, w.note]), [["a", "Look again."], ["a", "Never."]]);
    assert.equal(await k.send({ type: "cancel_wake", id: never.wake }), null);
    assert.match(await k.send({ type: "cancel_wake", id: never.wake }), /no longer exists/);
    await k.until("only one is left", () => k.state().wake_ups.length === 1);
    const fired = () => k.entries("a", "input").filter((i) => i.about?.type === "timer");
    await k.until("it fires", () => fired().some((i) => i.about.id === wake.wake && i.text === "Look again."), 20);
    await k.until("a is idle", () => k.status("a") === "idle");
    await new Promise((r) => setTimeout(r, 1500));
    assert.deepEqual(fired().map((i) => i.about.id), [wake.wake], "once, and the cancelled one never");
    assert.deepEqual(k.state().wake_ups, []);
  },
  async "A stand-in is only whom the human names, and continuing by itself can be switched off"(k) {
    assert.equal(k.state().settings.quota_resume, true);
    assert.deepEqual(k.agent("b").fallback ?? [], [], "nobody stands in unless the human says so");
    assert.match(await k.send({ type: "set_fallback", agent: "b", fallback: ["c", "nobody"] }), /nobody/);
    assert.match(await k.send({ type: "set_fallback", agent: "b", fallback: ["b"] }), /cannot stand in for itself/);
    assert.equal(await k.send({ type: "set_fallback", agent: "b", fallback: ["c", "a"] }), null);
    assert.equal(await k.send({ type: "set_fallback", agent: "c", fallback: ["b"] }), null, "both ways");
    await k.until("set", () => k.agent("b").fallback?.join() === "c,a" && k.agent("c").fallback?.join() === "b");
    const settings = k.state().settings;
    assert.equal(await k.send({ type: "set_settings", settings: { ...settings, quota_resume: false } }), null);
    assert.equal(k.state().settings.quota_resume, false);
    assert.equal(await k.send({ type: "set_settings", settings }), null);
    assert.ok(k.state().agents.every((a) => a.quota === null && a.stopped === false));
  },
  async "A used-up quota keeps started work with its model and hands what waits to the stand-in"(k) {
    // Simulated: the quota of b runs out in the middle of the first task, the second one has not started yet.
    assert.deepEqual(k.agent("b").fallback, ["c", "a"]);
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: [], leads: ["a"] }), null);
    const before = k.entries("a", "tool").length;
    const goals = ["/say Started.\n/slow 30\n/limit 30", "/say Done by the stand-in."];
    await k.send({ type: "send", agent: "a", text: goals.map((goal) => `/call delegate_task ${JSON.stringify({ agent: "b", goal })}`).join("\n") });
    const calls = await k.until("both handed to b", () => { const t = k.entries("a", "tool").slice(before); return t.length === 2 && t.every((x) => x.ok != null) && t; });
    const [first, second] = calls.map((t) => JSON.parse(t.output));
    assert.deepEqual([first.agent, second.agent], ["b", "b"], "b still had quota when they were handed out");
    // The harness reports the used-up quota first and then ends the turn that failed for it.
    await k.until("the quota of b is used up", () => k.agent("b").quota !== null && k.status("b") === "paused", 20);
    const quota = k.agent("b").quota;
    assert.ok(quota.resets_at > Date.now() && quota.resets_at <= Date.now() + 31000, "the reset time is known");
    assert.deepEqual([quota.limits.map((l) => l.used_percent), k.agent("b").stopped, k.status("b")], [[100], false, "paused"]);

    const result = (id) => k.entries("a", "input").find((i) => i.about?.type === "task_done" && i.about.id === id);
    await k.until("the stand-in delivers what had waited", () => result(second.request), 20);
    assert.equal(result(second.request).from.name, "c");
    assert.match(result(second.request).text, /Done by the stand-in\./);
    assert.equal(k.entries("b", "input").filter((i) => i.request === second.request).length, 0, "it never reached b");
    await k.until("a learns why the first one waits", () => k.entries("a", "input").some((i) => i.about?.type === "task_starved" && i.about.id === first.request));
    const rests = k.state().requests.find((r) => r.id === first.request);
    assert.deepEqual([rests.to, rests.state, rests.starved], ["b", "paused", true], "what has started stays with b");
    assert.equal(result(first.request), undefined, "a used-up quota is no result");

    // With a stand-in, b would go on by itself a minute after the reset. The human continues it before that: its own
    // task goes on there exactly once, nothing goes to the stand-in.
    assert.equal(k.agent("b").quota_auto, true);
    await k.until("a and c are idle", () => ["a", "c"].every((name) => k.status(name) === "idle"));
    const helped = k.entries("c", "input").length;
    assert.equal(await k.send({ type: "resume", agent: "b" }), null);
    await k.until("b finishes its own task", () => result(first.request), 30);
    assert.equal(result(first.request).from.name, "b");
    assert.equal(k.entries("b", "input").filter((i) => i.request === first.request).length, 2, "the same number, one more turn");
    await k.until("everyone is idle", () => k.state().agents.every((a) => a.status === "idle"));
    assert.equal(k.entries("c", "input").length, helped);
    assert.deepEqual([k.agent("b").quota, k.agent("b").stopped], [null, false]);
    assert.equal(k.state().requests.some((r) => [first.request, second.request].includes(r.id)), false);
    assert.equal(await k.send({ type: "set_relations", agent: "c", co: [], leads: [] }), null);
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
  assert.deepEqual([k.agent("b").roles, k.state().roles.at(-1).name], [["reviewer", "own-1"], "Writer"]);
  assert.deepEqual([k.agent("a").posting, k.agent("a").posting_to], ["direct", { b: "leave" }]);
  assert.equal(k.agent("a").has_session, true, "compacting works right after a start");
  assert.deepEqual(k.state().servers.map((s) => s.name), ["probe"]);
  assert.deepEqual(k.agent("b").fallback, ["c", "a"]);
  assert.equal(await k.send({ type: "move_agent", agent: "c", before: "a" }), null);
  for (const agent of ["a", "b"]) assert.equal(await k.send({ type: "set_color", agent, color: 9 }), null);

  // One task is running and one is waiting when the program dies without warning.
  for (const goal of ["/slow 400", "/say Second task."]) await k.send({ type: "send", agent: "a", text: `/call delegate_task {"agent":"b","goal":"${goal}"}` });
  await k.until("one is running, one is waiting", () => k.status("a") === "idle" && k.status("b") === "working" && k.agent("b").queued === 1);
  // And a third one that the human has paused before it started.
  await k.send({ type: "send", agent: "a", text: '/call delegate_task {"agent":"b","goal":"/say Third task."}' });
  const third = await k.until("a third one waits", () => k.status("a") === "idle" && k.state().requests.find((r) => r.text.includes("Third task.")));
  assert.equal(await k.send({ type: "pause_request", id: third.id }), null);
  await k.until("it rests", () => k.state().requests.find((r) => r.id === third.id)?.state === "paused");
  assert.equal(k.status("b"), "working", "still before the crash");
  const used = k.agent("a").tokens;
  assert.ok(used.output > 0);
  await k.stop("SIGKILL");
  k = await start(dir, [], { project });
  const results = () => k.entries("a", "input").filter((i) => i.purpose === "result").map((i) => i.text);
  await k.until("both results", () => results().at(-2)?.includes("cut off") && results().at(-1)?.includes("Second task."));
  assert.equal(k.entries("b", "input").filter((i) => i.text === "/slow 400").length, 1, "nothing runs twice");
  const rested = k.state().requests.find((r) => r.id === third.id);
  assert.deepEqual([rested?.state, rested?.paused_by], ["paused", "human"], "the pause of the human survives the crash");
  assert.equal(k.entries("b", "input").filter((i) => i.request === third.id).length, 0);
  assert.equal(await k.send({ type: "resume_request", id: third.id }), null);
  await k.until("it goes on once", () => results().at(-1)?.includes("Third task."));
  assert.match(await k.send({ type: "resume_request", id: third.id }), /not paused/);
  assert.equal(k.entries("b", "input").filter((i) => i.request === third.id).length, 1);
  assert.deepEqual(k.state().agents.map((a) => a.name), ["c", "a", "b"], "the order of the columns is kept");
  assert.deepEqual([k.agent("a").color, k.agent("b").color], [9, 9], "chosen colors are kept, even the same one twice");
  assert.ok(k.agent("a").tokens.output >= used.output);
  await k.until("everyone is idle", () => k.state().agents.every((a) => a.status === "idle"));
  console.log("ok  Open tasks survive even a crash, without running twice");

  // Reproduce an interrupted turn whose notice was waiting when the human cleared the room.
  const observe = [
    '/call subscribe {"agent":"b","event":"turn_failed"}',
    '/call subscribe {"agent":"c","event":"turn_finished","repeat":true}',
    '/call wake_me {"in_seconds":600,"note":"Old turn"}',
  ];
  assert.equal(await k.send({ type: "send", agent: "a", text: observe.join("\n") }), null);
  await k.until("a is listening", () => k.status("a") === "idle" && k.state().wake_ups.some((w) => w.note === "Old turn"));
  assert.ok(k.entries("a", "tool").slice(-3).every((t) => t.ok));
  assert.equal(await k.send({ type: "stop", agent: "a" }), null);
  assert.equal(await k.send({ type: "send", agent: "b", text: "/slow 400" }), null);
  await k.until("b is working", () => k.status("b") === "working");
  assert.equal(await k.send({ type: "stop", agent: "b" }), null);
  await k.until("the interruption is queued", () => k.status("b") === "paused" && k.agent("a").queued === 1);
  assert.equal(await k.send({ type: "send", agent: "c", text: "/slow 400" }), null);
  await k.until("c is still writing", () => k.status("c") === "working");

  assert.equal(await k.send({ type: "clear_room", path: k.state().project }), null);
  const agents = ["a", "b", "c"];
  await k.until("all three start fresh", () => agents.every((a) =>
    !k.agent(a).has_session && k.entries(a, "note").length === 1 && !k.entries(a, "input").length));
  assert.deepEqual(k.state().wake_ups, []);
  assert.ok(agents.every((a) => k.agent(a).queued === 0));
  assert.equal(await k.send({ type: "send_round", agents, text: "/say Fresh start" }), null);
  await k.until("the new round ends", () => agents.every((a) =>
    k.status(a) === "idle" && k.entries(a, "message").some((m) => m.text === "Fresh start")));
  for (const a of agents) {
    assert.deepEqual(k.entries(a, "input").map((i) => i.text), ["/say Fresh start"]);
    assert.deepEqual(k.entries(a, "turn_ended").map((e) => e.status), ["completed"]);
  }
  await k.stop();
  k = await start(dir, [], { project, language: "zh_CN.UTF-8" });
  for (const a of agents) {
    assert.deepEqual(k.entries(a, "input").map((i) => i.text), ["/say Fresh start"]);
    assert.deepEqual(k.entries(a, "turn_ended").map((e) => e.status), ["completed"], "no old turn was stored");
  }
  assert.deepEqual(k.state().wake_ups, []);
  assert.equal(k.agent("b").relations.a, "lead");
  assert.equal(k.state().writer, "b");
  console.log("ok  Clearing the room drops stale notifications and subscriptions, also after a restart");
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
