//! What the player reads in windows and messages on the desktop, in their language: i18n/<language>.po, built in. English is the key.
//! (Logs, and what is said in a terminal, are English.)

use pogue_overlay::i18n::{from_environment, Language};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The languages there are, as pogue-overlay calls them.
const TRANSLATED: &[(&str, &str)] = &[
    ("ar", include_str!("../i18n/ar.po")),
    ("de", include_str!("../i18n/de.po")),
    ("en-x-pirate", include_str!("../i18n/en-x-pirate.po")),
    ("es", include_str!("../i18n/es.po")),
    ("fr", include_str!("../i18n/fr.po")),
    ("hi", include_str!("../i18n/hi.po")),
    ("id", include_str!("../i18n/id.po")),
    ("it", include_str!("../i18n/it.po")),
    ("ja", include_str!("../i18n/ja.po")),
    ("ko", include_str!("../i18n/ko.po")),
    ("mi", include_str!("../i18n/mi.po")),
    ("pl", include_str!("../i18n/pl.po")),
    ("pt-BR", include_str!("../i18n/pt-BR.po")),
    ("ru", include_str!("../i18n/ru.po")),
    ("th", include_str!("../i18n/th.po")),
    ("tr", include_str!("../i18n/tr.po")),
    ("uk", include_str!("../i18n/uk.po")),
    ("vi", include_str!("../i18n/vi.po")),
    ("zh-CN", include_str!("../i18n/zh-CN.po")),
    ("zh-TW", include_str!("../i18n/zh-TW.po")),
];

struct Texts {
    language: &'static Language,
    of: HashMap<String, String>,
}

fn texts() -> &'static Texts {
    static TEXTS: OnceLock<Texts> = OnceLock::new();
    TEXTS.get_or_init(|| {
        let language = from_environment(|name| std::env::var(name).ok());
        let po = TRANSLATED.iter().find(|t| t.0 == language.code).map_or("", |t| t.1);
        Texts { language, of: parse(po) }
    })
}

pub fn language() -> &'static Language {
    texts().language
}

pub fn text(english: &str) -> String {
    texts().of.get(english).filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| english.into())
}

/// A text with its {places} filled in.
pub fn with(english: &str, places: &[(&str, &str)]) -> String {
    fill(&text(english), places)
}

/// (in one go: what is put in may have such a place in it itself)
fn fill(text: &str, places: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        out += before;
        match after.split_once('}').and_then(|(name, after)| Some((places.iter().find(|p| p.0 == name)?.1, after))) {
            Some((value, after)) => {
                out += value;
                rest = after;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out + rest
}

fn parse(po: &str) -> HashMap<String, String> {
    let mut all = HashMap::new();
    let (mut id, mut text, mut in_text) = (String::new(), String::new(), false);
    for line in po.lines().map(str::trim).chain(["msgid \"\""]) {
        let mut quoted = line;
        if let Some(rest) = line.strip_prefix("msgid ") {
            all.insert(std::mem::take(&mut id), std::mem::take(&mut text));
            (quoted, in_text) = (rest, false);
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            (quoted, in_text) = (rest, true);
        }
        if let Some(q) = quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"')) {
            let plain = q.replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\");
            if in_text { &mut text } else { &mut id }.push_str(&plain);
        }
    }
    all.remove("");
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_filled_in_once() {
        assert_eq!(fill("{a} and {b}, {c}", &[("a", "{b}"), ("b", "2")]), "{b} and 2, {c}");
        assert_eq!(fill("no { place", &[]), "no { place");
    }

    /// Every text in the program is in the list for translators, and the other way round.
    #[test]
    fn the_list_for_translators_is_whole() {
        let listed = parse(include_str!("../i18n/waydroid-pogue.pot"));
        let sources = [include_str!("open.rs"), include_str!("window.rs"), include_str!("program.rs"), include_str!("onefile.rs"), include_str!("download.rs"), include_str!("container.rs")].concat();
        let mut used: Vec<String> = Vec::new();
        for call in ["text(\"", "with(\""] {
            let texts = sources.match_indices(call).filter(|(i, _)| !sources[..*i].ends_with(|c: char| c.is_alphanumeric() || "_.".contains(c))).map(|(i, _)| &sources[i + call.len()..]);
            used.extend(texts.map(|t| t[..t.find("\",").into_iter().chain(t.find("\")")).min().unwrap()].replace("\\n", "\n")));
        }
        for t in &used {
            assert!(listed.contains_key(t), "not in i18n/waydroid-pogue.pot: {t}");
        }
        for t in listed.keys() {
            assert!(used.contains(t), "no longer used: {t}");
        }
        for (code, po) in TRANSLATED {
            let texts = parse(po);
            for t in listed.keys() {
                let ours = texts.get(t).unwrap_or_else(|| panic!("{code}: {t}"));
                for place in t.split('{').skip(1).map(|p| p.split('}').next().unwrap()) {
                    assert!(ours.contains(&format!("{{{place}}}")), "{code}: {ours}");
                }
            }
        }
    }
}
