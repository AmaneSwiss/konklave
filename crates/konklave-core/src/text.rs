//! All texts that Konklave itself speaks, one file per language under `texts/`.
//!
//! Control prompts go to the models, messages to the human. [`prompt!`](crate::prompt),
//! [`message!`](crate::message) and [`human!`](crate::human) fill in the variables. A wrong key
//! or a wrong variable already fails when the program is compiled.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

/// Language of the interface or of an answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    De,
    #[default]
    En,
    /// Simplified characters.
    Zh,
}

/// Language of the control prompts. Chinese means simplified characters: Qwen, DeepSeek, Kimi and GLM
/// are mostly trained on them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptLang {
    #[default]
    En,
    Zh,
}

impl From<PromptLang> for Lang {
    fn from(lang: PromptLang) -> Self {
        match lang {
            PromptLang::En => Lang::En,
            PromptLang::Zh => Lang::Zh,
        }
    }
}

impl Lang {
    /// From a value of the operating system such as `de_CH.UTF-8` or `zh-Hans-CN`. Otherwise English.
    pub fn from_locale(locale: &str) -> Self {
        match locale.split(['-', '_', '.', '@']).next().unwrap_or_default().to_lowercase().as_str() {
            "de" => Lang::De,
            "zh" => Lang::Zh,
            _ => Lang::En,
        }
    }

    /// Identifier for HTML.
    pub fn tag(self) -> &'static str {
        match self {
            Lang::De => "de",
            Lang::En => "en",
            Lang::Zh => "zh-Hans",
        }
    }

    /// Name of the language in a prompt.
    pub fn name(self, within: PromptLang) -> String {
        match self {
            Lang::De => crate::prompt!(within, "language.de"),
            Lang::En => crate::prompt!(within, "language.en"),
            Lang::Zh => crate::prompt!(within, "language.zh"),
        }
    }
}

type Catalog = HashMap<&'static str, &'static str>;

/// Authoritative for keys and variables. A test checks that the other languages match.
pub const PROMPTS: &str = include_str!("../texts/prompts.en.md");
pub const MESSAGES: &str = include_str!("../texts/messages.en.md");

static PROMPTS_EN: LazyLock<Catalog> = LazyLock::new(|| read(PROMPTS));
static PROMPTS_ZH: LazyLock<Catalog> = LazyLock::new(|| read(include_str!("../texts/prompts.zh.md")));
/// The models are never addressed in German, so this only holds what the human can change.
static ROLES_DE: LazyLock<Catalog> = LazyLock::new(|| read(include_str!("../texts/roles.de.md")));
static MESSAGES_DE: LazyLock<Catalog> = LazyLock::new(|| read(include_str!("../texts/messages.de.md")));
static MESSAGES_EN: LazyLock<Catalog> = LazyLock::new(|| read(MESSAGES));
static MESSAGES_ZH: LazyLock<Catalog> = LazyLock::new(|| read(include_str!("../texts/messages.zh.md")));

/// Language of the interface. There is only one human and one window, so it applies to the whole program.
static UI: AtomicU8 = AtomicU8::new(Lang::En as u8);

pub fn set_ui_language(lang: Lang) {
    UI.store(lang as u8, Ordering::Relaxed);
}

pub fn ui_language() -> Lang {
    [Lang::De, Lang::En, Lang::Zh][usize::from(UI.load(Ordering::Relaxed))]
}

pub fn prompt(lang: PromptLang, key: &str, vars: &[(&str, String)]) -> String {
    let catalog = match lang {
        PromptLang::En => &PROMPTS_EN,
        PromptLang::Zh => &PROMPTS_ZH,
    };
    fill(catalog.get(key).copied().unwrap_or(key), vars)
}

/// A text about a role, as the human reads it.
pub(crate) fn role(lang: Lang, key: &str) -> String {
    match lang {
        Lang::De => ROLES_DE.get(key).copied().unwrap_or(key).to_owned(),
        Lang::En => prompt(PromptLang::En, key, &[]),
        Lang::Zh => prompt(PromptLang::Zh, key, &[]),
    }
}

