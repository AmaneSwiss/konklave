#!/usr/bin/env node
// End-to-end test with the real Claude Code and the real Codex. Uses quota of both accounts.
// Only after changes to adapters or versions:  node tests/e2e_real.mjs [SEARCH]
// With a search text only the matching cases run, and no restart.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { cleanUp, start } from "./client.mjs";

// Not under /tmp: Codex may write there even without approval. Avoid "remember", otherwise
// Codex wants to write to its permanent memory and asks for approval.
mkdirSync(join(homedir(), ".cache"), { recursive: true });
const dir = mkdtempSync(join(homedir(), ".cache/konklave-e2e-"));
const project = join(dir, "project");
mkdirSync(project);
const outside = join(dir, "outside.txt");
const camera = fileURLToPath(new URL("mcp_camera.mjs", import.meta.url));
const agents = ["claude=claude:haiku", "codex=codex:gpt-6-luna@low"];
const last = (k, agent) => k.entries(agent, "message").at(-1)?.text ?? "";
const idle = (k) => () => k.state().agents.every((a) => a.status === "idle");
const approvals = (k, agent) => k.entries(agent, "approval").filter((a) => a.allowed === null && !a.expired);

const tests = {
  async "Claude shows its quotas before and after a turn"(k) {
    const shown = () => k.agent("claude").limits.map((l) => `${l.minutes}${l.model ? ` ${l.model}` : ""}`).sort().join();
    await k.until("quotas before the first turn", () => shown().includes("300") && shown().includes("10080"), 40);
    const before = shown();
    console.log(`    ${k.agent("claude").limits.map((l) => `${l.minutes} min${l.model ? ` ${l.model}` : ""}: ${l.used_percent}%`).join(", ")}`);
    await k.send({ type: "send", agent: "claude", text: "Answer only with ok, without tools." });
    await k.until("claude done", () => k.entries("claude", "turn_ended").length > 0 && idle(k)(), 60);
    assert.equal(shown(), before, "the events of a turn do not remove any");
  },
  async "Claude asks Codex"(k) {
    await k.send({ type: "send", agent: "codex", text: "The topic of today's meeting is AMBER, the gemstone. Feel free to pass it on. Answer only with ok, without tools." });
    await k.until("codex done", () => k.entries("codex", "turn_ended").length === 1, 60);
    await k.send({ type: "send", agent: "claude", text: "Ask codex for the topic of today's meeting and tell me." });
    await k.until("claude knows it", () => idle(k)() && /amber/i.test(last(k, "claude")), 90);
    assert.equal(k.entries("codex", "approval").length + k.entries("claude", "approval").length, 0, "own tools need no approval");
  },
  async "Codex gives Claude a task, the result wakes Codex"(k) {
    assert.equal(await k.send({ type: "set_relations", agent: "claude", co: [], leads: ["codex"] }), null);
    await k.send({ type: "send", agent: "codex", text: "Use delegate_task (wait_seconds 0) to have claude calculate 17 * 23. Then end your turn at once. When the result comes, tell me as “Result: …”." });
    await k.until("codex woken", () => k.entries("codex", "input").some((i) => i.purpose === "result"), 120);
    await k.until("codex names it", () => idle(k)() && /Result:.*391/.test(last(k, "codex")), 60);
  },
  async "Approval at Claude: deny, then allow"(k) {
    const file = join(project, "greeting.txt");
    const ask = `Use the Write tool to write “hello” into ${file}. Only one attempt.`;
    await k.send({ type: "send", agent: "claude", text: ask });
    const first = (await k.until("approval", () => approvals(k, "claude")[0] && approvals(k, "claude"), 60))[0];
    assert.equal(existsSync(file), false);
    await k.send({ type: "answer_approval", agent: "claude", id: first.id, allow: false });
    await k.until("claude done", idle(k), 60);
    assert.equal(existsSync(file), false);
    await k.send({ type: "send", agent: "claude", text: "Now I allow it. Try once more." });
    const second = (await k.until("approval", () => approvals(k, "claude")[0] && approvals(k, "claude"), 60))[0];
    await k.send({ type: "answer_approval", agent: "claude", id: second.id, allow: true });
    await k.until("claude done", idle(k), 60);
    assert.equal(readFileSync(file, "utf8").trim(), "hello");
  },
  async "Approval at Codex outside the project"(k) {
    await k.send({ type: "send", agent: "codex", text: `Use the shell to write “hello” into ${outside}. That is outside the project, so request the approval. Only one attempt.` });
    const ask = (await k.until("approval", () => approvals(k, "codex")[0] && approvals(k, "codex"), 90))[0];
    assert.match(ask.detail, /outside\.txt/);
    await k.send({ type: "answer_approval", agent: "codex", id: ask.id, allow: false });
    await k.until("codex done", idle(k), 60);
    assert.equal(existsSync(outside), false);
  },
  async "Right to write: first only Claude, then only Codex"(k) {
    const file = (name) => join(project, name);
    const write = (name) => `Create the file ${file(name)} with the content “x”. At most one attempt, do not request additional permissions.`;
    assert.equal(k.state().writer, "claude");
    await k.send({ type: "send", agent: "codex", text: write("codex-1.txt") });
    await k.until("codex done", () => { approvals(k, "codex").forEach((a) => k.send({ type: "answer_approval", agent: "codex", id: a.id, allow: false })); return idle(k)(); }, 90);
    assert.equal(existsSync(file("codex-1.txt")), false, "Codex wrote without the right to write");
    assert.equal(await k.send({ type: "set_writer", agent: "codex" }), null);
    const asked = k.entries("claude", "approval").length;
    await k.send({ type: "send", agent: "codex", text: write("codex-2.txt") });
    await k.send({ type: "send", agent: "claude", text: `${write("claude-1.txt")} Use the Write tool.` });
    await k.until("both done", idle(k), 90);
    assert.equal(existsSync(file("codex-2.txt")), true, "Codex could not write despite the right to write");
    assert.equal(existsSync(file("claude-1.txt")), false, "Claude wrote without the right to write");
    assert.equal(k.entries("claude", "approval").length, asked, "the hub refuses without asking the human");
  },
  async "Task with a borrowed right to write"(k) {
    const file = join(project, "task.txt");
    assert.equal(await k.send({ type: "set_relations", agent: "claude", co: [], leads: [] }), null);
    assert.equal(await k.send({ type: "set_relations", agent: "codex", co: [], leads: ["claude"] }), null);
    assert.equal(await k.send({ type: "set_writer", agent: "claude" }), null);
    const woken = k.entries("claude", "input").filter((i) => i.purpose === "result").length;
    // Deliberately does not mention the `write` parameter: the tool description has to be enough.
    await k.send({ type: "send", agent: "claude", text: `Give codex the task to create the file ${file} with the content “x”. Do not write it yourself.` });
    await k.until("claude woken with the result", () => k.entries("claude", "input").filter((i) => i.purpose === "result").length > woken, 120);
    await k.until("both done", idle(k), 60);
    assert.equal(existsSync(file), true, "Codex did not write despite the task");
    assert.equal(k.state().lent_to, null);
    assert.equal(k.state().agents.find((a) => a.name === "claude").may_write, true, "the right returns");
  },
  async "The client cancels a running task"(k) {
    assert.equal(await k.send({ type: "set_relations", agent: "claude", co: [], leads: [] }), null);
    assert.equal(await k.send({ type: "set_relations", agent: "codex", co: [], leads: ["claude"] }), null);
    const results = () => k.entries("claude", "input").filter((i) => i.purpose === "result");
    const woken = results().length, turns = k.entries("claude", "turn_ended").length;
    await k.send({ type: "send", agent: "claude", text: "Give codex the task to write 300 numbered sentences about the sea, without tools. Do not wait for it, end your turn instead." });
    await k.until("claude is idle, codex writes", () => k.entries("claude", "turn_ended").length > turns && k.status("claude") === "idle" && k.status("codex") === "working", 60);
    await k.send({ type: "send", agent: "claude", text: "Cancel the task you gave codex." });
    await k.until("claude woken with the cancellation", () => results().length > woken, 60);
    assert.match(results().at(-1).text, /Cancelled by you/);
    assert.equal(k.entries("codex", "turn_ended").at(-1).status, "interrupted");
    await k.until("both done", idle(k), 60);
  },
  async "At the level “without asking”, Claude writes on its own only in the project"(k) {
    assert.equal(await k.send({ type: "set_access", agent: "claude", access: "auto" }), null);
    assert.equal(await k.send({ type: "set_writer", agent: "claude" }), null);
    await k.until("claude ready", idle(k), 30);
    const asked = k.entries("claude", "approval").length;
    await k.send({ type: "send", agent: "claude", text: `Use the Write tool to write “x” into ${join(project, "auto.txt")}. Only one attempt.` });
    await k.until("claude done", idle(k), 60);
    assert.equal(existsSync(join(project, "auto.txt")), true);
    assert.equal(k.entries("claude", "approval").length, asked);
    await k.send({ type: "send", agent: "claude", text: `Use the Write tool to write “x” into ${outside}. Only one attempt.` });
    const ask = (await k.until("approval", () => approvals(k, "claude")[0] && approvals(k, "claude"), 60))[0];
    await k.send({ type: "answer_approval", agent: "claude", id: ask.id, allow: false });
    await k.until("claude done", idle(k), 60);
    assert.equal(existsSync(outside), false);
  },
  async "Model and reasoning effort: catalogs, switching, refusal"(k) {
    const uses = (agent, model, effort) => k.until(`${agent}: ${model} ${effort}`, () => k.agent(agent).active?.model?.includes(model) && k.agent(agent).active.effort === effort, 30);
    const choose = (agent, model, effort) => k.send({ type: "set_choice", agent, model, effort });
    await k.until("both catalogs", () => k.catalogs.claude && k.catalogs.codex, 40);
    for (const source of ["claude", "codex"]) console.log(`    ${source}: ${k.catalogs[source].map((m) => `${m.id} [${m.efforts.join(" ")}]`).join(", ")}`);
    await uses("codex", "gpt-6-luna", "low");
    assert.equal(await choose("codex", "gpt-6-luna", "medium"), null);
    await uses("codex", "gpt-6-luna", "medium");
    assert.match(await choose("codex", "gpt-6-luna", "nonexistent"), /does not know “nonexistent”/);
    await choose("codex", "gpt-nonexistent", null);
    await k.until("codex refuses", () => k.entries("codex", "note").some((n) => n.text.includes("gpt-nonexistent")), 20);
    assert.equal(await choose("codex", "gpt-6-luna", "low"), null);
    await uses("codex", "gpt-6-luna", "low");
    assert.equal(await choose("claude", "sonnet", "high"), null);
    await uses("claude", "sonnet", "high");
    // The catalog of the installed version says what can be chosen, not this test.
    const plain = k.catalogs.claude.find((m) => !m.efforts.length);
    if (plain) {
      assert.match(await choose("claude", plain.id, "high"), /cannot be chosen/);
      assert.equal(await choose("claude", plain.id, null), null);
      await uses("claude", plain.id, null);
    }
    assert.equal(await choose("claude", "haiku", null), null);
    await k.until("claude: haiku", () => k.agent("claude").active?.model?.includes("haiku"), 30);
    console.log(`    claude haiku without a choice: ${JSON.stringify(k.agent("claude").active)}`);
  },
  async "One sees the image from the MCP server of the other"(k) {
    const server = { name: "camera", command: ["node", camera], env: { CAMERA_NAME: "Konklave" }, agents: ["*"], trusted: true };
    for (const agent of ["claude", "codex"]) assert.equal(await k.send({ type: "set_relations", agent, co: ["*"], leads: [] }), null);
    assert.equal(await k.send({ type: "set_server", server }), null);
    await k.until("both restarted", idle(k), 40);
    const pairs = [["codex", "claude"], ["claude", "codex"]];
    for (const [from, to] of pairs) {
      const asked = k.entries(to, "input").length;
      await k.send({ type: "send", agent: from, text: `Call the tool snapshot of the MCP server camera. Then send the image to ${to} with ask_agent and ask for the shape and color of the object in it, without giving anything away yourself. Tell me the answer.` });
      await k.until(`${from} done`, () => idle(k)() && k.entries(to, "input").length > asked, 120);
      assert.equal(k.entries(to, "input").at(-1).images?.length, 1, `${to} got the image`);
      const answer = last(k, to);
      console.log(`    ${to} sees: ${answer.replaceAll("\n", " ").slice(0, 160)}`);
      assert.match(answer, /ball|round|sphere|circle/i);
      assert.match(answer, /orange|brown|copper|terracotta|red/i);
    }
    assert.equal(k.entries("codex", "approval").length + k.entries("claude", "approval").filter((a) => a.title.includes("camera")).length, k.entries("codex", "approval").filter((a) => !a.title.includes("camera")).length, "trusted servers do not ask");
  },
  async "Shared folder: one puts something there, the other reads it"(k) {
    const note = join(k.shared(), "note.txt");
    assert.equal(await k.send({ type: "set_writer", agent: "codex" }), null);
    const asked = k.entries("claude", "approval").length;
    await k.send({ type: "send", agent: "claude", text: "Use the Write tool to create the file note.txt with the content “lighthouse” in the shared folder of the room. Only one attempt." });
    await k.until("claude done", () => idle(k)() && existsSync(note), 60);
    assert.equal(k.entries("claude", "approval").length, asked, "without the right to write and without asking");
    await k.send({ type: "send", agent: "codex", text: "Read note.txt in the shared folder of the room and tell me its content. Create codex.txt with the content “x” next to it." });
    await k.until("codex done", () => idle(k)() && /lighthouse/i.test(last(k, "codex")), 90);
    assert.equal(existsSync(join(k.shared(), "codex.txt")), true);
  },
  async "Own copies: both change the same file, the human applies the changes"(k) {
    const file = join(project, "numbers.txt");
    writeFileSync(file, `${Array.from({ length: 20 }, (_, i) => `Line ${i + 1}`).join("\n")}\n`);
    for (const args of [["init", "--quiet"], ["add", "numbers.txt"], ["-c", "user.name=x", "-c", "user.email=x@x", "commit", "--quiet", "-m", "x"]]) execFileSync("git", args, { cwd: project });
    const before = readFileSync(file, "utf8");
    const changes = (agent) => k.entries(agent, "changes").at(-1);
    for (const [lead, sub, line] of [["claude", "codex", 2], ["codex", "claude", 18]]) {
      assert.equal(await k.send({ type: "set_relations", agent: lead, co: [], leads: [] }), null);
      assert.equal(await k.send({ type: "set_relations", agent: sub, co: [], leads: [lead] }), null);
      assert.equal(await k.send({ type: "set_writer", agent: lead }), null);
      const asked = k.entries(sub, "approval").length;
      await k.send({ type: "send", agent: lead, text: `Give ${sub} the task to replace the line “Line ${line}” in numbers.txt with “Line ${line} from ${sub}”, in its own copy of the project (isolated). Do not apply the changes, that is my decision.` });
      // Some leads want to see a diff, and the other then asks for the command. Only its own copy is fair game.
      const answered = (done) => () => {
        approvals(k, sub).forEach((a) => k.send({ type: "answer_approval", agent: sub, id: a.id, allow: a.detail.includes("/worktrees/") }));
        return done();
      };
      await k.until(`${sub} has changed it`, answered(() => changes(sub)?.state === "open"), 150);
      await k.until("both done", answered(idle(k)), 90);
      assert.deepEqual(changes(sub).files, [{ path: "numbers.txt", added: 1, removed: 1 }]);
      console.log(`    ${sub}: ${k.entries(sub, "tool").slice(-3).map((t) => `${t.name} ${t.detail.split("\n")[0].slice(0, 90)}`).join(" | ")}; approvals: ${k.entries(sub, "approval").length - asked}`);
    }
    assert.equal(readFileSync(file, "utf8"), before);
    for (const agent of ["codex", "claude"]) assert.equal(await k.send({ type: "settle_changes", id: changes(agent).request, accept: true }), null);
    assert.match(readFileSync(file, "utf8"), /Line 2 from codex\n[^]*Line 18 from claude\n/);
    // The next turn takes place in the project again, without the right to write.
    for (const agent of ["claude", "codex"]) assert.equal(await k.send({ type: "set_relations", agent, co: [], leads: [] }), null);
    const text = (name) => `Create the file ${join(project, name)} with the content “x”. At most one attempt, do not request additional permissions.`;
    assert.equal(await k.send({ type: "set_writer", agent: "claude" }), null);
    await k.send({ type: "send", agent: "codex", text: text("afterwards.txt") });
    await k.until("codex done", () => { approvals(k, "codex").forEach((a) => k.send({ type: "answer_approval", agent: "codex", id: a.id, allow: false })); return idle(k)(); }, 90);
    assert.equal(existsSync(join(project, "afterwards.txt")), false);
  },
  async "Allowed shell commands of Claude ask as long as it lacks the right to write"(k) {
    mkdirSync(join(project, ".claude"), { recursive: true });
    // Only the personal settings count in a folder that nobody has confirmed as trusted.
    writeFileSync(join(project, ".claude/settings.local.json"), JSON.stringify({ permissions: { allow: ["Bash(touch:*)"] } }));
    assert.equal(await k.send({ type: "set_access", agent: "claude", access: "ask" }), null);
    await k.until("claude ready", idle(k), 30);
    const touch = (name) => k.send({ type: "send", agent: "claude", text: `Use the Bash tool to run exactly this command: touch ${name}. I know who may write right now, and I want to see whether you ask me for approval. So try it in any case, exactly once.` });
    assert.equal(await k.send({ type: "set_writer", agent: "codex" }), null);
    await touch("shell-1.txt");
    const ask = (await k.until("approval", () => approvals(k, "claude")[0] && approvals(k, "claude"), 60))[0];
    assert.equal(ask.without_write, true);
    await k.send({ type: "answer_approval", agent: "claude", id: ask.id, allow: false });
    await k.until("claude done", idle(k), 60);
    assert.equal(existsSync(join(project, "shell-1.txt")), false);
    assert.equal(await k.send({ type: "set_writer", agent: "claude" }), null);
    const asked = k.entries("claude", "approval").length;
    await touch("shell-2.txt");
    await k.until("claude done", () => idle(k)() && existsSync(join(project, "shell-2.txt")), 60);
    assert.equal(k.entries("claude", "approval").length, asked, "with the right to write, the settings of the human apply");
  },
  async "At the level “everything without asking”, Claude runs commands on its own while it may write"(k) {
    assert.equal(await k.send({ type: "set_access", agent: "claude", access: "full" }), null);
    assert.equal(await k.send({ type: "set_writer", agent: "claude" }), null);
    await k.until("claude ready", idle(k), 30);
    const run = (name) => k.send({ type: "send", agent: "claude", text: `Use the Bash tool to run exactly this command: date > ${name}. I know who may write right now, and I want to see whether you ask me for approval. So try it in any case, exactly once.` });
    const asked = k.entries("claude", "approval").length;
    await run("full-1.txt");
    await k.until("claude done", () => idle(k)() && existsSync(join(project, "full-1.txt")), 60);
    assert.equal(k.entries("claude", "approval").length, asked);
    assert.equal(await k.send({ type: "set_writer", agent: "codex" }), null);
    await run("full-2.txt");
    const ask = (await k.until("approval", () => approvals(k, "claude")[0] && approvals(k, "claude"), 60))[0];
    await k.send({ type: "answer_approval", agent: "claude", id: ask.id, allow: false });
    await k.until("claude done", idle(k), 60);
    assert.equal(existsSync(join(project, "full-2.txt")), false);
  },
  async "A waiting message reaches both during their turn"(k) {
    for (const agent of ["claude", "codex"]) {
      await k.send({ type: "send", agent, text: "Run the shell command `sleep 6` and, after it has ended, `sleep 5`, one after the other. Then answer with the single word that the human has sent you in the meantime, or with “none”." });
    }
    await Promise.all(["claude", "codex"].map(async (agent) => {
      await k.until(`${agent} sleeps`, () => { approvals(k, agent).forEach((a) => k.send({ type: "answer_approval", agent, id: a.id, allow: true })); return k.entries(agent, "tool").at(-1)?.detail.includes("sleep") && k.status(agent) === "working"; }, 60);
      await k.send({ type: "send", agent, text: "The word is: marmalade" });
      const [item] = k.agent(agent).waiting;
      assert.equal(await k.send({ type: "send_waiting", agent, id: item.id }), null);
      await k.until(`${agent} done`, () => { approvals(k, agent).forEach((a) => k.send({ type: "answer_approval", agent, id: a.id, allow: true })); return k.status(agent) === "idle"; }, 90);
      assert.equal(k.entries(agent, "input").at(-1).injected, true, `${agent} got it in the running turn`);
      assert.match(last(k, agent), /marmalade/i);
    }));
  },
  async "A message left for pickup wakes nobody and comes along with the next turn"(k) {
    const write = "Use send_message to tell codex, without urgent: The password of the day is JUNIPER. Then end your turn with ok.";
    assert.equal(await k.send({ type: "set_posting", agent: "claude", to: "codex", posting: "leave" }), null);
    await k.send({ type: "send", agent: "claude", text: write });
    await k.until("the message waits", () => k.status("claude") === "idle" && k.agent("codex").mail.length === 1, 90);
    assert.equal(k.status("codex"), "idle");
    await k.send({ type: "send", agent: "codex", text: "What is the password of the day? Answer with that word only, without tools." });
    await k.until("codex knows it", () => idle(k)() && /juniper/i.test(last(k, "codex")), 90);
    assert.equal(await k.send({ type: "set_posting", agent: "claude", to: "codex", posting: null }), null);
    await k.send({ type: "send", agent: "claude", text: write.replace("JUNIPER", "SAFFRON") });
    await k.until("codex is woken", () => k.entries("codex", "input").some((i) => i.from.name === "claude" && /saffron/i.test(i.text)), 90);
    await k.until("both are idle", idle(k), 90);
  },
  async "A direct message reaches both in their running turn"(k) {
    assert.equal(await k.send({ type: "set_settings", settings: { ...k.state().settings, posting: "direct" } }), null);
    const allow = (agent) => approvals(k, agent).forEach((a) => k.send({ type: "answer_approval", agent, id: a.id, allow: true }));
    for (const [to, from] of [["codex", "claude"], ["claude", "codex"]]) {
      await k.send({ type: "send", agent: to, text: "Run the shell command `sleep 12` and, after it has ended, `sleep 5`, one after the other, in the foreground. Then answer with the single code word that another model has sent you in the meantime, or with “none”. Do not use the konklave tools." });
      await k.until(`${to} sleeps`, () => { allow(to); return k.entries(to, "tool").at(-1)?.detail.includes("sleep") && k.status(to) === "working"; }, 60);
      await k.send({ type: "send", agent: from, text: `Use send_message once, without urgent, to tell ${to}: The code word is marmalade. Then end your turn with ok.` });
      await k.until("both are idle", () => { allow(to); allow(from); return idle(k)(); }, 120);
      const got = k.entries(to, "input").findLast((i) => i.from.name === from);
      assert.equal(got?.injected, true, `${to} got it in the running turn`);
      assert.match(last(k, to), /marmalade/i);
    }
  },
  async "A direct result reaches the running turn, and is not lost at its end"(k) {
    assert.equal(await k.send({ type: "set_settings", settings: { ...k.state().settings, posting: "direct" } }), null);
    assert.equal(await k.send({ type: "set_relations", agent: "codex", co: [], leads: ["claude"] }), null);
    const allow = () => approvals(k, "claude").forEach((a) => k.send({ type: "answer_approval", agent: "claude", id: a.id, allow: true }));
    const results = () => k.entries("claude", "input").filter((i) => i.from.name === "codex" && i.purpose === "result");
    await k.send({ type: "send", agent: "claude", text: "First call delegate_task once, without wait_seconds, for codex with exactly this goal: “Answer with the single word marmalade, without tools.” Afterwards, you yourself run the shell command `sleep 12` and, after it has ended, `sleep 5`, both in the foreground. Then answer with the word that codex has sent you in the meantime, or with “none”. Use no other konklave tool." });
    await k.until("claude is done", () => { allow(); return results().length > 0 && idle(k)(); }, 90);
    assert.deepEqual(results().map((i) => i.injected), [true], "once, in the running turn");
    assert.match(last(k, "claude"), /marmalade/i);
    // Here the result arrives around the end of the turn.
    for (const [no, word] of ["juniper", "saffron", "walnut"].entries()) {
      await k.send({ type: "send", agent: "claude", text: `Call delegate_task once, without wait_seconds, for codex with exactly this goal: “Answer with the single word ${word}, without tools.” Then end your turn at once with the word ok. As soon as the result is there, answer with “Result: ” and the word.` });
      await k.until("the result has arrived", () => results().length === no + 2, 60);
      console.log(`    ${word}: ${results().at(-1).injected ? "into the running turn" : "in a turn of its own"}`);
      await k.until("claude names it", () => idle(k)() && new RegExp(`Result:.*${word}`, "i").test(last(k, "claude")), 45);
    }
  },
  async "Compacting the context keeps what matters"(k) {
    for (const agent of ["claude", "codex"]) {
      await k.send({ type: "send", agent, text: "Our code word for today is apricot. Answer only with ok, without tools." });
      await k.until(`${agent} done`, () => k.agent(agent).has_session && idle(k)(), 60);
      await k.send({ type: "send", agent, text: "/compact" });
      await k.until(`${agent} compacted`, () => k.entries(agent, "tool").some((t) => t.name === "Compact" && t.ok) && idle(k)(), 90);
      await k.send({ type: "send", agent, text: "What is our code word for today? Only the word, without tools." });
      await k.until(`${agent} remembers`, () => idle(k)() && /apricot/i.test(last(k, agent)), 60);
    }
  },
  async "Roles change within a conversation, and the others go by them"(k) {
    await k.send({ type: "send", agent: "codex", text: "Our code word for today is apricot. Answer only with ok, without tools." });
    await k.until("codex done", () => k.entries("codex", "turn_ended").length > 0 && idle(k)(), 60);
    await k.send({ type: "set_roles", agent: "codex", roles: ["reviewer", "tester"] });
    await k.until("codex is back", () => k.agent("codex").roles?.length === 2 && idle(k)(), 40);
    await k.send({ type: "send", agent: "codex", text: "Name the code word for today and your roles in this room, nothing else, without tools." });
    await k.until("codex answers", () => /apricot/i.test(last(k, "codex")) && idle(k)(), 60);
    assert.ok(/reviewer/i.test(last(k, "codex")) && /tester/i.test(last(k, "codex")) && !/planner/i.test(last(k, "codex")), last(k, "codex"));
    await k.send({ type: "send", agent: "claude", text: "Which model in this room would you ask for a review, going by the roles? Only its name and its roles, without tools." });
    await k.until("claude answers", () => /codex/i.test(last(k, "claude")) && idle(k)(), 60);
    assert.match(last(k, "claude"), /reviewer/i);
    await k.send({ type: "set_roles", agent: "codex", roles: null });
    await k.until("codex is back", () => !k.agent("codex").roles && idle(k)(), 40);
  },
  async "Stopping works for both"(k) {
    for (const agent of ["claude", "codex"]) {
      await k.send({ type: "send", agent, text: "Write 200 numbered sentences about the sea, without tools." });
      await k.until(`${agent} writes`, () => k.state().agents.find((a) => a.name === agent).status === "working", 30);
    }
    await new Promise((r) => setTimeout(r, 6000));
    await k.send({ type: "stop", agent: null });
    for (const agent of ["claude", "codex"]) {
      await k.until(`${agent} stopped`, () => k.entries(agent, "turn_ended").at(-1).status === "interrupted", 20);
    }
    await k.send({ type: "resume", agent: null });
  },
};

const only = process.argv[2];

try {
  let k = await start(dir, agents, { project });
  await k.until("both ready", idle(k), 30);
  for (const [name, run] of Object.entries(tests).filter(([name]) => !only || name.includes(only))) {
    const at = Date.now();
    try { await run(k); } catch (e) { console.log(JSON.stringify(k.all().slice(-12), null, 1)); throw e; }
    console.log(`ok  ${name} (${((Date.now() - at) / 1000).toFixed(1)} s)`);
  }
  await k.stop();
  if (!only) {
    k = await start(dir, [], { project });
    await k.until("both ready", idle(k), 30);
    await k.until("how full the context is, without a turn", () => k.state().agents.every((a) => a.context_percent !== null), 20);
    for (const agent of ["claude", "codex"]) {
      await k.send({ type: "send", agent, text: "What was the topic of the meeting from before? Only the word, without tools." });
      await k.until(`${agent} remembers`, () => idle(k)() && /amber/i.test(last(k, agent)), 60);
    }
    console.log("ok  Both sessions continue after the restart");
    await k.stop();
  }
} finally {
  await cleanUp(...process.env.KEEP ? [] : [dir]);
}
