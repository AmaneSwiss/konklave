import { html, render, Component, useState, useEffect, useLayoutEffect, useRef } from "/vendor/htm-preact.js";
import { marked } from "/vendor/marked.js";
import DOMPurify from "/vendor/purify.js";
import { LANGUAGE_NAMES, counted, formatAmount, formatDay, formatTime, known, language, rich, setLanguage, t } from "/texts.js";

// ---- Connection and state ----------------------------------------------------------------------

const store = { connected: false, denied: false, state: null, records: new Map(), later: new Map(), earlier: {}, reading: new Set(), live: {}, replies: new Map(),
  catalogs: {}, missing: {}, chats: {}, rooms: null, dialog: null, imported: null, pairing: null, accounts: {}, templates: [], serverTemplates: [], zoom: null, diff: null };
/** In an ordinary browser, one address serves all rooms and each has a path of its own. The window has a server to itself. */
const BASE = /^\/r\/[^/]+\//.exec(location.pathname)?.[0] ?? "/", IN_BROWSER = BASE !== "/";

/** Without encryption, browsers offer the clipboard only to pages of their own computer. */
async function copyText(text) {
  if (navigator.clipboard) return navigator.clipboard.writeText(text);
  const field = document.createElement("textarea");
  field.value = text;
  // Inside of an open dialog, nothing outside of it can be selected.
  (document.querySelector("dialog[open]") ?? document.body).append(field);
  field.select();
  document.execCommand("copy");
  field.remove();
}

let socket, nextRequest = 1, scheduled = false, redraw = () => {};

function changed() {
  if (scheduled) return;
  scheduled = true;
  requestAnimationFrame(() => { scheduled = false; redraw(); });
}

/** Running answers, each drawn by itself. A piece of one arrives many times a second and changes nothing else. */
const running = new Set(), grown = new Set();
function grow(agent) {
  if (!grown.size) requestAnimationFrame(() => { running.forEach((live) => grown.has(live.props.agent) && live.forceUpdate()); grown.clear(); });
  grown.add(agent);
}

// Brings the window back to the middle of its screen, for example after a screen was taken away.
function center() {
  const width = Math.min(window.outerWidth, screen.availWidth), height = Math.min(window.outerHeight, screen.availHeight);
  window.resizeTo(width, height);
  window.moveTo((screen.availLeft ?? 0) + (screen.availWidth - width) / 2, (screen.availTop ?? 0) + (screen.availHeight - height) / 2);
  window.focus();
}

function connect() {
  const hash = new URLSearchParams(location.hash.slice(1));
  if (hash.get("token")) sessionStorage.token = hash.get("token");
  const hello = sessionStorage.token ? { token: sessionStorage.token } : { code: hash.get("code") };
  if (hash.get("center")) setTimeout(center, 500);
  // The access token should not stay in the address bar and the browser history.
  if (location.hash) history.replaceState(null, "", BASE);
  socket = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}${BASE}ws`);
  socket.onopen = () => socket.send(JSON.stringify(hello));
  socket.onmessage = (event) => { if (receive(JSON.parse(event.data)) !== false) changed(); };
  socket.onclose = () => {
    store.connected = false;
    store.replies.forEach((done) => done(t("hub.lost")));
    store.replies.clear();
    changed();
    if (!store.denied) setTimeout(reconnect, 1000);
  };
}

/** A browser whose session has ended goes to the login. No answer at all only means that Konklave is starting anew. */
async function reconnect() {
  const answer = IN_BROWSER && await fetch(`${BASE}session`).catch(() => null);
  if (answer && answer.status === 401) return location.replace(`/login?next=${encodeURIComponent(BASE)}`);
  connect();
}

// A start without a folder opens the room that was used last: the one whose window was opened or got the focus last.
// A window that only finds its program again does not count.
const inUse = {
  known: false,
  tell() { if (store.connected) send({ type: "in_use" }); },
  first() { if (!this.known) { this.known = true; this.tell(); } },
};
addEventListener("focus", () => inUse.tell());

/** Returns false if nothing but a running answer has to be drawn again. */
function receive(message) {
  switch (message.type) {
    case "denied": store.denied = true; sessionStorage.removeItem("token"); break;
    case "token": sessionStorage.token = message.token; break;
    case "snapshot":
      store.connected = true;
      inUse.first();
      store.records = new Map();
      store.later = new Map();
      store.earlier = message.earlier;
      store.live = {};
      message.records.forEach(addRecord);
      setState(message.state);
      store.catalogs = message.catalogs;
      store.accounts = message.accounts;
      store.templates = message.templates;
      store.serverTemplates = message.server_templates;
      store.shared = message.shared;
      store.dataDir = message.data_dir;
      store.version = message.version;
      for (const agent of [...store.state.agents, ...store.state.helpers]) store.live[agent.name] = agent.live;
      break;
    case "catalog":
      if (message.error) store.missing[message.source] = message.error;
      else { delete store.missing[message.source]; store.catalogs[message.source] = message.models; }
      break;
    case "chats": store.chats[message.harness] = message; break;
    case "rooms": store.rooms = message; if (message.error) store.leaving = false; break;
    case "dialog": store.dialog = message; break;
    case "imported": store.imported = message; break;
    case "pairing": store.pairing = message; break;
    case "account": store.accounts[message.harness] = message.account; break;
    case "state": setState(message.state); break;
    case "templates": store.templates = message.templates; break;
    case "center": center(); break;
    // A new window takes the place of this one. A tab of an ordinary browser may not close itself and stays.
    case "close": window.close(); break;
    // Only for whoever asked for it: others may be looking at this room as well.
    case "opened": if (store.leaving) location.href = `/r/${encodeURIComponent(message.id)}/`; break;
    case "diff": store.diff = message; break;
    case "record": addRecord(message.record); break;
    case "earlier": addEarlier(message); break;
    case "forget": store.records.delete(message.agent); store.later.delete(message.agent); delete store.live[message.agent]; delete store.earlier[message.agent]; break;
    case "delta": {
      const { agent, text } = message, before = store.live[agent] ?? "";
      store.live[agent] = before + text;
      // The first piece also takes the place of what an empty column shows.
      if (!before) break;
      grow(agent);
      return false;
    }
    case "reply": store.replies.get(message.request)?.(message.error); store.replies.delete(message.request); break;
  }
}

/** Helpers of advisers have no column. They appear in the one of their lead. */
function setState(state) {
  store.state = { ...state, agents: state.agents.filter((a) => !a.helps), helpers: state.agents.filter((a) => a.helps) };
  if (state.language !== language()) setLanguage(state.language);
}

/** A column that shows its end keeps at most twice as many entries as the hub sends at once. */
const LONGEST = 100;

/** The human still has to decide about it, so it stays in sight however old it is. */
const undecided = (entry) => isOpen(entry) || isUndecided(entry) || (entry.kind === "changes" && entry.state === "open");

/** Puts a record into a list in the order of the history, or in place of its older state. */
function placed(list, record) {
  const at = list.findLastIndex((r) => r.seq <= record.seq);
  return list[at]?.seq === record.seq ? list.with(at, record) : list.toSpliced(at + 1, 0, record);
}

/** The lists are never changed in place: a column only draws its history again if it has another list. */
function addRecord(record) {
  const { agent, seq, entry } = record, list = store.records.get(agent) ?? [], later = store.later.get(agent);
  if (["message", "turn_ended"].includes(entry.kind)) store.live[agent] = "";
  if (list.some((r) => r.seq === seq)) store.records.set(agent, placed(list, record));
  else if (seq < (store.earlier[agent] ?? 0) && !undecided(entry)) return;
  // Somebody reads further up, and the column is long enough. What is new waits until they are back at the end.
  else if (store.reading.has(agent) && !undecided(entry) && (later || list.length >= 2 * LONGEST)) {
    const known = later?.list.some((r) => r.seq === seq), next = placed(later?.list ?? [], record);
    // Of a very long wait only the end is kept. It is what the column shows then, the hub has the rest.
    store.later.set(agent, { list: next.length > LONGEST ? next.slice(-LONGEST / 2) : next, count: (later?.count ?? 0) + (known ? 0 : 1) });
  } else {
    store.records.set(agent, placed(list, record));
    if (!store.reading.has(agent)) shorten(agent);
  }
}

/** Drops the older half of a column that has become too long. It comes back from the hub when somebody scrolls up. */
function shorten(agent) {
  const list = store.records.get(agent) ?? [];
  if (list.length <= LONGEST) return;
  const start = list.at(-LONGEST / 2).seq;
  store.records.set(agent, list.filter((r) => r.seq >= start || undecided(r.entry)));
  store.earlier[agent] = start;
}

/** Somebody is back at the end of a column: what has waited appears, and the column gets short again. */
function catchUp(agent) {
  const later = store.later.get(agent), list = store.records.get(agent) ?? [];
  if (!later && list.length <= LONGEST) return;
  if (later) {
    store.later.delete(agent);
    const all = new Map([...list, ...later.list].map((r) => [r.seq, r]));
    store.records.set(agent, [...all.values()].sort((a, b) => a.seq - b.seq));
  }
  shorten(agent);
}

/** Entries before the first one of a column. Another window may have asked for them, then they do not fit here. */
function addEarlier({ agent, before, records, earlier }) {
  if (store.earlier[agent] !== before) return;
  const all = new Map([...records, ...store.records.get(agent) ?? []].map((r) => [r.seq, r]));
  store.records.set(agent, [...all.values()].sort((a, b) => a.seq - b.seq));
  if (earlier) store.earlier[agent] = earlier;
  else delete store.earlier[agent];
}

/** Sends a command and returns the error message or null. */
function send(command) {
  return new Promise((done) => {
    if (socket.readyState !== WebSocket.OPEN) return done(t("hub.none"));
    const request = nextRequest++;
    store.replies.set(request, done);
    socket.send(JSON.stringify({ ...command, request }));
  });
}

/** Opens a room. An ordinary browser goes there itself, otherwise the room would open a window on its own computer. */
async function goTo(command) {
  store.leaving = IN_BROWSER;
  const failed = await send({ ...command, hidden: IN_BROWSER });
  if (failed) store.leaving = false;
  return failed;
}

// ---- Images ------------------------------------------------------------------------------------

const access = () => ({ authorization: `Bearer ${sessionStorage.token}` });
const pictures = new Map();

/** Loads an image once. An <img> alone could not send the access token along. */
function picture(id) {
  if (!pictures.has(id)) {
    pictures.set(id, fetch(`${BASE}image/${id}`, { headers: access() }).then((r) => {
      if (!r.ok) throw new Error(t("image.missing"));
      return r.blob();
    }).then((blob) => URL.createObjectURL(blob)));
  }
  return pictures.get(id);
}

const LONGEST_EDGE = 2000;

/** Shrinks large images and stores them in the room. Returns the id. */
async function upload(file) {
  const bitmap = await createImageBitmap(file).catch(() => null);
  if (!bitmap) throw new Error(t("image.unreadable", { name: file.name }));
  const scale = Math.min(1, LONGEST_EDGE / Math.max(bitmap.width, bitmap.height));
  let body = file;
  if (scale < 1 || file.size > 4e6) {
    const canvas = new OffscreenCanvas(Math.round(bitmap.width * scale), Math.round(bitmap.height * scale));
    canvas.getContext("2d").drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    body = await canvas.convertToBlob({ type: "image/png" });
    if (body.size > 4e6) body = await canvas.convertToBlob({ type: "image/jpeg", quality: 0.9 });
  }
  const answer = await fetch(`${BASE}image`, { method: "POST", headers: access(), body });
  if (!answer.ok) throw new Error(await answer.text());
  return (await answer.json()).id;
}

function Picture({ id, caption }) {
  const [url, setUrl] = useState(null), [failed, setFailed] = useState(false);
  useEffect(() => { picture(id).then(setUrl, () => setFailed(true)); }, [id]);
  if (failed) return html`<p class="note">${t("image.missing")}</p>`;
  return html`<figure><button type="button" class="picture" aria-label=${t("image.enlarge", { name: caption || t("image") })}
    onClick=${() => { store.zoom = { url, caption }; changed(); }}>${url && html`<img src=${url} alt=${caption || t("image")} />`}</button>
    ${caption && html`<figcaption>${caption}</figcaption>`}</figure>`;
}
const Pictures = ({ ids }) => ids?.length ? html`<div class="pictures">${ids.map((id) => html`<${Picture} key=${id} id=${id} />`)}</div>` : null;

// ---- Rendering of text -------------------------------------------------------------------------

const escape = (text) => text.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

marked.use({
  gfm: true,
  breaks: true,
  renderer: {
    html: ({ text }) => escape(text),
    code: ({ text, lang }) => `<div class="code"><button type="button" data-copy>${t("copy")}</button>` +
      `<pre><code>${escape(text)}</code></pre>${lang ? `<span class="lang">${escape(lang)}</span>` : ""}</div>`,
  },
});
DOMPurify.addHook("afterSanitizeAttributes", (node) => {
  if (node.tagName === "A") { node.target = "_blank"; node.rel = "noreferrer noopener"; }
});

const markdown = (text) => DOMPurify.sanitize(marked.parse(text), { FORBID_TAGS: ["img", "style", "form", "input", "svg"] });

document.addEventListener("click", async (event) => {
  const button = event.target.closest?.("[data-copy]");
  if (!button) return;
  await copyText(button.parentElement.querySelector("code").textContent);
  button.textContent = t("copied");
  setTimeout(() => { button.textContent = t("copy"); }, 1500);
});

/** Where a running answer can be cut without changing how it looks: before a paragraph at the margin, outside of code. */
function cut(text) {
  let at = 0, code = false, blank = false, position = 0;
  for (const line of text.split("\n").slice(0, -1)) {
    if (/^\s*(```|~~~)/.test(line)) { if (!code && blank) at = position; code = !code; }
    else if (!code && blank && /^[\p{L}#*_`]/u.test(line) && !/^[*]\s/.test(line)) at = position;
    blank = !line.trim();
    position += line.length + 1;
  }
  return at;
}

/** A running answer. Only its last part is turned into HTML again with every piece, otherwise a long one gets slow. */
class Live extends Component {
  parts = []; done = 0; shown = "";
  componentDidMount() { running.add(this); }
  componentWillUnmount() { running.delete(this); }
  componentDidUpdate() { this.props.onGrow?.(); }
  render({ agent }) {
    const text = store.live[agent] ?? "";
    if (!text.startsWith(this.shown)) { this.parts = []; this.done = 0; }
    this.shown = text;
    if (!text) return null;
    let rest = text.slice(this.done);
    const at = rest.length > 2000 ? cut(rest) : 0;
    if (at) { this.parts = [...this.parts, markdown(rest.slice(0, at))]; this.done += at; rest = rest.slice(at); }
    return html`<div class="message live">${this.parts.map((part, i) => html`<${Finished} key=${i} part=${part} />`)}<div dangerouslySetInnerHTML=${{ __html: markdown(rest) }} /></div>`;
  }
}
class Finished extends Component {
  shouldComponentUpdate(next) { return next.part !== this.props.part; }
  render({ part }) { return html`<div dangerouslySetInnerHTML=${{ __html: part }} />`; }
}

const SYMBOLS = { starting: "…", idle: "○", working: "◐", waiting_approval: "▲", waiting_agent: "⧗", paused: "‖", down: "✕" };
const ACCESS = ["read", "ask", "auto", "full"];
/** Codex protects with a sandbox and only asks at its boundary, the others ask before every step. */
const accessText = (access, harness) => t(`access.${access}.${harness === "codex" && access !== "read" ? "codex" : "hint"}`);
const accessOptions = () => ACCESS.map((value) => html`<option value=${value}>${t(`access.${value}`)}</option>`);

/** What a message is. `about` is more precise if the hub wrote it. */
function kindOf({ purpose, request, about, text, injected }) {
  const kind = about ? t(`about.${about.type}`, { ...about, text })
    : request ? t("kind.numbered", { kind: t(`kind.${purpose}`), id: request }) : t(`kind.${purpose}`);
  return injected ? t("kind.injected", { kind }) : kind;
}

const find = (name) => store.state?.agents.find((a) => a.name === name) ?? store.state?.helpers.find((a) => a.name === name);
/** As many as `COLORS` in the core. Their values are in app.css, their names in the languages. */
const COLORS = [...Array(12).keys()];
const hue = (name) => find(name) ? `var(--agent-${find(name).color})` : "var(--muted)";
const Name = ({ name }) => html`<b class="name" style=${{ color: hue(name) }}>${name}</b>`;

/** Only redraws if the entry itself or the language has changed. */
class Entry extends Component {
  shouldComponentUpdate(next) { return next.record !== this.props.record || next.lang !== this.props.lang; }
  render({ record }) {
    const { entry, agent } = record;
    switch (entry.kind) {
      case "input": return html`<${Input} entry=${entry} />`;
      case "message": return html`<div class="message" dangerouslySetInnerHTML=${{ __html: markdown(entry.text) }} />`;
      case "tool": return html`<${Tool} entry=${entry} />`;
      case "approval": return html`<${Approval} entry=${entry} agent=${agent} />`;
      case "changes": return html`<${Changes} entry=${entry} agent=${agent} />`;
      case "decision": return html`<p class="note decision-line">◆ ${t("decision.title", { id: entry.id })}: ${entry.question.split("\n")[0]}
        ${isUndecided(entry) ? html` <button onClick=${() => showDecision(entry.id)}>${t("decision.show")}</button>` : html` <b>${verdictText(entry)}</b>`}</p>`;
      case "image": return html`<${Picture} id=${entry.image} caption=${entry.caption} />`;
      case "note": return html`<p class="note">${entry.text}</p>`;
      case "turn_ended":
        if (entry.status === "completed") return null;
        const text = t(entry.status === "interrupted" ? "turn.interrupted" : "turn.failed");
        return html`<p class="note">${entry.error ? t("with_reason", { text, reason: entry.error }) : text}</p>`;
    }
    return null;
  }
}

