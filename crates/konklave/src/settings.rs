//! Settings of the human. They apply to all rooms.

use konklave_adapters::system_locale;
use konklave_core::{Access, Lang, MAX_REPLIES, MAX_WAKES, PromptLang, human};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Like the operating system.
    #[default]
    System,
    Light,
    Dark,
}

/// Color theme. Its colors are in `ui/app.css`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Konklave,
    Slate,
    Paper,
    Contrast,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub theme: Theme,
    /// Language of the interface. `None`: like the operating system.
    pub language: Option<Lang>,
    /// Language of the control prompts to the models.
    pub prompt_language: PromptLang,
    /// Language in which models answer each other.
    pub reply_language: Lang,
    /// This many turns may models trigger per input of the human.
    pub max_wakes: u32,
    /// Preset in the form for new models.
    pub new_access: Access,
    /// Replace the program with a newer release at startup.
    pub auto_update: bool,
    /// Models that got the same message only read each other once all of them have answered.
    pub round_blind: bool,
    /// How often they reply to each other afterwards.
    pub round_replies: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::default(),
            theme: Theme::default(),
            language: None,
            prompt_language: PromptLang::default(),
            reply_language: Lang::default(),
            max_wakes: MAX_WAKES,
            new_access: Access::Ask,
            auto_update: true,
            round_blind: true,
            round_replies: 0,
        }
    }
}

/// Does not change while the program is running.
static SYSTEM: LazyLock<Lang> = LazyLock::new(|| Lang::from_locale(&system_locale().unwrap_or_default()));

/// Language of the operating system, or English if it is not available here.
pub fn system_language() -> Lang {
    *SYSTEM
}

impl Settings {
    /// Language in which the interface appears.
    pub fn ui_language(&self) -> Lang {
        self.language.unwrap_or_else(system_language)
    }

    pub fn check(&self) -> Result<(), String> {
        if !(1..=500).contains(&self.max_wakes) {
            return Err(human!("settings.wakes"));
        }
        if self.round_replies > MAX_REPLIES {
            return Err(human!("settings.replies", max = MAX_REPLIES));
        }
        Ok(())
    }
}
