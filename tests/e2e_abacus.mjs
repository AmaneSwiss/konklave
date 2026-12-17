#!/usr/bin/env node
// End-to-end test with the real Abacus CLI against a fake endpoint. Uses no credits.
// Run after `cargo build`:  node tests/e2e_abacus.mjs

import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { cleanUp, png, start } from "./client.mjs";
import { fakeOpenai } from "./fake_openai.mjs";

const camera = fileURLToPath(new URL("mcp_camera.mjs", import.meta.url));
mkdirSync(join(homedir(), ".cache"), { recursive: true });
const dir = mkdtempSync(join(homedir(), ".cache/konklave-e2e-"));
const data = join(dir, "room"), project = mkdtempSync(join(dir, "project-"));
const model = await fakeOpenai();
process.env.KONKLAVE_TEST_KEY_2 = "test-key"; // Agents from older versions still name a variable.
const provider = { id: "fake", base_url: model.url, key_env: null };

/** Sends a text and returns what was added afterwards. */
const turn = async (k, agent, text, extra = {}) => {
  const seen = k.all().at(-1)?.seq ?? 0;
  assert.equal(await k.send({ type: "send", agent, text, ...extra }), null);
  const fresh = () => k.all().filter((r) => r.agent === agent && r.seq > seen).map((r) => r.entry);
  await k.until(`${agent} is done`, () => fresh().some((e) => e.kind === "turn_ended"), 40);
  return fresh();
};
const open = (k, agent) => k.until("approval", () => k.entries(agent, "approval").find((a) => a.allowed === null), 30);