function Input({ entry }) {
  if (entry.from.type === "human") {
    return html`<div class="input human">${entry.text}<${Pictures} ids=${entry.images} />${entry.injected && html`<small>${t("injected")}</small>`}</div>`;
  }
  if (entry.from.type === "hub") return html`<p class="note">${entry.about ? kindOf(entry) : entry.text}</p>`;
  const from = entry.from.name;
  return html`<div class="input from-model" style=${{ "--who": hue(from) }}>
    <header><${Name} name=${from} /> ${kindOf(entry)}</header>
    ${entry.text && html`<div class="clamp">${entry.text}</div>`}<${Pictures} ids=${entry.images} />
  </div>`;
}

/** One line for the collapsed call. For tools of the hub: to whom and what it is about. */
function summary(detail) {
  try {
    const { agent, question, goal, text, event, contains } = JSON.parse(detail);
    if (agent) return [`→ ${agent}`, question ?? goal ?? text ?? event ?? contains].filter(Boolean).join(": ").split("\n")[0];
  } catch { /* not JSON, for example a command */ }
  return detail === "{}" ? "" : detail.split("\n")[0];
}

function Tool({ entry }) {
  const mark = entry.ok === null ? "◐" : entry.ok ? "✓" : "✕";
  const name = entry.name.replace(/^(mcp__konklave__|konklave\.)/, "").replace(/^mcp__(.+?)__/, "$1.");
  return html`<div class=${`tool ${entry.ok === false ? "failed" : ""}`}><details>
    <summary><span class="mark">${mark}</span> <b>${known(`action.${name}`, name)}</b> <code>${summary(entry.detail)}</code></summary>
    <pre>${entry.detail}</pre>
    ${entry.output && html`<pre class="output">${entry.output}</pre>`}
  </details><${Pictures} ids=${entry.images} /></div>`;
}

const isOpen = (entry) => entry.kind === "approval" && entry.allowed === null && !entry.expired;

function Approval({ entry, agent }) {
  const [error, setError] = useState(null);
  const answer = async (allow) => setError(await send({ type: "answer_approval", agent, id: entry.id, allow }));
  const what = known(`action.${entry.title}`, entry.title), open = isOpen(entry);
  if (!open) {
    const [by, why] = entry.decided_by ?? [];
    return html`<details class="approval"><summary>${t("with_reason", { text: t(entry.expired ? "approval.expired" : entry.allowed ? "approval.allowed" : "approval.denied"), reason: what })}${by && html` · ${t("approval.by", { name: by })}`}</summary>
      ${why && html`<p>${why}</p>`}<pre>${entry.detail}</pre></details>`;
  }
  return html`<section class="approval open" tabindex="-1" aria-label=${t("approval.label", { name: agent })}>
    <header>${rich("approval.ask", { what, name: html`<${Name} name=${agent} />` })}</header>
    <pre>${entry.detail}</pre>
    ${entry.on_behalf_of && html`<p>${rich("approval.behalf", { name: html`<${Name} name=${entry.on_behalf_of} />` })}</p>`}
    ${entry.to && html`<p>${rich("approval.with", { name: html`<${Name} name=${entry.to} />` })}</p>`}
    ${entry.without_write && html`<p class="exception"><b>${t("approval.exception")}</b> ${t("approval.exception_text", { name: agent })}</p>`}
    <div class="actions">
      <button onClick=${() => answer(true)}>${t("approval.allow")}</button>
      <button onClick=${() => answer(false)}>${t("approval.deny")}</button></div>
    ${error && html`<p class="error" role="alert">${error}</p>`}
  </section>`;
}

// ---- Decisions ---------------------------------------------------------------------------------

const isUndecided = (entry) => entry.kind === "decision" && !entry.verdict && !entry.withdrawn;
const forHuman = (entry) => isUndecided(entry) && entry.to.type === "human";

/** What was decided, in one line. */
function verdictText({ verdict, options, withdrawn }) {
  if (withdrawn) return t("decision.withdrawn");
  return verdict.option === null ? t("decision.other") : options[verdict.option].label;
}

/** Below this width the panel would leave too little for the columns. Then it lies over them and starts closed. */
const ROOM_FOR_PANEL = 1000;
const PANEL_WIDTH = 320;
const panel = { over: false };
const beside = () => innerWidth >= ROOM_FOR_PANEL;
const panelOpen = () => beside() ? store.state.settings.decider_open : panel.over;
function setPanel(open) {
  if (beside()) return saveSettings({ decider_open: open });
  panel.over = open;
  changed();
}

function showDecision(id) {
  setPanel(true);
  setTimeout(() => {
    const card = document.getElementById(`decision-${id}`);
    card?.scrollIntoView({ block: "nearest" });
    card?.focus({ preventScroll: true });
  }, 100);
}

/** Options to choose from, and always a field for own words. One of the two is enough. */
function Choosing({ entry }) {
  const [option, setOption] = useState(null), [comment, setComment] = useState(""), [error, setError] = useState(null);
  const ready = option !== null || comment.trim();
  const submit = async (e) => { e.preventDefault(); if (ready) setError(await send({ type: "decide", id: entry.id, option, comment })); };
  const quick = (e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !e.isComposing) submit(e); };
  // A second click takes the choice back, because own words may be the whole answer.
  return html`<form onSubmit=${submit} onKeyDown=${quick}>
    <div class="options" role="radiogroup" aria-label=${t("decision.options")}>${entry.options.map((it, i) => html`<label key=${i}>
      <input type="radio" name=${`decision-${entry.id}`} checked=${option === i} onClick=${() => setOption(option === i ? null : i)} />
      <span>${it.label}${i === entry.recommended && html` <em>${t("decision.recommended")}</em>`}${it.description && html`<small>${it.description}</small>`}</span></label>`)}</div>
    <label class="own">${t("decision.comment")}<textarea rows="2" value=${comment} onInput=${(e) => setComment(e.target.value)}></textarea></label>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    <button class="primary" disabled=${!ready}>${t("decision.submit")}</button></form>`;
}

function Decision({ entry, at }) {
  const open = isUndecided(entry), mine = forHuman(entry), name = html`<${Name} name=${entry.by} />`;
  const text = html`<div class="message" dangerouslySetInnerHTML=${{ __html: markdown(entry.question) }} />`;
  const more = html`<p class="note">${t("decision.why", { text: entry.why })}</p>
    ${entry.notes?.map(([from, note]) => html`<p class="note">${t("decision.note", { name: from, text: note })}</p>`)}`;
  if (!open) {
    const { verdict } = entry;
    const who = verdict && (verdict.by.type === "human" ? t("decision.by_you") : html`<${Name} name=${verdict.by.name} />`);
    return html`<details class="decision" id=${`decision-${entry.id}`} tabindex="-1"><summary>${name} <time>${formatTime(at)}</time><span class="asked">${entry.question.split("\n")[0]}</span>
      <b>${verdictText(entry)}</b>${who && html` · ${who}`}${verdict?.comment && html`<span class="comment">${verdict.comment}</span>`}</summary>
      ${text}${more}<ol>${entry.options.map((it, i) => html`<li class=${verdict?.option === i ? "chosen" : ""}>${it.label}${it.description && html`<small>${it.description}</small>`}</li>`)}</ol></details>`;
  }
  return html`<section class=${`decision open ${mine ? "mine" : ""}`} id=${`decision-${entry.id}`} tabindex="-1" aria-label=${t("decision.title", { id: entry.id })}>
    <header>${rich("decision.asks", { name })} <time>${formatTime(at)}</time></header>
    ${text}${more}
    <p class="note">${t(entry.blocking ? "decision.blocking" : "decision.goes_on")}</p>
    ${mine ? html`<${Choosing} entry=${entry} />` : html`<p>${rich("decision.with", { name: html`<${Name} name=${entry.to.name} />` })}</p>
      <details><summary>${t("decision.instead")}</summary><${Choosing} entry=${entry} /></details>`}
  </section>`;
}

