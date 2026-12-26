//! Roles of the models: what the human wants each of them to focus on. A role never gives or takes permissions.

use crate::text::{Lang, PromptLang, prompt as text, role as readable};
use crate::{human, prompt};
use serde::{Deserialize, Serialize};

/// Their texts are in `texts/prompts.*.md`, under `roles.<id>`.
pub const BUILT_IN: [&str; 8] =
    ["planner", "coder", "designer", "sound", "explorer", "reviewer", "tester", RUNNER];
/// It runs for the others what fills a context, but needs no judgment.
const RUNNER: &str = "runner";

const MOST: usize = 30;
const LONGEST_NAME: usize = 30;
const LONGEST_TEXT: usize = 4000;
/// Of the description of a role that a model does not have.
const LONGEST_SUMMARY: usize = 300;

/// A role the human wrote. With the id of a built-in one, it only replaces the text of that.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub id: String,
    /// The window and the prompts name the built-in ones themselves.
    #[serde(default)]
    pub name: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoleView {
    pub id: String,
    /// Empty for the built-in ones, see [`Role::name`].
    pub name: String,
    pub text: String,
    pub built_in: bool,
    /// A built-in one with a text of the human.
    pub changed: bool,
    /// What a built-in one says without the human, in the language of the interface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard: Option<String>,
}

/// Every role there is: the built-in ones, then those of the human.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roles(Vec<Role>);

fn built_in(id: &str) -> bool {
    BUILT_IN.contains(&id)
}

/// Refuses what could not be shown or would break a prompt.
pub fn check(roles: &[Role]) -> Result<(), String> {
    if roles.len() > MOST {
        return Err(human!("roles.too_many", max = MOST));
    }
    for (at, role) in roles.iter().enumerate() {
        let name = role.name.trim();
        // The situation report stands in brackets and separates names by commas.
        let odd = |c: char| c.is_control() || "[]{},:".contains(c) || "［］【】，：".contains(c);
        if !built_in(&role.id) && (name.is_empty() || name.chars().count() > LONGEST_NAME || name.contains(odd)) {
            return Err(human!("roles.bad_name", max = LONGEST_NAME));
        }
        if role.text.trim().is_empty() || role.text.chars().count() > LONGEST_TEXT {
            return Err(human!("roles.bad_text", max = LONGEST_TEXT));
        }
        let same = |other: &Role| {
            other.id == role.id || (!built_in(&role.id) && other.name.trim().to_lowercase() == name.to_lowercase())
        };
        if role.id.is_empty() || roles[..at].iter().any(same) {
            return Err(human!("roles.twice", name = if name.is_empty() { &role.id } else { name }));
        }
    }
    Ok(())
}

impl Roles {
    pub fn new(roles: Vec<Role>) -> Self {
        Roles(roles)
    }

    fn own(&self, id: &str) -> Option<&Role> {
        self.0.iter().find(|r| r.id == id)
    }

    fn ids(&self) -> impl Iterator<Item = &str> {
        BUILT_IN.into_iter().chain(self.0.iter().map(|r| r.id.as_str()).filter(|id| !built_in(id)))
    }

    fn name(&self, id: &str, lang: PromptLang) -> String {
        match self.own(id) {
            Some(role) if !built_in(id) => role.name.trim().to_owned(),
            _ => text(lang, &format!("roles.{id}.name"), &[]),
        }
    }

    /// `limits`: also what the role leaves to others.
    fn text(&self, id: &str, lang: PromptLang, limits: bool) -> String {
        if let Some(role) = self.own(id) {
            return role.text.trim().to_owned();
        }
        let does = text(lang, &format!("roles.{id}"), &[]);
        if limits { does + space(lang) + &text(lang, &format!("roles.{id}.limits"), &[]) } else { does }
    }

