#!/usr/bin/env node
// Checks the texts of the interface: same keys and variables in all languages, nothing missing, nothing left over.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const ui = new URL("../crates/konklave/ui/", import.meta.url);
const load = async (name) => (await import(new URL(`lang/${name}.js`, ui))).default;
const languages = { de: await load("de"), en: await load("en"), zh: await load("zh") };
const markers = (text) => [...new Set(text.match(/\{\w+\}/g) ?? [])].sort();

for (const [name, texts] of Object.entries(languages)) {
  assert.deepEqual(Object.keys(texts), Object.keys(languages.en), `keys in ${name}`);
  for (const [key, text] of Object.entries(texts)) {
    assert.ok(text.trim(), `${name}: ${key} is empty`);
    assert.deepEqual(markers(text), markers(languages.en[key]), `${name}: variables in ${key}`);
  }
}
assert.ok(!Object.values(languages.de).some((text) => text.includes("ß")), "Swiss spelling");

const code = ["app.js", "login.js"].map((file) => readFileSync(new URL(file, ui), "utf8")).join("\n");
const literals = new Set([...code.matchAll(/["'`]([a-z_]+(?:\.[\w]+)*)["'`]/g)].map((m) => m[1]));
// Composed keys like `status.${agent.status}`: the fixed beginning is enough.
const prefixes = [...code.matchAll(/`([a-z_]+\.)\$\{/g)].map((m) => m[1]);
const derived = ["mode.", "theme.", "settings.", "pane.", "open.", "decisions.", "images.", "entries.", "add.reachable.", "advisor.on.", "round.rounds."];
for (const [, key] of code.matchAll(/\b(?:t|rich)\("([^"]+)"/g)) assert.ok(key in languages.en, `Unknown key ${key}`);
for (const key of Object.keys(languages.en)) {
  assert.ok(literals.has(key) || [...prefixes, ...derived].some((p) => key.startsWith(p)), `Unused key ${key}`);
}
console.log(`ok  ${Object.keys(languages.en).length} texts in ${Object.keys(languages).length} languages`);