/** The panel at the edge: who decides, what is open, and what was decided. Dragged by its head to the other edge. */
function Decider({ side }) {
  const { agents, decider } = store.state;
  const [wanted, setWanted] = useState(null), [error, setError] = useState(null), [landing, setLanding] = useState(null);
  const start = useRef(null), other = side === "left" ? "right" : "left";
  const aside = t(side === "left" ? "decider.to_right" : "decider.to_left");
  const all = [...store.records.values()].flat().sort((a, b) => b.seq - a.seq);
  const decisions = all.filter(({ entry }) => entry.kind === "decision");
  const open = decisions.filter(({ entry }) => isUndecided(entry)).sort((a, b) => forHuman(b.entry) - forHuman(a.entry) || a.seq - b.seq);
  // What a model has allowed or denied in place of the human belongs here too, so that nobody has to look for it.
  const made = all.filter(({ entry }) => (entry.kind === "decision" && !isUndecided(entry)) || (entry.kind === "approval" && (entry.decided_by || (isOpen(entry) && entry.to))));
  const appoint = async (agent) => { setWanted(null); setError(await send({ type: "set_decider", agent })); };
  const choose = (e) => {
    const { value } = e.target;
    e.target.value = decider ?? "";
    if (value) setWanted(value); else appoint(null);
  };
  const move = (to) => to !== side && saveSettings({ decider_side: to });
  const drag = {
    onPointerDown: (e) => {
      if (e.button || e.target.closest(INTERACTIVE)) return;
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      start.current = e.clientX;
    },
    onPointerMove: (e) => {
      if (start.current === null || (landing === null && Math.abs(e.clientX - start.current) < 8)) return;
      setLanding(e.clientX < innerWidth / 2 ? "left" : "right");
    },
    onPointerUp: () => { if (landing) move(landing); start.current = null; setLanding(null); },
    onPointerCancel: () => { start.current = null; setLanding(null); },
  };
  return html`<aside class=${`decider ${beside() ? "" : "over"} ${landing ? "dragged" : ""}`} aria-label=${t("decider")}>
    <header ...${drag} title=${t("decider.drag")}><h2>${t("decider")}</h2>
      <button aria-label=${aside} title=${aside} onClick=${() => move(other)}>${other === "left" ? "⇤" : "⇥"}</button>
      <button aria-label=${t("decider.close")} title=${t("decider.close")} onClick=${() => setPanel(false)}>✕</button></header>
    <label class="who">${t("decider.who")} <select value=${decider ?? ""} onChange=${choose}><option value="">${t("decider.human")}</option>
      ${agents.map((a) => html`<option value=${a.name}>${a.name}</option>`)}</select></label>
    ${decider && html`<p class="warning">⚠ ${t("decider.warning", { name: decider })}</p>`}
    ${error && html`<p class="error" role="alert">${error}</p>`}
    <div class="decisions">
      ${open.map(({ entry, at }) => html`<${Decision} key=${entry.id} entry=${entry} at=${at} />`)}
      ${!open.length && html`<p class="note">${t(decider ? "decider.none" : "decider.empty")}</p>`}
      ${made.length > 0 && html`<h3>${t("decider.history")}</h3>`}
      ${made.slice(0, 100).map(({ entry, at, seq, agent }) => entry.kind === "decision" ? html`<${Decision} key=${`d${entry.id}`} entry=${entry} at=${at} />`
        : html`<div class="decision" key=${`a${seq}`}><${Name} name=${agent} /> <time>${formatTime(at)}</time><${Approval} entry=${entry} agent=${agent} /></div>`)}
    </div>
    ${landing && html`<div class=${`landing ${landing}`}></div>`}
    ${wanted && html`<${Dialog} title=${t("decider.confirm_title", { name: wanted })} onClose=${() => setWanted(null)}>
      <div class="stack"><p class="warning">⚠ ${t("decider.confirm", { name: wanted })}</p><p>${t("decider.confirm_limits", { name: wanted })}</p>
      <div class="actions"><button class="danger" onClick=${() => appoint(wanted)}>${t("decider.confirm_yes", { name: wanted })}</button>
        <button onClick=${() => setWanted(null)}>${t("decider.confirm_no")}</button></div></div><//>`}
  </aside>`;
}

/** What a task has changed in its own copy of the project. The human decides whether it goes into the project. */
function Changes({ entry, agent }) {
  const [error, setError] = useState(null), [busy, setBusy] = useState(false);
  const run = async (command) => { setBusy(true); setError(await send({ ...command, id: entry.request })); setBusy(false); };
  const files = html`<ul>${entry.files.map((f) => html`<li key=${f.path}><code>${f.path}</code> ${f.added === null ? html`<span>${t("changes.binary")}</span>`
    : html`<span class="added">+${f.added}</span> <span class="removed">−${f.removed}</span>`}</li>`)}</ul>`;
  const diff = html`<button disabled=${busy} onClick=${() => run({ type: "diff" })}>${t("changes.diff")}</button>`;
  const failed = error && html`<p class="error" role="alert">${error}</p>`;
  if (entry.state !== "open") {
    return html`<details class="changes"><summary>${t(`changes.${entry.state}`, { id: entry.request })}</summary>${files}<div class="actions">${diff}</div>${failed}</details>`;
  }
  const accept = html`<button class="primary" disabled=${busy} onClick=${() => run({ type: "settle_changes", accept: true })}>${t("changes.apply")}</button>`;
  const discard = html`<button class="danger" disabled=${busy} onClick=${() => confirm(t("changes.discard_confirm")) && run({ type: "settle_changes", accept: false })}>${t("changes.discard")}</button>`;
  // Helpers are gone by now, so their card stands with the model they worked for.
  // As long as the client is going to decide, this only informs. The human can still be faster.
  return html`<section class=${`changes open ${entry.left ? "mine" : ""}`} aria-label=${t("changes.title", { id: entry.request })}>
    <header>${rich(agent === entry.client ? "changes.by_helper" : "changes.by", { name: html`<${Name} name=${agent} />` })}</header>
    <p>${rich(entry.left ? "changes.left" : "changes.hint", { client: html`<${Name} name=${entry.client} />` })}</p>${files}
    ${entry.left ? html`<div class="actions">${accept}${diff}${discard}</div>`
      : html`<div class="actions">${diff}</div><details><summary>${t("decision.instead")}</summary><div class="actions">${accept}${discard}</div></details>`}${failed}
  </section>`;
}

const lineKind = (line) => /^(diff |index |--- |\+\+\+ |new file|deleted file|@@)/.test(line) ? "diff-head" : { "+": "added", "-": "removed" }[line[0]] ?? "";

const Diff = ({ id, text, cut, path, onClose }) => html`<${Dialog} title=${t("changes.title", { id })} wide onClose=${onClose}>
  <pre class="diff">${text.split("\n").map((line) => html`<span class=${lineKind(line)}>${line}${"\n"}</span>`)}</pre>
  <p class="note">${t(cut ? "changes.cut" : "changes.file")} <code>${path}</code></p><//>`;

// ---- Choice of model and effort ----------------------------------------------------------------

const sourceOf = (agent) => agent.provider?.base_url ?? agent.harness;
const modelIn = (source, id) => (store.catalogs[source] ?? []).find((m) => m.id === id || m.resolves_to === id);
const modelName = (source, id) => modelIn(source, id)?.name ?? (id.split("/").slice(1).join("/") || id);

// Some providers name hundreds of models in no order at all. Like this, “4.9” also comes before “4.10”.
const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" }).compare;

/** Two select fields. `actual` is what the provider makes of the choice, and is missing for new agents. */
/** `onProvider`: offers another provider at the end of the list. */
function ModelChoice({ source, choice, actual, pending, onChange, onProvider }) {
  const models = [...store.catalogs[source] ?? []].sort((a, b) => byName(a.name, b.name));
  const current = modelIn(source, choice.model ?? actual?.model);
  const efforts = current?.efforts ?? [];
  const pickModel = (e) => {
    const field = e.target;
    let model = field.value || null;
    if (model === "@") { field.value = choice.model ?? ""; onProvider(); return; }
    if (model === "?") model = prompt(t("model.prompt"))?.trim() || undefined;
    if (model === undefined) { field.value = choice.model ?? ""; return; }
    const fits = (modelIn(source, model)?.efforts ?? []).includes(choice.effort);
    onChange({ model, effort: fits ? choice.effort : null });
  };
  const option = (m) => html`<option value=${m.id} title=${m.description}>${m.name}</option>`;
  const groups = [...new Set(models.map((m) => m.description))].sort(byName);
  const grouped = source === "abacus" && groups.length > 1;
  const standard = !choice.model && actual?.model ? t("model.standard", { name: modelName(source, actual.model) }) : t("model.provider_standard");
  return html`<div class="choice">
    ${pending && html`<span class="next">${t("model.next")}</span>`}
    <select class="model" aria-label=${t("model")} value=${choice.model ?? ""} title=${current?.description} onChange=${pickModel}>
      <option value="">${standard}</option>
      ${choice.model && !modelIn(source, choice.model) && html`<option value=${choice.model}>${choice.model}</option>`}
      ${grouped ? groups.map((g) => html`<optgroup label=${g}>${models.filter((m) => m.description === g).map(option)}</optgroup>`) : models.map(option)}
      <option value="?">${t("model.other")}</option>
      ${onProvider && html`<option value="@">${t("model.other_provider")}</option>`}
    </select>
    ${efforts.length > 0 && html`<span class="label" aria-hidden="true">${t("effort")}</span><select aria-label=${t("effort")} title=${t("effort")} value=${choice.effort ?? ""}
      onChange=${(e) => onChange({ model: choice.model, effort: e.target.value || null })}>
      <option value="">${!choice.effort && actual?.effort ? t("model.standard", { name: actual.effort }) : t("effort.standard")}</option>
      ${efforts.map((e) => html`<option value=${e}>${e}</option>`)}
    </select>`}
  </div>`;
}

/** Names the model only if a different one is running than the one chosen above. */
function runsWith(agent) {
  const { active, configured, choice_pending: pending } = agent, source = sourceOf(agent);
  if (!active.model) return "";
  const wanted = modelIn(source, agent.model);
  const chosen = !agent.model || active.model === agent.model || wanted?.resolves_to === active.model || active.model.endsWith(`/${agent.model}`);
  const effort = agent.effort ?? configured.effort;
  if (chosen && active.model === configured.model && active.effort === effort && !pending) return "";
  const level = active.effort ?? (effort && t("effort.unnamed"));
  return [modelName(source, active.model), level].filter(Boolean).join(" · ");
}

function quotaName({ minutes, model }) {
  const quota = known(`quota.${minutes}`, t("quota.hours", { count: Math.round(minutes / 60) }));
  return model ? t("quota.model", { quota, model }) : quota;
}

/** Command that every program knows. It answers with a summary of the conversation as its new context. */
const COMPACT = "/compact", isCompact = (text) => text.trim() === COMPACT;

/** A time today as a time of day, a later one as a day. */
const reset = (at) => at - Date.now() < 864e5 ? t("usage.at", { time: formatTime(at) }) : t("usage.on", { time: formatDay(at) });

/** What is known about a used-up quota. What the program did not say is named as unknown, not guessed. */
function quotaText({ quota, quota_auto: alone }) {
  const which = quota.limits.length ? quota.limits.map(quotaName).join(", ") : t("quota.which_unknown");
  const at = quota.resets_at, soon = at && at - Date.now() < 864e5;
  const back = quota.available ? t("quota.available")
    : at ? t(soon ? "quota.back_at" : "quota.back_on", { time: soon ? formatTime(at) : formatDay(at) }) : t("quota.reset_unknown");
  return t("quota.used_up", { which, back, next: t(alone ? "quota.auto" : "quota.manual") });
}

function Usage({ agent, onCompact }) {
  const rows = agent.limits.map((l) => [quotaName(l), l.used_percent, l.resets_at, "usage.used"]);
  // After a restart, how full the context is only becomes known with the next answer. Compacting already works.
  const { has_session: filled, context_percent: context } = agent, asked = agent.waiting.some((item) => isCompact(item.text));
  const { input, cached, output } = agent.tokens, total = input + cached + output;
  if (!rows.length && !total && context === null && !filled) return null;
  const parts = { input: formatAmount(input), cached: formatAmount(cached), output: formatAmount(output) };
  return html`<dl class="usage">${total > 0 && html`<div><dt>${t("tokens")}</dt><dd>${t("tokens.total", { total: formatAmount(total) })}</dd>
    <small>${t("tokens.parts", parts)}</small></div>`}
    ${(context !== null || filled) && html`<div><dt>${t("context")}</dt><dd>${context === null ? t("usage.unknown") : t("usage.full", { percent: context })}</dd>
      ${context !== null && html`<progress max="100" value=${context} aria-label=${t("context")}></progress>`}
      ${filled && html`<button disabled=${asked} onClick=${onCompact}>${t("action.Compact")}<small>${t(asked ? "pane.compact_waiting" : "pane.compact_hint")}</small></button>`}</div>`}
    ${rows.map(([label, percent, at, used]) => html`<div><dt>${label}</dt>
    <dd>${t(used, { percent })}</dd><progress max="100" value=${percent} aria-label=${label}></progress>
    ${at && html`<small>${reset(at)}</small>`}</div>`)}</dl>`;
}

/** Control prompts exist in these languages, a model can answer in more. */
const PROMPT_LANGUAGES = ["en", "zh"], REPLY_LANGUAGES = ["en", "zh", "de"];
const NEARLY_USED = 85;
/** The quota of a single model only matters to a column that runs it. */
const concerns = (limit, agent) => !limit.model || !!agent.active.model?.toLowerCase().includes(limit.model.toLowerCase());
const shortage = (agent) => [
  ...(agent.context_percent >= NEARLY_USED ? [t("shortage.context", { percent: agent.context_percent })] : []),
  ...agent.limits.filter((l) => l.used_percent >= NEARLY_USED && concerns(l, agent)).map((l) => t("shortage.quota", { quota: quotaName(l), percent: l.used_percent })),
].join(", ");

// ---- Column of a model -------------------------------------------------------------------------

function relationText(agent) {
  const by = (kind) => Object.entries(agent.relations).filter(([n, r]) => r === kind && !find(n)?.helps).map(([n]) => n);
  return ["sub", "lead", "co"].filter((kind) => by(kind).length)
    .map((kind) => t(`relation.${kind}`, { names: by(kind).join(", ") })).join(" · ") || t("relation.none");
}

/** The built-in roles have names in the language of the interface, those of the human the name they were given. */
const roleName = (role) => role.built_in ? t(`role.${role.id}`) : role.name;
/** Without a choice, a model has every role, also one that is added later. */
const rolesOf = ({ roles = null }) => store.state.roles.filter((role) => !roles || roles.includes(role.id));
function rolesText(agent) {
  const chosen = rolesOf(agent);
  return chosen.length === store.state.roles.length ? t("roles.all") : chosen.map(roleName).join(", ") || t("roles.none");
}

/** Line below the name: what the model is doing right now. */
function statusText(agent) {
  const other = agent.status === "working" && runsWith(agent);
  const text = other ? t("status.working_with", { model: other }) : t(`status.${agent.status}`, { name: agent.waiting_for });
  return agent.queued ? t("status.queued", { text, count: agent.queued }) : text;
}

/** Languages of a model. Without a choice of its own, those from the settings apply. */
function Languages({ agent, onChange }) {
  const { prompt_language: prompt = null, reply_language: reply = null } = agent, { settings } = store.state;
  const field = (key, value, names, save) => html`<label>${t(`pane.${key}`)} <select value=${value ?? ""} onChange=${(e) => save(e.target.value || null)}>
    <option value="">${t("language.inherit", { name: LANGUAGE_NAMES[settings[key]] })}</option>
    ${names.map((name) => html`<option value=${name}>${LANGUAGE_NAMES[name]}</option>`)}</select></label>`;
  return html`${field("prompt_language", prompt, PROMPT_LANGUAGES, (prompt) => onChange({ prompt, reply }))}
    ${field("reply_language", reply, REPLY_LANGUAGES, (reply) => onChange({ prompt, reply }))}`;
}

const POSTINGS = ["direct", "auto", "leave"];
const postingOptions = () => POSTINGS.map((value) => html`<option value=${value}>${t(`posting.${value}`)}</option>`);

/** How the messages of a model reach the others, and deviations for single ones. */
function Posting({ agent, onChange }) {
  const { agents, settings } = store.state, { posting = null, posting_to: single = {} } = agent;
  const field = (label, value, inherited, to, hint) => html`<label>${label} <select value=${value ?? ""} onChange=${(e) => onChange({ to, posting: e.target.value || null })}>
    <option value="">${t("language.inherit", { name: t(`posting.${inherited}`) })}</option>${postingOptions()}</select>${hint && html`<small>${hint}</small>`}</label>`;
  return html`${field(t("pane.posting"), posting, settings.posting, null, t("pane.posting_hint"))}
    ${agents.filter((other) => other.name !== agent.name).map((other) => field(html`${t("pane.posting_to")} <${Name} name=${other.name} />`, single[other.name], posting ?? settings.posting, other.name))}`;
}

/** Who takes questions and tasks that have not started while the quota of a model is used up, in this order. */
function Fallback({ agent, onChange }) {
  const { fallback = [], name } = agent, others = store.state.agents.filter((other) => other.name !== name && !other.helps);
  // Quick clicks come before the state does, so each one builds on the last.
  const latest = useRef(fallback);
  useEffect(() => { latest.current = fallback; }, [fallback.join()]);
  const choose = (other, on) => {
    latest.current = latest.current.filter((n) => n !== other && others.some((o) => o.name === n)).concat(on ? other : []);
    onChange(latest.current);
  };
  // What the hub would refuse in any case is said here, so that nobody relies on it.
  const note = (other) => ACCESS.indexOf(other.access) > ACCESS.indexOf(agent.access) ? t("pane.fallback_rights", { name })
    : agent.private && !other.private ? t("pane.fallback_private", { name })
    : sourceOf(other) === sourceOf(agent) ? t("pane.fallback_same") : null;
  return html`<div class="field fallback" role="group" aria-label=${t("pane.fallback")}><span>${t("pane.fallback")}</span>
    ${others.map((other) => {
      const place = fallback.indexOf(other.name);
      return html`<label class="check" key=${other.name}><input type="checkbox" checked=${place >= 0}
        onChange=${(e) => choose(other.name, e.target.checked)} />
        <span>${place >= 0 && fallback.length > 1 ? `${place + 1}. ` : ""}<${Name} name=${other.name} />${note(other) && html`<small>${note(other)}</small>`}</span></label>`;
    })}
    <small>${t("pane.fallback_hint")}</small></div>`;
}

/** An open question or task for this model. The human can let it rest without stopping the model. */
function Task({ request, run }) {
  const { id, from, state, paused_by: by, pausing, starved } = request;
  const kind = starved ? "starved" : pausing ? "pausing" : state === "paused" && !by ? "waiting" : state;
  return html`<p class="task"><span title=${request.text}>${t(`task.${kind}`, { id, from })}</span>
    ${by ? !pausing && html`<button onClick=${() => run({ type: "resume_request", id })}>${t("task.resume")}</button>`
      : html`<button onClick=${() => run({ type: "pause_request", id })}>${t("task.pause")}</button>`}</p>`;
}

/** Account of a program. The program itself signs the human in, in the browser. */
function Account({ harness }) {
  const [failed, setFailed] = useState(null);
  const { signed_in: signedIn, busy, link, error } = store.accounts[harness] ?? {};
  const missing = store.templates.find((it) => it.id === harness)?.missing;
  const run = async (type) => setFailed(await send({ type, harness }));
  const text = busy ? t("accounts.waiting") : signedIn ? t("accounts.signed_in") : signedIn === false ? t(ACCOUNT_OPTIONAL.includes(harness) ? "accounts.optional" : "accounts.signed_out") : error ? null : t("accounts.checking");
  return html`<div class="account"><div><b>${PROGRAMS[harness]}</b> <span role="status">${missing ?? text}</span>
      ${busy && link && html`<a href=${link} target="_blank" rel="noreferrer">${t("accounts.link")}</a>`}
      ${!missing && (failed ?? error) && html`<span class="failed" role="alert">${failed ?? error}</span>`}</div>
    ${busy ? html`<button onClick=${() => run("cancel_sign_in")}>${t("cancel")}</button>`
      : !missing && html`<button class=${signedIn ? "" : "primary"} onClick=${() => run("sign_in")}>${t(signedIn ? "accounts.again" : "accounts.sign_in")}</button>`}</div>`;
}

const Row = (record) => html`<div class="entry" key=${record.seq} id=${`e${record.seq}`} tabindex="-1"><${Entry} record=${record} lang=${language()} /></div>`;

/** The entries of a column. They are drawn again only if one of them has changed, not with every click or state. */
class History extends Component {
  shouldComponentUpdate(next) { return ["records", "earlier", "reading", "lang"].some((key) => next[key] !== this.props[key]); }
  render({ agent, records, earlier, reading }) {
    // What waits for the human can be older than the part that is here.
    const gap = earlier ? records.findIndex((r) => r.seq >= earlier) : 0;
    return html`${records.slice(0, gap).map(Row)}
      ${earlier && html`<${Earlier} key=${`before-${earlier}`} agent=${agent} before=${earlier} reading=${reading} />`}
      ${records.slice(gap).map(Row)}`;
  }
}

/** A helper of an adviser at work, in the column of its lead. What the human has to decide is always in sight. */
function Helper({ agent, run }) {
  const { name } = agent, records = store.records.get(name) ?? [];
  const task = store.state.requests.find((request) => request.to === name);
  return html`<li><details><summary><b>${t("helper", { number: name.split("-").at(-1) })}</b> <span>${statusText(agent)}</span><small title=${task?.text}>${task?.text}</small></summary>
      <div class="log">${records.filter((r) => !isOpen(r.entry)).map(Row)}
        <${Live} agent=${name} /></div></details>
    <button class="danger" title=${t("helper.end_hint")} onClick=${() => run({ type: "remove_agent", agent: name })}>${t("helper.end")}</button>
    ${agent.error && html`<p class="error" role="alert">${agent.error}</p>`}
    ${records.filter((r) => isOpen(r.entry)).map(Row)}</li>`;
}

/** What an adviser starts helpers with, in one line. */
function advisorText({ advisor }) {
  if (!advisor) return t("advisor.off");
  const model = advisor.model && modelName(sourceOf(advisor), advisor.model);
  return counted("advisor.on", advisor.count, { provider: [providerName(advisor), model].filter(Boolean).join(" · ") });
}

/** Type of a column dragged by its head, so that files and text dropped on a column stay apart from it. */
const COLUMN = "application/x-konklave-column";
const INTERACTIVE = "button, select, details, label, input, textarea, a, summary";
let moving = null;
const NONE = [];

/** `place`: where it stands among the columns, with `move(from, before)` to put another column before or after it. */
const templateOf = (agent) => agent.provider?.id ?? agent.harness;
const providerName = (agent) => store.templates.find((it) => it.id === templateOf(agent))?.label ?? PROGRAMS[agent.harness] ?? agent.harness;

/** The colors for the columns to choose from. The names tell them apart for those who do not see them. */
function Colors({ value, onChange }) {
  return html`<div class="colors" role="radiogroup" aria-label=${t("color")}>${COLORS.map((color) => html`<button type="button" role="radio" aria-checked=${color === value}
    aria-label=${t(`color.${color}`)} title=${t(`color.${color}`)} style=${{ "--who": `var(--agent-${color})` }} onClick=${() => onChange(color)}>${color === value ? "✓" : ""}</button>`)}</div>`;
}

function Pane({ agent, span, focused, onFocus, openDialog, place }) {
  const records = store.records.get(agent.name) ?? NONE, earlier = store.earlier[agent.name];
  const live = store.live[agent.name] ?? "", later = store.later.get(agent.name)?.count ?? 0;
  const pane = useRef(), log = useRef(), stick = useRef(true), menu = useRef(), composer = useRef({});
  const [error, setError] = useState(null), [dropping, setDropping] = useState(false);
  const [side, setSide] = useState(null), [dragged, setDragged] = useState(false);
  const last = useRef({ top: 0, height: 0 });
  const toEnd = () => {
    const el = log.current;
    if (!stick.current || !el) return;
    el.scrollTop = el.scrollHeight;
    last.current = { top: el.scrollTop, height: el.scrollHeight };
  };
  // Whoever reads further up gets more entries and loses none. Back at the end, the column gets short again.
  const follow = (on) => {
    if (stick.current === on) return;
    stick.current = on;
    store.reading[on ? "delete" : "add"](agent.name);
    if (on) catchUp(agent.name);
    changed();
  };
  // Only someone who scrolls up stays in place. When the history grows, the browser reports a scroll as well.
  const onScroll = ({ currentTarget: el }) => {
    if (el.scrollHeight - el.scrollTop - el.clientHeight < 40) follow(true);
    // When something above disappears, the position moves up as well, but nobody has scrolled.
    else if (el.scrollTop < last.current.top && el.scrollHeight >= last.current.height) follow(false);
    last.current = { top: el.scrollTop, height: el.scrollHeight };
  };
  useEffect(toEnd);
  useEffect(() => { const o = new ResizeObserver(toEnd); o.observe(log.current); return () => { o.disconnect(); store.reading.delete(agent.name); catchUp(agent.name); }; }, []);
  // Earlier entries arrive above. What the human is reading stays where it is: noted before drawing, put right after it.
  const shownFrom = useRef(earlier), held = useRef(null);
  if (shownFrom.current !== earlier && log.current && !stick.current) {
    const top = log.current.getBoundingClientRect().top;
    const entry = [...log.current.querySelectorAll(".entry")].find((el) => el.getBoundingClientRect().bottom > top);
    held.current = entry && { entry, at: entry.getBoundingClientRect().top };
  }
  useLayoutEffect(() => {
    shownFrom.current = earlier;
    if (held.current?.entry.isConnected) log.current.scrollTop += held.current.entry.getBoundingClientRect().top - held.current.at;
    held.current = null;
  }, [earlier]);
  // Container queries would do the same, but make the browser calculate the styles of a long history again and again.
  useEffect(() => {
    const o = new ResizeObserver(([{ contentRect: { width, height } }]) => { pane.current.dataset.size = `${width <= 430 ? "narrow" : ""} ${height <= 480 ? "low" : ""}`; });
    o.observe(pane.current);
    return () => o.disconnect();
  }, []);
  const run = async (command) => { menu.current?.removeAttribute("open"); setError(await send(command)); };
  const open = (dialog, about) => { menu.current.removeAttribute("open"); openDialog(dialog, about); };
  const name = agent.name, helpers = store.state.helpers.filter((helper) => helper.helps === name);
  const busy = ["working", "waiting_agent", "waiting_approval"].includes(agent.status);
  const fresh = () => confirm(t("pane.fresh_confirm", { name })) && run({ type: "restart_agent", agent: name, fresh: true });
  const clear = () => confirm(t("pane.clear_confirm", { name, program: PROGRAMS[agent.harness] ?? agent.harness })) && run({ type: "clear_column", room: store.state.project, agent: name });
  const warning = shortage(agent), account = store.accounts[agent.harness];
  const hasFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");
  // Another column dragged over this one lands before or after it, depending on the half the pointer is in.
  const isColumn = (e) => place.movable && moving && moving !== name && [...(e.dataTransfer?.types ?? [])].includes(COLUMN);
  const sideOf = (e) => {
    const box = pane.current.getBoundingClientRect();
    return (place.stacked ? e.clientY - box.top < box.height / 2 : e.clientX - box.left < box.width / 2) ? "before" : "after";
  };
  // Only the head itself is a handle, so that choices, buttons and the menu in it keep working.
  const grab = (e) => { e.currentTarget.draggable = place.movable && !e.target.closest(INTERACTIVE); };
  const lift = (e) => {
    if (!e.currentTarget.draggable) return;
    e.dataTransfer.setData(COLUMN, name);
    e.dataTransfer.effectAllowed = "move";
    moving = name;
    setDragged(true);
  };
  const land = (e) => { e.currentTarget.draggable = false; moving = null; setDragged(false); };

  return html`<section ref=${pane} class=${`pane ${dropping ? "dropping" : ""} ${side ? `drop-${side}` : ""} ${dragged ? "dragged" : ""} ${place.stacked ? "stacked" : ""}`}
    style=${{ "--who": hue(name), gridColumn: `span ${span}` }} aria-label=${name}
    onDragOver=${(e) => {
      if (isColumn(e)) { e.preventDefault(); e.dataTransfer.dropEffect = "move"; setSide(sideOf(e)); }
      else if (hasFiles(e)) { e.preventDefault(); setDropping(true); }
    }}
    onDragLeave=${(e) => { if (!e.currentTarget.contains(e.relatedTarget)) { setDropping(false); setSide(null); } }}
    onDrop=${(e) => {
      if (isColumn(e)) { e.preventDefault(); setSide(null); place.move(e.dataTransfer.getData(COLUMN), sideOf(e)); }
      else if (hasFiles(e)) { e.preventDefault(); setDropping(false); composer.current.add(e.dataTransfer.files); }
    }}>
    <header class=${`head ${place.movable ? "movable" : ""}`} title=${place.movable ? t("pane.drag_hint") : null}
      onPointerDown=${grab} onDragStart=${lift} onDragEnd=${land}
      onDblClick=${(e) => e.target.closest("button, select, details, label") || onFocus()}>
      <div class="line"><div class="title"><${Name} name=${name} />
        ${agent.may_write ? html`<span class="tag">${t("pane.writes")}</span>` : html`<span class="reads">${t("pane.reads")}</span>`}
        ${agent.private && html`<span class="reads">${t("pane.private")}</span>`}</div>
      <div class="tools">
        ${busy && html`<button onClick=${() => run({ type: "stop", agent: name })}>${t("pane.stop")}</button>`}
        ${agent.status === "paused" && html`<button onClick=${() => run({ type: "resume", agent: store.state.halted ? null : name })}>${t("pane.resume")}</button>`}
        ${agent.status === "down" && html`<button onClick=${() => run({ type: "restart_agent", agent: name })}>${t("pane.restart")}</button><button onClick=${fresh}>${t("pane.fresh")}</button>`}
        <details class="menu" ref=${menu}>
          <summary aria-label=${t("pane.menu", { name })}>⋯</summary>
          <div>
            <${Usage} agent=${agent} onCompact=${() => run({ type: "send", agent: name, text: COMPACT })} />
            <label>${t("pane.access")} <select value=${agent.access} onChange=${(e) => run({ type: "set_access", agent: name, access: e.target.value })}>${accessOptions()}</select>
              <small>${accessText(agent.access, agent.harness)}</small></label>
            <div class="field">${t("color")} <${Colors} value=${agent.color} onChange=${async (color) => setError(await send({ type: "set_color", agent: name, color }))} /></div>
            <label class="check"><input type="checkbox" checked=${agent.private} onChange=${(e) => run({ type: "set_private", agent: name, private: e.target.checked })} /> ${t("pane.hide")}</label>
            <div class="pair"><${Languages} agent=${agent} onChange=${(languages) => run({ type: "set_languages", agent: name, ...languages })} /></div>
            ${store.state.agents.length > 1 && html`<hr /><div class="pair"><${Posting} agent=${agent} onChange=${async (change) => setError(await send({ type: "set_posting", agent: name, ...change }))} /></div>
              <${Fallback} agent=${agent} onChange=${async (fallback) => setError(await send({ type: "set_fallback", agent: name, fallback }))} />`}
            <hr />
            <button onClick=${() => open("add", { change: name })}>${t("pane.provider")}<small>${providerName(agent)}</small></button>
            <button onClick=${() => open("add", { advise: name })}>${t("advisor")}<small>${advisorText(agent)}</small></button>
            <button onClick=${() => open("roles", { only: name })}>${t("roles")}<small>${rolesText(agent)}</small></button>
            <button onClick=${() => open("relations")}>${t("relations")}</button>
            <button onClick=${() => open("servers")}>${t("servers")}</button>
            <button onClick=${() => open("rooms", { source: { kind: "column", room: store.state.project, agent: name } })}>${t("chats")}</button>
            <button onClick=${() => { menu.current.removeAttribute("open"); onFocus(); }}>${t(focused ? "pane.show_all" : "pane.enlarge")}</button>
            ${place.movable && html`<button disabled=${place.first} onClick=${() => { menu.current.removeAttribute("open"); place.shift(-1); }}>${t("pane.move_left")}</button>
              <button disabled=${place.last} onClick=${() => { menu.current.removeAttribute("open"); place.shift(1); }}>${t("pane.move_right")}</button>`}
            <button onClick=${() => run({ type: "restart_agent", agent: name })}>${t("pane.restart")}<small>${t("pane.restart_hint")}</small></button>
            <button onClick=${fresh}>${t("pane.fresh")}<small>${t("pane.fresh_hint", { name })}</small></button>
            <button onClick=${clear}>${t("pane.clear")}<small>${t("pane.clear_hint", { name })}</small></button>
            <hr />
            <button class="danger" onClick=${() => confirm(t("pane.remove_confirm", { name })) && run({ type: "remove_agent", agent: name })}>${t("remove")}</button>
          </div>
        </details>
      </div></div>
      <${ModelChoice} source=${sourceOf(agent)} choice=${agent} actual=${agent.configured} pending=${agent.choice_pending} onChange=${(choice) => run({ type: "set_choice", agent: name, ...choice })}
        onProvider=${() => openDialog("add", { change: name })} />
      ${agent.next_program && html`<div class="switching">${t("model.next")}: ${providerName(agent.next_program)}</div>`}
      <div class=${`status ${agent.status}`}><span class="symbol">${SYMBOLS[agent.status]}</span> ${statusText(agent)}</div>
      <div class="relation">${relationText(agent)}</div>
      ${rolesOf(agent).length < store.state.roles.length && html`<div class="roles">${t("roles.of", { names: rolesText(agent) })}</div>`}
      ${agent.advisor && html`<div class="roles">${t("advisor.head", { text: advisorText(agent) })}</div>`}
      ${warning && html`<p class="shortage">${warning}</p>`}
      ${agent.quota && html`<p class="shortage">${quotaText(agent)}</p>`}
      ${store.state.requests.filter((request) => request.to === name).map((request) => html`<${Task} key=${request.id} request=${request} run=${run} />`)}
      ${((account?.signed_in === false && !ACCOUNT_OPTIONAL.includes(agent.harness)) || account?.busy) && html`<${Account} harness=${agent.harness} />`}
    </header>
    <div class="log" ref=${log} onScroll=${onScroll} onLoadCapture=${toEnd}>
      ${records.length === 0 && !live && html`<div class="empty"><b>${t("pane.empty", { name })}</b><span>${t("pane.empty_hint")}</span></div>`}
      <${History} agent=${name} records=${records} earlier=${earlier} reading=${store.reading.has(name)} lang=${language()} />
      <${Live} agent=${name} onGrow=${toEnd} />
    </div>
    ${!stick.current && html`<button class="to-end" onClick=${() => { follow(true); toEnd(); }}>↓ ${later ? counted("pane.later", later) : t("pane.to_end")}</button>`}
    ${helpers.length > 0 && html`<ul class="helpers" aria-label=${t("helpers", { name })}>${helpers.map((helper) => html`<${Helper} key=${helper.name} agent=${helper} run=${run} />`)}</ul>`}
    ${(error || agent.error) && html`<p class="error" role="alert">${error ?? agent.error}</p>`}
    ${agent.mail.length > 0 && html`<ul class="waiting mail" aria-label=${t("mail", { name })}>${agent.mail.map((item) => html`<${Mail} key=${item.id} item=${item} />`)}</ul>`}
    ${agent.waiting.length > 0 && html`<ul class="waiting" aria-label=${t("waiting", { name })}>${agent.waiting.map((item) => html`<${Waiting} key=${item.id} agent=${agent} item=${item} run=${run} />`)}</ul>`}
    <${Composer} name=${name} busy=${busy} late=${ONLY_BETWEEN_TURNS.includes(agent.harness)} bind=${composer.current} onSend=${() => follow(true)} />
  </section>`;
}

/** Stands where the history goes on. For someone who reads further up it fetches that part before it comes into sight.
 * At the end of a column it only fills up the space there is: more would be dropped with the next entry, again and again. */
function Earlier({ agent, before, reading }) {
  const mark = useRef();
  useEffect(() => {
    const ask = ([{ isIntersecting }]) => isIntersecting && send({ type: "earlier", agent, before });
    const o = new IntersectionObserver(ask, { root: mark.current.closest(".log"), rootMargin: `${reading ? 1500 : 0}px 0px 0px` });
    o.observe(mark.current);
    return () => o.disconnect();
  }, [reading]);
  return html`<p class="note earlier" ref=${mark}>${t("pane.earlier")}</p>`;
}

/** These take a message only between two turns. */
const ONLY_BETWEEN_TURNS = ["antigravity", "opencode"];

/** Can a waiting message go to the model right now? Compacting needs a turn of its own. */
function sendable({ status, harness }, text) {
  if (status === "working" || status === "waiting_agent") return !ONLY_BETWEEN_TURNS.includes(harness) && !isCompact(text);
  return status === "idle" || (status === "paused" && !store.state.halted);
}

/** A message that waits until the model is done. While it is being edited, the hub holds it back. */
function Waiting({ agent, item, run }) {
  const asked = useRef(false);
  const tell = (type, more) => run({ type, agent: agent.name, id: item.id, ...more });
  if (item.editing) return html`<li><${WaitingEditor} item=${item} focus=${asked.current} onDone=${(text) => { asked.current = false; tell("save_waiting", { text }); }} /></li>`;
  return html`<li>
    <div class="text">${item.text}<${Pictures} ids=${item.images} /></div>
    <div class="actions">
      ${sendable(agent, item.text) && html`<button title=${t("waiting.send_hint")} onClick=${() => tell("send_waiting")}>${t("waiting.send")}</button>`}
      <button onClick=${() => { asked.current = true; tell("edit_waiting"); }}>${t("waiting.edit")}</button>
      <button class="danger" onClick=${() => tell("remove_waiting")}>${t("waiting.delete")}</button>
    </div></li>`;
}

/** A message of another model that waits. The human can only read it. */
function Mail({ item }) {
  return html`<li style=${{ "--who": hue(item.from) }}>
    <div class="what"><${Name} name=${item.from} /> ${item.purpose === "message" ? null : `${kindOf(item)}, `}${t(`mail.${item.posting}`)}</div>
    <div class="text">${item.text}<${Pictures} ids=${item.images} /></div></li>`;
}

function WaitingEditor({ item, focus, onDone }) {
  const [text, setText] = useState(item.text), field = useRef();
  useEffect(() => { if (focus) { field.current.focus(); field.current.setSelectionRange(text.length, text.length); field.current.closest("li").scrollIntoView({ block: "nearest" }); } }, []);
  const ready = text.trim() || item.images.length > 0;
  const onKeyDown = (e) => {
    if (e.isComposing) return;
    // Only this one ends here, the field below keeps its own meaning of the key.
    if (e.key === "Escape") { e.stopPropagation(); onDone(null); }
    if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); if (ready) onDone(text); }
  };
  return html`<textarea ref=${field} rows="2" value=${text} aria-label=${t("waiting.field")} onInput=${(e) => setText(e.target.value)} onKeyDown=${onKeyDown}></textarea>
    <${Pictures} ids=${item.images} />
    <div class="actions"><button class="primary" disabled=${!ready} onClick=${() => onDone(text)}>${t("save")}</button><button onClick=${() => onDone(null)}>${t("cancel")}</button></div>`;
}