    /// For the window. `lang`: language of the interface.
    pub fn views(&self, lang: Lang) -> Vec<RoleView> {
        let view = |id: &str| {
            let gap = if lang == Lang::Zh { "" } else { " " };
            let part = |key: String| readable(lang, &key);
            let standard =
                built_in(id).then(|| part(format!("roles.{id}")) + gap + &part(format!("roles.{id}.limits")));
            let own = self.own(id);
            RoleView {
                id: id.to_owned(),
                name: own.filter(|_| !built_in(id)).map(|r| r.name.trim().to_owned()).unwrap_or_default(),
                text: own.map(|r| r.text.trim().to_owned()).or_else(|| standard.clone()).unwrap_or_default(),
                built_in: built_in(id),
                changed: built_in(id) && own.is_some(),
                standard,
            }
        };
        self.ids().map(view).collect()
    }

    /// Id of the role that a model means by its id or its name in one of the languages.
    pub(crate) fn find(&self, wanted: &str) -> Option<String> {
        let wanted = wanted.to_lowercase();
        let named =
            |id: &str| [PromptLang::En, PromptLang::Zh].iter().any(|l| self.name(id, *l).to_lowercase() == wanted);
        self.ids().find(|id| id.to_lowercase() == wanted || named(id)).map(str::to_owned)
    }

    /// The chosen ones in their fixed order. Without a choice all of them. What no longer exists is left out.
    fn chosen<'a>(&'a self, wanted: Option<&'a [String]>) -> Vec<&'a str> {
        self.ids().filter(|id| wanted.is_none_or(|wanted| wanted.iter().any(|w| w == id))).collect()
    }

    pub(crate) fn names(&self, wanted: Option<&[String]>, lang: PromptLang) -> Vec<String> {
        self.chosen(wanted).into_iter().map(|id| self.name(id, lang)).collect()
    }

    /// What the others should know: only whoever has some of the roles stands out.
    pub(crate) fn label(&self, wanted: Option<&[String]>, lang: PromptLang) -> Option<String> {
        let names = self.names(wanted, lang);
        (!names.is_empty() && names.len() < self.ids().count()).then(|| names.join(comma(lang)))
    }

    /// What a model with the roles `own` is missing when it stands in for one with the roles `meant`. `None`: nothing,
    /// or the other one had no focus of its own.
    pub(crate) fn taken_over(
        &self,
        meant: Option<&[String]>,
        own: Option<&[String]>,
        lang: PromptLang,
    ) -> Option<String> {
        let (own, line) =
            (self.chosen(own), |id| format!("- {}: {}", self.name(id, lang), self.text(id, lang, true)));
        let missing: Vec<_> =
            self.chosen(Some(meant?)).into_iter().filter(|id| !own.contains(id)).map(line).collect();
        (!missing.is_empty()).then(|| missing.join("\n"))
    }

    /// Part of the role text at startup. `None` if the model has no role at all.
    ///
    /// Whoever has only some of the roles also learns in short what the others are, so that it can hand such work
    /// to a model that has them. Which model that is, the situation report says in every turn.
    pub(crate) fn prompt(&self, wanted: Option<&[String]>, lang: PromptLang) -> Option<String> {
        let chosen = self.chosen(wanted);
        if chosen.is_empty() {
            return None;
        }
        let all = chosen.len() == self.ids().count();
        // Whoever does everything leaves nothing to others.
        let line = |id: &&str| format!("- {}: {}", self.name(id, lang), self.text(id, lang, !all));
        let lines = chosen.iter().map(line).collect::<Vec<_>>().join("\n");
        let mut passing = prompt!(lang, "roles.passing");
        // Whoever has only some roles and this is one of them is the one the others hand such jobs to.
        if all || !chosen.contains(&RUNNER) {
            passing += "\n";
            passing += &prompt!(lang, "roles.running", runner = self.name(RUNNER, lang));
        }
        if all {
            return Some(prompt!(lang, "roles.all", roles = lines, passing = passing));
        }
        let brief = |id: &str| format!("- {}: {}", self.name(id, lang), summary(&self.text(id, lang, false)));
        let others = self.ids().filter(|id| !chosen.contains(id)).map(brief).collect::<Vec<_>>().join("\n");
        let others = prompt!(lang, "roles.others", roles = others, passing = passing);
        Some(match chosen.len() {
            1 => prompt!(lang, "roles.one", roles = lines, others = others),
            _ => prompt!(lang, "roles.several", roles = lines, others = others),
        })
    }
}

