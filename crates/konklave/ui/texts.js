// Texts of the interface. Whatever the hub itself reports arrives already translated.

import de from "/lang/de.js";
import en from "/lang/en.js";
import zh from "/lang/zh.js";

const LANGUAGES = { de, en, zh };
/** Every language names itself, so that people find their way back. */
export const LANGUAGE_NAMES = { de: "Deutsch", en: "English", zh: "简体中文" };
const LOCALES = { de: "de-CH", en: "en-GB", zh: "zh-CN" };

let current = document.documentElement.lang.slice(0, 2), texts, clock, day, amount;

export function setLanguage(language) {
  current = language in LANGUAGES ? language : "en";
  texts = LANGUAGES[current];
  document.documentElement.lang = current === "zh" ? "zh-Hans" : current;
  clock = new Intl.DateTimeFormat(LOCALES[current], { hour: "2-digit", minute: "2-digit" });
  amount = new Intl.NumberFormat(LOCALES[current], { notation: "compact", maximumSignificantDigits: 3 });
  day = new Intl.DateTimeFormat(LOCALES[current], { day: "numeric", month: "long" });
}
setLanguage(current);

export const language = () => current;
export const formatTime = (at) => clock.format(at);
export const formatDay = (at) => day.format(at);
export const formatAmount = (count) => amount.format(count);

function template(key) {
  if (!(key in texts)) console.error(`No text for “${key}”`);
  return texts[key] ?? key;
}

/** Text with the variables filled in. */
export const t = (key, vars = {}) => template(key).replace(/\{(\w+)\}/g, (all, name) => vars[name] ?? all);
/** Like `t`, but the variables may be elements. */
export const rich = (key, vars) => template(key).split(/\{(\w+)\}/).map((part, i) => i % 2 ? vars[part] : part);
/** Does this text exist? Otherwise the name that a program uses itself applies. */
export const known = (key, otherwise) => key in texts ? texts[key] : otherwise;
/** Singular or plural. */
export const counted = (key, count, more = {}) => t(`${key}.${count === 1 ? "one" : "other"}`, { ...more, count });