// What was sent from each field, oldest first, so that "arrow up" brings it back. Kept across reloads.
const SENT_LIMIT = 50;
const sent = {
  read: (key) => { try { return JSON.parse(localStorage.getItem(`konklave.sent.${key}`)) ?? []; } catch { return []; } },
  add: (key, text) => {
    if (!text.trim()) return;
    const all = [...sent.read(key).filter((entry) => entry !== text), text].slice(-SENT_LIMIT);
    try { localStorage.setItem(`konklave.sent.${key}`, JSON.stringify(all)); } catch { /* A full store only costs the history. */ }
  },
};

// What is typed but not sent yet, so that it survives when the window is replaced or reloaded.
const drafts = {
  read: (key) => { try { return localStorage.getItem(`konklave.draft.${key}`) ?? ""; } catch { return ""; } },
  write: (key, text) => { try { text ? localStorage.setItem(`konklave.draft.${key}`, text) : localStorage.removeItem(`konklave.draft.${key}`); } catch { /* Only the draft is lost. */ } },
};

/** Field for a message to one model, or with `to` for several at once. */
function Composer({ name, busy, late, bind, onSend, to }) {
  const key = to ? "*" : name;
  const [text, setText] = useState(() => drafts.read(key)), [images, setImages] = useState([]), [error, setError] = useState(null);
  useEffect(() => drafts.write(key, text), [text]);
  const field = useRef(), file = useRef();
  // Position in the history of this field, counted from the newest entry. "draft" is what was typed before going back.
  const past = useRef({ at: 0, draft: "" });
  // Where the browser lets the field grow by itself, app.css takes care of it.
  useEffect(() => { if (CSS.supports("field-sizing", "content")) return; const el = field.current; el.style.height = "auto"; el.style.height = `${Math.min(el.scrollHeight, 200)}px`; }, [text]);
  const ready = text.trim() || images.length > 0;

  bind.add = async (files) => {
    setError(null);
    for (const item of files) {
      try { const id = await upload(item); setImages((all) => [...all, id]); } catch (e) { setError(e.message); }
    }
    field.current.focus();
  };
  const submit = async (urgent) => {
    const agents = store.state.agents.map((a) => a.name);
    const [, at, rest] = text.match(/^@(\S+)\s+([\s\S]+)$/) ?? [];
    const everyone = ["alle", "all", "全体"].includes(at);
    if (!to && at && !everyone && !agents.includes(at)) return setError(t("send.unknown", { name: at }));
    if (!ready) return;
    if (to && !to.length) return setError(t("round.none"));
    const lateOnes = store.state.agents.filter((a) => ONLY_BETWEEN_TURNS.includes(a.harness)).map((a) => a.name);
    const each = (everyone ? agents : [at ?? name]).map((agent) => ({ type: "send", agent, text: rest ?? text, images, urgent: urgent && !lateOnes.includes(agent) }));
    onSend?.();
    const errors = await Promise.all((to ? [{ type: "send_round", agents: to, text, images }] : each).map(send));
    const failed = errors.find(Boolean) ?? null;
    setError(failed);
    if (!failed) { sent.add(key, text); past.current = { at: 0, draft: "" }; setText(""); setImages([]); }
  };
  // Arrow up goes back in what was sent, but only from the very start of the text, so that the key still moves through a
  // text of several lines. Arrow down goes forward again from the very end, up to the draft.
  const recall = (e) => {
    const el = e.target, up = e.key === "ArrowUp", now = past.current, from = el.selectionStart;
    if (e.shiftKey || e.altKey || e.ctrlKey || e.metaKey || e.isComposing || from !== el.selectionEnd) return false;
    const all = sent.read(key), at = now.at + (up ? 1 : -1), edge = up ? 0 : text.length;
    if (at < 0 || at > all.length) return false;
    if (from !== edge) {
      // Not every browser moves the cursor on from the outermost line. Then it goes to the edge here.
      setTimeout(() => { if (el.selectionStart === from && el.selectionEnd === from) el.setSelectionRange(edge, edge); });
      return false;
    }
    // Whoever holds the key down wants to get to the edge, not beyond it.
    if (e.repeat) return true;
    if (now.at === 0) now.draft = text;
    now.at = at;
    const shown = at === 0 ? now.draft : all[all.length - at], cursor = up ? 0 : shown.length;
    // At once and not with the next drawing, which would put the cursor at the end.
    el.value = shown;
    el.setSelectionRange(cursor, cursor);
    el.scrollTop = up ? 0 : el.scrollHeight;
    setText(shown);
    return true;
  };
  const onKeyDown = (e) => {
    if ((e.key === "ArrowUp" || e.key === "ArrowDown") && recall(e)) return e.preventDefault();
    if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
    e.preventDefault();
    submit(e.ctrlKey || e.metaKey);
  };
  const onPaste = (e) => { if (e.clipboardData.files.length) { e.preventDefault(); bind.add(e.clipboardData.files); } };
  return html`<form class="composer" onSubmit=${(e) => { e.preventDefault(); submit(false); }}>
    ${images.length > 0 && html`<ul class="attached">${images.map((id) => html`<li key=${id}><${Picture} id=${id} />
      <button type="button" aria-label=${t("image.remove")} onClick=${() => setImages(images.filter((i) => i !== id))}>✕</button></li>`)}</ul>`}
    <button type="button" class="attach" title=${t("image.attach")} onClick=${() => file.current.click()}>${t("image")}</button>
    <input type="file" ref=${file} hidden multiple accept="image/png,image/jpeg,image/webp,image/gif" onChange=${(e) => { bind.add([...e.target.files]); e.target.value = ""; }} />
    <textarea ref=${field} rows="1" value=${text} aria-label=${to ? t("round") : t("send.to", { name })} placeholder=${to ? t("round.placeholder") : t("send.to", { name })}
      onInput=${(e) => setText(e.target.value)} onKeyDown=${onKeyDown} onPaste=${onPaste}></textarea>
    <button class="primary" disabled=${!ready}>${t(busy ? "send.queue" : "send.send")}</button>
    ${busy && ready && html`<small>${t(late ? "send.waits" : "send.urgent", { name })}</small>`}
    ${error && html`<small class="error" role="alert">${error}</small>`}
  </form>`;
}

/**
 * Field at the bottom for a message to several models at once. The names above it select who gets it.
 */
function Round({ chosen, changed, onToggle, onReset }) {
  const { agents, settings, rounds } = store.state;
  const bind = useRef({}).current;
  const save = (change) => send({ type: "set_settings", settings: { ...settings, ...change } });
  const open = rounds.findLast((r) => r.waiting.length);
  const waiting = open && t(open.of > 1 ? "round.waiting" : "round.waiting_once", { ...open, names: open.waiting.join(", ") });
  return html`<section class="round" aria-label=${t("round")}>
    <div class="who">
      <details class="menu up">
        <summary>${t("round.options")}</summary>
        <div>
          <label class="check"><input type="checkbox" checked=${settings.round_blind} onChange=${(e) => save({ round_blind: e.target.checked })} />
            <span>${t("round.blind")}<small>${t("round.blind_hint")}</small></span></label>
          <label>${t("round.replies")} <select value=${settings.round_replies} onChange=${(e) => save({ round_replies: Number(e.target.value) })}>
            <option value="0">${t("round.replies.none")}</option>
            ${[1, 2, 3].map((count) => html`<option value=${count}>${counted("round.rounds", count)}</option>`)}</select>
            <small>${t("round.replies_hint")}</small></label>
        </div>
      </details>
      <span class="label">${t("round.label")}</span>
      ${agents.map((a) => html`<button type="button" class="chip" key=${a.name} aria-pressed=${chosen.includes(a.name)} style=${{ "--who": hue(a.name) }} onClick=${() => onToggle(a.name)}>${a.name}</button>`)}
      ${changed && html`<button type="button" class="plain" title=${t("round.mains_hint")} onClick=${onReset}>${t("round.mains")}</button>`}
      ${waiting && html`<span class="waiting" role="status">${waiting}</span>`}
    </div>
    <${Composer} bind=${bind} to=${chosen} />
  </section>`;
}