/// The first sentence of a role text, as a short description for those who do not have the role.
fn summary(text: &str) -> String {
    let text = text.trim();
    let ends = |at: usize, c: char| {
        let after = at + c.len_utf8();
        let rest = &text[after..];
        let next = rest.trim_start().chars().next();
        // Not after an abbreviation such as "e.g." or "z. B.".
        let word = text[..at].chars().rev().take_while(|c| c.is_alphanumeric()).count();
        match c {
            '。' | '！' | '？' => Some(after),
            '\n' => Some(at),
            '.' | '!' | '?' if rest.starts_with(char::is_whitespace) => {
                (!next.is_some_and(char::is_lowercase) && (c != '.' || word > 2)).then_some(after)
            }
            _ => None,
        }
    };
    let end = text.char_indices().find_map(|(at, c)| ends(at, c)).unwrap_or(text.len());
    let first = text[..end].trim();
    if first.chars().count() <= LONGEST_SUMMARY {
        first.to_owned()
    } else {
        first.chars().take(LONGEST_SUMMARY).collect::<String>() + "…"
    }
}

fn comma(lang: PromptLang) -> &'static str {
    if lang == PromptLang::Zh { "、" } else { ", " }
}

fn space(lang: PromptLang) -> &'static str {
    if lang == PromptLang::Zh { "" } else { " " }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(id: &str, name: &str, text: &str) -> Role {
        Role { id: id.into(), name: name.into(), text: text.into() }
    }

    fn ids(all: &[&str]) -> Vec<String> {
        all.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn every_built_in_role_has_its_texts_in_every_language() {
        for lang in [PromptLang::En, PromptLang::Zh] {
            for id in BUILT_IN {
                for key in [format!("roles.{id}"), format!("roles.{id}.name"), format!("roles.{id}.limits")] {
                    assert_ne!(text(lang, &key, &[]), key, "missing");
                }
            }
        }
        for lang in [Lang::De, Lang::En, Lang::Zh] {
            for id in BUILT_IN {
                for key in [format!("roles.{id}"), format!("roles.{id}.limits")] {
                    assert_ne!(readable(lang, &key), key, "missing");
                }
            }
            for role in Roles::default().views(lang) {
                let same = vec![own(&role.id, "", &role.text)];
                assert!(check(&same).is_ok(), "{} is too long to be changed", role.id);
            }
        }
    }

    #[test]
    fn limits_only_concern_those_with_some_of_the_roles() {
        let (roles, lang) = (Roles::default(), PromptLang::En);
        let limit = text(lang, "roles.planner.limits", &[]);
        let all = roles.prompt(None, lang).unwrap();
        assert!(
            BUILT_IN.iter().all(|id| all.contains(&text(lang, &format!("roles.{id}"), &[])))
                && !all.contains(&limit)
        );
        let some = roles.prompt(Some(&ids(&["reviewer", "planner"])), lang).unwrap();
        assert!(some.contains(&limit) && !some.contains(&text(lang, "roles.coder", &[])));
        assert!(some.find("- Planner").unwrap() < some.find("- Reviewer").unwrap(), "always in the same order");
        assert_eq!(roles.prompt(Some(&[]), lang), None);
    }

    #[test]
    fn a_model_knows_in_short_the_roles_it_does_not_have() {
        let roles = Roles::new(vec![own("own-1", "Writer", "Write the manual. Keep it short.")]);
        let passing = text(PromptLang::En, "roles.passing", &[]);
        let all = roles.prompt(None, PromptLang::En).unwrap();
        assert!(all.contains(&passing) && !all.contains("which you do not have"), "{all}");
        for lang in [PromptLang::En, PromptLang::Zh] {
            let coder = roles.prompt(Some(&ids(&["coder"])), lang).unwrap();
            let (own_part, others) =
                coder.split_at(coder.find(&format!("- {}: ", roles.name("planner", lang))).unwrap());
            assert!(own_part.contains(&text(lang, "roles.coder", &[])), "{coder}");
            for id in BUILT_IN.iter().filter(|id| **id != "coder") {
                let does = text(lang, &format!("roles.{id}"), &[]);
                let line = format!("- {}: {}", roles.name(id, lang), summary(&does));
                assert!(others.contains(&line) && !others.contains(&does), "{line} in {others}");
            }
            assert!(!others.contains(&format!("- {}:", roles.name("coder", lang))), "not its own role");
            assert!(others.contains(&text(lang, "roles.passing", &[])));
        }
        let several = roles.prompt(Some(&ids(&["sound", "designer"])), PromptLang::En).unwrap();
        assert!(
            several.contains("- Writer: Write the manual.\n") && !several.contains("Keep it short"),
            "{several}"
        );
        assert!(several.contains(&text(PromptLang::En, "roles.sound.limits", &[])));
    }

    #[test]
    fn everybody_but_the_runner_hands_over_routine_jobs() {
        let roles = Roles::default();
        for lang in [PromptLang::En, PromptLang::Zh] {
            let running = prompt!(lang, "roles.running", runner = roles.name(RUNNER, lang));
            let told = |wanted: Option<&[&str]>| {
                roles.prompt(wanted.map(ids).as_deref(), lang).unwrap().contains(&running)
            };
            assert!(told(None) && told(Some(&["coder"])) && told(Some(&["planner", "tester"])));
            assert!(!told(Some(&["runner"])) && !told(Some(&["tester", "runner"])));
        }
    }

    #[test]
    fn the_short_description_is_the_first_sentence() {
        assert_eq!(summary("Design what can be heard: music. Then more."), "Design what can be heard: music.");
        assert_eq!(summary("Use tools, e.g. ffmpeg. Then more."), "Use tools, e.g. ffmpeg.");
        assert_eq!(summary("Gestalte Ton, z. B. Musik. Dann mehr."), "Gestalte Ton, z. B. Musik.");
        assert_eq!(summary("设计声音。然后更多。"), "设计声音。");
        assert_eq!(summary(" One line\nsecond line"), "One line");
        assert_eq!(summary("No end"), "No end");
        assert_eq!(summary(&"x".repeat(400)).chars().count(), LONGEST_SUMMARY + 1);
    }

    #[test]
    fn others_only_learn_what_stands_out() {
        let (roles, lang) = (Roles::new(vec![own("own-1", "Writer", "Write.")]), PromptLang::En);
        assert_eq!(roles.label(None, lang), None);
        assert_eq!(roles.label(Some(&[]), lang), None);
        assert_eq!(roles.label(Some(&ids(&["own-1", "coder", "gone"])), lang).unwrap(), "Coder, Writer");
        assert_eq!(roles.label(Some(&ids(&["coder", "tester"])), PromptLang::Zh).unwrap(), "编码者、测试者");
    }

    #[test]
    fn the_human_can_change_texts_and_add_roles() {
        let roles = Roles::new(vec![own("coder", "ignored", "Only Rust."), own("own-1", "Writer", "Write.")]);
        let views = roles.views(Lang::De);
        assert_eq!(views.len(), BUILT_IN.len() + 1);
        assert_eq!((views[1].text.as_str(), views[1].changed), ("Only Rust.", true));
        let standard = views[1].standard.as_deref().unwrap();
        assert!(standard.starts_with("Setze um, ") && standard.ends_with("schlage es vor."), "{standard}");
        assert_eq!(Some(&views[0].text), views[0].standard.as_ref(), "unchanged");
        let writer = &views[BUILT_IN.len()];
        assert_eq!((writer.name.as_str(), writer.changed, &writer.standard), ("Writer", false, &None));
        assert!(roles.prompt(None, PromptLang::En).unwrap().contains("- Writer: Write."));
    }

    #[test]
    fn odd_roles_are_refused() {
        assert!(check(&[own("coder", "", "x"), own("own-1", "Writer", "x")]).is_ok());
        for roles in [
            vec![own("own-1", " ", "x")],
            vec![own("own-1", "a]b", "x")],
            vec![own("own-1", "a\nb", "x")],
            vec![own("own-1", "Writer", " ")],
            vec![own("own-1", "Writer", "x"), own("own-2", "writer", "x")],
            vec![own("coder", "", "x"), own("coder", "", "y")],
        ] {
            assert!(check(&roles).is_err(), "{roles:?}");
        }
    }
}
