//! What a host or player can set, and its variables: wine-pogue's `WINE_OVERLAY_*` as `POGUE_OVERLAY_*`.

use std::path::PathBuf;

pub const DEFAULT_COLOUR: u32 = 0x4a_a3_ff;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Disconnect {
    Nothing,
    Open,
    OpenAndPause,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Theme {
    /// As the host says the desktop is.
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub language: String,
    pub title: String,
    pub icon: Option<PathBuf>,
    pub logo: Option<PathBuf>,
    pub gamertag: String,
    pub gamerpic: Option<PathBuf>,
    pub font: Option<PathBuf>,
    /// The file that says until when the player has time, where somebody gives it.
    pub time_left: Option<PathBuf>,
    pub colour: u32,
    pub menu: bool,
    pub bar: bool,
    pub pause: bool,
    /// The player can change `pause` in the menu.
    pub pause_item: bool,
    pub disconnect: Disconnect,
    pub motion: bool,
    pub theme: Theme,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: String::new(),
            title: String::new(),
            icon: None,
            logo: None,
            gamertag: String::new(),
            gamerpic: None,
            font: None,
            time_left: None,
            colour: DEFAULT_COLOUR,
            menu: true,
            bar: true,
            pause: true,
            pause_item: true,
            disconnect: Disconnect::Open,
            motion: true,
            theme: Theme::Auto,
        }
    }
}

pub fn colour(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#').unwrap_or(text);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// Steam's game mode, which shows one window, full screen, with no title bar.
pub fn in_gamescope(get: impl Fn(&str) -> Option<String>) -> bool {
    get("GAMESCOPE_WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || get("XDG_CURRENT_DESKTOP").is_some_and(|v| v.split(':').any(|d| d.eq_ignore_ascii_case("gamescope")))
}

impl Settings {
    pub fn from_environment(get: impl Fn(&str) -> Option<String>, log: impl Fn(&str)) -> Self {
        let var = |name: &str| get(&format!("POGUE_OVERLAY{name}")).filter(|v| !v.is_empty());
        let on = |name: &str| var(name).is_none_or(|v| v != "0");
        let path = |name: &str| var(name).map(PathBuf::from);
        let mut s = Self {
            language: var("_LANGUAGE").unwrap_or_default(),
            title: var("_TITLE").unwrap_or_default(),
            icon: path("_ICON"),
            logo: path("_LOGO"),
            gamertag: var("_GAMERTAG").unwrap_or_default(),
            gamerpic: path("_GAMERPIC"),
            font: path("_FONT"),
            time_left: path("_TIME_LEFT"),
            menu: on(""),
            bar: on("_BAR") && !in_gamescope(&get),
            pause: on("_PAUSE"),
            motion: on("_MOTION"),
            ..Self::default()
        };
        if let Some(value) = var("_COLOR") {
            match colour(&value) {
                Some(c) => s.colour = c,
                None => log(&format!("POGUE_OVERLAY_COLOR={value} is not #rrggbb")),
            }
        }
        s.disconnect = match var("_DISCONNECT").as_deref() {
            None | Some("1") => Disconnect::Open,
            Some("0") => Disconnect::Nothing,
            Some("pause") => Disconnect::OpenAndPause,
            Some(other) => {
                log(&format!("POGUE_OVERLAY_DISCONNECT={other} is not 0, 1 or pause"));
                Disconnect::Open
            }
        };
        s.theme = match var("_THEME").as_deref() {
            None | Some("auto") => Theme::Auto,
            Some("light") => Theme::Light,
            Some("dark") => Theme::Dark,
            Some(other) => {
                log(&format!("POGUE_OVERLAY_THEME={other} is not auto, light or dark"));
                Theme::Auto
            }
        };
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn variables_are_read() {
        let log = RefCell::new(Vec::new());
        let read = |vars: &[(&str, &str)]| {
            let get = |n: &str| vars.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_string());
            Settings::from_environment(get, |m| log.borrow_mut().push(m.to_string()))
        };
        let s = read(&[]);
        assert!(s.menu && s.bar && s.pause && s.motion && s.colour == DEFAULT_COLOUR);
        assert_eq!(s.disconnect, Disconnect::Open);
        let s = read(&[
            ("POGUE_OVERLAY_TITLE", "Crash"), ("POGUE_OVERLAY_COLOR", "#ff8000"), ("POGUE_OVERLAY_PAUSE", "0"),
            ("POGUE_OVERLAY_DISCONNECT", "pause"), ("POGUE_OVERLAY_THEME", "dark"), ("POGUE_OVERLAY_ICON", "/a.png"),
        ]);
        assert_eq!((s.title.as_str(), s.colour, s.pause), ("Crash", 0xff8000, false));
        assert_eq!((s.disconnect, s.theme), (Disconnect::OpenAndPause, Theme::Dark));
        assert!(log.borrow().is_empty());
        assert!(!read(&[("POGUE_OVERLAY", "0")]).menu);
        assert!(!read(&[("GAMESCOPE_WAYLAND_DISPLAY", "gamescope-0")]).bar);
        assert!(!read(&[("XDG_CURRENT_DESKTOP", "gamescope")]).bar);
        assert_eq!(read(&[("POGUE_OVERLAY_COLOR", "blue")]).colour, DEFAULT_COLOUR);
        assert_eq!(log.borrow().len(), 1);
        assert!(colour("12345é").is_none() && colour("+12345").is_none());
    }
}