// ---- Dialogs -----------------------------------------------------------------------------------

/** The shared machine: who holds which resource, who waits for it, and the wake-ups the models have set. */
function Machine({ onClose }) {
  const [error, setError] = useState(null), [resource, setResource] = useState("machine"), [purpose, setPurpose] = useState("");
  const { resources, wake_ups: wakeUps } = store.state;
  const act = async (command) => setError(await send(command));
  const who = (claim) => claim.owner ? html`<${Name} name=${claim.owner} />` : html`<b>${t("machine.you")}</b>`;
  const reserve = (e) => { e.preventDefault(); act({ type: "reserve_resource", resource: resource.trim(), purpose }); };
  const about = (claim) => [claim.resource, claim.heavy && t("machine.heavy"), t(claim.granted ? "machine.holds" : "machine.waits"),
    claim.purpose, claim.until && t("machine.until", { time: formatTime(claim.until) })].filter(Boolean).join(" · ");
  return html`<${Dialog} title=${t("machine")} onClose=${onClose}>
    <p class="note">${t("machine.intro")}</p>
    ${error && html`<p class="failed" role="alert">${error}</p>`}
    <section class="reach"><h3>${t("machine.claims")}</h3>
      ${resources.length === 0 && html`<p class="note">${t("machine.free")}</p>`}
      ${resources.map((claim) => html`<p class="task" key=${claim.id}><span>${who(claim)} · ${about(claim)}</span>
        <button onClick=${() => act({ type: "release_resource", id: claim.id })}>${t(claim.owner ? "machine.end" : "machine.release")}</button></p>`)}
      <form class="reserve" onSubmit=${reserve}>
        <label>${t("machine.resource")} <input required pattern="[a-z0-9-]{1,32}" value=${resource} onInput=${(e) => setResource(e.target.value)} /></label>
        <label>${t("machine.purpose")} <input value=${purpose} onInput=${(e) => setPurpose(e.target.value)} /></label>
        <button class="primary">${t("machine.reserve")}</button><small>${t("machine.reserve_hint")}</small></form></section>
    <section class="reach"><h3>${t("machine.wake_ups")}</h3>
      ${wakeUps.length === 0 && html`<p class="note">${t("machine.no_wake_ups")}</p>`}
      ${wakeUps.map((wake) => html`<p class="task" key=${wake.id}><span><${Name} name=${wake.agent} /> · ${moment(wake.at)}${wake.note ? ` · ${wake.note}` : ""}</span>
        <button onClick=${() => act({ type: "cancel_wake", id: wake.id })}>${t("machine.cancel")}</button></p>`)}</section><//>`;
}

function Dialog({ title, wide, kind = wide ? "wide" : "", onClose, children }) {
  const ref = useRef(), pressedOutside = useRef(false);
  useEffect(() => { ref.current.showModal(); }, []);
  // When the content changes, for instance from template to form, the focus goes straight to the first field.
  useEffect(() => { ref.current.querySelector("[autofocus]")?.focus(); }, [title]);
  // Only a click that also began beside the dialog closes it. Whoever presses in a field and lets go outside, for
  // instance while selecting text, gets a click on the backdrop from the browser as well.
  const outside = (e) => e.target === ref.current;
  return html`<dialog class=${kind} ref=${ref} onClose=${onClose} onPointerDown=${(e) => { pressedOutside.current = outside(e); }}
    onClick=${(e) => { if (outside(e) && pressedOutside.current) ref.current.close(); pressedOutside.current = false; }}>
    <div class="dialog"><header><h2>${title}</h2><button onClick=${() => ref.current.close()}>${t("close")}</button></header>${children}</div>
  </dialog>`;
}

function Relations({ onClose }) {
  const [error, setError] = useState(null);
  const { agents, relations } = store.state;
  const star = (set, name) => set.some(([a, b]) => a === name && b === "*");

  const toggle = async (agent, kind, other, on) => {
    const lists = { co: [], lead: [] };
    for (const key of ["co", "lead"]) {
      const all = star(key === "co" ? relations.co : relations.sub_of, agent.name);
      const explicit = Object.entries(agent.relations).filter(([, r]) => r === key).map(([n]) => n);
      lists[key] = all && !(key === kind && !on) ? ["*"] : explicit;
    }
    const rest = kind === "co" ? "lead" : "co";
    if (on) {
      lists[kind] = other === "*" ? ["*"] : [...lists[kind].filter((n) => n !== other), other];
      lists[rest] = lists[rest].filter((n) => n !== other);
    } else {
      lists[kind] = other === "*" ? [] : lists[kind].filter((n) => n !== other);
    }
    setError(await send({ type: "set_relations", agent: agent.name, co: lists.co, leads: lists.lead }));
  };
  const Row = ({ agent, kind, label }) => {
    const all = star(kind === "co" ? relations.co : relations.sub_of, agent.name);
    return html`<fieldset><legend>${label}</legend>
      <label class="check"><input type="checkbox" checked=${all} onChange=${(e) => toggle(agent, kind, "*", e.target.checked)} /> ${t("everyone")}</label>
      ${agents.filter((o) => o.name !== agent.name).map((o) => html`<label class="check"><input type="checkbox"
        checked=${agent.relations[o.name] === kind} onChange=${(e) => toggle(agent, kind, o.name, e.target.checked)} /> <${Name} name=${o.name} /></label>`)}
    </fieldset>`;
  };
  return html`<${Dialog} title=${t("relations")} onClose=${onClose}>
    <p>${t("relations.intro")}</p>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    ${agents.length < 2 && html`<p class="note">${t("relations.too_few")}</p>`}
    ${agents.length > 1 && agents.map((agent) => html`<section class="relations" key=${agent.name}><h3><${Name} name=${agent.name} /> <small>${relationText(agent)}</small></h3>
      <${Row} agent=${agent} kind="co" label=${t("relations.exchanges")} /><${Row} agent=${agent} kind="lead" label=${t("relations.accepts")} /></section>`)}
  <//>`;
}

/** Choice of roles. `value`: null for all of them, also those added later. */
function RoleChoice({ value, onChange, label }) {
  const { roles } = store.state, all = value === null;
  const has = (id) => all || value.includes(id);
  const toggle = (id, on) => {
    const next = roles.map((role) => role.id).filter((other) => other === id ? on : has(other));
    onChange(next.length === roles.length ? null : next);
  };
  return html`<fieldset aria-label=${t("roles")}>${label && html`<legend>${label}</legend>`}
    <label class="check"><input type="checkbox" checked=${all} onChange=${(e) => onChange(e.target.checked ? null : [])} /> ${t("roles.everything")}</label>
    ${roles.map((role) => html`<label class="check" key=${role.id}><input type="checkbox" checked=${has(role.id)} onChange=${(e) => toggle(role.id, e.target.checked)} /> ${roleName(role)}</label>`)}
  </fieldset>`;
}

/** Roles of one model in the room. Every change restarts its program, so quick clicks are sent together. */
const ROLES_SETTLE_MS = 800;
function RolesOf({ agent, onError }) {
  const [draft, setDraft] = useState(undefined), open = useRef(null);
  const flush = async () => {
    if (!open.current) return;
    const { timer, roles } = open.current;
    clearTimeout(timer);
    open.current = null;
    onError(await send({ type: "set_roles", agent: agent.name, roles }));
    if (!open.current) setDraft(undefined);
  };
  useEffect(() => () => { flush(); }, []);
  const choose = (roles) => {
    clearTimeout(open.current?.timer);
    open.current = { roles, timer: setTimeout(flush, ROLES_SETTLE_MS) };
    setDraft(roles);
  };
  return html`<section class="relations"><h3><${Name} name=${agent.name} /></h3>
    <${RoleChoice} value=${draft === undefined ? agent.roles ?? null : draft} onChange=${choose} /></section>`;
}

/** `only`: the model whose menu opened this, otherwise all of them. */
function Roles({ only = null, onClose }) {
  const [form, setForm] = useState(null), [error, setError] = useState(null);
  const { agents, roles, settings } = store.state;
  const save = async (own) => {
    const failed = await send({ type: "set_settings", settings: { ...store.state.settings, roles: own } });
    setError(failed);
    if (!failed) setForm(null);
  };
  const without = (id) => settings.roles.filter((role) => role.id !== id);
  const edit = (role) => { setError(null); setForm(role); };
  const submit = (e) => {
    e.preventDefault();
    // The standard is not stored, so that a later version and the language of the models still apply.
    if (form.text.trim() === form.standard) { save(without(form.id)); return; }
    const role = { id: form.id, name: form.built_in ? "" : form.name.trim(), text: form.text.trim() };
    const at = settings.roles.findIndex((other) => other.id === role.id);
    save(at < 0 ? [...settings.roles, role] : settings.roles.with(at, role));
  };
  const remove = () => confirm(t("roles.remove_confirm", { name: form.name })) && save(without(form.id));
  if (form) {
    const stored = settings.roles.some((role) => role.id === form.id);
    return html`<${Dialog} title=${stored || form.built_in ? t("roles.edit", { name: roleName(form) }) : t("roles.create")} onClose=${onClose}><form class="stack" onSubmit=${submit}>
      ${!form.built_in && html`<label>${t("roles.name")} <input required autofocus maxlength="30" value=${form.name} onInput=${(e) => setForm({ ...form, name: e.target.value })} placeholder=${t("roles.name_example")} /></label>`}
      <label>${t("roles.text")} <textarea required rows="9" maxlength="4000" value=${form.text} onInput=${(e) => setForm({ ...form, text: e.target.value })} placeholder=${t("roles.text_example")}></textarea>
        <small>${t(form.built_in ? "roles.standard_hint" : "roles.text_hint")}</small></label>
      ${error && html`<p class="error" role="alert">${error}</p>`}
      <div class="actions"><button class="primary">${t("save")}</button><button type="button" onClick=${() => { setForm(null); setError(null); }}>${t("cancel")}</button>
        ${form.built_in && html`<button type="button" disabled=${form.text.trim() === form.standard} onClick=${() => setForm({ ...form, text: form.standard })}>${t("add.reset")}</button>`}
        ${stored && !form.built_in && html`<button type="button" class="danger" onClick=${remove}>${t("roles.remove")}</button>`}</div>
    </form><//>`;
  }
  return html`<${Dialog} title=${t("roles")} onClose=${onClose}>
    <p>${t("roles.intro")}</p>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    ${agents.filter((agent) => !only || agent.name === only).map((agent) => html`<${RolesOf} key=${agent.name} agent=${agent} onError=${setError} />`)}
    <p class="note">${t("roles.restart_hint")}</p>
    <ul class="servers">${roles.map((role) => html`<li key=${role.id}><div><b>${roleName(role)}</b> ${role.changed && html`<span>${t("roles.changed")}</span>`}
      <p>${role.built_in && !role.changed ? t(`role_about.${role.id}`) : role.text}</p></div>
      <button onClick=${() => edit(role)}>${t("servers.change")}</button></li>`)}</ul>
    <div class="actions"><button onClick=${() => edit({ id: `own-${Date.now().toString(36)}`, name: "", text: "", built_in: false })}>${t("roles.create")}</button></div><//>`;
}

/** So many helpers an adviser may have at the same time, unless the human says otherwise. */
const HELPERS = 3;

/** Name that does not exist in the room yet. `taken`: names in another room. */
function freeName(base, taken = store.state.agents.map((a) => a.name)) {
  for (let i = 1; ; i++) { const name = i === 1 ? base : `${base}-${i}`; if (!taken.includes(name)) return name; }
}

/**
 * `room`: another room than this one, with the names `taken` there. `chat`: an earlier chat for the new model.
 * `change`: a model of this room that gets another provider, instead of a new one.
 * `advise`: a model of this room that leads as an adviser. The provider is that of its helpers then.
 */
function AddAgent({ room = null, taken, chat = null, change = null, advise = null, onClose }) {
  const lead = advise && find(advise), changing = change ? find(change) : lead?.advisor, already = (it) => !!changing && it.id === templateOf(changing);
  const [template, setTemplate] = useState(null), [error, setError] = useState(null), [asked, setAsked] = useState(null);
  const [spec, setSpec] = useState(null);
  const own = template?.base_url !== null;
  const source = own ? spec?.base_url : template?.harness;
  const provider = () => ({ id: template.id, base_url: spec.base_url.trim(), key_env: null });
  // A stored key belongs to the address it was entered for.
  const stored = template?.has_key && spec?.base_url.trim() === template.base_url;
  const typed = () => spec.key.trim() || null;

  const discover = async (address, key = null) => {
    setError(null);
    setAsked(address.base_url);
    delete store.missing[address.base_url];
    const failed = await send({ type: "discover", provider: address, key });
    if (failed) { setAsked(null); setError(failed); }
  };
  const pick = (it) => {
    setTemplate(it);
    setError(null);
    setAsked(null);
    setSpec({ name: freeName(it.id, taken), access: store.state.settings.new_access, roles: null, color: null, handover: !changing?.private, count: lead?.advisor?.count ?? HELPERS,
      choice: { model: already(it) ? changing.model : null, effort: already(it) ? changing.effort : null }, base_url: (already(it) && changing.provider?.base_url) || (it.base_url ?? ""), key: "" });
    if (it.base_url && !it.missing && (it.has_key || !it.needs_key)) discover({ id: it.id, base_url: it.base_url, key_env: null });
  };
  const set = (key) => (e) => setSpec({ ...spec, [key]: e.target.value });
  // Only what the hub accepts in a name: capitals become small letters, anything else is left out where it is typed.
  const setName = (e) => {
    const field = e.target, clean = (text) => text.toLowerCase().replace(/[^a-z0-9-]/g, "");
    const at = clean(field.value.slice(0, field.selectionStart)).length;
    field.value = clean(field.value);
    field.setSelectionRange(at, at);
    setSpec({ ...spec, name: field.value });
  };
  const reset = async () => {
    if (!confirm(t("add.reset_confirm", { name: template.label }))) return;
    const failed = await send({ type: "reset_template", template: template.id });
    if (failed) setError(failed); else pick(store.templates.find((it) => it.id === template.id));
  };
  const submit = async (e) => {
    e.preventDefault();
    const { name, access, choice, prompt_language = null, reply_language = null, roles, color, handover } = spec;
    if (advise) {
      const failed = await send({ type: "set_advisor", agent: advise, key: own ? typed() : null, advisor: { harness: template.harness, provider: own ? provider() : null, ...choice, count: Number(spec.count) } });
      if (failed) setError(failed); else onClose();
      return;
    }
    if (change) {
      const failed = await send({ type: "change_program", agent: change, harness: template.harness, provider: own ? provider() : null, key: own ? typed() : null, ...choice, handover: handover && spoken });
      if (failed) setError(failed); else onClose();
      return;
    }
    const failed = await send({ type: "add_agent", room, source: chat, key: own ? typed() : null, spec: { name: name.trim(), harness: template.harness, access, ...choice, prompt_language, reply_language, roles, color, provider: own ? provider() : null } });
    if (failed) setError(failed); else onClose();
  };
  // Without anything said there is nothing to hand over.
  const spoken = (store.records.get(change)?.length ?? 0) > 0;
  if (!template) {
    return html`<${Dialog} title=${advise ? t("advisor.title", { name: advise }) : change ? t("change.title", { name: change }) : room ? t("add.to", { room: baseName(room) }) : t("add")} onClose=${onClose}>
      ${change && html`<p class="hint">${t("change.hint", { name: change })}</p>`}
      ${advise && html`<p>${t("advisor.intro", { name: advise })}</p><p class="hint">${t("advisor.cost")}</p>
        ${lead?.advisor && html`<div class="actions"><b>${advisorText(lead)}</b><button class="danger" onClick=${async () => { const failed = await send({ type: "set_advisor", agent: advise }); if (failed) setError(failed); else onClose(); }}>${t("advisor.turn_off")}</button></div>`}
        ${error && html`<p class="error" role="alert">${error}</p>`}<h3>${t("advisor.choose")}</h3>`}
      ${chat && html`<p class="hint">${t("add.source_hint")}</p>`}<ul class="cards">
      ${store.templates.map((it) => html`<li key=${it.id}><button onClick=${() => pick(it)}><b>${it.label}</b><span>${it.note}</span>${already(it) && html`<small class="current">${t(advise ? "advisor.current" : "change.current")}</small>`}${(it.missing || (it.needs_key && !it.has_key)) && html`<small>${t(it.missing ? "add.program_missing" : "add.key_missing")}</small>`}</button></li>`)}</ul><//>`;
  }
  const models = store.catalogs[source], missing = store.missing[source];
  const readers = room ? taken : store.state.agents.filter((a) => !a.private && a.name !== change && a.name !== advise).map((a) => a.name);
  const incomplete = missing || template.missing || (template.needs_key && !stored && !typed());
  return html`<${Dialog} title=${advise ? t("advisor.with", { name: advise, provider: template.label }) : change ? t("change.to", { name: change, provider: template.label }) : t("add.title", { name: template.label })} onClose=${onClose}>
    <form class="stack" onSubmit=${submit}>
      ${template.missing && html`<p class="hint missing">${template.missing}</p>`}
      ${lead && template.id !== templateOf(lead) && html`<p class="hint missing">${t("advisor.other_provider", { name: advise, theirs: providerName(lead), provider: template.label })}</p>`}
      ${!change && !advise && html`<label>${t("add.name")} <input required autofocus maxlength="24" autocapitalize="none" spellcheck="false" value=${spec.name} onInput=${setName} /></label>`}
      ${own && html`<label>${t("add.address")} <input required type="url" value=${spec.base_url} onInput=${set("base_url")} placeholder="http://localhost:8000/v1" /></label>
        ${missing && html`<p class="error" role="alert">${missing}</p>`}
        <label>${t("add.key")} <input type="password" autocomplete="off" spellcheck="false" value=${spec.key} onInput=${set("key")} placeholder=${t(stored ? "add.key_stored" : "add.optional")} />
          <small>${t("add.key_hint")}</small></label>
        <div class="probe"><button type="button" disabled=${!spec.base_url.trim()} onClick=${() => discover(provider(), typed())}>${t("add.probe")}</button>
          <span role="status">${missing ? t("add.unreachable") : models ? counted("add.reachable", models.length) : asked === source && asked ? t("add.searching") : ""}</span>
          ${template.saved && html`<button type="button" onClick=${reset}>${t("add.reset")}</button>`}</div>`}
      <div class="field">${t("model")} <${ModelChoice} source=${source} choice=${spec.choice} onChange=${(choice) => setSpec({ ...spec, choice })} /></div>
      ${advise ? html`<label>${t("advisor.count")} <input type="number" required min="1" max="8" value=${spec.count} onInput=${set("count")} /><small>${t("advisor.count_hint")}</small></label>`
        : change ? spoken && !already(template) && html`<label class="check"><input type="checkbox" checked=${spec.handover} onChange=${(e) => setSpec({ ...spec, handover: e.target.checked })} /> <span>${t("change.handover")}
          <small>${t("change.handover_hint")}</small></span></label>`
        : html`<div class="field">${t("color")} <${Colors} value=${spec.color ?? (room ? null : store.state.next_color)} onChange=${(color) => setSpec({ ...spec, color })} /></div>
      <div class="pair"><${Languages} agent=${spec} onChange=${({ prompt, reply }) => setSpec({ ...spec, prompt_language: prompt, reply_language: reply })} /></div>
      <label>${t("pane.access")} <select value=${spec.access} onChange=${set("access")}>${accessOptions()}</select><small>${accessText(spec.access, template.harness)}</small></label>
      <${RoleChoice} label=${t("roles")} value=${spec.roles} onChange=${(roles) => setSpec({ ...spec, roles })} />`}
      ${!advise && readers.length > 0 && template.harness !== "sim" && html`<p class="note">${t("add.readers", { names: readers.join(", ") })}</p>`}
      ${error && html`<p class="error" role="alert">${error}</p>`}
      <div class="actions"><button class="primary">${t(advise ? lead?.advisor ? "save" : "advisor.turn_on" : change ? incomplete ? "change.anyway" : "change.submit" : incomplete ? "add.anyway" : "add.submit")}</button><button type="button" onClick=${() => setTemplate(null)}>${t("add.other")}</button></div>
    </form><//>`;
}

