import { html, render, Component, useState, useEffect, useRef } from "/vendor/htm-preact.js";
import { marked } from "/vendor/marked.js";
import DOMPurify from "/vendor/purify.js";
import { LANGUAGE_NAMES, counted, formatAmount, formatDay, formatTime, known, language, rich, setLanguage, t } from "/texts.js";

// ---- Connection and state ----------------------------------------------------------------------

const store = { connected: false, denied: false, state: null, records: new Map(), live: {}, replies: new Map(),
  catalogs: {}, missing: {}, chats: {}, rooms: null, dialog: null, imported: null, accounts: {}, templates: [], serverTemplates: [], zoom: null, diff: null };
let socket, nextRequest = 1, scheduled = false, redraw = () => {};

function changed() {
  if (scheduled) return;
  scheduled = true;
  requestAnimationFrame(() => { scheduled = false; redraw(); });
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
  if (location.hash) history.replaceState(null, "", "/");
  socket = new WebSocket(`ws://${location.host}/ws`);
  socket.onopen = () => socket.send(JSON.stringify(hello));
  socket.onmessage = (event) => { receive(JSON.parse(event.data)); changed(); };
  socket.onclose = () => {
    store.connected = false;
    store.replies.forEach((done) => done(t("hub.lost")));
    store.replies.clear();
    changed();
    if (!store.denied) setTimeout(connect, 1000);
  };
}

// A start without a folder opens the room that was used last: the one whose window was opened or got the focus last.
// A window that only finds its program again does not count.
const inUse = {
  known: false,
  tell() { if (store.connected) send({ type: "in_use" }); },
  first() { if (!this.known) { this.known = true; this.tell(); } },
};
addEventListener("focus", () => inUse.tell());

function receive(message) {
  switch (message.type) {
    case "denied": store.denied = true; sessionStorage.removeItem("token"); break;
    case "token": sessionStorage.token = message.token; break;
    case "snapshot":
      store.connected = true;
      inUse.first();
      store.records = new Map();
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
      for (const agent of message.state.agents) store.live[agent.name] = unrecorded(agent);
      break;
    case "catalog":
      if (message.error) store.missing[message.source] = message.error;
      else { delete store.missing[message.source]; store.catalogs[message.source] = message.models; }
      break;
    case "chats": store.chats[message.harness] = message; break;
    case "rooms": store.rooms = message; break;
    case "dialog": store.dialog = message; break;
    case "imported": store.imported = message; break;
    case "account": store.accounts[message.harness] = message.account; break;
    case "state": setState(message.state); break;
    case "templates": store.templates = message.templates; break;
    case "center": center(); break;
    // A new window takes the place of this one. A tab of an ordinary browser may not close itself and stays.
    case "close": window.close(); break;
    case "diff": store.diff = message; break;
    case "record": addRecord(message.record); break;
    case "delta": store.live[message.agent] = (store.live[message.agent] ?? "") + message.text; break;
    case "reply": store.replies.get(message.request)?.(message.error); store.replies.delete(message.request); break;
  }
}

function setState(state) {
  store.state = state;
  if (state.language !== language()) setLanguage(state.language);
}

function addRecord(record) {
  const list = store.records.get(record.agent) ?? [];
  const at = list.findLastIndex((r) => r.seq <= record.seq);
  if (at >= 0 && list[at].seq === record.seq) list[at] = record;
  else list.splice(at + 1, 0, record);
  store.records.set(record.agent, list);
  if (["message", "turn_ended"].includes(record.entry.kind)) store.live[record.agent] = "";
}