pub fn message(lang: Lang, key: &str, vars: &[(&str, String)]) -> String {
    let catalog = match lang {
        Lang::De => &MESSAGES_DE,
        Lang::En => &MESSAGES_EN,
        Lang::Zh => &MESSAGES_ZH,
    };
    fill(catalog.get(key).copied().unwrap_or(key), vars)
}

/// What the human was told last in another language, each with the same text in English. Logs are always in English,
/// but the reason of an error has long been put into words when it reaches the log.
static TOLD: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());

/// More than enough: an error is logged right after it happened.
const REMEMBERED: usize = 256;

/// A message in the language of the interface.
pub fn human(lang: Lang, key: &str, vars: &[(&str, String)]) -> String {
    let text = message(lang, key, vars);
    if lang != Lang::En {
        let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
        // Texts of the window come again and again. They must not push out the others.
        told.retain(|(known, _)| *known != text);
        told.push_front((text.clone(), message(Lang::En, key, vars)));
        told.truncate(REMEMBERED);
    }
    text
}

/// Replaces messages to the human inside `text` with their English version.
pub fn in_english(text: &str) -> String {
    let told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    // The newest one first: it may contain an older one.
    told.iter().fold(text.to_owned(), |text, (said, english)| replace_whole(&text, said, english))
}

/// Like `str::replace`, but not in the middle of a word.
fn replace_whole(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (at, _) in text.match_indices(from) {
        let end = at + from.len();
        let inside = |outer: Option<char>, inner: Option<char>| {
            outer.is_some_and(|c| c.is_ascii_alphanumeric()) && inner.is_some_and(|c| c.is_ascii_alphanumeric())
        };
        if inside(text[..at].chars().next_back(), from.chars().next())
            || inside(text[end..].chars().next(), from.chars().next_back())
        {
            continue;
        }
        out.push_str(&text[done..at]);
        out.push_str(to);
        done = end;
    }
    out + &text[done..]
}

fn read(file: &'static str) -> Catalog {
    let section = |part: &'static str| part.split_once('\n').map(|(key, text)| (key.trim(), text.trim()));
    file.split("\n## ").skip(1).filter_map(section).collect()
}

