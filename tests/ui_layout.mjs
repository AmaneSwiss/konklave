#!/usr/bin/env node
// Opens every view of the interface in every language and looks for clipped, protruding and overlapping elements.
// Needs Chromium, on Windows Chrome.  node tests/ui_layout.mjs [FOLDER FOR SCREENSHOTS]

import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { cleanUp, png, start } from "./client.mjs";

const pictures = process.argv[2];
if (pictures) mkdirSync(pictures, { recursive: true });
const pause = (ms) => new Promise((done) => setTimeout(done, ms));

/** Runs inside the page. Returns one line per finding. */
function inspect() {
  const found = [], root = document.querySelector("dialog[open]") ?? document.body;
  const open = document.querySelector(".menu[open] > div");
  const name = (el) => `${el.tagName.toLowerCase()}${el.className && typeof el.className === "string" ? `.${el.className.trim().replace(/\s+/g, ".")}` : ""} «${(el.value && el.tagName === "SELECT" ? el.selectedOptions[0].text : el.textContent.trim() || el.placeholder || el.ariaLabel || "").slice(0, 60)}»`;
  const shown = (el) => el.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && el.getBoundingClientRect().width > 0;
  // The visible part of an element: whatever an ancestor scrolls away does not count.
  const seen = (el) => {
    let { left, right, top, bottom } = el.getBoundingClientRect();
    for (let up = el.parentElement; up && getComputedStyle(el).position !== "fixed"; up = up.parentElement) {
      if (getComputedStyle(up).overflowY === "visible") continue;
      const r = up.getBoundingClientRect();
      [left, right, top, bottom] = [Math.max(left, r.left), Math.min(right, r.right), Math.max(top, r.top), Math.min(bottom, r.bottom)];
    }
    return { left, right, top, bottom };
  };
  const measure = document.createElement("canvas").getContext("2d");
  const width = (el, text) => { measure.font = getComputedStyle(el).font; return measure.measureText(text).width; };
  const inner = (el) => { const s = getComputedStyle(el); return el.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight); };
  // Truncation is intended here: names, paths and tool calls of any length. A menu hangs out of its button by design.
  const free = ".project, .title .name, .tool summary, .tool summary *, pre, pre *, code, .what, .message *";
  for (const el of root.querySelectorAll("*")) {
    if (!shown(el) || el.matches(free)) continue;
    if (el.clientWidth && !el.matches("details.menu") && el.scrollWidth > el.clientWidth + 1 && !["SELECT", "OPTION", "TEXTAREA", "INPUT"].includes(el.tagName)) found.push(`overflows: ${name(el)} ${el.scrollWidth}>${el.clientWidth}`);
    // The arrow of a select field needs about 20 pixels.
    if (el.tagName === "SELECT" && width(el, el.selectedOptions[0]?.text ?? "") > inner(el) - 18) found.push(`choice cut off: ${name(el)}`);
    if (el.placeholder && !el.value && width(el, el.placeholder) > inner(el) + 1) found.push(`placeholder cut off: ${name(el)}`);
    const r = el.getBoundingClientRect();
    if (el.matches("button, select, input, summary") && (r.right > innerWidth + 1 || r.left < -1)) found.push(`outside the window: ${name(el)}`);
    if (el.tagName === "BUTTON" && !el.closest(".cards, .place li, .menu > div") && el.textContent.trim().length > 1) {
      const line = parseFloat(getComputedStyle(el).lineHeight);
      const range = document.createRange(); range.selectNodeContents(el);
      if (range.getBoundingClientRect().height > line * 1.6) found.push(`button wraps: ${name(el)}`);
    }
  }
  const fields = [...(open ?? root).querySelectorAll("button, select, input:not([type=radio]), textarea, summary, small, legend, h1, h2, h3, dt, dd, .status, .role, .tag, .reads, .option, .label")].filter(shown);
  for (const [i, a] of fields.entries()) for (const b of fields.slice(i + 1)) {
    if (a.contains(b) || b.contains(a) || (!open && (a.closest(".menu > div") || b.closest(".menu > div"))) || a.closest(".code") || b.closest(".code") || a.closest(".attached")) continue;
    const p = seen(a), q = seen(b);
    if (Math.min(p.right, q.right) - Math.max(p.left, q.left) > 1.5 && Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top) > 1.5) found.push(`overlap: ${name(a)} and ${name(b)}`);
  }
  return found;
}

