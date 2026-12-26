//! The menu's words in the player's language, from `i18n/<language>.po`, built in. English is the key.

use std::collections::HashMap;

pub struct Language {
    pub code: &'static str,
    /// Its name for itself, as a list of languages shows it.
    pub name: &'static str,
    /// Written from right to left: the menu is mirrored.
    pub rtl: bool,
    po: &'static str,
}

macro_rules! language {
    ($code:literal, $name:literal) => {
        language!($code, $name, false)
    };
    ($code:literal, $name:literal, $rtl:literal) => {
        Language { code: $code, name: $name, rtl: $rtl, po: include_str!(concat!("../../i18n/", $code, ".po")) }
    };
}

pub static LANGUAGES: &[Language] = &[
    Language { code: "en", name: "English", rtl: false, po: "" },
    language!("mi", "Te Reo Māori"),
    language!("zh-CN", "简体中文"),
    language!("zh-TW", "繁體中文"),
    language!("fr", "Français"),
    language!("ru", "Русский"),
    language!("es", "Español"),
    language!("pt-BR", "Português (Brasil)"),
    language!("de", "Deutsch"),
    language!("ja", "日本語"),
    language!("ko", "한국어"),
    language!("it", "Italiano"),
    language!("pl", "Polski"),
    language!("uk", "Українська"),
    language!("tr", "Türkçe"),
    language!("hi", "हिन्दी"),
    language!("id", "Bahasa Indonesia"),
    language!("vi", "Tiếng Việt"),
    language!("th", "ไทย"),
    language!("ar", "العربية", true),
    language!("en-x-pirate", "Pirate"),
];

/// The best of the languages for a code or a POSIX locale ("pt-BR", "pt_BR.UTF-8", "zh_HK"): that one, or the same
/// language of another country. Chinese goes by its writing.
pub fn find(wanted: &str) -> Option<&'static Language> {
    let wanted = wanted.split(['.', '@']).next()?.replace('_', "-");
    if let Some(l) = LANGUAGES.iter().find(|l| l.code.eq_ignore_ascii_case(&wanted)) {
        return Some(l);
    }
    let mut parts = wanted.split('-');
    let base = match parts.next()?.to_ascii_lowercase().as_str() {
        "zh" => {
            let parts: Vec<_> = parts.map(str::to_ascii_lowercase).collect();
            let has = |names: &[&str]| parts.iter().any(|p| names.contains(&p.as_str()));
            let traditional = has(&["hant"]) || (has(&["tw", "hk", "mo"]) && !has(&["hans"]));
            return find(if traditional { "zh-TW" } else { "zh-CN" });
        }
        // Indonesian's old code
        "in" => "id".to_string(),
        base => base.to_string(),
    };
    LANGUAGES
        .iter()
        .find(|l| l.code != "en-x-pirate" && l.code.split('-').next().is_some_and(|b| b.eq_ignore_ascii_case(&base)))
}

/// The desktop's language, from the usual variables.
pub fn from_environment(get: impl Fn(&str) -> Option<String>) -> &'static Language {
    let list = get("LANGUAGE").unwrap_or_default();
    let found = list.split(':').filter(|s| !s.is_empty()).find_map(find);
    let locale = || ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|v| get(v)).find(|v| !v.is_empty());
    found.or_else(|| locale().and_then(|l| find(&l))).unwrap_or(&LANGUAGES[0])
}

pub struct Catalogue {
    pub language: &'static Language,
    texts: HashMap<String, String>,
}

impl Catalogue {
    pub fn new(language: &'static Language) -> Self {
        Self { language, texts: parse(language.po) }
    }

    /// `english` in the language, or as it is when there is no translation.
    pub fn text<'a>(&'a self, english: &'a str) -> &'a str {
        self.texts.get(english).map_or(english, String::as_str)
    }

    /// A text with its one placeholder, `{number}` or `{percent}`, filled in.
    pub fn with(&self, english: &str, name: &str, value: impl std::fmt::Display) -> String {
        self.text(english).replace(&format!("{{{name}}}"), &value.to_string())
    }
}

