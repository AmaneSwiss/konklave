#!/usr/bin/env node
// Opens every view of the interface in every language and looks for clipped, protruding and overlapping elements.
// Needs Chromium, on Windows Chrome.  node tests/ui_layout.mjs [FOLDER FOR SCREENSHOTS]

import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { cleanUp, png, start } from "./client.mjs";

const pictures = process.argv[2];
if (pictures) mkdirSync(pictures, { recursive: true });
const pause = (ms) => new Promise((done) => setTimeout(done, ms));

/** Runs inside the page. Returns one line per finding. */
function inspect() {
  const found = [], root = document.querySelector("dialog[open]") ?? document.querySelector(".decider.over") ?? document.body;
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
  // Truncation is intended here: names of folders, paths and tool calls of any length. A menu hangs out of its button by design.
  const free = ".project, .tool summary, .tool summary *, pre, pre *, code, .what, .message *";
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
  const fields = [...(open ?? root).querySelectorAll("button, select, input:not([type=radio]), textarea, summary, small, legend, h1, h2, h3, dt, dd, .status, .relation, .roles, .tag, .reads, .option, .label")].filter(shown);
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
  // The views show the limits, waiting messages, and the same colors on every computer.
  await k.send({ type: "set_settings", settings: { ...k.state().settings, mode: "light", max_wakes: 30, max_depth: 8, posting: "auto" } });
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
    else if (m.method === "Runtime.exceptionThrown" || (m.method === "Runtime.consoleAPICalled" && m.params.type === "error")) problem(`console: ${m.params.exceptionDetails?.exception?.description ?? ""} ${JSON.stringify(m.params).slice(0, 400)}`);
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
  // The program names "Thinker" first. The first entry and the last two are not models.
  const models = await js(`[...document.querySelector("select.model").options].slice(1, -2).map((o) => o.text).join()`);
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
  // Wide enough that the bar keeps to one line beside the panel with the decisions.
  await size(1800, 520);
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

  // How messages to other models arrive: the first choice is for all of them, then one for each.
  const posting = async (index, value) => {
    await js(`(() => { const el = [...document.querySelectorAll(".pane:nth-child(1) .menu select")].filter((s) => [...s.options].some((o) => o.value === "leave"))[${index}]; el.value = ${JSON.stringify(value)}; el.dispatchEvent(new Event("change", { bubbles: true })); })()`);
    await pause(300);
    const { posting = null, posting_to = {} } = k.agent("claude");
    return JSON.stringify([posting, posting_to]);
  };
  const postings = [await posting(0, "leave"), await posting(2, "direct"), await posting(2, ""), await posting(0, "")];
  // Stand-ins: several, in the order of the clicks, and two for each other. Whoever has more rights says that it will not.
  const standIn = (pane, at) => js(`document.querySelectorAll(".pane:nth-child(${pane}) .fallback input")[${at}].click()`);
  const standIns = () => k.state().agents.map((a) => (a.fallback ?? []).join("+")).join("|");
  await standIn(1, 1); await standIn(1, 0); await standIn(2, 0);
  await k.until("stand-ins chosen", () => standIns() === "qwen+codex|claude|");
  await k.send({ type: "set_access", agent: "qwen", access: "full" }); await pause(300);
  const shown = await js(`[...document.querySelectorAll(".pane:nth-child(1) .fallback label")].map((l) => l.textContent.replace(/\\s+/g, " ").trim()).join("|")`);
  if (!/^2\. ?codex ?Same provider.*\|1\. ?qwen ?Has more permissions than claude/.test(shown)) problem(`stand-ins: ${shown}`);
  await k.send({ type: "set_access", agent: "qwen", access: k.agent("claude").access });
  await standIn(1, 1); await k.until("one less", () => standIns() === "codex|claude|"); await pause(300); await standIn(1, 1);
  await k.until("last in the order", () => standIns() === "codex+qwen|claude|"); await pause(200);
  // Roles of a model from its menu. Quick clicks arrive together, the program restarts once.
  const boxes = `document.querySelectorAll("dialog .relations input")`, checked = () => js(`[...${boxes}].map((box) => Number(box.checked)).join("")`);
  await js(`document.querySelectorAll(".pane:nth-child(3) .menu > div > button")[2].click()`); await pause(200);
  const choices = [await checked()];
  await js(`${boxes}[0].click()`); await pause(50); choices.push(await checked());
  for (const box of [1, 6]) { await js(`${boxes}[${box}].click()`); await pause(50); }
  choices.push(await checked(), JSON.stringify(k.agent("qwen").roles ?? null));
  await k.until("roles chosen", () => k.agent("qwen").roles?.join() === "planner,reviewer"); await pause(500);
  choices.push(await checked(), await js(`document.querySelector(".pane:nth-child(3) .roles").textContent`));
  if (choices.join("|") !== "111111111|000000000|010000100|null|010000100|Roles: Planner, Reviewer") problem(`choice of roles: ${choices.join("|")}`);
  await js(`document.querySelector("dialog").close()`); await pause(200);
  // A column dragged by its head lands before or after the one under the pointer. The menu moves it one step.
  const order = () => k.state().agents.map((a) => a.name).join(), names = order().split(",");
  await js(`(() => {
    const head = document.querySelector(".pane:nth-child(3) .head"), target = document.querySelector(".pane:nth-child(1)");
    const box = target.getBoundingClientRect(), dataTransfer = window.dragged = new DataTransfer();
    head.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    head.dispatchEvent(new DragEvent("dragstart", { bubbles: true, dataTransfer }));
    target.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer, clientX: box.x + 20, clientY: box.y + box.height / 2 }));
  })()`); await pause(200);
  const marked = await js(`document.querySelector(".pane:nth-child(1)").className + "|" + document.querySelector(".pane:nth-child(3)").className`);
  if (!/drop-before/.test(marked.split("|")[0]) || !/dragged/.test(marked.split("|")[1])) problem(`dragging a column shows no place: ${marked}`);
  await js(`(() => {
    const head = document.querySelector(".pane:nth-child(3) .head"), target = document.querySelector(".pane:nth-child(1)"), box = target.getBoundingClientRect();
    target.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: window.dragged, clientX: box.x + 20, clientY: box.y + box.height / 2 }));
    head.dispatchEvent(new DragEvent("dragend", { bubbles: true, dataTransfer: window.dragged }));
  })()`);
  await k.until("dragged in front", () => order() === [names[2], names[0], names[1], ...names.slice(3)].join()); await pause(300);
  if (await js(`document.querySelectorAll(".pane.dragged, .pane.drop-before, .pane.drop-after").length`)) problem("a column stays marked after dragging");
  // Choices in the head are no handle.
  if (await js(`(() => { const select = document.querySelector(".pane:nth-child(1) .head select"), head = select.closest(".head"); select.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true })); return head.draggable; })()`)) problem("a choice in the head starts dragging the column");
  const moves = `[...document.querySelectorAll(".pane:nth-child(1) .menu > div > button")].filter((b) => /^Move (left|right)$/.test(b.textContent))`;
  if (await js(`${moves}.map((b) => b.textContent + (b.disabled ? "-" : "+")).join()`) !== "Move left-,Move right+") problem("the first column can be moved further left");
  await js(`${moves}[1].click()`);
  await k.until("one step right", () => order() === [names[0], names[2], names[1], ...names.slice(3)].join());
  for (const name of names) await k.send({ type: "move_agent", agent: name });
  await k.until("order as before", () => order() === names.join()); await pause(300);
  // The color of a column is chosen in its menu, another provider at the end of its models.
  const palette = `[...document.querySelectorAll(".pane:nth-child(1) .colors button")]`, marks = () => js(`${palette}.map((b) => b.getAttribute("aria-checked") === "true" ? 1 : 0).join("")`);
  const before = await marks();
  await js(`${palette}[7].click()`); await k.until("another color", () => k.agent("claude").color === 7); await pause(200);
  if (`${before}|${await marks()}` !== "100000000000|000000010000") problem(`choice of colors: ${before}|${await marks()}`);
  await js(`${palette}[0].click()`); await k.until("color as before", () => k.agent("claude").color === 0);
  await js(`(() => { const select = document.querySelector(".pane:nth-child(1) .head select.model"); select.value = "@"; select.dispatchEvent(new Event("change", { bubbles: true })); })()`); await pause(200);
  const providers = [await js(`document.querySelector("dialog h2")?.textContent`), await js(`[...document.querySelectorAll("dialog .cards button")].filter((b) => b.querySelector(".current")).length`), await js(`document.querySelector(".pane:nth-child(1) .head select.model").value`)];
  if (providers.join("|") !== "Change the provider of claude|1|") problem(`another provider from the choice of models: ${providers.join("|")}`);
  await js(`document.querySelector("dialog").close()`); await pause(200);
  // The context is compacted from the menu, after the running turn. Without a conversation there is nothing to compact.
  const compact = `document.querySelector(".pane:nth-child(1) .usage button")`, waits = () => k.agent("claude").waiting.map((item) => item.text).join();
  if (await js(`!!document.querySelector(".pane:nth-child(3) .usage button")`)) problem("a model without a conversation offers to compact it");
  await k.send({ type: "send", agent: "claude", text: "/slow 20" });
  await k.until("claude works", () => k.status("claude") === "working");
  await js(`${compact}.click()`); await pause(200);
  const asked = [waits(), await js(`${compact}.disabled`), await js(`[...document.querySelectorAll(".pane:nth-child(1) ul.waiting button")].length`)];
  if (asked.join() !== "/compact,true,2") problem(`compacting from the menu while the model works: ${asked}`);
  await k.until("compacted", () => k.status("claude") === "idle" && k.entries("claude", "tool").some((t) => t.name === "Compact" && t.ok)); await pause(200);
  if (await js(`${compact}.disabled`)) problem("compacting is not offered again");
  if (postings.join() !== '["leave",{}],["leave",{"qwen":"direct"}],["leave",{}],[null,{}]') problem(`choice of how messages arrive: ${postings}`);

  const look = async (view) => {
    await pause(250);
    for (const line of new Set(await js(`(${inspect})()`))) problem(`${view}: ${line}`);
    if (pictures) writeFileSync(join(pictures, `${view}.png`), Buffer.from((await cdp("Page.captureScreenshot")).data, "base64"));
  };
  const click = (selector) => js(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) throw new Error("missing: " + ${JSON.stringify(selector)}); el.click(); })()`);
  const close = async () => { await js(`document.querySelector("dialog[open]")?.close(); document.querySelectorAll(".menu[open]").forEach((m) => m.removeAttribute("open"))`); await pause(150); };
  // On narrow windows the buttons of the room are in a menu, always in the same order.
  const room = async (index) => { await js(`document.querySelector(".bar .menu")?.setAttribute("open", "")`); await js(`(document.querySelectorAll(".bar .menu > div > button")[${index}] ?? document.querySelectorAll(".bar > button:not(.badge)")[${index}]).click()`); };
  const [ADD, SERVERS, ROLES, RELATIONS, MACHINE, ROOMS, SETTINGS] = [0, 1, 2, 3, 4, 5, 6];

  const chat = (title) => js(`[...document.querySelectorAll(".place li button")].find((b) => b.textContent.startsWith(${JSON.stringify(title)})).click()`).then(() => pause(300));

  // In the open form of the designer: the standard is in the language of the interface, can be changed and comes back.
  const resetRole = async (language) => {
    const text = () => js(`document.querySelector("dialog textarea").value`), stored = () => k.state().settings.roles.find((role) => role.id === "designer")?.text ?? null;
    const reset = `document.querySelector("dialog .actions button:nth-child(3)")`, idle = () => js(`${reset}.disabled`);
    const write = (value) => js(`(() => { const el = document.querySelector("dialog textarea"); el.value = ${JSON.stringify(value)}; el.dispatchEvent(new Event("input", { bubbles: true })); })()`).then(() => pause(100));
    const save = async () => { await click("dialog .actions .primary"); await pause(400); const now = stored(); await click("dialog .servers li:nth-child(3) button"); await pause(200); return now; };
    const standard = await text(), before = k.state().settings.roles.length;
    if (!standard.startsWith({ de: "Gestalte alles", en: "Design everything", zh: "设计" }[language])) problem(`${language}: standard of a role: ${standard}`);
    const seen = [await idle()];
    await write("Only icons."); seen.push(await idle(), await save(), await text(), await idle());
    await js(`${reset}.click()`); await pause(100); seen.push(await text() === standard, await idle(), stored(), await save(), await text() === standard);
    if (seen.join("|") !== "true|false|Only icons.|Only icons.|false|true|true|Only icons.||true" || k.state().settings.roles.length !== before) problem(`${language}: resetting a role: ${seen.join("|")}`);
  };

  // Language servers that still read the workspace: beside the room, on narrow windows in a line of their own.
  if (process.platform === "linux") {
    await k.send({ type: "send", agent: "claude", text: "/server 20" });
    await k.until("a language server reads", () => k.state().indexing?.reading.length > 0, 15);
    for (const language of ["de", "en", "zh"]) {
      await k.send({ type: "set_settings", settings: { ...k.state().settings, language } });
      for (const [width, height] of [[1440, 900], [1100, 800], [400, 850]]) {
        await size(width, height);
        await look(`${language}-${width}-indexing`);
        const shown = await js(`[document.querySelector(".bar .indexing")?.textContent ?? "", !!document.querySelector(".bar .indexing progress:indeterminate")]`);
        if (!shown[0].includes("rust-analyzer") || !shown[1]) problem(`${language}-${width}: reading language server: ${shown}`);
      }
    }
    await k.until("it has read", () => k.state().indexing.reading.length === 0, 40);
    await pause(300);
    if (await js(`!!document.querySelector(".bar .indexing")`)) problem("the language server is still shown after reading");
  }

  // The panel with the decisions: open ones with their options and a field for own words, and what was decided.
  const decision = (more = {}) => `/call request_decision ${JSON.stringify({ question: "Which format should the settings of the program have, given that people edit them by hand?", why: "It is hard to change after the release.", options: [{ label: "JSON", description: "Every program can read it, but it allows no comments." }, { label: "TOML", description: "Easier to read and to edit." }], recommended: 2, ...more })}`;
  await k.send({ type: "set_settings", settings: { ...k.state().settings, language: "en" } });
  await size(1440, 900);
  await k.send({ type: "send", agent: "claude", text: [decision(), decision({ question: "And where are they stored?", blocking: true }), decision({ question: "Which name?" })].join("\n") });
  const decided = (at) => k.entries("claude", "decision")[at];
  await k.until("three decisions", () => decided(2) && k.status("claude") === "idle"); await pause(300);
  const cards = () => js(`document.querySelectorAll(".decider .decision.open.mine").length`);
  if (await cards() !== 3) problem(`open decisions in the panel: ${await cards()}`);
  const submit = `document.querySelector(".decider .decision.open button.primary")`;
  const steps = [await js(`${submit}.disabled`)];
  await js(`document.querySelectorAll(".decider .options input")[1].click()`); await pause(100); steps.push(await js(`${submit}.disabled`));
  await js(`document.querySelectorAll(".decider .options input")[1].click()`); await pause(100); steps.push(await js(`${submit}.disabled`));
  await js(`(() => { const el = document.querySelector(".decider textarea"); el.value = "YAML, please"; el.dispatchEvent(new Event("input", { bubbles: true })); })()`); await pause(100); steps.push(await js(`${submit}.disabled`));
  await js(`${submit}.click()`);
  await k.until("own answer", () => decided(0).verdict);
  steps.push(decided(0).verdict.option, decided(0).verdict.comment);
  if (steps.join("|") !== "true|false|true|false||YAML, please") problem(`answering a decision: ${steps.join("|")}`);
  await k.until("claude goes on", () => k.status("claude") === "idle");
  // Dragged by its head to the other edge, over the whole height.
  const place = () => js(`(() => { const r = document.querySelector(".decider").getBoundingClientRect(); return [r.left === 0 ? "left" : r.right === innerWidth ? "right" : "?", r.top, r.bottom === innerHeight].join(); })()`);
  const places = [await place()];
  for (const x of [80, 1300]) {
    const [from, y] = await js(`(() => { const r = document.querySelector(".decider h2").getBoundingClientRect(); return [r.x + 20, r.y + 8]; })()`);
    await cdp("Input.dispatchMouseEvent", { type: "mousePressed", x: from, y, button: "left", clickCount: 1 });
    for (const at of [(from + x) / 2, x]) await cdp("Input.dispatchMouseEvent", { type: "mouseMoved", x: at, y, button: "left", buttons: 1 });
    await pause(100); places.push(await js(`document.querySelector(".landing")?.className`));
    await cdp("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
    await pause(300); places.push(await place(), k.state().settings.decider_side);
  }
  if (places.join("|") !== "right,0,true|landing left|left,0,true|left|landing right|right,0,true|right") problem(`moving the panel: ${places.join("|")}`);
  // A model only decides after a warning.
  const appoint = () => js(`(() => { const el = document.querySelector(".decider .who select"); el.value = "qwen"; el.dispatchEvent(new Event("change", { bubbles: true })); })()`).then(() => pause(200));
  await appoint();
  if (k.state().decider !== null || !/approvals/.test(await js(`document.querySelector("dialog .warning")?.textContent`))) problem("a model decides without a warning");
  for (const language of ["de", "en", "zh"]) {
    await k.send({ type: "set_settings", settings: { ...k.state().settings, language } });
    for (const [width, height] of [[1440, 900], [400, 850]]) { await size(width, height); await look(`${language}-${width}-decider-warning`); }
  }
  await js(`document.querySelector("dialog").close()`); await size(1440, 900);
  // qwen is at work meanwhile, so that what goes to it stays open.
  await k.send({ type: "send", agent: "qwen", text: "/slow 4000" });
  await k.send({ type: "set_decider", agent: "qwen" });
  await k.until("moved to the model", () => decided(1).to.name === "qwen"); await pause(300);
  for (const language of ["de", "en", "zh"]) for (const side of ["left", "right"]) {
    await k.send({ type: "set_settings", settings: { ...k.state().settings, language, decider_side: side } });
    for (const [width, height] of [[1440, 900], [1100, 800], [400, 850]]) {
      await size(width, height);
      if (width === 400) { await js(`document.querySelector(".bar .menu").setAttribute("open", ""); [...document.querySelectorAll(".bar .menu > div > button")].at(-1).click()`); await pause(200); }
      await js(`document.querySelectorAll(".decider details").forEach((d) => { d.open = true; })`);
      await look(`${language}-${width}-decider-${side}`);
      if (width === 400) { await js(`document.querySelector(".decider > header button:last-child").click()`); await pause(100); }
    }
  }
  await k.send({ type: "set_decider", agent: null });
  await k.send({ type: "stop", agent: "qwen" }); await k.send({ type: "resume", agent: "qwen" });
  for (const at of [1, 2]) await k.send({ type: "decide", id: decided(at).id, option: 0 });
  await k.until("both are idle", () => ["claude", "qwen"].every((name) => k.status(name) === "idle"));
  await size(1440, 900);
  await js(`document.querySelector(".decider > header button:last-child").click()`); await pause(300);
  if (await js(`!!document.querySelector(".decider") + "" + !!document.querySelector(".edge")`) !== "falsetrue") problem("the panel cannot be hidden");
  await js(`document.querySelector(".edge").click()`); await pause(300);

  // Helpers of an adviser appear in its own column. What they need approval for is in sight without opening them.
  await k.send({ type: "set_advisor", agent: "claude", advisor: { harness: "sim", model: "sim-quick" } });
  const helper = (goal) => `/call delegate_task ${JSON.stringify({ agent: "helper", goal })}`;
  await k.send({ type: "send", agent: "claude", text: [helper("/slow 4000"), helper("/approve cargo test --workspace --all-targets")].join("\n") });
  await k.until("a helper asks", () => k.entries("claude-helper-2", "approval").length === 1, 20); await pause(300);
  if (await js(`document.querySelectorAll(".pane").length`) !== 3) problem("a helper has a column of its own");
  if (await js(`document.querySelectorAll(".pane:nth-child(1) .helpers > li").length + "" + document.querySelectorAll(".pane:nth-child(1) .helpers .approval.open").length`) !== "21") problem("helpers and their approval are not in the column of the adviser");
  for (const language of ["de", "en", "zh"]) {
    await k.send({ type: "set_settings", settings: { ...k.state().settings, language } });
    for (const [width, height] of [[1440, 900], [1100, 800], [400, 850]]) {
      await size(width, height); await look(`${language}-${width}-helpers`);
      if (width === 1440) { await js(`document.querySelector(".helpers details").open = true`); await look(`${language}-${width}-helper-open`); await js(`document.querySelector(".helpers details").open = false`); }
    }
  }
  await js(`document.querySelectorAll(".helpers button.danger").forEach((b) => b.click())`);
  await k.until("both ended", () => !k.state().agents.some((a) => a.helps) && k.status("claude") === "idle", 20);

  // While a model is still going to decide on changes, their card only informs. Those of codex have been left to the human.
  const mine = (pane) => js(`[...document.querySelectorAll(".pane:nth-child(${pane}) .changes.open")].map((c) => c.matches(".mine") + "" + [...c.querySelectorAll("button")].filter((b) => b.checkVisibility()).length).join()`);
  await k.send({ type: "send", agent: "claude", text: [`/call delegate_task ${JSON.stringify({ agent: "helper", goal: `/replace ${FILE} one => four`, isolated: true })}`, "/slow 100000"].join("\n") });
  const open = await k.until("changes of a helper", () => k.entries("claude", "changes").find((e) => e.state === "open"), 20); await pause(300);
  if (await mine(1) !== "false1") problem(`changes that the adviser decides on: ${await mine(1)}`);
  if (await mine(2) !== "true3") problem(`changes that are left to the human: ${await mine(2)}`);
  for (const language of ["de", "en", "zh"]) {
    await k.send({ type: "set_settings", settings: { ...k.state().settings, language } });
    for (const [width, height] of [[1440, 900], [400, 850]]) {
      await size(width, height);
      await js(`document.querySelector(".pane:nth-child(1) .changes.open details").open = true; document.querySelector(".pane:nth-child(1) .changes.open").scrollIntoView()`); await look(`${language}-${width}-changes-quiet`);
      await js(`document.querySelector(".pane:nth-child(1) .changes.open details").open = false`);
    }
  }
  await k.send({ type: "stop", agent: "claude" }); await k.send({ type: "resume", agent: "claude" });
  await k.send({ type: "settle_changes", id: open.request, accept: false });
  // Looking at the card has scrolled up, and whoever does that stays there.
  await js(`document.querySelector(".pane:nth-child(1) .to-end")?.click()`);
  await k.until("claude is idle again", () => k.status("claude") === "idle" && !k.agent("claude").queued, 20);
  await k.send({ type: "set_advisor", agent: "claude" });
  await pause(300);

  const door = await new Promise((done) => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => done(port)); }); });
  if (await k.send({ type: "set_sharing", on: true, address: "127.0.0.1", port: door, public: "desk.example.org" })) problem("sharing cannot be switched on");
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
        await js(`document.querySelector(".pane:nth-child(${pane}) .fallback").scrollIntoView({ block: "center" })`); await look(view(`stand-ins-${pane}`));
        await close();
      }
      await k.send({ type: "set_settings", settings: { ...k.state().settings, posting: "leave" } });
      await js(`document.querySelector(".pane:nth-child(1) .menu").setAttribute("open", "")`); await look(view("menu-leave")); await close();
      await k.send({ type: "set_settings", settings: { ...k.state().settings, posting: "auto" } });
      await js(`document.querySelectorAll(".pane:nth-child(1) .menu > div > button")[5].click()`); await pause(300); await look(view("chat-of-column")); await close();
      await js(`document.querySelector(".grid").scrollTo(0, 0)`);
      await js(`document.querySelector(".changes.open").scrollIntoView()`); await look(view("copy"));
      await click(".changes.open .actions button:nth-child(2)"); await pause(200); await look(view("diff")); await close();
      await js(`document.querySelector(".grid").scrollTo(0, 0)`);
      await room(SETTINGS); await look(view("settings"));
      await js(`document.querySelector("dialog").scrollTo(0, 1e4)`); await look(view("settings-bottom"));
      // The code lies there, whole and large enough for a camera.
      await click(".sharing > .actions button"); await pause(400);
      await js(`document.querySelector(".sharing .qr").scrollIntoView({ block: "center" })`); await look(view("sharing"));
      if (await js(`document.querySelector(".sharing .qr").getBoundingClientRect().width`) < 180) problem(`${view("sharing")}: the code is too small`);
      await close();
      await room(ROLES); await look(view("roles")); await js(`document.querySelector("dialog").scrollTo(0, 1e4)`); await look(view("roles-bottom"));
      await click("dialog .servers li:nth-child(3) button"); await look(view("role-form"));
      if (width === 1440) await resetRole(language);
      await close();
      await room(RELATIONS); await look(view("relations")); await close();
      await room(SERVERS); await look(view("servers")); await click(".cards li button"); await look(view("server-form")); await close();
      await js(`[...document.querySelectorAll(".pane:nth-child(1) .menu > div > button")].find((b) => b.querySelector("small")).click()`); await pause(150);
      await look(view("change-provider")); await js(`[...document.querySelectorAll(".cards button")].at(-3).click()`); await look(view("change-form"));
      if (!await js(`document.querySelector("dialog .check input")?.checked`)) problem(`${language}: the dialog is not offered to the new provider`);
      await close();
      await js(`document.querySelectorAll(".pane:nth-child(3) .menu > div > button")[1].click()`); await pause(150);
      await look(view("advisor")); await js(`[...document.querySelectorAll(".cards button")].at(-3).click()`); await look(view("advisor-form"));
      if (await js(`document.querySelector("dialog input[type=number]").value + !!document.querySelector("dialog .hint.missing")`) !== "3true") problem(`${language}: number of helpers and note about another provider`);
      await close();
      await room(ADD); await look(view("templates")); await js(`[...document.querySelectorAll(".cards button")].at(-2).click()`); await look(view("model-form"));
      // A name only takes what the hub accepts: capitals become small letters, anything else is not typed at all.
      await js(`(() => { const field = document.querySelector("dialog input[maxlength='24']"); field.focus(); field.select(); })()`);
      await cdp("Input.insertText", { text: "Mein Modell_2.ä-X" }); await pause(100);
      const named = await js(`document.querySelector("dialog input[maxlength='24']").value`);
      if (named !== "meinmodell2-x") problem(`a name keeps what is not allowed: ${named}`);
      // Pressing in a field and letting go beside the dialog, as when selecting text, keeps it open. A click beside it closes it.
      const field = await js(`(() => { const r = document.querySelector("dialog input[maxlength='24']").getBoundingClientRect(); return [r.x + 5, r.y + r.height / 2]; })()`);
      const beside = await js(`(() => { const r = document.querySelector("dialog .dialog").getBoundingClientRect(); return [Math.max(r.x - 10, 2), r.bottom + 10 < innerHeight ? r.bottom + 10 : 2]; })()`);
      const mouse = async (type, [x, y]) => { await cdp("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons: type === "mouseReleased" ? 0 : 1, clickCount: 1 }); await pause(50); };
      await mouse("mousePressed", field); await mouse("mouseMoved", beside); await mouse("mouseReleased", beside); await pause(150);
      if (!await js(`!!document.querySelector("dialog[open]")`)) problem("selecting in a field and letting go beside the dialog closes it");
      await mouse("mousePressed", beside); await mouse("mouseReleased", beside); await pause(200);
      if (await js(`!!document.querySelector("dialog[open]")`)) { problem("a click beside the dialog does not close it"); await close(); }
    }
    // States that exclude each other: everything stopped, program crashed, injected messages in the queue.
    await size(1440, 900);
    const open = k.entries("codex", "approval").at(-1);
    if (open?.allowed === null) await k.send({ type: "answer_approval", agent: "codex", id: open.id, allow: false });
    await ready();
    // The result of a task waits in sight until the turn is over.
    await k.send({ type: "send", agent: "claude", text: `/call delegate_task ${JSON.stringify({ agent: "codex", goal: "/say All tests are green. Two warnings are left in the parser, both harmless." })}\n/slow 150` });
    await k.until("the result waits", () => k.agent("claude").mail.length === 1);
    for (const [width, height] of [[1440, 900], [400, 850]]) { await size(width, height); await look(`${language}-${width}-result-waits`); }
    await ready();
    // The shared machine: a reservation of the human, a claim that waits for it, and a wake-up.
    await k.send({ type: "reserve_resource", resource: "cpu", purpose: "Release build of the whole workspace" });
    const claims = ['/call claim_resource {"resource":"gpu","purpose":"Render the film of the intro"}', '/call wake_me {"in_seconds":3600,"note":"Look whether the build is through."}'];
    await k.send({ type: "send", agent: "claude", text: claims.join("\n") });
    await k.until("claude waits for the machine", () => k.state().resources.length === 2 && k.state().wake_ups.length === 1);
    await ready();
    for (const [width, height] of [[1440, 900], [400, 850]]) {
      await size(width, height);
      await look(`${language}-${width}-reserved`);
      await room(MACHINE); await look(`${language}-${width}-machine`); await close();
    }
    await size(1440, 900);
    for (const claim of k.state().resources) await k.send({ type: "release_resource", id: claim.id });
    for (const wake of k.state().wake_ups) await k.send({ type: "cancel_wake", id: wake.id });
    await k.until("the machine is free", () => k.state().resources.length === 0 && k.state().wake_ups.length === 0);
    await ready();
    // A task that the human lets rest: first on its way to a safe point, then resting.
    await k.send({ type: "send", agent: "claude", text: `/call delegate_task ${JSON.stringify({ agent: "codex", goal: "/slow 120" })}` });
    const task = await k.until("codex works on it", () => k.state().requests.find((r) => r.to === "codex" && r.state === "running"));
    await k.send({ type: "pause_request", id: task.id });
    await k.until("on its way", () => k.state().requests.find((r) => r.id === task.id)?.pausing);
    await look(`${language}-1440-task-pausing`);
    await k.until("it rests", () => k.state().requests.find((r) => r.id === task.id)?.state === "paused", 20);
    await ready();
    for (const [width, height] of [[1440, 900], [400, 850]]) { await size(width, height); await js(`document.querySelector(".pane:nth-child(2)").scrollIntoView()`); await look(`${language}-${width}-task-rests`); }
    await size(1440, 900);
    await k.send({ type: "resume_request", id: task.id });
    await k.until("the task is done", () => !k.state().requests.some((r) => r.id === task.id), 30);
    await ready();
    // A used-up quota: what is known about it, and who continues.
    await k.send({ type: "send", agent: "qwen", text: "/limit 5400" });
    await k.until("the quota of qwen is used up", () => k.agent("qwen").quota !== null && k.status("qwen") === "paused");
    for (const [width, height] of [[1440, 900], [400, 850]]) { await size(width, height); await js(`document.querySelector(".pane:nth-child(3)").scrollIntoView()`); await look(`${language}-${width}-quota`); }
    await size(1440, 900);
    await k.send({ type: "resume", agent: "qwen" });
    await ready();
    // No wake-ups left: a note tells why the message of a model waits, and "Continue" delivers it.
    const wakes = k.state().settings.max_wakes, notes = () => js(`document.querySelectorAll("p.banner").length`);
    await k.send({ type: "set_settings", settings: { ...k.state().settings, max_wakes: 1 } });
    const back = `/call send_message ${JSON.stringify({ agent: "claude", text: "The plan is finished." })}`;
    await k.send({ type: "send", agent: "claude", text: `/call ask_agent ${JSON.stringify({ agent: "qwen", question: back })}` });
    await k.until("no wake-ups left", () => k.state().exhausted === 1 && k.agent("claude").mail.length === 1);
    for (const [width, height] of [[1440, 900], [400, 850]]) { await size(width, height); await look(`${language}-${width}-exhausted`); }
    if (await notes() !== 1) problem("no note about the wake-ups that are used up");
    await size(1440, 900);
    await click("p.banner button");
    await k.until("the message arrives", () => k.state().exhausted === 0 && k.agent("claude").mail.length === 0);
    await k.send({ type: "set_settings", settings: { ...k.state().settings, max_wakes: wakes } });
    await ready();
    if (await notes() !== 0) problem("the note about the wake-ups stays");
    // The limit can be switched off, and comes back with the number from before.
    const limit = async (which = 0) => { await js(`[...document.querySelectorAll("dialog .check input")].filter((box) => box.closest("section").querySelector("select"))[${which}].click()`); await pause(400); return k.state().settings[["max_wakes", "max_depth"][which]]; };
    await room(SETTINGS); await pause(300);
    const off = await limit(); await look(`${language}-1440-no-limit`);
    const on = await limit(), flat = await limit(1), deep = await limit(1); await close();
    if (off !== null || on !== wakes) problem(`switching the limit of wake-ups: ${off}, ${on}`);
    if (flat !== null || deep !== 8) problem(`switching the limit of the depth: ${flat}, ${deep}`);
    await k.send({ type: "send", agent: "qwen", text: "/slow 400" });
    await k.until("working", () => k.status("qwen") === "working");
    // What waits stands above the field and can be changed, removed and sent at once.
    const waits = () => k.agent("qwen").waiting, list = ".pane:nth-child(3) ul.waiting:not(.mail)";
    // The page draws a little later than the state arrives here. Until then, the click would hit another button.
    const drawn = () => js(`[...document.querySelectorAll("${list} li")].map((li) => !!li.querySelector("textarea")).join()`);
    const button = async (item, index) => {
      for (let i = 0; i < 50 && await drawn() !== waits().map((w) => w.editing).join(); i++) await pause(100);
      await click(`${list} li:nth-child(${item}) .actions button:nth-child(${index})`);
    };
    for (const text of ["/say later", "A longer message that needs more than one line in a narrow column.\nAnd a second paragraph.", "/say at once"]) await k.send({ type: "send", agent: "qwen", text });
    // Messages of other models stand there too, only to read.
    await k.send({ type: "send", agent: "claude", text: `/call send_message ${JSON.stringify({ agent: "qwen", text: "The plan is in the shared folder. Please read it before you start, the second part is still a draft." })}` });
    await k.until("the message waits", () => k.agent("qwen").mail.length === 1);
    await look(`${language}-1440-waiting`);
    await k.send({ type: "set_posting", agent: "claude", to: "qwen", posting: "leave" });
    await size(400, 850); await js(`document.querySelector(".pane:nth-child(3)").scrollIntoView()`); await look(`${language}-400-mail-left`); await size(1440, 900);
    if (await js(`document.querySelectorAll(".pane:nth-child(3) ul.mail li").length + document.querySelectorAll(".pane:nth-child(3) ul.mail button").length`) !== 1) problem("the message of a model does not appear, or can be changed");
    await button(2, 2); await k.until("editing", () => waits()[1].editing); await look(`${language}-1440-waiting-edit`);
    await size(400, 850); await js(`document.querySelector(".pane:nth-child(3)").scrollIntoView()`); await look(`${language}-400-waiting-edit`);
    const over = await js(`(() => { const pane = document.querySelector(".pane:nth-child(3)"); return Math.round(pane.querySelector(".composer").getBoundingClientRect().bottom - pane.getBoundingClientRect().bottom); })()`);
    if (over > 0) problem(`waiting messages push the field ${over} pixels out of the column`);
    await size(1440, 900);
    if (!(await js(`document.activeElement.matches("${list} textarea")`))) problem("the field for changing a message does not get the cursor");
    await type("/say changed"); await key("Enter");
    await k.until("changed", () => waits()[1]?.text === "/say changed" && !waits()[1].editing, 5).catch(() => problem(`message not changed: ${JSON.stringify(waits())}`));
    await button(2, 2);
    // On a busy computer the field opens late. Before that, Escape would go nowhere.
    for (let i = 0; i < 50 && !(await js(`document.activeElement.matches("${list} textarea")`)); i++) await pause(100);
    await type("not this"); await key("Escape");
    await k.until("cancelled", () => waits()[1]?.text === "/say changed" && !waits()[1].editing, 5).catch(() => problem(`change not cancelled: ${JSON.stringify(waits())}`));
    await button(2, 3); await k.until("removed", () => waits().length === 2, 5).catch(() => problem("message not removed"));
    await button(2, 1); await k.until("sent", () => waits().length === 1, 5).catch(() => problem("message not sent"));
    if (!k.entries("qwen", "input").some((i) => i.text === "/say at once" && i.injected)) problem("message not delivered into the running turn");
    await k.send({ type: "send", agent: "codex", text: "/crash" });
    await k.until("crashed", () => k.status("codex") === "down");
    await look(`${language}-1440-crashed`);
    await k.send({ type: "set_posting", agent: "claude", to: "qwen", posting: null });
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
    // Signing in restarts the models. One that crashes in the meantime would come back by itself.
    await k.until("signed in", () => k.accounts.sim.signed_in);
    await pause(300); await k.until("codex runs again", () => k.status("codex") === "idle");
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
  // A long history: the column keeps only its end, brings the rest when somebody scrolls up, and the text being read
  // does not move meanwhile.
  await size(1440, 900);
  const pane = `document.querySelector(".pane:nth-child(1)")`, held = () => js(`${pane}.querySelectorAll(".entry").length`);
  const begins = k.earlier().claude;
  await k.send({ type: "send", agent: "claude", text: Array.from({ length: 700 }, (_, i) => `/say line ${i}`).join("\n") });
  const said = (text) => k.until(`claude has said “${text}”`, () => k.status("claude") === "idle" && k.entries("claude", "message").at(-1)?.text === text, 30).then(() => pause(400));
  await said("line 699");
  const atEnd = () => js(`(() => { const log = ${pane}.querySelector(".log"); return log.scrollHeight - log.scrollTop - log.clientHeight < 5; })()`);
  const short = await held();
  if (short > 105 || !(await atEnd())) problem(`a long history is drawn in full or not at its end: ${short}`);
  if (k.earlier().claude !== begins) problem(`at its end, a column fetches again what it has just dropped: ${begins}, ${k.earlier().claude}`);
  const moved = await js(`(async () => {
    const log = ${pane}.querySelector(".log"), wait = (ms) => new Promise((done) => setTimeout(done, ms)), count = () => log.querySelectorAll(".entry").length;
    log.scrollTop -= 300; await wait(100);
    const steps = [];
    for (let i = 0; i < 3 && log.querySelector(".earlier"); i++) {
      const had = count();
      log.scrollTop = 900; await wait(0);
      const top = log.getBoundingClientRect().top, entry = [...log.querySelectorAll(".entry")].find((el) => el.getBoundingClientRect().top > top), at = entry.getBoundingClientRect().top;
      for (let j = 0; j < 100 && count() === had; j++) await wait(20);
      await wait(100);
      steps.push([count() - had, Math.round(entry.getBoundingClientRect().top - at)]);
    }
    return steps;
  })()`);
  if (moved.length === 0 || moved.some(([more, shift]) => more < 1 || Math.abs(shift) > 2)) problem(`scrolling up in a long history (more entries, shift): ${JSON.stringify(moved)}`);
  // What is new meanwhile takes nothing away. Once the column is long, it waits, and a button leads to it.
  const long = await held(), top = () => js(`${pane}.querySelector(".log").scrollTop`), stood = await top();
  await k.send({ type: "send", agent: "claude", text: Array.from({ length: 450 }, (_, i) => `/say while reading ${i}`).join("\n") }); await said("while reading 449");
  if (await held() < long || await held() > Math.max(long, 200) + 5 || await atEnd() || Math.abs(await top() - stood) > 2) problem(`new entries move or lengthen what somebody reads further up: ${long} → ${await held()}, ${stood} → ${await top()}`);
  const newer = await js(`${pane}.querySelector(".to-end")?.textContent`);
  if (!/^↓ 4\d\d /.test(newer)) problem(`the way to the end says: ${newer}`);
  await look("to-end");
  await js(`${pane}.querySelector(".to-end").click()`); await pause(300);
  if (await held() > 105 || !(await atEnd()) || !(await js(`${pane}.querySelector(".log").textContent`)).includes("while reading 449")) problem(`the button does not lead to the end: ${await held()}`);
  if (await js(`!!${pane}.querySelector(".to-end")`)) problem("the button stays at the end");
  await k.send({ type: "send", agent: "claude", text: "/say back at the end" }); await said("back at the end");
  if (await held() > 105 || !(await atEnd())) problem(`back at the end, the column stays long: ${await held()}`);
  // Reading a chat, giving it a title, deleting it.
  await js(`window.confirm = () => true; window.prompt = () => "A title of my own"`);
  await room(ROOMS); await pause(500);
  const rows = () => js(`[...document.querySelectorAll(".place li b")].map((b) => b.textContent).join()`);
  // The lists of all programs are read again after every change, which takes longer on a busy computer.
  const listed = async (title, wanted) => { for (let i = 0; i < 50 && (await rows()).includes(title) !== wanted; i++) await pause(100); return (await rows()).includes(title) === wanted; };
  // Also a folder with a single chat has the button for all of them.
  const all = await js(`[...document.querySelectorAll(".place")].map((p) => p.querySelector(".actions .danger")?.textContent).join()`);
  if (!all.includes("3") || !all.includes("1")) problem(`button for all chats of a folder: ${all}`);
  await chat("VS Code");
  if (!(await js(`document.querySelector(".view .log").textContent`)).includes("It skips them.")) problem("the dialog of a chat does not appear");
  await click(".view .actions button:nth-child(2)");
  if (!(await listed("A title of my own", true))) problem(`chat not renamed: ${await rows()}`);
  await click(".view .actions .danger");
  if (!(await listed("A title of my own", false))) problem(`chat not removed: ${await rows()}`);
  // For a new model the choice of programs appears, and a model of the room gets the chat at once.
  await chat("Ideas for the garden");
  await click(".view .actions .primary"); await pause(200); await click(".view form .primary"); await look("zh-1440-import-new"); await close();
  await room(ROOMS); await pause(500); await chat("Ideas for the garden");
  await click(".view .actions .primary"); await pause(200);
  await js(`(() => { const to = document.querySelectorAll(".view form select")[1]; to.value = "qwen"; to.dispatchEvent(new Event("change", { bubbles: true })); })()`); await pause(200);
  await click(".view form .primary");
  await k.until("qwen got the chat", () => k.entries("qwen", "input").some((i) => i.about?.type === "chat"));
  // The dialog closes after that, which takes longer on a busy computer.
  for (let i = 0; i < 50 && await js(`!!document.querySelector("dialog[open]")`); i++) await pause(100);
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
  // Seven models with relations to all others: the long list of them leaves the name and the status their place.
  const more = ["planner", "co-planner", "reviewer", "tester"];
  for (const name of more) await k.send({ type: "add_agent", spec: { name, harness: "sim", access: "ask" } });
  const everyone = k.state().agents.map((a) => a.name);
  for (const name of everyone) await k.send({ type: "set_relations", agent: name, co: [], leads: [] });
  for (const [at, name] of everyone.entries()) await k.send({ type: "set_relations", agent: name, co: [], leads: everyone.slice(0, at) });
  await k.until("the new ones are idle", () => more.every((name) => k.status(name) === "idle"));
  for (const language of ["de", "en", "zh"]) {
    await k.send({ type: "set_settings", settings: { ...k.state().settings, language } });
    for (const [width, height] of [[2213, 1416], [1440, 900], [400, 850]]) {
      await size(width, height); await look(`${language}-${width}-seven`);
      const broken = await js(`[...document.querySelectorAll(".pane .status")].filter((s) => s.offsetHeight > 30).length`);
      if (broken || k.state().agents.length !== 7) problem(`${language}-${width}: ${broken} of ${k.state().agents.length} columns break their status`);
    }
  }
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