const dir = mkdtempSync(join(tmpdir(), "konklave-ui-"));
const project = mkdtempSync(join(tmpdir(), "konklave-ui-project-"));
const home = mkdtempSync(join(tmpdir(), "konklave-ui-home-"));
// Chromium from Snap may only write in its own folder.
const snap = join(homedir(), "snap/chromium/common");
const profile = mkdtempSync(join((await import("node:fs")).existsSync(snap) ? snap : tmpdir(), "konklave-ui-"));
const PORT = 9377;
const CHROMIUM = process.platform === "win32" ? join(process.env.ProgramFiles, "Google/Chrome/Application/chrome.exe") : "chromium";
let browser, problems = 0;
// One template was used before, so that its form also shows how to reset it.
const used = "http://127.0.0.1:9/v1";
writeFileSync(join(dir, "endpoints.json"), JSON.stringify({ custom: { address: used, keys: { [used]: "test-key" } } }));
try {
  const k = await start(dir, ["claude=sim", "codex=sim", "qwen=sim"], { project, home });
  const ready = () => k.until("everyone is idle", () => k.state().agents.every((a) => a.status === "idle"));
  await ready();
  writeFileSync(join(project, "view.png"), png());
  const FILE = "a-rather-long-file-name-without-any-gaps-for-very-narrow-columns.txt";
  writeFileSync(join(project, FILE), "one\ntwo\n");
  for (const args of [["init", "--quiet"], ["add", "."], ["-c", "user.name=x", "-c", "user.email=x@x", "commit", "--quiet", "-m", "x"]]) execFileSync("git", args, { cwd: project });
  await k.send({ type: "set_relations", agent: "codex", co: [], leads: ["claude"] });
  await k.send({ type: "set_languages", agent: "qwen", prompt: "zh", reply: "en" });
  await k.send({ type: "set_server", server: { name: "probe", command: ["true"], env: {}, agents: ["*"], trusted: true } });
  await ready();
  // Every kind of entry once.
  await k.send({ type: "send", agent: "claude", text: '/call ask_agent {"agent":"codex","question":"/say The answer is 42."}' });
  await ready();
  await k.send({ type: "send", agent: "claude", text: "/image view.png" });
  await ready();
  // Changes in an own copy: one decided, one open.
  for (const state of ["discarded", "open"]) {
    await k.send({ type: "send", agent: "claude", text: `/call delegate_task {"agent":"codex","goal":"/replace ${FILE} two => three","isolated":true}` });
    const card = await k.until("card", () => k.entries("codex", "changes").find((e) => e.state === "open"));
    if (state !== "open") await k.send({ type: "settle_changes", id: card.request, accept: false });
    await ready();
  }
  await k.send({ type: "stop", agent: "codex" });
  await k.send({ type: "send", agent: "claude", text: '/call delegate_task {"agent":"codex","goal":"/approve cargo test --workspace --all-targets","write":true}' });
  await k.until("claude is idle", () => k.status("claude") === "idle");

  // A browser left over from another run would answer in place of the new one.
  if (await fetch(`http://127.0.0.1:${PORT}/json`).then(() => true, () => false)) throw new Error(`port ${PORT} is taken, probably by a browser that an earlier run left behind`);
  browser = spawn(CHROMIUM, ["--headless=new", `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
  let tabs;
  for (let i = 0; i < 60 && !tabs?.length; i++) {
    await pause(300);
    tabs = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json()).then((all) => all.filter((t) => t.type === "page")).catch(() => null);
  }
  const socket = new WebSocket(tabs[0].webSocketDebuggerUrl);
  await new Promise((done) => { socket.onopen = done; });
  const waiting = new Map();
  let id = 0;
  const problem = (text) => { problems++; console.log(`✕  ${text}`); };
  socket.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    if (m.id) waiting.get(m.id)(m.result ?? m.error);
    else if (m.method === "Runtime.exceptionThrown" || (m.method === "Runtime.consoleAPICalled" && m.params.type === "error")) problem(`console: ${JSON.stringify(m.params).slice(0, 400)}`);
  };
  const cdp = (method, params = {}) => new Promise((done) => { waiting.set(++id, done); socket.send(JSON.stringify({ id, method, params })); });
  const js = async (code) => (await cdp("Runtime.evaluate", { expression: code, awaitPromise: true, returnByValue: true })).result?.value;
  await cdp("Runtime.enable");
  await cdp("Page.enable");
  // Without this a hidden window sends no focus events.
  await cdp("Emulation.setFocusEmulationEnabled", { enabled: true });
  const size = async (width, height) => { await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false }); await pause(250); };
  await size(1440, 900);
  await cdp("Page.navigate", { url: k.url.href });
  await pause(1200);
  // The window tells that this room is in use, so that a start without a folder finds it.
  const { DatabaseSync } = await import("node:sqlite");
  const database = new DatabaseSync(join(dir, "konklave.db"), { readOnly: true });
  const used_at = () => database.prepare("SELECT max(used_at) AS at FROM rooms").get().at;
  const at_first = used_at();
  await js(`dispatchEvent(new Event("focus"))`); await pause(200);
  if (!at_first || used_at() <= at_first) problem(`the room is not noted as used: ${[at_first, used_at()]}`);
  database.close();
  // The program names "Thinker" first. The first and the last entry are not models.
  const models = await js(`[...document.querySelector("select.model").options].slice(1, -1).map((o) => o.text).join()`);
  if (models !== "Quick,Thinker") problem(`models not in alphabetical order: ${models}`);

  // The field at the bottom: whoever is nobody's sub-agent is selected, and the names above the field change that.
  const chosen = () => js(`[...document.querySelectorAll(".round .chip[aria-pressed=true]")].map((b) => b.textContent).join()`);
  if (await chosen() !== "claude,qwen") problem(`selected at first: ${await chosen()}`);
  await js(`document.querySelector(".round .chip[aria-pressed=false]").click()`); await pause(200);
  if (await chosen() !== "claude,codex,qwen") problem(`a click on a name does not select it: ${await chosen()}`);
  await js(`document.querySelector(".round .plain").click()`); await pause(200);
  if (await chosen() !== "claude,qwen") problem("selection not reset");

  // Arrow up at the very start brings back what was sent from a field, arrow down at the very end the draft, and Escape
  // leaves the field. Real keys, because the browser moves the cursor.
  const key = async (name, repeat = false) => {
    const code = { ArrowUp: 38, ArrowDown: 40, Escape: 27, Enter: 13 }[name];
    const event = { key: name, code: name, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code };
    await cdp("Input.dispatchKeyEvent", { type: "rawKeyDown", autoRepeat: repeat, ...event });
    await cdp("Input.dispatchKeyEvent", { type: "keyUp", ...event });
    await pause(100);
  };
  const typed = () => js(`document.activeElement.value`);
  const cursor = () => js(`document.activeElement.selectionStart`);
  const type = (text) => js(`(() => { const el = document.activeElement; el.value = ${JSON.stringify(text)}; el.dispatchEvent(new Event("input", { bubbles: true })); el.setSelectionRange(el.value.length, el.value.length); })()`).then(() => pause(100));
  await js(`localStorage.setItem("konklave.sent.claude", JSON.stringify(["first", "second\\nline"])); document.querySelector(".pane .composer textarea").focus()`);
  await key("ArrowUp"); const newest = await typed();
  await key("ArrowUp"); const older = await typed();
  for (let i = 0; i < 6 && await typed() !== ""; i++) await key("ArrowDown");
  if (newest !== "second\nline" || older !== "first" || await typed() !== "") problem(`history of a field: ${JSON.stringify([newest, older, await typed()])}`);
  // One long line that the browser wraps, and one with breaks of its own.
  for (const draft of ["many words ".repeat(30).trim(), "one\ntwo\nthree"]) {
    await type(draft);
    let steps = 0;
    for (let last = await cursor(); last > 0 && steps < 20; steps++) {
      await key("ArrowUp");
      const now = await cursor();
      if (await typed() !== draft || now >= last) { problem(`arrow up leaves the text at ${last} of ${draft.length}`); break; }
      last = now;
    }
    if (steps < 3) problem(`arrow up skips lines: ${steps} steps`);
    await key("ArrowUp", true);
    if (await typed() !== draft) problem("holding arrow up leaves the text");
    await key("ArrowUp");
    if (await typed() !== "second\nline") problem(`arrow up at the start brings back nothing: ${await typed()}`);
    for (let i = 0; i < 6 && await typed() !== draft; i++) await key("ArrowDown");
    if (await typed() !== draft) problem("the draft does not come back");
  }
  await type("");
  await key("Escape");
  if (await js(`document.activeElement.tagName`) === "TEXTAREA") problem("Escape does not leave the field");
  await js(`localStorage.removeItem("konklave.sent.claude")`);

  // A menu taller than a low window stays within it and does not make the columns scroll.
  await size(1440, 520);
  await js(`document.querySelector(".pane:nth-child(1) .menu").setAttribute("open", "")`); await pause(300);
  const torn = await js(`(() => { const grid = document.querySelector(".grid"), menu = document.querySelector(".menu[open] > div").getBoundingClientRect(); return grid.scrollHeight > grid.clientHeight + 1 || menu.bottom > innerHeight ? [grid.scrollHeight, grid.clientHeight, Math.round(menu.bottom), innerHeight].join(" ") : ""; })()`);
  if (torn) problem(`an open menu is taller than the window and makes the columns scroll: ${torn}`);
  await js(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))`); await pause(100);
  if (await js(`document.querySelectorAll(".menu[open]").length`) !== 0) problem("Escape does not close an open menu");
  await size(1440, 900);
  // A click elsewhere closes a menu, a click into it does not, and its button still opens and closes it.
  const press = async (selector) => {
    const [x, y] = await js(`(() => { const r = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })()`);
    for (const type of ["mousePressed", "mouseReleased"]) await cdp("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
    await pause(150);
  };
  for (const [menu, inside] of [[".pane:nth-child(1) .menu", "hr"], [".round .menu", "label:last-child small"]]) {
    const open = () => js(`document.querySelector("${menu}").open`);
    const states = [];
    for (const target of [`${menu} summary`, `${menu} > div ${inside}`, ".pane:nth-child(3) .log", `${menu} summary`, `${menu} summary`]) { await press(target); states.push(await open()); }
    if (states.join() !== "true,true,false,true,false") problem(`clicks on ${menu}: ${states}`);
  }

  const look = async (view) => {
    await pause(250);
    for (const line of new Set(await js(`(${inspect})()`))) problem(`${view}: ${line}`);
    if (pictures) writeFileSync(join(pictures, `${view}.png`), Buffer.from((await cdp("Page.captureScreenshot")).data, "base64"));
  };
  const click = (selector) => js(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) throw new Error("missing: " + ${JSON.stringify(selector)}); el.click(); })()`);
  const close = async () => { await js(`document.querySelector("dialog[open]")?.close(); document.querySelectorAll(".menu[open]").forEach((m) => m.removeAttribute("open"))`); await pause(150); };
  // On narrow windows the buttons of the room are in a menu, always in the same order.
  const room = async (index) => { await js(`document.querySelector(".bar .menu")?.setAttribute("open", "")`); await js(`(document.querySelectorAll(".bar .menu > div > button")[${index}] ?? document.querySelectorAll(".bar > button:not(.badge)")[${index}]).click()`); };
  const [ADD, SERVERS, ROLES, ROOMS, SETTINGS] = [0, 1, 2, 3, 4];

  const chat = (title) => js(`[...document.querySelectorAll(".place li button")].find((b) => b.textContent.startsWith(${JSON.stringify(title)})).click()`).then(() => pause(300));

  for (const language of ["de", "en", "zh"]) {
    await k.send({ type: "resume", agent: "codex" });
    await k.send({ type: "set_settings", settings: { ...k.state().settings, language } });
    for (const [width, height] of [[1440, 900], [1100, 800], [400, 850]]) {
      const view = (what) => `${language}-${width}-${what}`;
      await size(width, height);
      await look(view("room"));
      await js(`document.querySelector(".round textarea").focus(); document.querySelector(".round .menu").setAttribute("open", "")`); await look(view("round"));
      await close(); await js(`document.activeElement.blur()`);
      await room(ROOMS); await pause(400); await look(view("rooms"));
      await js(`document.querySelectorAll(".place").forEach((p) => { p.open = true; })`); await look(view("rooms-open"));
      await js(`document.querySelector(".split .list").scrollTo(0, 1e4)`); await look(view("rooms-outside"));
      await chat("VS Code"); await look(view("chat"));
      await click(".view .actions .primary"); await look(view("chat-import"));
      await js(`document.querySelector(".split .back").click()`); await click(".filter button"); await look(view("new-room")); await close();
      if (width < 720) { await js(`document.querySelector(".bar .menu").setAttribute("open", "")`); await look(view("room-menu")); await close(); }
      for (const pane of [1, 3]) {
        await js(`document.querySelector(".pane:nth-child(${pane}) .menu").setAttribute("open", "")`);
        await js(`document.querySelector(".pane:nth-child(${pane})").scrollIntoView()`);
        await look(view(`menu-${pane}`));
        await close();
      }
      await js(`document.querySelectorAll(".pane:nth-child(1) .menu > div > button")[2].click()`); await pause(300); await look(view("chat-of-column")); await close();
      await js(`document.querySelector(".grid").scrollTo(0, 0)`);
      await js(`document.querySelector(".changes.open").scrollIntoView()`); await look(view("copy"));
      await click(".changes.open .actions button:nth-child(2)"); await pause(200); await look(view("diff")); await close();
      await js(`document.querySelector(".grid").scrollTo(0, 0)`);
      await room(SETTINGS); await look(view("settings"));
      await js(`document.querySelector("dialog").scrollTo(0, 1e4)`); await look(view("settings-bottom")); await close();
      await room(ROLES); await look(view("roles")); await close();
      await room(SERVERS); await look(view("servers")); await click(".cards li button"); await look(view("server-form")); await close();
      await room(ADD); await look(view("templates")); await js(`[...document.querySelectorAll(".cards button")].at(-2).click()`); await look(view("model-form")); await close();
    }
    // States that exclude each other: everything stopped, program crashed, injected messages in the queue.
    await size(1440, 900);
    const open = k.entries("codex", "approval").at(-1);
    if (open?.allowed === null) await k.send({ type: "answer_approval", agent: "codex", id: open.id, allow: false });
    await ready();
    await k.send({ type: "send", agent: "qwen", text: "/slow 400" });
    await k.until("working", () => k.status("qwen") === "working");
    // What waits stands above the field and can be changed, removed and sent at once.
    const waits = () => k.agent("qwen").waiting, list = ".pane:nth-child(3) ul.waiting";
    // The page draws a little later than the state arrives here. Until then, the click would hit another button.
    const drawn = () => js(`[...document.querySelectorAll("${list} li")].map((li) => !!li.querySelector("textarea")).join()`);
    const button = async (item, index) => {
      for (let i = 0; i < 50 && await drawn() !== waits().map((w) => w.editing).join(); i++) await pause(100);
      await click(`${list} li:nth-child(${item}) .actions button:nth-child(${index})`);
    };
    for (const text of ["/say later", "A longer message that needs more than one line in a narrow column.\nAnd a second paragraph.", "/say at once"]) await k.send({ type: "send", agent: "qwen", text });
    await look(`${language}-1440-waiting`);
    await button(2, 2); await k.until("editing", () => waits()[1].editing); await look(`${language}-1440-waiting-edit`);
    await size(400, 850); await js(`document.querySelector(".pane:nth-child(3)").scrollIntoView()`); await look(`${language}-400-waiting-edit`);
    const over = await js(`(() => { const pane = document.querySelector(".pane:nth-child(3)"); return Math.round(pane.querySelector(".composer").getBoundingClientRect().bottom - pane.getBoundingClientRect().bottom); })()`);
    if (over > 0) problem(`waiting messages push the field ${over} pixels out of the column`);
    await size(1440, 900);
    if (!(await js(`document.activeElement.matches("${list} textarea")`))) problem("the field for changing a message does not get the cursor");
    await type("/say changed"); await key("Enter");
    await k.until("changed", () => waits()[1]?.text === "/say changed" && !waits()[1].editing, 5).catch(() => problem(`message not changed: ${JSON.stringify(waits())}`));
    await button(2, 2); await pause(200); await type("not this"); await key("Escape");
    await k.until("cancelled", () => waits()[1]?.text === "/say changed" && !waits()[1].editing, 5).catch(() => problem(`change not cancelled: ${JSON.stringify(waits())}`));
    await button(2, 3); await k.until("removed", () => waits().length === 2, 5).catch(() => problem("message not removed"));
    await button(2, 1); await k.until("sent", () => waits().length === 1, 5).catch(() => problem("message not sent"));
    if (!k.entries("qwen", "input").some((i) => i.text === "/say at once" && i.injected)) problem("message not delivered into the running turn");
    await k.send({ type: "send", agent: "codex", text: "/crash" });
    await k.until("crashed", () => k.status("codex") === "down");
    await look(`${language}-1440-crashed`);
    // Signed out: a hint in every column, and the sign-in in the settings.
    await k.send({ type: "restart_agent", agent: "codex" });
    await k.until("back again", () => k.status("codex") === "idle");
    await k.send({ type: "send", agent: "codex", text: "/logout" });
    await k.until("codex is idle", () => k.status("codex") === "idle");
    await k.send({ type: "check_accounts" });
    await k.until("signed out", () => k.accounts.sim.signed_in === false);
    for (const [width, height] of [[1440, 900], [400, 850]]) {
      await size(width, height);
      await look(`${language}-${width}-signed-out`);
      await room(SETTINGS); await look(`${language}-${width}-accounts`); await close();
    }
    await k.send({ type: "sign_in", harness: "sim" });
    await look(`${language}-400-signing-in`);
    await size(1440, 900);
    await k.send({ type: "send", agent: "codex", text: "/crash" });
    await k.until("crashed", () => k.status("codex") === "down");
    await size(400, 850); await js(`document.querySelector(".pane:nth-child(2)").scrollIntoView()`); await look(`${language}-400-crashed`); await size(1440, 900);
    await k.send({ type: "stop", agent: null });
    await look(`${language}-1440-stopped`);
    await k.send({ type: "restart_agent", agent: "codex" });
    await k.send({ type: "restart_agent", agent: "qwen" });
    await k.send({ type: "resume", agent: null });
    await ready();
    // For the next language, lend the write permission again and open an approval.
    await k.send({ type: "stop", agent: "codex" });
    await k.send({ type: "send", agent: "claude", text: '/call delegate_task {"agent":"codex","goal":"/approve cargo test --workspace","write":true}' });
    await k.until("claude is idle", () => k.status("claude") === "idle");
    console.log(`ok  ${language} looked through`);
  }
  // Reading a chat, giving it a title, deleting it.
  await js(`window.confirm = () => true; window.prompt = () => "A title of my own"`);
  await room(ROOMS); await pause(500);
  const rows = () => js(`[...document.querySelectorAll(".place li b")].map((b) => b.textContent).join()`);
  // Also a folder with a single chat has the button for all of them.
  const all = await js(`[...document.querySelectorAll(".place")].map((p) => p.querySelector(".actions .danger")?.textContent).join()`);
  if (!all.includes("3") || !all.includes("1")) problem(`button for all chats of a folder: ${all}`);
  await chat("VS Code");
  if (!(await js(`document.querySelector(".view .log").textContent`)).includes("It skips them.")) problem("the dialog of a chat does not appear");
  await click(".view .actions button:nth-child(2)"); await pause(300);
  if (!(await rows()).includes("A title of my own")) problem(`chat not renamed: ${await rows()}`);
  await click(".view .actions .danger"); await pause(500);
  if ((await rows()).includes("A title of my own")) problem(`chat not removed: ${await rows()}`);
  // For a new model the choice of programs appears, and a model of the room gets the chat at once.
  await chat("Ideas for the garden");
  await click(".view .actions .primary"); await pause(200); await click(".view form .primary"); await look("zh-1440-import-new"); await close();
  await room(ROOMS); await pause(500); await chat("Ideas for the garden");
  await click(".view .actions .primary"); await pause(200);
  await js(`(() => { const to = document.querySelectorAll(".view form select")[1]; to.value = "qwen"; to.dispatchEvent(new Event("change", { bubbles: true })); })()`); await pause(200);
  await click(".view form .primary");
  await k.until("qwen got the chat", () => k.entries("qwen", "input").some((i) => i.about?.type === "chat"));
  await pause(400);
  if (await js(`!!document.querySelector("dialog[open]")`)) problem("the window does not return to the room after an import");
  await close();
  await click(".changes.open .actions button");
  await k.until("changes applied", () => k.entries("codex", "changes").at(-1).state === "applied", 10).catch(() => {});
  await pause(600);
  if (k.entries("codex", "changes").at(-1).state !== "applied" || await js(`document.querySelectorAll(".changes.open").length`) !== 0) problem("changes not applied");
  // All chats of the room at once, except those that a model works with.
  await room(ROOMS); await pause(500);
  await click(".place .actions .danger");
  const left = () => js(`[...document.querySelectorAll(".place:first-of-type li button")].map((b) => b.className).join()`);
  for (let i = 0; i < 40 && await left() !== "active,active,active"; i++) await pause(100);
  if (await left() !== "active,active,active" || k.state().agents.length !== 3) problem(`deleting all leaves: ${await left()}`);
  await close();
  await cdp("Browser.close");
  await pause(1000);
  await k.stop();
} finally {
  // A Chromium from a snap may refuse the signal. "Browser.close" has ended it by then, if the run got that far.
  try { browser?.kill(); } catch { /* Nothing more to do. */ }
  await pause(800);
  await cleanUp(dir, project, profile, home);
}
console.log(problems ? `${problems} findings` : "ok  Nothing cut off, nothing overlaps");
process.exit(problems ? 1 : 0);
