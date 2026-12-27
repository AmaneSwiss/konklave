// The page in front of the rooms, for browsers without a session.

import { html, render, useState } from "/vendor/htm-preact.js";
import { t } from "/texts.js";

/** Only back into a room, never to another website. */
const next = new URLSearchParams(location.search).get("next") ?? "/";
const target = /^\/r\/[^/\\]+\/$/.test(next) ? next : "/";

function Login() {
  const [error, setError] = useState(null), [busy, setBusy] = useState(false);
  const submit = async (e) => {
    e.preventDefault();
    const { user, password } = e.target.elements;
    setBusy(true);
    const body = JSON.stringify({ user: user.value, password: password.value });
    const answer = await fetch("/login", { method: "POST", headers: { "content-type": "application/json" }, body }).catch(() => null);
    if (answer?.ok) return location.replace(target);
    setBusy(false);
    setError(t(answer?.status === 403 ? "login.wrong" : "login.failed"));
    password.select();
  };
  return html`<main class="gate"><h1>Konklave</h1><form class="stack login" onSubmit=${submit}>
    <label>${t("login.user")} <input name="user" required autofocus autocomplete="username" autocapitalize="none" /></label>
    <label>${t("login.password")} <input name="password" type="password" required autocomplete="current-password" /></label>
    ${error && html`<p class="error" role="alert">${error}</p>`}
    <button class="primary" disabled=${busy}>${t(busy ? "login.busy" : "login.submit")}</button></form></main>`;
}

render(html`<${Login} />`, document.getElementById("app"));
