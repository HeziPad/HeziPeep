//! The few texts Rust shows itself (tray menu, window titles, a notification, the startup
//! error), in the UI language. Everything else is translated in the page (`src/lib/i18n`).
//! Errors returned to the page stay English: they are logic keys, logged, stored and sent
//! between peers; the page translates the known ones (`errorText` in `src/lib/i18n`).
//! A new language = one more code in `LANGS`, an arm in `Lang`/`lang` and a column in `tr`.

use crate::Settings;

/// Language codes the `language` setting may hold (besides `system`).
pub const LANGS: &[&str] = &["en", "he"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    He,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::He => "he",
        }
    }

    fn from_code(code: &str) -> Option<Lang> {
        let primary = code.split(['-', '_', '.']).next().unwrap_or("").to_ascii_lowercase();
        match primary.as_str() {
            "en" => Some(Lang::En),
            // "iw" is Hebrew's old code, still returned by some systems.
            "he" | "iw" => Some(Lang::He),
            _ => None,
        }
    }
}

/// The PC's language, if it's one we have; else English.
pub fn system() -> Lang {
    sys_locale::get_locales().find_map(|l| Lang::from_code(&l)).unwrap_or(Lang::En)
}

/// The language the UI is in.
pub fn lang(s: &Settings) -> Lang {
    resolve(&s.language, system)
}

fn resolve(setting: &str, system: impl FnOnce() -> Lang) -> Lang {
    match setting {
        "system" | "" => system(),
        code => Lang::from_code(code).unwrap_or(Lang::En),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    TrayOpen,
    TrayAvailable,
    TrayBusy,
    TrayAway,
    TrayInvisible,
    TrayQuit,
    /// `{n}` = count.
    TrayUnreadOne,
    TrayUnreadMany,
    StillRunningTitle,
    StillRunningBody,
    SharedScreen,
    /// `{name}`, `{group}`.
    PresentingInGroup,
    /// `{name}`.
    PersonScreen,
    /// `{e}`.
    CouldntStart,
}

#[cfg(test)]
const ALL_KEYS: &[Key] = &[
    Key::TrayOpen,
    Key::TrayAvailable,
    Key::TrayBusy,
    Key::TrayAway,
    Key::TrayInvisible,
    Key::TrayQuit,
    Key::TrayUnreadOne,
    Key::TrayUnreadMany,
    Key::StillRunningTitle,
    Key::StillRunningBody,
    Key::SharedScreen,
    Key::PresentingInGroup,
    Key::PersonScreen,
    Key::CouldntStart,
];

pub fn tr(lang: Lang, key: Key) -> &'static str {
    use Key::*;
    match lang {
        Lang::En => match key {
            TrayOpen => "Open Peeps",
            TrayAvailable => "Available",
            TrayBusy => "Busy (no ringing or pop-ups)",
            TrayAway => "Away",
            TrayInvisible => "Invisible",
            TrayQuit => "Quit Peeps",
            TrayUnreadOne => "Peeps: 1 unread",
            TrayUnreadMany => "Peeps: {n} unread",
            StillRunningTitle => "Peeps is still running",
            StillRunningBody => "You stay reachable. Open it again from the tray icon; quit from its menu.",
            SharedScreen => "Shared screen",
            PresentingInGroup => "{name} presenting — {group}",
            PersonScreen => "{name} — screen",
            CouldntStart => "Peeps couldn't start:\n\n{e}",
        },
        Lang::He => match key {
            TrayOpen => "פתיחת Peeps",
            TrayAvailable => "זמין",
            TrayBusy => "עסוק (בלי צלצול והודעות קופצות)",
            TrayAway => "לא ליד המחשב",
            TrayInvisible => "בלתי נראה",
            TrayQuit => "יציאה מ־Peeps",
            TrayUnreadOne => "Peeps: הודעה אחת שלא נקראה",
            TrayUnreadMany => "Peeps: {n} שלא נקראו",
            StillRunningTitle => "Peeps עדיין פועל",
            StillRunningBody => "אפשר עדיין להשיג אותך. לפתיחה מחדש: סמל המגש; ליציאה: התפריט שלו.",
            SharedScreen => "מסך משותף",
            PresentingInGroup => "המסך של {name} — {group}",
            PersonScreen => "המסך של {name}",
            CouldntStart => "לא ניתן להפעיל את Peeps:\n\n{e}",
        },
    }
}

/// `tr` with `{name}`-style values filled in.
pub fn trf(lang: Lang, key: Key, vals: &[(&str, &str)]) -> String {
    let mut s = tr(lang, key).to_string();
    for (k, v) in vals {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_settings_and_system() {
        assert_eq!(resolve("he", || Lang::En), Lang::He);
        assert_eq!(resolve("en", || Lang::He), Lang::En);
        assert_eq!(resolve("system", || Lang::He), Lang::He);
        assert_eq!(resolve("", || Lang::He), Lang::He);
        assert_eq!(Lang::from_code("he-IL"), Some(Lang::He));
        assert_eq!(Lang::from_code("he_IL.UTF-8"), Some(Lang::He));
        assert_eq!(Lang::from_code("iw"), Some(Lang::He));
        assert_eq!(Lang::from_code("fr-FR"), None);
        for code in LANGS {
            assert_eq!(Lang::from_code(code).unwrap().code(), *code);
        }
    }

    #[test]
    fn every_text_in_every_language() {
        for lang in [Lang::En, Lang::He] {
            for k in ALL_KEYS {
                assert!(!tr(lang, *k).is_empty(), "{lang:?} {k:?}");
            }
        }
        // Placeholders match across languages.
        for k in ALL_KEYS {
            let holes = |s: &str| {
                let mut v: Vec<String> = s.split('{').skip(1).filter_map(|p| p.split('}').next()).map(String::from).collect();
                v.sort();
                v
            };
            assert_eq!(holes(tr(Lang::En, *k)), holes(tr(Lang::He, *k)), "{k:?}");
        }
    }

    #[test]
    fn unknown_language_setting_becomes_system() {
        let s = Settings { language: "xx".into(), ..Settings::default() }.normalized().unwrap();
        assert_eq!(s.language, "system");
        let s = Settings { language: "he".into(), ..Settings::default() }.normalized().unwrap();
        assert_eq!(s.language, "he");
    }
}