fn parse(po: &str) -> HashMap<String, String> {
    let mut texts = HashMap::new();
    let (mut id, mut text) = (String::new(), String::new());
    let mut in_text = false;
    for line in po.lines().chain(["msgid \"\""]) {
        let line = line.trim();
        let part = if let Some(rest) = line.strip_prefix("msgid ") {
            if !id.is_empty() && !text.is_empty() {
                texts.insert(std::mem::take(&mut id), std::mem::take(&mut text));
            }
            id.clear();
            text.clear();
            in_text = false;
            rest
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            in_text = true;
            rest
        } else {
            line
        };
        if let Some(quoted) = part.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
            let plain = quoted.replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\");
            if in_text { &mut text } else { &mut id }.push_str(&plain);
        }
    }
    texts
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn template() -> Vec<String> {
        let marked = include_str!("../../i18n/pogue-overlay.pot").replace("msgstr \"\"", "msgstr \"-\"");
        let mut all: Vec<_> = parse(&marked).into_keys().collect();
        all.sort();
        all
    }

    fn placeholders(s: &str) -> Vec<&str> {
        s.split('{').skip(1).filter_map(|p| p.split('}').next()).collect()
    }

    #[test]
    fn every_language_has_every_text() {
        let template = template();
        assert!(template.len() > 30);
        for language in &LANGUAGES[1..] {
            let texts = parse(language.po);
            for id in &template {
                let text = texts.get(id).unwrap_or_else(|| panic!("{} lacks {id:?}", language.code));
                assert_eq!(placeholders(id), placeholders(text), "{}: {id:?}", language.code);
            }
            assert_eq!(texts.len(), template.len(), "{} has texts the template lacks", language.code);
        }
    }

    #[test]
    fn every_text_in_the_code_is_in_the_template() {
        let template = template();
        let mut found = 0;
        for source in [include_str!("menu.rs"), include_str!("overlay.rs")] {
            let source = source.split("#[cfg(test)]").next().unwrap();
            for call in ["text(\"", "with(\"", "tr(\""] {
                for part in source.split(call).skip(1) {
                    let id = part.split('"').next().unwrap();
                    assert!(template.iter().any(|t| t == id), "{id:?} is not in i18n/pogue-overlay.pot");
                    found += 1;
                }
            }
        }
        assert!(found > 30, "only {found} texts found in the code");
    }

    #[test]
    fn languages_are_found() {
        for (wanted, code) in [
            ("pt_BR.UTF-8", "pt-BR"), ("pt_PT", "pt-BR"), ("zh_TW.UTF-8", "zh-TW"), ("en_NZ.UTF-8", "en"),
            ("mi_NZ", "mi"), ("de", "de"), ("en-x-pirate", "en-x-pirate"), ("uk_UA@latin", "uk"),
            ("zh_HK", "zh-TW"), ("zh-MO", "zh-TW"), ("zh-Hant", "zh-TW"), ("zh-Hant-HK", "zh-TW"), ("zh", "zh-CN"),
            ("zh_SG.UTF-8", "zh-CN"), ("zh-Hans", "zh-CN"), ("zh-Hans-HK", "zh-CN"), ("in_ID", "id"), ("id_ID.UTF-8", "id"),
            ("hi_IN", "hi"), ("vi_VN.UTF-8", "vi"), ("th_TH", "th"), ("ar_EG.UTF-8", "ar"), ("ar", "ar"),
        ] {
            assert_eq!(find(wanted).map(|l| l.code), Some(code), "{wanted}");
        }
        assert!(find("xx").is_none() && find("").is_none() && find("C.UTF-8").is_none());
        let env = |v: &str| match v {
            "LANGUAGE" => Some("xx:fr:de".to_string()),
            "LANG" => Some("ja_JP.UTF-8".to_string()),
            _ => None,
        };
        assert_eq!(from_environment(env).code, "fr");
        assert_eq!(from_environment(|v| (v == "LANG").then(|| "ja_JP.UTF-8".into())).code, "ja");
        assert_eq!(from_environment(|_| None).code, "en");
    }
}