/// Fills in the variables in a single pass. Whatever looks like a variable inside an inserted text
/// stays as it is.
fn fill(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let found = after.split_once('}').and_then(|(name, tail)| {
            let (_, value) = vars.iter().find(|(var, _)| *var == name)?;
            Some((value, tail))
        });
        debug_assert!(found.is_some(), "variable without a value in “{template}”");
        match found {
            Some((value, tail)) => {
                out.push_str(value);
                rest = tail;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out + rest
}

/// Does the file have a section `key`, and does `{var}` occur in it? Runs when the program is compiled.
pub const fn has(file: &str, key: &str, var: Option<&str>) -> bool {
    let (file, key) = (file.as_bytes(), key.as_bytes());
    let mut at = 0;
    while at + 4 + key.len() < file.len() {
        if starts(file, at, b"\n## ") && starts(file, at + 4, key) && file[at + 4 + key.len()] == b'\n' {
            let Some(var) = var else { return true };
            let var = var.as_bytes();
            at += 4 + key.len();
            while at + var.len() + 1 < file.len() && !starts(file, at, b"\n## ") {
                if file[at] == b'{' && starts(file, at + 1, var) && file[at + 1 + var.len()] == b'}' {
                    return true;
                }
                at += 1;
            }
            return false;
        }
        at += 1;
    }
    false
}

const fn starts(text: &[u8], at: usize, with: &[u8]) -> bool {
    let mut i = 0;
    while i < with.len() {
        if at + i >= text.len() || text[at + i] != with[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Common part of `prompt!` and `message!`.
#[doc(hidden)]
#[macro_export]
macro_rules! text_of {
    ($say:path, $file:path, $lang:expr, $key:literal $(, $var:ident = $value:expr)*) => {{
        const {
            assert!($crate::text::has($file, $key, None), "unknown text");
            $(assert!($crate::text::has($file, $key, Some(stringify!($var))), "unknown variable");)*
        }
        $say($lang, $key, &[$((stringify!($var), $value.to_string())),*])
    }};
}

/// `prompt!(lang, "key", name = value)`: text to a model.
#[macro_export]
macro_rules! prompt {
    ($lang:expr, $key:literal $(, $var:ident = $value:expr)* $(,)?) => {
        $crate::text_of!($crate::text::prompt, $crate::text::PROMPTS, $lang, $key $(, $var = $value)*)
    };
}

/// `message!(lang, "key", name = value)`: message in a specific language.
#[macro_export]
macro_rules! message {
    ($lang:expr, $key:literal $(, $var:ident = $value:expr)* $(,)?) => {
        $crate::text_of!($crate::text::message, $crate::text::MESSAGES, $lang, $key $(, $var = $value)*)
    };
}

/// Like `message!`, in the language of the interface.
#[macro_export]
macro_rules! human {
    ($key:literal $(, $var:ident = $value:expr)* $(,)?) => {
        $crate::text_of!(
            $crate::text::human, $crate::text::MESSAGES, $crate::text::ui_language(), $key $(, $var = $value)*
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn markers(catalog: &Catalog) -> BTreeMap<&str, BTreeSet<&str>> {
        let of = |text: &'static str| text.split('{').skip(1).filter_map(|t| t.split('}').next()).collect();
        catalog.iter().map(|(key, text)| (*key, of(text))).collect()
    }

    #[test]
    fn every_language_has_the_same_texts_and_variables() {
        assert_eq!(markers(&PROMPTS_EN), markers(&PROMPTS_ZH));
        assert_eq!(markers(&MESSAGES_EN), markers(&MESSAGES_DE));
        assert_eq!(markers(&MESSAGES_EN), markers(&MESSAGES_ZH));
        for catalog in [&PROMPTS_EN, &PROMPTS_ZH, &MESSAGES_DE, &MESSAGES_EN, &MESSAGES_ZH] {
            assert!(catalog.values().all(|text| !text.is_empty()));
        }
        assert!(!MESSAGES_DE.values().any(|text| text.contains('ß')), "Swiss spelling");
    }

    #[test]
    fn values_are_never_filled_in_themselves() {
        assert_eq!(fill("{a} and {b}", &[("a", "{b}".into()), ("b", "x".into())]), "{b} and x");
    }

    #[test]
    fn logs_are_in_english_whatever_the_human_reads() {
        for lang in [Lang::De, Lang::Zh] {
            let inner = human(lang, "program.not_started", &[("program", "agy".into())]);
            let outer = human(lang, "account.failed", &[("reason", inner.clone())]);
            let english = message(Lang::En, "program.not_started", &[("program", "agy".into())]);
            assert_ne!(inner, english);
            assert_eq!(in_english(&format!("x: {inner}: os error 2")), format!("x: {english}: os error 2"));
            let expected = message(Lang::En, "account.failed", &[("reason", english)]);
            assert_eq!(in_english(&outer), expected);
        }
        assert_eq!(replace_whole("falle alle, alle", "alle", "all"), "falle all, all");
    }

    #[test]
    fn the_operating_system_decides_the_language() {
        for (locale, lang) in [("de_CH.UTF-8", Lang::De), ("zh-Hans-CN", Lang::Zh), ("C", Lang::En)] {
            assert_eq!(Lang::from_locale(locale), lang, "{locale}");
        }
        assert_eq!(Lang::from_locale("fr_CH"), Lang::En);
    }

    #[test]
    fn keys_are_checked_while_compiling() {
        assert!(has(PROMPTS, "room", Some("me")) && !has(PROMPTS, "room", Some("name")));
        assert!(!has(PROMPTS, "rom", None) && has(MESSAGES, "start.room_taken", Some("path")));
    }
}