const EVERYONE = "*";
const words = (line) => (line.match(/"[^"]*"|'[^']*'|\S+/g) ?? []).map((w) => w.replace(/^(["'])(.*)\1$/, "$2"));
const quoted = (word) => /\s/.test(word) ? `"${word}"` : word;

function Servers({ onClose }) {
  const [form, setForm] = useState(null), [error, setError] = useState(null);
  const { agents, servers } = store.state;
  const edit = (s) => {
    setError(null);
    setForm({ name: s.name, target: s.url ?? s.command.map(quoted).join(" "), token_env: s.token_env ?? "", agents: s.agents, trusted: s.trusted, note: s.note, missing: s.missing,
      env: Object.entries(s.env).map(([k, v]) => v === null ? k : `${k}=${v}`).join("\n") });
  };
  const blank = (it) => edit({ name: it.id, command: it.command, env: Object.fromEntries(it.env), agents: [EVERYONE], trusted: false, note: it.note, missing: it.missing });
  const isUrl = form && /^https?:/.test(form.target.trim());
  const set = (key) => (e) => setForm({ ...form, [key]: e.target.type === "checkbox" ? e.target.checked : e.target.value });
  const uses = (name, on) => setForm({ ...form, agents: name === EVERYONE ? (on ? [EVERYONE] : agents.map((a) => a.name)) : on ? [...form.agents, name] : form.agents.filter((n) => n !== name) });
  const submit = async (e) => {
    e.preventDefault();
    const env = Object.fromEntries(form.env.split("\n").map((l) => l.trim()).filter(Boolean).map((l) => { const [, k, v] = l.match(/^([^=]*)(?:=(.*))?$/); return [k.trim(), v ?? null]; }));
    const failed = await send({ type: "set_server", server: { name: form.name.trim(), agents: form.agents, trusted: form.trusted, env: isUrl ? {} : env,
      command: isUrl ? [] : words(form.target), url: isUrl ? form.target.trim() : null, token_env: isUrl ? form.token_env.trim() || null : null } });
    setError(failed);
    if (!failed) setForm(null);
  };
  const remove = async (name) => confirm(t("servers.confirm", { name })) && setError(await send({ type: "remove_server", server: name }));
  const users = (s) => s.agents.includes(EVERYONE) ? t("servers.everyone") : s.agents.join(", ") || t("servers.nobody");

  if (form) {
    return html`<${Dialog} title=${servers.some((s) => s.name === form.name) ? t("servers.edit", { name: form.name }) : t("servers.create")} onClose=${onClose}><form class="stack" onSubmit=${submit}>
      ${form.missing && html`<p class="hint missing">${form.missing}</p>`}
      ${form.note && html`<p class="hint">${form.note}</p>`}
      <label>${t("servers.name")} <input required value=${form.name} onInput=${set("name")} placeholder=${t("servers.name_example")} /></label>
      <label>${t("servers.target")} <input required class="mono" value=${form.target} onInput=${set("target")} placeholder=${t("servers.target_example")} /></label>
      ${isUrl ? html`<label>${t("servers.token")} <input value=${form.token_env} onInput=${set("token_env")} placeholder=${t("add.optional")} /></label>`
        : html`<label>${t("servers.env")} <textarea class="mono" rows="2" value=${form.env} onInput=${set("env")} placeholder=${t("servers.env_example")}></textarea>
          <small>${t("servers.env_hint")}</small></label>`}
      <section class="reach"><h3>${t("servers.reach")}</h3>
      <fieldset><legend>${t("servers.for")}</legend>
        <label class="check"><input type="checkbox" checked=${form.agents.includes(EVERYONE)} onChange=${(e) => uses(EVERYONE, e.target.checked)} /> ${t("everyone")}</label>
        ${agents.map((a) => html`<label class="check"><input type="checkbox" disabled=${form.agents.includes(EVERYONE)} checked=${form.agents.includes(EVERYONE) || form.agents.includes(a.name)} onChange=${(e) => uses(a.name, e.target.checked)} /> <${Name} name=${a.name} /></label>`)}</fieldset>
      <label class="check"><input type="checkbox" checked=${form.trusted} onChange=${set("trusted")} /> <span>${t("servers.trusted")}
        <small>${t("servers.trusted_hint")}</small></span></label></section>
      ${error && html`<p class="error" role="alert">${error}</p>`}
      <div class="actions"><button class="primary">${t("save")}</button><button type="button" onClick=${() => setForm(null)}>${t("cancel")}</button></div>
    </form><//>`;
  }
  return html`<${Dialog} title=${t("servers")} onClose=${onClose}>
    <p>${t("servers.intro")}</p>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    ${servers.length > 0 && html`<ul class="servers">${servers.map((s) => html`<li key=${s.name}><div><b>${s.name}</b> <span>${t(s.trusted ? "servers.users_trusted" : "servers.users", { names: users(s) })}</span><code>${s.url ?? s.command.join(" ")}</code></div>
      <button onClick=${() => edit(s)}>${t("servers.change")}</button><button class="danger" onClick=${() => remove(s.name)}>${t("remove")}</button></li>`)}</ul>`}
    <ul class="cards">${store.serverTemplates.filter((it) => !servers.some((s) => s.name === it.id)).map((it) => html`<li key=${it.label}><button onClick=${() => blank(it)}><b>${it.label}</b><span>${it.note}</span>${it.missing && html`<small>${t("add.program_missing")}</small>`}</button></li>`)}</ul>
    <p class="note">${t("servers.reload_hint")}</p><//>`;
}

/**
 * Language servers that the programs of the models have started and that still read the workspace. Konklave only
 * sees that they work, not how far they are, so the bar moves until the first one is ready.
 */
function Reading({ indexing: { reading, ready, total } }) {
  return html`<span class="indexing" role="status" title=${t("indexing.hint")}>
    <span>${t(reading.length > 1 ? "indexing.reading_many" : "indexing.reading", { names: reading.join(", ") })}</span>
    ${ready > 0 ? html`<progress max=${total} value=${ready}></progress>` : html`<progress></progress>`}
    ${total > 1 && html`<small>${t("indexing.ready", { ready, total })}</small>`}</span>`;
}

// ---- Chats and rooms ---------------------------------------------------------------------------

const baseName = (path) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
const keyOf = (source) => source.kind === "column" ? `${source.room}\n${source.agent}` : `${source.harness} ${source.id}`;
const moment = (at) => `${formatDay(at)}, ${formatTime(at)}`;

/** Everything the list shows: one group per room, then one per folder without a room. */
function groupsOf(rooms, chats) {
  const column = (room) => (c) => ({ source: { kind: "column", room: room.path, agent: c.agent }, title: c.title ?? c.agent, given: c.title, harness: c.harness, at: c.updated_at, entries: c.entries, left: !c.harness, room });
  const program = (c) => ({ source: { kind: "program", harness: c.harness, id: c.id, project: c.project }, title: c.title || t("chats.untitled"), harness: c.harness, at: c.updated_at, own: c.own, lost: c.lost });
  const free = chats.filter((c) => !c.used_by).sort((a, b) => b.updated_at - a.updated_at);
  const byFolder = Map.groupBy(free, (c) => c.project);
  const order = (room) => room.current ? 0 : room.runs ? 1 : 2;
  const inside = [...rooms].sort((a, b) => order(a) - order(b) || byName(a.path, b.path)).map((room) => ({
    path: room.path, room, rows: [...room.columns.filter((c) => !c.helps).map(column(room)), ...(byFolder.get(room.path) ?? []).map(program)] }));
  const known = new Set(rooms.map((room) => room.path));
  const outside = [...byFolder].filter(([path]) => !known.has(path)).map(([path, all]) => ({ path, room: null, rows: all.map(program) }));
  return { inside, outside };
}

/** Does a model of a room work with this chat? */
const isActive = (row) => row.left === false;

/** A chat of VS Code itself. Konklave can only delete it while VS Code is closed. */
const isInVsCode = (row) => row.harness === "vscode";

const describe = (row) => [isActive(row) && t("rooms.active"), row.harness && (PROGRAMS[row.harness] ?? row.harness), row.entries !== undefined && counted("entries", row.entries), row.at > 0 && moment(row.at),
  row.left && t("rooms.left"), row.lost ? t("chats.lost") : row.own === false && t("chats.foreign")].filter(Boolean).join(" · ");

/**
 * All rooms with their chats, and what the programs keep besides. `source`: the chat that is shown at first.
 * `onAdd` opens the form for a new model.
 */
function Rooms({ source, onAdd, onClose }) {
  const [view, setView] = useState(source ? { chat: source } : {}), [error, setError] = useState(null), [note, setNote] = useState(null);
  const [text, setText] = useState(""), [program, setProgram] = useState(""), [leaving, setLeaving] = useState(new Set());
  const { rooms, error: roomsError } = store.rooms ?? {}, programs = Object.entries(store.chats);
  const run = async (command) => { setNote(null); const failed = await send(command); setError(failed); return !failed; };
  useEffect(() => { run({ type: "list_chats" }); }, []);
  // Every answer lists what is really left.
  useEffect(() => setLeaving(new Set()), [store.rooms, ...programs.map(([, found]) => found)]);
  const show = (chat, lost) => { store.dialog = null; setView({ chat }); if (!lost) run({ type: "read_chat", source: chat }); };
  useEffect(() => { if (source) show(source); }, []);
  // A dialog that changes while it is open, for example because it was cleared, is read again.
  const shownKey = view.chat && keyOf(view.chat), lastShown = useRef(null);
  const shownEntries = view.chat?.kind === "column" ? rooms?.find((r) => r.path === view.chat.room)?.columns.find((c) => c.agent === view.chat.agent)?.entries : undefined;
  useEffect(() => {
    const was = lastShown.current;
    lastShown.current = { key: shownKey, entries: shownEntries };
    if (shownKey && was?.key === shownKey && was.entries !== undefined && shownEntries !== undefined && was.entries !== shownEntries) send({ type: "read_chat", source: view.chat });
  }, [shownKey, shownEntries]);
  if (!rooms) return html`<${Dialog} title=${t("rooms")} kind="rooms" onClose=${onClose}><p class="note" role="status">${error ?? t("chats.loading")}</p><//>`;

  const { inside, outside } = groupsOf(rooms, programs.flatMap(([, found]) => found.chats));
  const all = [...inside, ...outside].flatMap((group) => group.rows);
  const chosen = view.chat && all.find((row) => keyOf(row.source) === keyOf(view.chat));
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  const fits = (row, path) => (!program || row.harness === program) && words.every((word) => `${row.title} ${path}`.toLowerCase().includes(word));
  const filtered = words.length > 0 || program !== "";
  /** Program chats go in one step, the dialogs of models one by one. Only the first error is shown. */
  const remove = async (rows) => {
    setView({}); setNote(null); setError(null);
    setLeaving(new Set([...leaving, ...rows.map((row) => keyOf(row.source))]));
    const programs = rows.filter((row) => row.source.kind === "program").map(({ source: { kind, ...chat } }) => chat);
    const commands = rows.filter((row) => row.source.kind === "column").map(({ source }) => ({ type: "remove_column", room: source.room, agent: source.agent }));
    if (programs.length) commands.push({ type: "remove_chats", chats: programs });
    let failed = null;
    for (const command of commands) failed = await send(command) ?? failed;
    if (failed) { setError(failed); setLeaving(new Set()); }
  };
  const removeAll = (rows) => {
    if (rows.length === 1) return removeOne(rows[0]);
    const kept = rows.filter(isInVsCode).length, foreign = rows.filter((row) => row.own === false && !isInVsCode(row)).length;
    const question = kept === rows.length ? "chats.all_vscode_confirm" : foreign ? "chats.all_foreign_confirm" : "chats.all_confirm";
    const note = kept > 0 && kept < rows.length ? ` ${t("chats.some_vscode", { count: kept })}` : "";
    if (confirm(t(question, { count: rows.length, foreign }) + note)) remove(rows);
  };
  const removeOne = (row) => {
    const question = row.source.kind === "program" ? isInVsCode(row) ? "chats.vscode_confirm" : row.lost ? "chats.lost_confirm" : row.own ? "rooms.chat_confirm" : "chats.foreign_confirm" : row.left ? "rooms.left_confirm" : "rooms.column_confirm";
    if (confirm(t(question, { title: row.title, program: PROGRAMS[row.harness] }))) remove([row]);
  };
  const rename = (row) => {
    const title = prompt(t("rooms.rename_prompt"), row.title);
    if (title !== null && title.trim() !== row.title) run({ type: "rename_chat", source: row.source, title });
  };
  const openRoom = (path) => goTo({ type: "open_room", path }).then((failed) => { setNote(null); setError(failed); return !failed; }).then((done) => done && setNote(t("rooms.opening", { room: baseName(path) })));
  /** The models stay and start again. The list and the open dialog follow once Konklave has emptied it. */
  const clear = (row) => confirm(t("rooms.clear_confirm", { title: row.title, name: row.source.agent, program: PROGRAMS[row.harness] ?? row.harness }))
    && run({ type: "clear_column", room: row.source.room, agent: row.source.agent });
  const clearRoom = (group) => confirm(t("rooms.clear_room_confirm", { room: baseName(group.path) })) && run({ type: "clear_room", path: group.path });
  const removeRoom = (group) => confirm(t("rooms.remove_confirm", { room: baseName(group.path), path: group.path })) && run({ type: "remove_room", path: group.path }).then((done) => done && setView({}));
  const addTo = (room, from = null) => onAdd(room.current ? { chat: from } : { room: room.path, taken: room.columns.filter((c) => c.harness).map((c) => c.agent), chat: from });

  const Row = (row) => html`<li key=${keyOf(row.source)}><button class=${isActive(row) ? "active" : ""} aria-current=${chosen === row} disabled=${leaving.has(keyOf(row.source))} onClick=${() => show(row.source, row.lost)}>
    <b style=${row.room?.current && find(row.source.agent) ? { color: hue(row.source.agent) } : null}>${row.title}</b><span>${describe(row)}</span></button></li>`;
  const Group = (group) => {
    const rows = group.rows.filter((row) => fits(row, group.path)), { room } = group;
    if (filtered && !rows.length) return null;
    const idle = rows.filter((row) => !isActive(row) && !leaving.has(keyOf(row.source)));
    return html`<details class="place" key=${group.path} open=${filtered || !!room?.current || rows.some((row) => row === chosen)}>
      <summary><b>${baseName(group.path)}</b> ${room?.current ? html`<span class="tag">${t("rooms.current")}</span>` : room?.runs ? html`<span class="tag">${t("rooms.runs")}</span>` : room && !room.exists ? html`<span class="reads">${t("rooms.missing")}</span>` : null}
        <span class="count">${rows.length}</span><code>${group.path}</code></summary>
      <div class="actions">
        ${room && !room.current && room.exists && html`<button onClick=${() => openRoom(group.path)}>${t("rooms.open")}</button>`}
        ${room?.exists && html`<button onClick=${() => addTo(room)}>${t("rooms.new_chat")}</button>`}
        ${!room && group.path && html`<button onClick=${() => { setError(null); setView({ create: group.path }); }}>${t("rooms.make")}</button>`}
        ${idle.length > 0 && html`<button class="danger" onClick=${() => removeAll(idle)}>${t("chats.remove_all", { count: idle.length })}</button>`}
        ${room?.columns.some((c) => c.entries > 0) && html`<button class="danger" onClick=${() => clearRoom(group)}>${t("rooms.clear_room")}</button>`}
        ${room && !room.current && html`<button class="danger" onClick=${() => removeRoom(group)}>${t("rooms.remove")}</button>`}</div>
      ${room?.current && html`<p class="shared"><b>${t("rooms.shared")}</b> ${t("rooms.shared_hint")}<code>${store.shared}</code><button onClick=${() => copyText(store.shared)}>${t("rooms.copy")}</button></p>`}
      <ul>${rows.map(Row)}</ul></details>`;
  };
  const places = outside.map(Group).filter(Boolean), errors = [error, roomsError, ...programs.map(([harness, found]) => found.error && `${PROGRAMS[harness] ?? harness}: ${found.error}`)].filter(Boolean);
  const found = inside.map(Group).filter(Boolean);
  return html`<${Dialog} title=${t("rooms")} kind="rooms" onClose=${onClose}>
    <div class=${`split ${chosen || view.create !== undefined ? "chosen" : ""}`}>
      <section class="list" aria-label=${t("rooms.list")}>
        <div class="filter"><input type="search" value=${text} onInput=${(e) => setText(e.target.value)} aria-label=${t("rooms.search")} placeholder=${t("rooms.search")} />
          <select aria-label=${t("rooms.program")} value=${program} onChange=${(e) => setProgram(e.target.value)}><option value="">${t("rooms.all_programs")}</option>
            ${programs.map(([harness]) => html`<option value=${harness}>${PROGRAMS[harness] ?? harness}</option>`)}</select>
          <button onClick=${() => { setError(null); setView({ create: "" }); }}>${t("rooms.create")}</button></div>
        ${errors.map((line) => html`<p class="error" role="alert">${line}</p>`)}
        ${note && html`<p class="note" role="status">${note}</p>`}
        ${found}
        ${places.length > 0 && html`<h3>${t("rooms.outside")}</h3><p class="note">${t("rooms.outside_hint")}</p>${places}`}
        ${!found.length && !places.length && html`<p class="note">${t("rooms.none")}</p>`}
      </section>
      <section class="view" aria-label=${chosen?.title ?? t("rooms.create")}>
        ${view.create !== undefined ? html`<${NewRoom} key=${view.create} path=${view.create} folders=${outside.map((group) => group.path)} onBack=${() => setView({})} onDone=${(path) => { setView({}); setNote(t("rooms.opening", { room: baseName(path) })); }} />`
          : chosen ? html`<header><button class="back" onClick=${() => setView({})}>${t("rooms.back")}</button><div><h3>${chosen.title}</h3><span>${describe(chosen)}</span></div></header>
            <div class="actions">${!chosen.lost && html`<button class="primary" aria-expanded=${!!view.importing} onClick=${() => setView({ ...view, importing: !view.importing })}>${t("rooms.import")}</button>`}
              <button onClick=${() => rename(chosen)}>${t("rooms.rename")}</button>
              ${chosen.left === false && html`<button class="danger" onClick=${() => clear(chosen)}>${t("rooms.clear")}</button>`}<button class="danger" onClick=${() => removeOne(chosen)}>${t("rooms.delete")}</button></div>
            ${view.importing && html`<${ImportForm} key=${keyOf(chosen.source)} row=${chosen} rooms=${rooms.filter((room) => room.exists)} onNew=${(room) => addTo(room, chosen.source)}
              onSent=${(room) => { setView({ chat: chosen.source }); if (!room.current) setNote(t("rooms.opening", { room: baseName(room.path) })); }} />`}
            ${chosen.lost ? html`<p class="note">${t("chats.lost_hint", { program: PROGRAMS[chosen.harness] ?? chosen.harness })}</p>` : html`<${Kept} source=${chosen.source} />`}`
          : html`<p class="empty">${t("rooms.choose")}</p>`}
      </section>
    </div><//>`;
}

/** What was said in a chat, only to read. */
function Kept({ source }) {
  const log = useRef(), kept = store.dialog, mine = kept && keyOf(kept.source) === keyOf(source);
  useEffect(() => { if (mine) log.current.scrollTop = log.current.scrollHeight; }, [kept]);
  // The same objects as long as the chat is the same, so that nothing is drawn twice.
  if (mine) kept.records ??= kept.entries.map(({ at, entry }, seq) => ({ seq, at, entry, agent: source.agent ?? "" }));
  return html`<div class="log" ref=${log}>
    ${!mine && html`<p class="note" role="status">${t("rooms.reading")}</p>`}
    ${mine && kept.error && html`<p class="error" role="alert">${kept.error}</p>`}
    ${mine && !kept.error && !kept.records.length && html`<p class="note">${t("rooms.silent")}</p>`}
    ${mine && kept.older > 0 && html`<p class="note">${t("rooms.older", { count: kept.older })}</p>`}
    ${mine && kept.records.map((record) => html`<div class="entry" key=${record.seq}><${Entry} record=${record} lang=${language()} /></div>`)}</div>`;
}

/** Into which room a chat goes, and to whom there. */
function ImportForm({ row, rooms, onNew, onSent }) {
  const [path, setPath] = useState((rooms.find((room) => room.current) ?? rooms[0])?.path), [agent, setAgent] = useState(""), [error, setError] = useState(null);
  const room = rooms.find((it) => it.path === path);
  if (!room) return null;
  // Nobody needs to be told what they said themselves.
  const agents = room.columns.filter((c) => c.harness && !c.helps && !(row.source.kind === "column" && row.source.room === path && row.source.agent === c.agent));
  const submit = async (e) => {
    e.preventDefault();
    if (!agent) return onNew(room);
    const failed = await send({ type: "import_chat", room: room.path, agent, source: row.source });
    if (failed) setError(failed); else onSent(room);
  };
  return html`<form class="stack hint" onSubmit=${submit}><div class="pair">
      <label>${t("rooms.import_room")} <select value=${path} onChange=${(e) => { setPath(e.target.value); setAgent(""); }}>${rooms.map((it) => html`<option value=${it.path}>${it.current ? t("rooms.current") : baseName(it.path)}</option>`)}</select></label>
      <label>${t("rooms.import_for")} <select value=${agent} onChange=${(e) => setAgent(e.target.value)}><option value="">${t("rooms.import_new")}</option>
        ${agents.map((c) => html`<option value=${c.agent}>${t("rooms.import_agent", { name: c.agent })}</option>`)}</select></label></div>
    <small>${t(agent ? "rooms.import_agent_hint" : "add.source_hint")}</small>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    <div class="actions"><button class="primary">${t(agent ? "rooms.import" : "rooms.import_choose")}</button></div></form>`;
}

/** Every room belongs to a folder. `folders`: those in which the programs were already running. */
function NewRoom({ path: start, folders, onBack, onDone }) {
  const programs = store.templates.filter((it) => it.base_url === null);
  const [path, setPath] = useState(start), [create, setCreate] = useState(false), [error, setError] = useState(null);
  const [agents, setAgents] = useState(programs.filter((it) => ["claude", "codex"].includes(it.id) && !it.missing).map((it) => it.harness));
  const submit = async (e) => {
    e.preventDefault();
    const failed = await goTo({ type: "open_room", path, create, agents });
    if (failed) setError(failed); else onDone(path);
  };
  return html`<header><button class="back" onClick=${onBack}>${t("rooms.back")}</button><div><h3>${t("rooms.create")}</h3></div></header>
    <form class="stack" onSubmit=${submit}><p class="note">${t("rooms.create_hint")}</p>
      <label>${t("rooms.path")} <input required autofocus class="mono" list="folders" value=${path} onInput=${(e) => setPath(e.target.value)} placeholder=${t("rooms.path_example")} /></label>
      <datalist id="folders">${folders.map((folder) => html`<option value=${folder} />`)}</datalist>
      <label class="check"><input type="checkbox" checked=${create} onChange=${(e) => setCreate(e.target.checked)} /> ${t("rooms.create_folder")}</label>
      <fieldset><legend>${t("rooms.models")}</legend>${programs.map((it) => html`<label class="check" title=${it.missing}><input type="checkbox" disabled=${!!it.missing} checked=${agents.includes(it.harness)}
        onChange=${(e) => setAgents(e.target.checked ? [...agents, it.harness] : agents.filter((a) => a !== it.harness))} /> ${it.label}</label>`)}</fieldset>
      ${error && html`<p class="error" role="alert">${error}</p>`}
      <div class="actions"><button class="primary" disabled=${!agents.length}>${t("rooms.create_submit")}</button></div></form>`;
}

// ---- Window ------------------------------------------------------------------------------------

const MIN_WIDTH = 360;
const NARROW = 720;

/** Grid in which even a shorter last row fills the whole width. */
function layout(count, width) {
  const wanted = count <= 3 ? count : count === 4 ? 2 : count <= 6 ? 3 : 4;
  const cols = Math.max(1, Math.min(wanted, Math.floor(width / MIN_WIDTH)));
  const last = count % cols || cols;
  return { cols, tracks: cols * last, span: (i) => i < count - last ? last : cols };
}

function jumpTo(seq) {
  const entry = document.getElementById(`e${seq}`);
  entry?.scrollIntoView({ block: "center" });
  (entry?.querySelector(".approval.open") ?? entry)?.focus({ preventScroll: true });
}

const MODES = ["system", "light", "dark"];
const THEMES = ["konklave", "slate", "paper", "contrast"];

const PROGRAMS = { claude: "Claude Code", codex: "Codex", antigravity: "Antigravity", opencode: "opencode", abacus: "Abacus CLI", vscode: "VS Code", sim: "Sim" };
// Programs that also work without an account.
const ACCOUNT_OPTIONAL = ["opencode"];

/** Applies at once, otherwise the first of two quick clicks would be lost. Returns the error message or null. */
async function saveSettings(change) {
  const before = store.state.settings;
  store.state.settings = { ...before, ...change };
  changed();
  const failed = await send({ type: "set_settings", settings: store.state.settings });
  if (failed) { store.state.settings = before; changed(); }
  return failed;
}

/** A QR code as one path, dark on light in every theme, so that every camera can read it. */
function QrCode({ lines, label }) {
  const edge = 4, size = lines.length + 2 * edge;
  const path = lines.map((line, y) => [...line].map((dot, x) => dot === "1" ? `M${x + edge} ${y + edge}h1v1h-1z` : "").join("")).join("");
  return html`<svg class="qr" viewBox=${`0 0 ${size} ${size}`} role="img" aria-label=${label} shape-rendering="crispEdges"><rect width=${size} height=${size} fill="#fff" /><path d=${path} fill="#000" /></svg>`;
}

/** The way in for the app on a phone. Applies to all rooms, like the other settings. */
function Sharing({ onError }) {
  const { sharing } = store.state;
  const [form, setForm] = useState(null), [copied, setCopied] = useState(false), [, tick] = useState(0);
  // A code disappears once it has been used or is too old.
  const known = useRef(null), devices = JSON.stringify(sharing?.devices.map((d) => [d.id, d.paired_at]));
  useEffect(() => {
    if (known.current !== null && known.current !== devices) { store.pairing = null; changed(); }
    known.current = devices;
  }, [devices]);
  useEffect(() => {
    if (!store.pairing) return;
    const timer = setTimeout(() => { store.pairing = null; tick((n) => n + 1); }, Math.max(store.pairing.until - Date.now(), 0));
    return () => clearTimeout(timer);
  }, [store.pairing]);
  useEffect(() => () => { store.pairing = null; }, []);
  if (!sharing) return null;
  const { on, port, address, public: outside } = { ...sharing, ...form };
  const save = async (change) => {
    const next = { on, port: Number(port), address, public: outside, ...change };
    const failed = await send({ type: "set_sharing", ...next });
    onError(failed);
    // What was refused stays in the fields, to be corrected.
    setForm(failed ? { ...next, on: sharing.on } : null);
    if (!failed) store.pairing = null;
  };
  const field = (key) => ({ value: { port, address, public: outside }[key], onInput: (e) => setForm({ ...form, [key]: e.target.value }), onChange: (e) => e.target.reportValidity() && save({}) });
  const code = store.pairing, listed = ["0.0.0.0", "::", ...sharing.addresses];
  return html`<section class="reach sharing"><h3>${t("sharing")}</h3><p class="note">${t("sharing.intro")}</p>
    <label class="check"><input type="checkbox" checked=${sharing.on} onChange=${(e) => save({ on: e.target.checked })} /><span>${t("sharing.on")}<small>${t("sharing.on_hint")}</small></span></label>
    <div class="pair"><label>${t("sharing.address")} <input list="own-addresses" required ...${field("address")} /><datalist id="own-addresses">${listed.map((it) => html`<option value=${it}>${["0.0.0.0", "::"].includes(it) ? t("sharing.all") : ""}</option>`)}</datalist></label>
      <label>${t("sharing.port")} <input type="number" required min="1024" max="65535" ...${field("port")} /></label></div>
    <label>${t("sharing.public")} <input ...${field("public")} placeholder="home.example.org" /><small>${t("sharing.public_hint")}</small></label>
    ${sharing.on && sharing.error && html`<p class="error" role="alert">${sharing.error}</p>`}
    ${sharing.on && !sharing.error && html`
      ${code ? html`<div class="pairing"><${QrCode} lines=${code.code} label=${t("sharing.code")} /><div><p>${t("sharing.scan", { time: formatTime(code.until) })}</p>
          <button onClick=${async () => { await copyText(code.link); setCopied(true); setTimeout(() => setCopied(false), 1500); }}>${t(copied ? "copied" : "sharing.copy_link")}</button></div></div>`
        : html`<div class="actions"><button onClick=${async () => onError(await send({ type: "invite_device" }))}>${t("sharing.pair")}</button></div>`}`}
    ${sharing.devices.length > 0 && html`<ul class="servers">${sharing.devices.map((d) => html`<li key=${d.id}><div><b>${d.name}</b><p>${t("sharing.seen", { time: `${formatDay(d.seen_at)}, ${formatTime(d.seen_at)}` })}</p></div>
      <button class="danger" onClick=${async () => confirm(t("sharing.remove_confirm", { name: d.name })) && onError(await send({ type: "remove_device", id: d.id }))}>${t("remove")}</button></li>`)}</ul>`}</section>`;
}

/** The way in for ordinary browsers, also on other computers. Applies to all rooms. */
function BrowserAccess({ onError }) {
  const { browser } = store.state;
  const [form, setForm] = useState(null), [login, setLogin] = useState(null), [saved, setSaved] = useState(false);
  if (!browser) return null;
  const { on, address, port, names } = { ...browser, ...form };
  const { user, password } = { user: browser.user ?? "", password: "", ...login };
  const save = async (change) => {
    const next = { on, address, port: Number(port), names, ...change };
    // Whoever sits at another computer may cut themselves off.
    const moves = next.on !== browser.on || next.address !== browser.address || next.port !== browser.port;
    if (IN_BROWSER && moves && !confirm(t("browser.move_confirm"))) return setForm(null);
    const failed = await send({ type: "set_browser", ...next });
    onError(failed);
    setForm(failed ? { ...next, on: browser.on } : null);
    if (!failed && IN_BROWSER && next.on && next.port !== browser.port) setTimeout(() => { location.port = next.port; }, 1500);
  };
  const saveLogin = async (e) => {
    e.preventDefault();
    const failed = await send({ type: "set_browser_login", user, password });
    onError(failed);
    if (!failed) { setLogin(null); setSaved(true); setTimeout(() => setSaved(false), 2500); }
  };
  const field = (key) => ({ value: { port, names }[key], onInput: (e) => setForm({ ...form, [key]: e.target.value }), onChange: (e) => e.target.reportValidity() && save({}) });
  const places = [...new Set(["0.0.0.0", "127.0.0.1", ...browser.addresses, address])];
  const named = (it) => it === "0.0.0.0" ? t("browser.all") : it === "127.0.0.1" ? t("browser.here") : it;
  return html`<section class="reach sharing"><h3>${t("browser")}</h3><p class="note">${t("browser.intro")}</p>
    <label class="check"><input type="checkbox" checked=${browser.on} onChange=${(e) => { const { target } = e; save({ on: target.checked }).then(() => { target.checked = store.state.browser.on; }); }} /><span>${t("browser.on")}<small>${t("browser.on_hint")}</small></span></label>
    <div class="pair"><label>${t("browser.address")} <select value=${address} onChange=${(e) => save({ address: e.target.value })}>${places.map((it) => html`<option value=${it}>${named(it)}</option>`)}</select></label>
      <label>${t("browser.port")} <input type="number" required min="1024" max="65535" ...${field("port")} /></label></div>
    <label>${t("browser.names")} <input ...${field("names")} placeholder="konklave.example.org" /><small>${t("browser.names_hint")}</small></label>
    <form class="stack" onSubmit=${saveLogin}><div class="pair">
      <label>${t("browser.user")} <input value=${user} autocomplete="username" autocapitalize="none" onInput=${(e) => setLogin({ user: e.target.value, password })} /></label>
      <label>${t("browser.password")} <input type="password" value=${password} autocomplete="new-password" placeholder=${browser.user && user ? t("browser.password_kept") : ""} onInput=${(e) => setLogin({ user, password: e.target.value })} /></label></div>
      <small>${t("browser.login_hint")}</small>
      <div class="actions"><button disabled=${!login}>${t(saved ? "browser.login_saved" : "browser.login_save")}</button>
        ${IN_BROWSER && browser.user && html`<button type="button" onClick=${async () => { await fetch("/logout", { method: "POST" }); location.replace("/login"); }}>${t("browser.sign_out")}</button>`}</div></form>
    ${browser.open && html`<p class="error" role="alert">${t("browser.open")}</p>`}
    ${browser.on && (browser.error ? html`<p class="error" role="alert">${browser.error}</p>`
      : html`<p class="note">${t("browser.reach")} ${browser.urls.map((url) => html`<a href=${url} target="_blank" rel="noreferrer">${url}</a> `)}</p>`)}</section>`;
}

function Settings({ onClose }) {
  const { settings, system_language: system } = store.state;
  const [error, setError] = useState(null), [wakes, setWakes] = useState(settings.max_wakes ?? 30), [depth, setDepth] = useState(settings.max_depth ?? 8);
  const simulated = store.state.agents.some((a) => a.harness === "sim");
  useEffect(() => { send({ type: "check_accounts" }).then(setError); }, []);
  const save = async (change) => setError(await saveSettings(change));
  const saveWakes = (e) => e.target.reportValidity() && Number(wakes) !== settings.max_wakes && save({ max_wakes: Number(wakes) });
  const saveDepth = (e) => e.target.reportValidity() && Number(depth) !== settings.max_depth && save({ max_depth: Number(depth) });
  const Options = (key, values, sample) => values.map((value) => html`<label class="option">
    <input type="radio" name=${key} checked=${settings[key] === value} onChange=${() => save({ [key]: value })} />
    ${sample && html`<span class="swatch" data-theme=${value} aria-hidden="true"><i></i><i></i></span>`}${t(`${key}.${value}`)}</label>`);
  const Language = (key, values) => html`<label>${t(`settings.${key}`)} <select value=${settings[key]} onChange=${(e) => save({ [key]: e.target.value })}>
    ${values.map((value) => html`<option value=${value}>${LANGUAGE_NAMES[value]}</option>`)}</select><small>${t(`settings.${key}_hint`)}</small></label>`;
  return html`<${Dialog} title=${t("settings")} onClose=${onClose}>
    <p class="note">${t("settings.intro")}</p>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    <div class="stack">
      <section class="reach"><h3>${t("accounts")}</h3><p class="note">${t("accounts.intro")}</p>
        ${["claude", "codex", "antigravity", "opencode", "abacus", ...simulated ? ["sim"] : []].map((harness) => html`<${Account} key=${harness} harness=${harness} />`)}</section>
      <section class="reach"><h3>${t("settings.appearance")}</h3>
        <div class="modes" role="radiogroup" aria-label=${t("settings.mode")}>${Options("mode", MODES)}</div>
        <div class="themes" role="radiogroup" aria-label=${t("settings.theme")}>${Options("theme", THEMES, true)}</div></section>
      <section class="reach"><h3>${t("settings.languages")}</h3>
        <label>${t("settings.language")} <select value=${settings.language ?? ""} onChange=${(e) => save({ language: e.target.value || null })}>
          <option value="">${t("settings.language_system", { name: LANGUAGE_NAMES[system] })}</option>
          ${Object.entries(LANGUAGE_NAMES).map(([value, name]) => html`<option value=${value}>${name}</option>`)}</select></label>
        ${Language("prompt_language", PROMPT_LANGUAGES)}
        ${Language("reply_language", REPLY_LANGUAGES)}</section>
      <section class="reach"><h3>${t("settings.teamwork")}</h3>
        <label class="check"><input type="checkbox" checked=${settings.max_wakes !== null} onChange=${(e) => save({ max_wakes: e.target.checked ? Number(wakes) || 30 : null })} />
          <span>${t("settings.limit_wakes")}<small>${t("settings.limit_wakes_hint")}</small></span></label>
        ${settings.max_wakes !== null && html`<label>${t("settings.wakes")} <input type="number" required min="1" max="500" value=${wakes} onInput=${(e) => setWakes(e.target.value)} onChange=${saveWakes} />
          <small>${t("settings.wakes_hint")}</small></label>`}
        <label class="check"><input type="checkbox" checked=${settings.max_depth !== null} onChange=${(e) => save({ max_depth: e.target.checked ? Number(depth) || 8 : null })} />
          <span>${t("settings.limit_depth")}<small>${t("settings.limit_depth_hint")}</small></span></label>
        ${settings.max_depth !== null && html`<label>${t("settings.depth")} <input type="number" required min="1" max="100" value=${depth} onInput=${(e) => setDepth(e.target.value)} onChange=${saveDepth} />
          <small>${t("settings.depth_hint")}</small></label>`}
        <label>${t("settings.new_access")} <select value=${settings.new_access} onChange=${(e) => save({ new_access: e.target.value })}>${accessOptions()}</select>
          <small>${t("settings.new_access_hint")}</small></label>
        <label>${t("settings.posting")} <select value=${settings.posting} onChange=${(e) => save({ posting: e.target.value })}>${postingOptions()}</select>
          <small>${t("settings.posting_hint")}</small></label>
        <label class="check"><input type="checkbox" checked=${settings.quota_resume} onChange=${(e) => save({ quota_resume: e.target.checked })} />
          <span>${t("settings.quota_resume")}<small>${t("settings.quota_resume_hint")}</small></span></label></section>
      <${BrowserAccess} onError=${setError} />
      <${Sharing} onError=${setError} />
      <section class="reach"><h3>${t("settings.operation")}</h3>
        <label class="check"><input type="checkbox" checked=${store.state.autostart} onChange=${async ({ target }) => { const failed = await send({ type: "set_autostart", on: target.checked }); if (failed) target.checked = !target.checked; setError(failed); }} />
          <span>${t("settings.autostart")}<small>${t("settings.autostart_hint")}</small></span></label>
        <label class="check"><button onClick=${() => send({ type: "restart" })}>${t("settings.restart")}</button>
          <span><small>${t("settings.restart_hint")}</small></span></label>
        <label class="check"><button onClick=${() => send({ type: "quit" })}>${t("settings.quit")}</button>
          <span><small>${t("settings.quit_hint")}</small></span></label></section>
      <section class="reach"><h3>${t("settings.about")}</h3>
        <dl class="facts"><dt>${t("settings.version")}</dt><dd>${store.version}</dd><dt>${t("settings.project")}</dt><dd>${store.state.project}</dd>
          <dt>${t("settings.data")}</dt><dd>${store.dataDir}</dd></dl>
        <label class="check"><input type="checkbox" checked=${settings.auto_update} onChange=${(e) => save({ auto_update: e.target.checked })} />
          <span>${t("settings.auto_update")}<small>${t("settings.auto_update_hint")}</small></span></label>
        <label class="check"><button disabled=${store.state.update?.status === "checking"} onClick=${() => send({ type: "check_update" })}>${t("settings.check_update")}</button>
          <span><small>${store.state.update?.text}</small></span></label>
        ${store.state.update?.status === "newer" && html`<label class="check"><button onClick=${() => send({ type: "restart", update: true })}>${t("settings.install_update")}</button>
          <span><small>${t("settings.install_update_hint")}</small></span></label>`}</section>
    </div><//>`;
}

function App() {
  const [, tick] = useState(0);
  // A click anywhere else closes an open menu.
  useEffect(() => {
    const outside = (e) => document.querySelectorAll("details.menu[open]").forEach((menu) => { if (!menu.contains(e.target)) menu.removeAttribute("open"); });
    document.addEventListener("pointerdown", outside, true);
    return () => document.removeEventListener("pointerdown", outside, true);
  }, []);
  // Escape closes an open menu, otherwise it takes the cursor out of a field. In a dialog the key keeps its meaning
  // and closes the dialog.
  useEffect(() => {
    const leave = (e) => {
      const el = document.activeElement;
      if (e.key !== "Escape" || e.isComposing || document.querySelector("dialog[open]")) return;
      const menus = document.querySelectorAll("details.menu[open]");
      if (menus.length) return menus.forEach((menu) => menu.removeAttribute("open"));
      if (el?.matches("textarea, input")) el.blur();
    };
    document.addEventListener("keydown", leave);
    return () => document.removeEventListener("keydown", leave);
  }, []);
  // A menu is never taller than the room between its button and the edge of the area it lies in: the one with the
  // columns, otherwise the window. A taller one would make that area scroll and tear the layout apart.
  useEffect(() => {
    const fit = (menu) => {
      const at = menu.querySelector("summary").getBoundingClientRect();
      const edge = menu.closest(".grid")?.getBoundingClientRect().bottom ?? innerHeight;
      const room = menu.matches(".up") ? at.top : edge - at.bottom;
      menu.querySelector(":scope > div").style.maxHeight = `${Math.max(room - 8, 96)}px`;
    };
    const opened = (e) => { if (e.target.matches?.("details.menu[open]")) fit(e.target); };
    const resized = () => document.querySelectorAll("details.menu[open]").forEach(fit);
    document.addEventListener("toggle", opened, true);
    addEventListener("resize", resized);
    return () => { document.removeEventListener("toggle", opened, true); removeEventListener("resize", resized); };
  }, []);
  const [dialog, setDialog] = useState(null), [about, setAbout] = useState({}), [focus, setFocus] = useState(null);
  const [barError, setBarError] = useState(null), [jump, setJump] = useState(null);
  // Who gets a message to several models. Without a choice of the human: everyone who is nobody's sub-agent.
  const [picked, setPicked] = useState(null);
  const [width, setWidth] = useState(innerWidth), area = useRef(), menu = useRef();
  redraw = () => tick((n) => n + 1);
  useEffect(() => {
    if (!area.current) return;
    const observer = new ResizeObserver(([e]) => setWidth(e.contentRect.width));
    observer.observe(area.current);
    return () => observer.disconnect();
  }, [!!store.state]);
  const openDialog = (name, about = {}) => { setAbout(about); setDialog(name); };
  // A chat that was imported into this room appears in its column.
  useEffect(() => {
    if (!store.imported) return;
    if (store.imported.error) setBarError(store.imported.error); else setDialog((current) => current === "rooms" ? null : current);
    store.imported = null;
  }, [store.imported]);
  // Only after drawing, because the jump can bring a hidden column back.
  useEffect(() => { if (jump) { jumpTo(jump.seq); setJump(null); } }, [jump]);

  if (store.denied) return html`<main class="gate"><h1>${t("gate.denied")}</h1><p>${t("gate.denied_hint")}</p></main>`;
  if (!store.state) return html`<main class="gate"><p>${t("gate.connecting")}</p></main>`;

  const { agents, halted, exhausted, project, writer, settings, lent_to: lentTo, indexing } = store.state;
  const giveWrite = async (e) => {
    const field = e.target, failed = await send({ type: "set_writer", agent: field.value || null });
    if (failed) field.value = writer ?? "";
    setBarError(failed);
  };
  const mains = agents.filter((a) => a.status !== "down" && !Object.values(a.relations).includes("lead")).map((a) => a.name);
  const chosen = agents.map((a) => a.name).filter((name) => (picked ?? mains).includes(name));
  const toggle = (name) => setPicked(chosen.includes(name) ? chosen.filter((n) => n !== name) : [...chosen, name]);
  const goTo = (record) => { if (focus && focus !== (find(record.agent)?.helps ?? record.agent)) setFocus(null); setJump(record); };
  const shown = agents.some((a) => a.name === focus) ? agents.filter((a) => a.name === focus) : agents;
  const grid = layout(shown.length, width);
  // `before`: the column it should stand in front of, without one at the end.
  const reorder = (agent, before) => {
    const names = agents.map((a) => a.name), rest = names.filter((n) => n !== agent);
    const next = before ? rest.toSpliced(rest.indexOf(before), 0, agent) : [...rest, agent];
    if (names.includes(agent) && next.join() !== names.join()) send({ type: "move_agent", agent, before: before ?? null }).then(setBarError);
  };
  const placeOf = (agent) => {
    const names = agents.map((a) => a.name), at = names.indexOf(agent.name);
    return {
      movable: shown.length > 1, stacked: grid.cols === 1, first: at === 0, last: at === names.length - 1,
      move: (from, side) => {
        const rest = names.filter((n) => n !== from), to = rest.indexOf(agent.name) + (side === "after" ? 1 : 0);
        reorder(from, rest[to] ?? null);
      },
      // One step towards the front or the back.
      shift: (by) => reorder(agent.name, by < 0 ? names[at - 1] : names[at + 2] ?? null),
    };
  };
  const records = [...store.records.values()].flat();
  // What a model decides in place of the human does not call for them.
  const open = records.filter((r) => isOpen(r.entry) && !r.entry.to && find(r.agent)).sort((a, b) => a.seq - b.seq);
  const asked = records.filter((r) => forHuman(r.entry)).sort((a, b) => a.seq - b.seq);
  const deciding = panelOpen(), side = settings.decider_side;
  const working = (a) => ["working", "waiting_agent", "waiting_approval"].includes(a.status);
  // Beside the panel the buttons would take three lines before the window counts as narrow.
  const narrow = deciding && beside() ? innerWidth - PANEL_WIDTH < 900 : innerWidth < NARROW;
  const show = (what) => () => { menu.current?.removeAttribute("open"); what(); };
  // The close event arrives late and must not close a dialog that was opened in the meantime.
  const closed = (name) => () => setDialog((current) => current === name ? null : current);
  Object.assign(document.documentElement.dataset, { mode: settings.mode === "system" ? store.state.system_mode : settings.mode, theme: settings.theme });
  document.title = open.length + asked.length ? `(${open.length + asked.length}) Konklave` : "Konklave";

  const actions = html`
    <button onClick=${show(() => openDialog("add"))}>${t("add")}</button>
    <button onClick=${show(() => setDialog("servers"))}>${t("servers")}</button>
    <button onClick=${show(() => openDialog("roles"))}>${t("roles")}</button>
    <button onClick=${show(() => setDialog("relations"))}>${t("relations")}</button>
    <button onClick=${show(() => setDialog("machine"))}>${t("machine")}</button>
    <button onClick=${show(() => openDialog("rooms"))}>${t("rooms")}</button>
    <button onClick=${show(() => setDialog("settings"))}>${t("settings")}</button>
    ${!deciding && !beside() && html`<button onClick=${show(() => setPanel(true))}>${t("decider")}</button>`}`;
  const borrower = lentTo && find(lentTo);
  return html`<div class=${`shell ${side}`}><div class="work">
    <header class="bar">
      <h1>Konklave</h1><span class="project" title=${project}>${project.split(/[\\/]/).at(-1)}</span>
      ${indexing?.reading.length > 0 && html`<${Reading} indexing=${indexing} />`}
      ${open.length > 0 && html`<button class="badge" onClick=${() => goTo(open[0])}>▲ ${counted("open", open.length)}</button>`}
      ${asked.length > 0 && !beside() && html`<button class="badge" onClick=${() => showDecision(asked[0].entry.id)}>◆ ${counted("decisions", asked.length)}</button>`}
      ${lentTo ? html`<span class="writer">${rich("writer.borrowed", { borrower: html`<${Name} name=${lentTo} />`, owner: writer })}
          <button disabled=${borrower && working(borrower)} title=${borrower && working(borrower) ? t("writer.busy", { name: lentTo }) : null}
            onClick=${() => send({ type: "set_writer", agent: writer }).then(setBarError)}>${t("writer.take_back")}</button></span>`
        : html`<label class="writer">${t("writer")} <select value=${writer ?? ""} onChange=${giveWrite}>
          ${agents.map((a) => html`<option value=${a.name} disabled=${a.access === "read"}>${t("writer.only", { name: a.name })}</option>`)}
          <option value="">${t("writer.everyone")}</option></select></label>`}
      ${narrow ? html`<details class="menu" ref=${menu}><summary aria-label=${t("room.menu")}>⋯</summary><div>${actions}</div></details>` : actions}
      <span class="stop">${halted || exhausted ? html`<button class="primary" onClick=${() => send({ type: "resume", agent: null })}>${t("room.resume")}</button>`
        : html`<button class="danger" disabled=${!agents.some(working)} onClick=${() => send({ type: "stop", agent: null })}>${t("room.stop")}</button>`}</span>
    </header>
    ${barError && html`<p class="banner" role="alert">${barError} <button onClick=${() => setBarError(null)}>${t("hide")}</button></p>`}
    ${!store.connected && html`<p class="banner" role="alert">${t("hub.retrying")}</p>`}
    ${halted && html`<p class="banner">${t("room.halted")}</p>`}
    ${exhausted > 0 && !halted && html`<p class="banner">${t("room.exhausted", { limit: settings.max_wakes })} <button onClick=${() => send({ type: "resume", agent: null })}>${t("room.resume")}</button></p>`}
    ${store.state.resources.filter((claim) => !claim.owner).map((claim) => html`<p class="banner" key=${claim.id}>${t(claim.granted ? "machine.yours" : "machine.yours_waiting", { resource: claim.resource })}
      <button onClick=${() => send({ type: "release_resource", id: claim.id }).then(setBarError)}>${t("machine.release")}</button></p>`)}
    <div class="room">
      <main class="grid" ref=${area} style=${{ gridTemplateColumns: `repeat(${grid.tracks}, minmax(0, 1fr))` }}>
        ${shown.length === 0 && html`<div class="empty"><b>${t("room.empty")}</b><button class="primary" onClick=${() => openDialog("add")}>${t("add")}</button></div>`}
        ${shown.map((agent, i) => html`<${Pane} key=${agent.name} agent=${agent} span=${grid.span(i)} place=${placeOf(agent)}
          focused=${focus === agent.name} onFocus=${() => setFocus(focus === agent.name ? null : agent.name)} openDialog=${openDialog} />`)}
      </main>
    </div>
    ${agents.length > 1 && html`<${Round} chosen=${chosen} changed=${picked !== null} onToggle=${toggle} onReset=${() => setPicked(null)} />`}
    </div>
    ${deciding ? html`<${Decider} side=${side} />` : beside() && html`<button class=${`edge ${asked.length ? "calls" : ""}`} onClick=${() => setPanel(true)}>
      <span>${asked.length ? `◆ ${counted("decisions", asked.length)}` : t("decider")}</span></button>`}</div>
    ${dialog === "roles" && html`<${Roles} ...${about} onClose=${closed("roles")} />`}
    ${dialog === "relations" && html`<${Relations} onClose=${closed("relations")} />`}
    ${dialog === "add" && html`<${AddAgent} ...${about} onClose=${closed("add")} />`}
    ${dialog === "servers" && html`<${Servers} onClose=${closed("servers")} />`}
    ${dialog === "machine" && html`<${Machine} onClose=${closed("machine")} />`}
    ${dialog === "rooms" && html`<${Rooms} ...${about} onAdd=${(about) => openDialog("add", about)} onClose=${closed("rooms")} />`}
    ${dialog === "settings" && html`<${Settings} onClose=${closed("settings")} />`}
    ${store.diff && html`<${Diff} key=${store.diff.id} ...${store.diff} onClose=${() => { store.diff = null; changed(); }} />`}
    ${store.zoom && html`<${Dialog} title=${store.zoom.caption || t("image")} wide onClose=${() => { store.zoom = null; changed(); }}><img src=${store.zoom.url} alt=${store.zoom.caption || t("image")} /><//>`}`;
}

render(html`<${App} />`, document.getElementById("app"));
connect();