const tests = {
  async "The models of the endpoint are found"(k) {
    assert.equal(await k.send({ type: "discover", provider }), null);
    const models = await k.until("catalog", () => k.catalogs[model.url], 30);
    assert.deepEqual(models.map((m) => m.name), ["fake-1", "fake-2"]);
    assert.equal(await k.send({ type: "discover", provider: { ...provider, key_env: "KONKLAVE_TEST_KEY_2" } }), null);
    await k.until("the key arrives", () => model.keys.has("Bearer test-key"), 30);
    assert.equal(await k.send({ type: "discover", provider, key: "entered-key" }), null);
    await k.until("the entered key arrives", () => model.keys.has("Bearer entered-key"), 30);
    const dead = "http://127.0.0.1:9/v1";
    await k.send({ type: "discover", provider: { ...provider, base_url: dead } });
    assert.match(await k.until("error", () => k.catalogs[dead], 30), /does not answer/);
  },
  async "Answers, choice of model and context"(k) {
    assert.equal(await k.send({ type: "add_agent", key: "remembered-key", spec: { name: "local", harness: "abacus", access: "auto", provider } }), null);
    await k.until("ready", () => k.status("local") === "idle", 30);
    assert.match(k.agent("local").active.model, /fake-1$/);
    const said = await turn(k, "local", "Hello you");
    assert.ok(model.keys.has("Bearer remembered-key"));
    const shown = await turn(k, "local", "The key is remembered-key");
    assert.match(shown.find((e) => e.kind === "message").text, /The key is \*\*\*/);
    assert.match(said.find((e) => e.kind === "message").text, /Echo: [\s\S]*Hello you/);
    assert.ok(JSON.stringify(model.requests.at(-1).messages).includes("[Konklave]"), "the model knows the room");
    const second = k.catalogs[model.url][1].id;
    assert.equal(await k.send({ type: "set_choice", agent: "local", model: second, effort: null }), null);
    await k.until("switched", () => k.agent("local").active?.model === second);
    await turn(k, "local", "And now?");
    assert.equal(model.requests.filter((r) => r.stream).at(-1).model, "fake-2");
    await k.send({ type: "set_choice", agent: "local", model: second, effort: "high" });
    await k.until("refused", () => k.entries("local", "note").some((n) => n.text.includes("reasoning effort")) || k.agent("local").effort === null);
  },
  async "Writing only with the right to write, commands only with approval"(k) {
    const write = (name) => `/tool file_write ${JSON.stringify({ path: name, content: "one\n" })}`;
    const refused = await turn(k, "local", write("without.txt"));
    assert.match(refused.find((e) => e.kind === "tool").output, /not have the right to write/);
    assert.equal(existsSync(join(project, "without.txt")), false);
    assert.equal(await k.send({ type: "set_writer", agent: "local" }), null);
    await turn(k, "local", write("with.txt"));
    assert.equal(existsSync(join(project, "with.txt")), true);
    const run = (name) => `/tool bash ${JSON.stringify({ command: `touch ${name}`, description: "Test" })}`;
    for (const allow of [false, true]) {
      const done = turn(k, "local", run("command.txt"));
      const asked = await open(k, "local");
      assert.match(asked.detail, /touch command\.txt/);
      await k.send({ type: "answer_approval", agent: "local", id: asked.id, allow });
      await done;
      assert.equal(existsSync(join(project, "command.txt")), allow);
    }
  },
  async "Tools of the room, an own MCP server and images"(k) {
    assert.ok((await turn(k, "local", "/tool room_overview")).some((e) => e.kind === "tool" && e.ok && e.output.includes("local")));
    const server = { name: "camera", command: ["node", camera], env: { CAMERA_NAME: "Konklave" }, agents: ["local"], trusted: true };
    assert.equal(await k.send({ type: "set_server", server }), null);
    await k.until("restarted", () => k.status("local") === "idle", 30);
    const shot = (await turn(k, "local", "/tool snapshot")).find((e) => e.kind === "tool");
    assert.match(shot.output, /View for Konklave/);
    assert.equal(shot.images.length, 1, "the image of the server is in the room");
    assert.ok(JSON.stringify(model.requests.at(-1).messages).includes("You cannot see images here yourself"), "the model knows that it has to ask");
    const seen = (await turn(k, "local", `/tool view_image ${JSON.stringify({ image: shot.images[0] })}`)).find((e) => e.kind === "tool");
    const file = join(k.shared(), shot.images[0]);
    assert.ok(seen.output.includes(`As a file: ${file}`) && existsSync(file));
    const answer = model.requests.filter((r) => r.stream).at(-1).messages.findLast((m) => m.role === "tool").content;
    assert.ok(JSON.stringify(answer).length < 1000, "the hub sends the Abacus CLI no image data as text");
    assert.equal(await k.send({ type: "set_writer", agent: "sim" }), null);
    const note = join(k.shared(), "note.txt");
    await turn(k, "local", `/tool file_write ${JSON.stringify({ path: note, content: "for everyone" })}`);
    assert.ok(existsSync(note), "the shared folder is open even without the right to write");
    writeFileSync(join(project, "draft.png"), png(40, 30));
    const shown = await turn(k, "local", '/tool show_image {"image":"draft.png","caption":"Draft"}');
    assert.ok(shown.some((e) => e.kind === "image" && e.caption === "Draft"));
  },
  async "Stopping, continuing, errors"(k) {
    await k.send({ type: "send", agent: "local", text: "/slow" });
    await k.until("working", () => k.status("local") === "working");
    await new Promise((r) => setTimeout(r, 600));
    await k.send({ type: "stop", agent: "local" });
    await k.until("stopped", () => k.status("local") === "paused" && k.entries("local", "turn_ended").at(-1).status === "interrupted", 20);
    await k.send({ type: "resume", agent: "local" });
    const failed = await turn(k, "local", "/fail");
    assert.equal(failed.at(-1).status, "failed");
    assert.match(failed.at(-1).error, /on purpose/);
    assert.ok((await turn(k, "local", "Does it work again?")).some((e) => e.kind === "message"));
  },
};

try {
  let k = await start(data, ["sim=sim"], { project });
  for (const [name, run] of Object.entries(tests)) {
    await run(k);
    console.log(`ok  ${name}`);
  }
  await k.stop();
  k = await start(data, [], { project });
  await k.until("ready again", () => k.status("local") === "idle", 30);
  await turn(k, "local", "Do you remember?");
  assert.ok(JSON.stringify(model.requests.filter((r) => r.stream).at(-1).messages).includes("Hello you"));
  await k.stop();
  console.log("ok  The conversation survives the restart");
} finally {
  model.close();
  await cleanUp(dir);
}