/** The running text without the messages that already exist as entries. */
function unrecorded(agent) {
  const list = store.records.get(agent.name) ?? [];
  const turn = list.at(-1)?.turn;
  return list.filter((r) => r.turn === turn && r.entry.kind === "message")
    .reduce((live, r) => live.startsWith(r.entry.text) ? live.slice(r.entry.text.length + 1) : live, agent.live);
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

// ---- Images ------------------------------------------------------------------------------------

const access = () => ({ authorization: `Bearer ${sessionStorage.token}` });
const pictures = new Map();

/** Loads an image once. An <img> alone could not send the access token along. */
function picture(id) {
  if (!pictures.has(id)) {
    pictures.set(id, fetch(`/image/${id}`, { headers: access() }).then((r) => {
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
  const answer = await fetch("/image", { method: "POST", headers: access(), body });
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
  await navigator.clipboard.writeText(button.parentElement.querySelector("code").textContent);
  button.textContent = t("copied");
  setTimeout(() => { button.textContent = t("copy"); }, 1500);
});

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

const find = (name) => store.state?.agents.find((a) => a.name === name);
const hue = (name) => find(name) ? `var(--agent-${find(name).color % 6})` : "var(--muted)";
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
    return html`<details class="approval"><summary>${t("with_reason", { text: t(entry.expired ? "approval.expired" : entry.allowed ? "approval.allowed" : "approval.denied"), reason: what })}</summary><pre>${entry.detail}</pre></details>`;
  }
  return html`<section class="approval open" tabindex="-1" aria-label=${t("approval.label", { name: agent })}>
    <header>${rich("approval.ask", { what, name: html`<${Name} name=${agent} />` })}</header>
    <pre>${entry.detail}</pre>
    ${entry.on_behalf_of && html`<p>${rich("approval.behalf", { name: html`<${Name} name=${entry.on_behalf_of} />` })}</p>`}
    ${entry.without_write && html`<p class="exception"><b>${t("approval.exception")}</b> ${t("approval.exception_text", { name: agent })}</p>`}
    <div class="actions">
      <button onClick=${() => answer(true)}>${t("approval.allow")}</button>
      <button onClick=${() => answer(false)}>${t("approval.deny")}</button></div>
    ${error && html`<p class="error" role="alert">${error}</p>`}
  </section>`;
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
  return html`<section class="changes open" aria-label=${t("changes.title", { id: entry.request })}>
    <header>${rich("changes.by", { name: html`<${Name} name=${agent} />` })}</header>
    <p>${rich("changes.hint", { client: html`<${Name} name=${entry.client} />` })}</p>${files}
    <div class="actions"><button class="primary" disabled=${busy} onClick=${() => run({ type: "settle_changes", accept: true })}>${t("changes.apply")}</button>${diff}
      <button class="danger" disabled=${busy} onClick=${() => confirm(t("changes.discard_confirm")) && run({ type: "settle_changes", accept: false })}>${t("changes.discard")}</button></div>${failed}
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
function ModelChoice({ source, choice, actual, pending, onChange }) {
  const models = [...store.catalogs[source] ?? []].sort((a, b) => byName(a.name, b.name));
  const current = modelIn(source, choice.model ?? actual?.model);
  const efforts = current?.efforts ?? [];
  const pickModel = (e) => {
    const field = e.target;
    let model = field.value || null;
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

function Usage({ agent }) {
  const reset = (at) => at - Date.now() < 864e5 ? t("usage.at", { time: formatTime(at) }) : t("usage.on", { time: formatDay(at) });
  const rows = agent.limits.map((l) => [quotaName(l), l.used_percent, l.resets_at, "usage.used"]);
  if (agent.context_percent !== null) rows.unshift([t("context"), agent.context_percent, null, "usage.full"]);
  const { input, cached, output } = agent.tokens, total = input + cached + output;
  if (!rows.length && !total) return null;
  const parts = { input: formatAmount(input), cached: formatAmount(cached), output: formatAmount(output) };
  return html`<dl class="usage">${total > 0 && html`<div><dt>${t("tokens")}</dt><dd>${t("tokens.total", { total: formatAmount(total) })}</dd>
    <small>${t("tokens.parts", parts)}</small></div>`}${rows.map(([label, percent, at, used]) => html`<div><dt>${label}</dt>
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

function roleText(agent) {
  const by = (kind) => Object.entries(agent.relations).filter(([, r]) => r === kind).map(([n]) => n);
  return ["sub", "lead", "co"].filter((kind) => by(kind).length)
    .map((kind) => t(`role.${kind}`, { names: by(kind).join(", ") })).join(" · ") || t("role.none");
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

function Pane({ agent, span, focused, onFocus, openDialog }) {
  const records = store.records.get(agent.name) ?? [];
  const live = store.live[agent.name] ?? "";
  const log = useRef(), stick = useRef(true), menu = useRef(), composer = useRef({});
  const [error, setError] = useState(null), [dropping, setDropping] = useState(false);
  const lastTop = useRef(0);
  const toEnd = () => { if (stick.current) log.current.scrollTop = log.current.scrollHeight; };
  // Only someone who scrolls up stays in place. When the history grows, the browser reports a scroll as well.
  const onScroll = ({ currentTarget: el }) => {
    if (el.scrollHeight - el.scrollTop - el.clientHeight < 40) stick.current = true;
    else if (el.scrollTop < lastTop.current) stick.current = false;
    lastTop.current = el.scrollTop;
  };
  useEffect(toEnd);
  useEffect(() => { const o = new ResizeObserver(toEnd); o.observe(log.current); return () => o.disconnect(); }, []);
  const run = async (command) => { menu.current?.removeAttribute("open"); setError(await send(command)); };
  const open = (dialog, about) => { menu.current.removeAttribute("open"); openDialog(dialog, about); };
  const name = agent.name;
  const busy = ["working", "waiting_agent", "waiting_approval"].includes(agent.status);
  const fresh = () => confirm(t("pane.fresh_confirm", { name })) && run({ type: "restart_agent", agent: name, fresh: true });
  const warning = shortage(agent), account = store.accounts[agent.harness];
  const hasFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");

  return html`<section class=${`pane ${dropping ? "dropping" : ""}`} style=${{ "--who": hue(name), gridColumn: `span ${span}` }} aria-label=${name}
    onDragOver=${(e) => { if (hasFiles(e)) { e.preventDefault(); setDropping(true); } }} onDragLeave=${(e) => e.currentTarget.contains(e.relatedTarget) || setDropping(false)}
    onDrop=${(e) => { if (hasFiles(e)) { e.preventDefault(); setDropping(false); composer.current.add(e.dataTransfer.files); } }}>
    <header class="head" onDblClick=${(e) => e.target.closest("button, select, details, label") || onFocus()}>
      <div class="title"><${Name} name=${name} />
        ${agent.may_write ? html`<span class="tag">${t("pane.writes")}</span>` : html`<span class="reads">${t("pane.reads")}</span>`}
        ${agent.private && html`<span class="reads">${t("pane.private")}</span>`}</div>
      <div class="tools">
        ${busy && html`<button onClick=${() => run({ type: "stop", agent: name })}>${t("pane.stop")}</button>`}
        ${agent.status === "paused" && html`<button onClick=${() => run({ type: "resume", agent: store.state.halted ? null : name })}>${t("pane.resume")}</button>`}
        ${agent.status === "down" && html`<button onClick=${() => run({ type: "restart_agent", agent: name })}>${t("pane.restart")}</button><button onClick=${fresh}>${t("pane.fresh")}</button>`}
        <details class="menu" ref=${menu}>
          <summary aria-label=${t("pane.menu", { name })}>⋯</summary>
          <div>
            <${Usage} agent=${agent} />
            <label>${t("pane.access")} <select value=${agent.access} onChange=${(e) => run({ type: "set_access", agent: name, access: e.target.value })}>${accessOptions()}</select>
              <small>${accessText(agent.access, agent.harness)}</small></label>
            <label class="check"><input type="checkbox" checked=${agent.private} onChange=${(e) => run({ type: "set_private", agent: name, private: e.target.checked })} /> ${t("pane.hide")}</label>
            <div class="pair"><${Languages} agent=${agent} onChange=${(languages) => run({ type: "set_languages", agent: name, ...languages })} /></div>
            <hr />
            <button onClick=${() => open("roles")}>${t("roles")}</button>
            <button onClick=${() => open("servers")}>${t("servers")}</button>
            <button onClick=${() => open("rooms", { source: { kind: "column", room: store.state.project, agent: name } })}>${t("chats")}</button>
            <button onClick=${() => { menu.current.removeAttribute("open"); onFocus(); }}>${t(focused ? "pane.show_all" : "pane.enlarge")}</button>
            <button onClick=${() => run({ type: "restart_agent", agent: name })}>${t("pane.restart")}<small>${t("pane.restart_hint")}</small></button>
            <button onClick=${fresh}>${t("pane.fresh")}<small>${t("pane.fresh_hint", { name })}</small></button>
            <hr />
            <button class="danger" onClick=${() => confirm(t("pane.remove_confirm", { name })) && run({ type: "remove_agent", agent: name })}>${t("remove")}</button>
          </div>
        </details>
      </div>
      <${ModelChoice} source=${sourceOf(agent)} choice=${agent} actual=${agent.configured} pending=${agent.choice_pending} onChange=${(choice) => run({ type: "set_choice", agent: name, ...choice })} />
      <div class=${`status ${agent.status}`}><span class="symbol">${SYMBOLS[agent.status]}</span> ${statusText(agent)}</div>
      <div class="role">${roleText(agent)}</div>
      ${warning && html`<p class="shortage">${warning}</p>`}
      ${((account?.signed_in === false && !ACCOUNT_OPTIONAL.includes(agent.harness)) || account?.busy) && html`<${Account} harness=${agent.harness} />`}
    </header>
    <div class="log" ref=${log} onScroll=${onScroll} onLoadCapture=${toEnd}>
      ${records.length === 0 && !live && html`<div class="empty"><b>${t("pane.empty", { name })}</b><span>${t("pane.empty_hint")}</span></div>`}
      ${records.map((record) => html`<div class="entry" key=${record.seq} id=${`e${record.seq}`} tabindex="-1"><${Entry} record=${record} lang=${language()} /></div>`)}
      ${live && html`<div class="message live" dangerouslySetInnerHTML=${{ __html: markdown(live) }} />`}
    </div>
    ${(error || agent.error) && html`<p class="error" role="alert">${error ?? agent.error}</p>`}
    ${agent.waiting.length > 0 && html`<ul class="waiting" aria-label=${t("waiting", { name })}>${agent.waiting.map((item) => html`<${Waiting} key=${item.id} agent=${agent} item=${item} run=${run} />`)}</ul>`}
    <${Composer} name=${name} busy=${busy} late=${ONLY_BETWEEN_TURNS.includes(agent.harness)} bind=${composer.current} onSend=${() => { stick.current = true; }} />
  </section>`;
}

/** These take a message only between two turns. */
const ONLY_BETWEEN_TURNS = ["antigravity", "opencode"];

/** Can a waiting message go to the model right now? */
function sendable({ status, harness }) {
  if (status === "working" || status === "waiting_agent") return !ONLY_BETWEEN_TURNS.includes(harness);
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
      ${sendable(agent) && html`<button title=${t("waiting.send_hint")} onClick=${() => tell("send_waiting")}>${t("waiting.send")}</button>`}
      <button onClick=${() => { asked.current = true; tell("edit_waiting"); }}>${t("waiting.edit")}</button>
      <button class="danger" onClick=${() => tell("remove_waiting")}>${t("waiting.delete")}</button>
    </div></li>`;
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

function Dialog({ title, wide, kind = wide ? "wide" : "", onClose, children }) {
  const ref = useRef();
  useEffect(() => { ref.current.showModal(); }, []);
  // When the content changes, for instance from template to form, the focus goes straight to the first field.
  useEffect(() => { ref.current.querySelector("[autofocus]")?.focus(); }, [title]);
  return html`<dialog class=${kind} ref=${ref} onClose=${onClose} onClick=${(e) => e.target === ref.current && ref.current.close()}>
    <div class="dialog"><header><h2>${title}</h2><button onClick=${() => ref.current.close()}>${t("close")}</button></header>${children}</div>
  </dialog>`;
}

function Roles({ onClose }) {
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
  return html`<${Dialog} title=${t("roles")} onClose=${onClose}>
    <p>${t("roles.intro")}</p>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    ${agents.length < 2 && html`<p class="note">${t("roles.too_few")}</p>`}
    ${agents.length > 1 && agents.map((agent) => html`<section class="roles" key=${agent.name}><h3><${Name} name=${agent.name} /> <small>${roleText(agent)}</small></h3>
      <${Row} agent=${agent} kind="co" label=${t("roles.exchanges")} /><${Row} agent=${agent} kind="lead" label=${t("roles.accepts")} /></section>`)}
  <//>`;
}

/** Name that does not exist in the room yet. `taken`: names in another room. */
function freeName(base, taken = store.state.agents.map((a) => a.name)) {
  for (let i = 1; ; i++) { const name = i === 1 ? base : `${base}-${i}`; if (!taken.includes(name)) return name; }
}

/** `room`: another room than this one, with the names `taken` there. `chat`: an earlier chat for the new model. */
function AddAgent({ room = null, taken, chat = null, onClose }) {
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
    setSpec({ name: freeName(it.id, taken), access: store.state.settings.new_access, choice: { model: null, effort: null }, base_url: it.base_url ?? "", key: "" });
    if (it.base_url && !it.missing && (it.has_key || !it.needs_key)) discover({ id: it.id, base_url: it.base_url, key_env: null });
  };
  const set = (key) => (e) => setSpec({ ...spec, [key]: e.target.value });
  const reset = async () => {
    if (!confirm(t("add.reset_confirm", { name: template.label }))) return;
    const failed = await send({ type: "reset_template", template: template.id });
    if (failed) setError(failed); else pick(store.templates.find((it) => it.id === template.id));
  };
  const submit = async (e) => {
    e.preventDefault();
    const { name, access, choice, prompt_language = null, reply_language = null } = spec;
    const failed = await send({ type: "add_agent", room, source: chat, key: own ? typed() : null, spec: { name: name.trim(), harness: template.harness, access, ...choice, prompt_language, reply_language, provider: own ? provider() : null } });
    if (failed) setError(failed); else onClose();
  };
  if (!template) {
    return html`<${Dialog} title=${room ? t("add.to", { room: baseName(room) }) : t("add")} onClose=${onClose}>
      ${chat && html`<p class="hint">${t("add.source_hint")}</p>`}<ul class="cards">
      ${store.templates.map((it) => html`<li key=${it.id}><button onClick=${() => pick(it)}><b>${it.label}</b><span>${it.note}</span>${(it.missing || (it.needs_key && !it.has_key)) && html`<small>${t(it.missing ? "add.program_missing" : "add.key_missing")}</small>`}</button></li>`)}</ul><//>`;
  }
  const models = store.catalogs[source], missing = store.missing[source];
  const readers = room ? taken : store.state.agents.filter((a) => !a.private).map((a) => a.name);
  return html`<${Dialog} title=${t("add.title", { name: template.label })} onClose=${onClose}>
    <form class="stack" onSubmit=${submit}>
      ${template.missing && html`<p class="hint missing">${template.missing}</p>`}
      <label>${t("add.name")} <input required autofocus value=${spec.name} onInput=${set("name")} /></label>
      ${own && html`<label>${t("add.address")} <input required type="url" value=${spec.base_url} onInput=${set("base_url")} placeholder="http://localhost:8000/v1" /></label>
        ${missing && html`<p class="error" role="alert">${missing}</p>`}
        <label>${t("add.key")} <input type="password" autocomplete="off" spellcheck="false" value=${spec.key} onInput=${set("key")} placeholder=${t(stored ? "add.key_stored" : "add.optional")} />
          <small>${t("add.key_hint")}</small></label>
        <div class="probe"><button type="button" disabled=${!spec.base_url.trim()} onClick=${() => discover(provider(), typed())}>${t("add.probe")}</button>
          <span role="status">${missing ? t("add.unreachable") : models ? counted("add.reachable", models.length) : asked === source && asked ? t("add.searching") : ""}</span>
          ${template.saved && html`<button type="button" onClick=${reset}>${t("add.reset")}</button>`}</div>`}
      <div class="field">${t("model")} <${ModelChoice} source=${source} choice=${spec.choice} onChange=${(choice) => setSpec({ ...spec, choice })} /></div>
      <div class="pair"><${Languages} agent=${spec} onChange=${({ prompt, reply }) => setSpec({ ...spec, prompt_language: prompt, reply_language: reply })} /></div>
      <label>${t("pane.access")} <select value=${spec.access} onChange=${set("access")}>${accessOptions()}</select><small>${accessText(spec.access, template.harness)}</small></label>
      ${readers.length > 0 && template.harness !== "sim" && html`<p class="note">${t("add.readers", { names: readers.join(", ") })}</p>`}
      ${error && html`<p class="error" role="alert">${error}</p>`}
      <div class="actions"><button class="primary">${t(missing || template.missing || (template.needs_key && !stored && !typed()) ? "add.anyway" : "add.submit")}</button><button type="button" onClick=${() => setTemplate(null)}>${t("add.other")}</button></div>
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

// ---- Chats and rooms ---------------------------------------------------------------------------

const baseName = (path) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
const keyOf = (source) => source.kind === "column" ? `${source.room}\n${source.agent}` : `${source.harness} ${source.id}`;
const moment = (at) => `${formatDay(at)}, ${formatTime(at)}`;

/** Everything the list shows: one group per room, then one per folder without a room. */
function groupsOf(rooms, chats) {
  const column = (room) => (c) => ({ source: { kind: "column", room: room.path, agent: c.agent }, title: c.title ?? c.agent, given: c.title, harness: c.harness, at: c.updated_at, entries: c.entries, left: !c.harness, room });
  const program = (c) => ({ source: { kind: "program", harness: c.harness, id: c.id, project: c.project }, title: c.title || t("chats.untitled"), harness: c.harness, at: c.updated_at, own: c.own });
  const free = chats.filter((c) => !c.used_by).sort((a, b) => b.updated_at - a.updated_at);
  const byFolder = Map.groupBy(free, (c) => c.project);
  const order = (room) => room.current ? 0 : room.runs ? 1 : 2;
  const inside = [...rooms].sort((a, b) => order(a) - order(b) || byName(a.path, b.path)).map((room) => ({
    path: room.path, room, rows: [...room.columns.map(column(room)), ...(byFolder.get(room.path) ?? []).map(program)] }));
  const known = new Set(rooms.map((room) => room.path));
  const outside = [...byFolder].filter(([path]) => !known.has(path)).map(([path, all]) => ({ path, room: null, rows: all.map(program) }));
  return { inside, outside };
}

/** Does a model of a room work with this chat? */
const isActive = (row) => row.left === false;

const describe = (row) => [isActive(row) && t("rooms.active"), row.harness && (PROGRAMS[row.harness] ?? row.harness), row.entries !== undefined && counted("entries", row.entries), row.at > 0 && moment(row.at),
  row.left && t("rooms.left"), row.own === false && t("chats.foreign")].filter(Boolean).join(" · ");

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
  const show = (chat) => { store.dialog = null; setView({ chat }); run({ type: "read_chat", source: chat }); };
  useEffect(() => { if (source) show(source); }, []);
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
    const foreign = rows.filter((row) => row.own === false).length;
    if (confirm(t(foreign ? "chats.all_foreign_confirm" : "chats.all_confirm", { count: rows.length, foreign }))) remove(rows);
  };
  const removeOne = (row) => {
    const question = row.source.kind === "program" ? row.own ? "rooms.chat_confirm" : "chats.foreign_confirm" : row.left ? "rooms.left_confirm" : "rooms.column_confirm";
    if (confirm(t(question, { title: row.title, program: PROGRAMS[row.harness] }))) remove([row]);
  };
  const rename = (row) => {
    const title = prompt(t("rooms.rename_prompt"), row.title);
    if (title !== null && title.trim() !== row.title) run({ type: "rename_chat", source: row.source, title });
  };
  const openRoom = (path) => run({ type: "open_room", path }).then((done) => done && setNote(t("rooms.opening", { room: baseName(path) })));
  const removeRoom = (group) => confirm(t("rooms.remove_confirm", { room: baseName(group.path), path: group.path })) && run({ type: "remove_room", path: group.path }).then((done) => done && setView({}));
  const addTo = (room, from = null) => onAdd(room.current ? { chat: from } : { room: room.path, taken: room.columns.filter((c) => c.harness).map((c) => c.agent), chat: from });

  const Row = (row) => html`<li key=${keyOf(row.source)}><button class=${isActive(row) ? "active" : ""} aria-current=${chosen === row} disabled=${leaving.has(keyOf(row.source))} onClick=${() => show(row.source)}>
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
        ${room && !room.current && html`<button class="danger" onClick=${() => removeRoom(group)}>${t("rooms.remove")}</button>`}</div>
      ${room?.current && html`<p class="shared"><b>${t("rooms.shared")}</b> ${t("rooms.shared_hint")}<code>${store.shared}</code><button onClick=${() => navigator.clipboard.writeText(store.shared)}>${t("rooms.copy")}</button></p>`}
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
            <div class="actions"><button class="primary" aria-expanded=${!!view.importing} onClick=${() => setView({ ...view, importing: !view.importing })}>${t("rooms.import")}</button>
              <button onClick=${() => rename(chosen)}>${t("rooms.rename")}</button><button class="danger" onClick=${() => removeOne(chosen)}>${t("rooms.delete")}</button></div>
            ${view.importing && html`<${ImportForm} key=${keyOf(chosen.source)} row=${chosen} rooms=${rooms.filter((room) => room.exists)} onNew=${(room) => addTo(room, chosen.source)}
              onSent=${(room) => { setView({ chat: chosen.source }); if (!room.current) setNote(t("rooms.opening", { room: baseName(room.path) })); }} />`}
            <${Kept} source=${chosen.source} />`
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
  const agents = room.columns.filter((c) => c.harness && !(row.source.kind === "column" && row.source.room === path && row.source.agent === c.agent));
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
    const failed = await send({ type: "open_room", path, create, agents });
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
  return { tracks: cols * last, span: (i) => i < count - last ? last : cols };
}

function jumpTo(seq) {
  const entry = document.getElementById(`e${seq}`);
  entry?.scrollIntoView({ block: "center" });
  (entry?.querySelector(".approval.open") ?? entry)?.focus({ preventScroll: true });
}

const MODES = ["system", "light", "dark"];
const THEMES = ["konklave", "slate", "paper", "contrast"];

const PROGRAMS = { claude: "Claude Code", codex: "Codex", antigravity: "Antigravity", opencode: "opencode", abacus: "Abacus CLI", sim: "Sim" };
// Programs that also work without an account.
const ACCOUNT_OPTIONAL = ["opencode"];

function Settings({ onClose }) {
  const { settings, system_language: system } = store.state;
  const [error, setError] = useState(null), [wakes, setWakes] = useState(settings.max_wakes);
  const simulated = store.state.agents.some((a) => a.harness === "sim");
  useEffect(() => { send({ type: "check_accounts" }).then(setError); }, []);
  // Apply at once, otherwise the first of two quick clicks would be lost.
  const save = async (change) => {
    const before = store.state.settings;
    store.state.settings = { ...before, ...change };
    changed();
    const failed = await send({ type: "set_settings", settings: store.state.settings });
    if (failed) { store.state.settings = before; changed(); }
    setError(failed);
  };
  const saveWakes = (e) => e.target.reportValidity() && Number(wakes) !== settings.max_wakes && save({ max_wakes: Number(wakes) });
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
        <label>${t("settings.wakes")} <input type="number" required min="1" max="500" value=${wakes} onInput=${(e) => setWakes(e.target.value)} onChange=${saveWakes} />
          <small>${t("settings.wakes_hint")}</small></label>
        <label>${t("settings.new_access")} <select value=${settings.new_access} onChange=${(e) => save({ new_access: e.target.value })}>${accessOptions()}</select>
          <small>${t("settings.new_access_hint")}</small></label></section>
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

  const { agents, halted, exhausted, project, writer, settings, lent_to: lentTo } = store.state;
  const giveWrite = async (e) => {
    const field = e.target, failed = await send({ type: "set_writer", agent: field.value || null });
    if (failed) field.value = writer ?? "";
    setBarError(failed);
  };
  const mains = agents.filter((a) => a.status !== "down" && !Object.values(a.relations).includes("lead")).map((a) => a.name);
  const chosen = agents.map((a) => a.name).filter((name) => (picked ?? mains).includes(name));
  const toggle = (name) => setPicked(chosen.includes(name) ? chosen.filter((n) => n !== name) : [...chosen, name]);
  const goTo = (record) => { if (focus && focus !== record.agent) setFocus(null); setJump(record); };
  const shown = agents.some((a) => a.name === focus) ? agents.filter((a) => a.name === focus) : agents;
  const grid = layout(shown.length, width);
  const open = [...store.records.values()].flat().filter((r) => isOpen(r.entry) && find(r.agent)).sort((a, b) => a.seq - b.seq);
  const working = (a) => ["working", "waiting_agent", "waiting_approval"].includes(a.status);
  const narrow = innerWidth < NARROW;
  const show = (what) => () => { menu.current?.removeAttribute("open"); what(); };
  // The close event arrives late and must not close a dialog that was opened in the meantime.
  const closed = (name) => () => setDialog((current) => current === name ? null : current);
  Object.assign(document.documentElement.dataset, { mode: settings.mode, theme: settings.theme });
  document.title = open.length ? `(${open.length}) Konklave` : "Konklave";

  const actions = html`
    <button onClick=${show(() => openDialog("add"))}>${t("add")}</button>
    <button onClick=${show(() => setDialog("servers"))}>${t("servers")}</button>
    <button onClick=${show(() => setDialog("roles"))}>${t("roles")}</button>
    <button onClick=${show(() => openDialog("rooms"))}>${t("rooms")}</button>
    <button onClick=${show(() => setDialog("settings"))}>${t("settings")}</button>`;
  const borrower = lentTo && find(lentTo);
  return html`
    <header class="bar">
      <h1>Konklave</h1><span class="project" title=${project}>${project.split(/[\\/]/).at(-1)}</span>
      ${open.length > 0 && html`<button class="badge" onClick=${() => goTo(open[0])}>▲ ${counted("open", open.length)}</button>`}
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
    <div class="room">
      <main class="grid" ref=${area} style=${{ gridTemplateColumns: `repeat(${grid.tracks}, minmax(0, 1fr))` }}>
        ${shown.length === 0 && html`<div class="empty"><b>${t("room.empty")}</b><button class="primary" onClick=${() => openDialog("add")}>${t("add")}</button></div>`}
        ${shown.map((agent, i) => html`<${Pane} key=${agent.name} agent=${agent} span=${grid.span(i)}
          focused=${focus === agent.name} onFocus=${() => setFocus(focus === agent.name ? null : agent.name)} openDialog=${openDialog} />`)}
      </main>
    </div>
    ${agents.length > 1 && html`<${Round} chosen=${chosen} changed=${picked !== null} onToggle=${toggle} onReset=${() => setPicked(null)} />`}
    ${dialog === "roles" && html`<${Roles} onClose=${closed("roles")} />`}
    ${dialog === "add" && html`<${AddAgent} ...${about} onClose=${closed("add")} />`}
    ${dialog === "servers" && html`<${Servers} onClose=${closed("servers")} />`}
    ${dialog === "rooms" && html`<${Rooms} ...${about} onAdd=${(about) => openDialog("add", about)} onClose=${closed("rooms")} />`}
    ${dialog === "settings" && html`<${Settings} onClose=${closed("settings")} />`}
    ${store.diff && html`<${Diff} key=${store.diff.id} ...${store.diff} onClose=${() => { store.diff = null; changed(); }} />`}
    ${store.zoom && html`<${Dialog} title=${store.zoom.caption || t("image")} wide onClose=${() => { store.zoom = null; changed(); }}><img src=${store.zoom.url} alt=${store.zoom.caption || t("image")} /><//>`}`;
}

render(html`<${App} />`, document.getElementById("app"));
connect();
