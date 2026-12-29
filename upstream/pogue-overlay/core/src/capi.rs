//! The C interface: include/pogue_overlay.h, which describes it. A test compares the two.

use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use crate::draw::Picture;
use crate::letters::Drawn;
use crate::menu::{HostItem, PadStyle};
use crate::overlay::{Action, LayerId, Overlay, Source, Spot};
use crate::settings::{self, Disconnect, Settings, Theme};

/// The overlay a host holds; without one inside after a bug in it, when it does nothing.
pub struct PogueOverlay {
    overlay: Option<Overlay>,
    /// What the host was told last: that the menu is open, and that the game is paused.
    open: bool,
    paused: bool,
    /// After a bug: what the player had asked for, and the host hadn't fetched yet.
    left: VecDeque<Action>,
}

#[repr(C)]
pub struct PogueOverlaySettings {
    size: u32,
    color: u32,
    language: *const c_char,
    title: *const c_char,
    icon: *const c_char,
    logo: *const c_char,
    gamertag: *const c_char,
    gamerpic: *const c_char,
    font: *const c_char,
    log: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    user: *mut c_void,
    disconnect: i32,
    theme: i32,
    menu: bool,
    bar: bool,
    pause: bool,
    pause_item: bool,
    motion: bool,
}

#[repr(C)]
pub struct PogueOverlayAction {
    kind: i32,
    a: i32,
    b: i32,
    x: f32,
    y: f32,
}

#[repr(C)]
pub struct PogueOverlayLayer {
    id: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    pixel_width: i32,
    pixel_height: i32,
    pixels: *const u32,
    generation: u32,
    opacity: f32,
    changed_x: i32,
    changed_y: i32,
    changed_width: i32,
    changed_height: i32,
}

#[repr(C)]
pub struct PogueOverlayItem {
    id: u32,
    text: *const c_char,
    detail: *const c_char,
    choices: *const *const c_char,
    choice_count: i32,
    chosen: i32,
    disabled: bool,
}

fn variable(name: &str) -> Option<String> {
    std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
}

fn to_stderr(line: &str) {
    // eprintln would panic if nobody reads it any more
    let _ = writeln!(std::io::stderr(), "pogue-overlay: {line}");
}

/// Runs `f`, and after a bug in it takes the overlay away, so the game runs on.
fn with<T>(overlay: *mut PogueOverlay, nothing: T, f: impl FnOnce(&mut Overlay) -> T) -> T {
    // SAFETY: the host passes null or what pogue_overlay_new returned, from one thread at a time.
    let Some(PogueOverlay { overlay: slot, left, .. }) = (unsafe { overlay.as_mut() }) else { return nothing };
    let Some(inner) = slot.as_mut() else { return nothing };
    match catch_unwind(AssertUnwindSafe(|| f(inner))) {
        Ok(result) => result,
        Err(_) => {
            to_stderr("a bug in the overlay: it is off from here on");
            *left = inner.take_actions();
            // there is no menu any more to open
            left.retain(|action| !matches!(action, Action::MenuOpened | Action::SetPaused(true)));
            // dropping what is broken could panic again
            std::mem::forget(slot.take());
            nothing
        }
    }
}

/// SAFETY: null, or a text with a 0 at the end that lives as long as the call.
unsafe fn text(text: *const c_char) -> Option<String> {
    (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
}

unsafe fn picture(width: i32, height: i32, rgba: *const u8) -> Source {
    if rgba.is_null() || width <= 0 || height <= 0 || width > 8192 || height > 8192 {
        return Source::None;
    }
    let (width, height) = (width as usize, height as usize);
    let bytes = std::slice::from_raw_parts(rgba, width * height * 4);
    Picture::from_rgba(width, height, bytes).map_or(Source::None, Source::Picture)
}

thread_local! {
    /// The texts pogue_overlay_settings_init handed out last.
    static TEXTS: Cell<Vec<CString>> = const { Cell::new(Vec::new()) };
}

/// # Safety
/// `out` is null or points to a PogueOverlaySettings to fill in.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_settings_init(out: *mut PogueOverlaySettings) {
    if out.is_null() {
        return;
    }
    let s = Settings::from_environment(variable, to_stderr);
    let mut texts = Vec::new();
    let mut hand_out = |text: String| {
        if text.is_empty() {
            return std::ptr::null();
        }
        texts.push(CString::new(text).unwrap_or_default());
        texts.last().map_or(std::ptr::null(), |t: &CString| t.as_ptr())
    };
    let path = |p: Option<PathBuf>| p.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    out.write(PogueOverlaySettings {
        size: size_of::<PogueOverlaySettings>() as u32,
        color: s.colour,
        language: hand_out(s.language),
        title: hand_out(s.title),
        icon: hand_out(path(s.icon)),
        logo: hand_out(path(s.logo)),
        gamertag: hand_out(s.gamertag),
        gamerpic: hand_out(path(s.gamerpic)),
        font: hand_out(path(s.font)),
        log: None,
        user: std::ptr::null_mut(),
        disconnect: s.disconnect as i32,
        theme: s.theme as i32,
        menu: s.menu,
        bar: s.bar,
        pause: s.pause,
        pause_item: s.pause_item,
        motion: s.motion,
    });
    TEXTS.set(texts);
}

/// # Safety
/// `given` is null or points to settings that pogue_overlay_settings_init filled in, with valid texts.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_new(given: *const PogueOverlaySettings) -> *mut PogueOverlay {
    let mut log: Box<dyn Fn(&str)> = Box::new(to_stderr);
    let settings = match given.as_ref() {
        None => Settings::from_environment(variable, to_stderr),
        Some(s) if s.size as usize != size_of::<PogueOverlaySettings>() => {
            to_stderr("the settings aren't from pogue_overlay_settings_init of this version");
            return std::ptr::null_mut();
        }
        Some(s) => {
            if let Some(host_log) = s.log {
                let user = s.user;
                log = Box::new(move |line| {
                    let line = CString::new(line).unwrap_or_default();
                    host_log(user, line.as_ptr());
                });
            }
            let path = |p| text(p).filter(|t| !t.is_empty()).map(PathBuf::from);
            Settings {
                language: text(s.language).unwrap_or_default(),
                title: text(s.title).unwrap_or_default(),
                icon: path(s.icon),
                logo: path(s.logo),
                gamertag: text(s.gamertag).unwrap_or_default(),
                gamerpic: path(s.gamerpic),
                font: path(s.font),
                // (the player's time isn't the host's to say)
                time_left: variable("POGUE_OVERLAY_TIME_LEFT").filter(|v| !v.is_empty()).map(PathBuf::from),
                colour: s.color & 0xffffff,
                menu: s.menu,
                bar: s.bar,
                pause: s.pause,
                pause_item: s.pause_item,
                disconnect: match s.disconnect {
                    0 => Disconnect::Nothing,
                    2 => Disconnect::OpenAndPause,
                    _ => Disconnect::Open,
                },
                motion: s.motion,
                theme: match s.theme {
                    1 => Theme::Light,
                    2 => Theme::Dark,
                    _ => Theme::Auto,
                },
            }
        }
    };
    match catch_unwind(AssertUnwindSafe(|| Overlay::new(settings, variable, log))) {
        Ok(overlay) => Box::into_raw(Box::new(PogueOverlay { overlay: Some(overlay), open: false, paused: false, left: VecDeque::new() })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new, and isn't used again.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_free(overlay: *mut PogueOverlay) {
    if !overlay.is_null() {
        drop(Box::from_raw(overlay));
    }
}

#[no_mangle]
pub extern "C" fn pogue_overlay_in_gamescope() -> bool {
    settings::in_gamescope(variable)
}

/// A function of the header that passes its arguments on.
macro_rules! calls {
    ($($name:ident($($arg:ident: $type:ty),*) $(-> $result:ty)? { $nothing:expr } |$o:ident| $body:expr;)*) => {$(
        /// # Safety
        /// `overlay` is null or from pogue_overlay_new; the other pointers are as the header says.
        #[no_mangle]
        pub unsafe extern "C" fn $name(overlay: *mut PogueOverlay $(, $arg: $type)*) $(-> $result)? {
            with(overlay, $nothing, |$o| $body)
        }
    )*};
}

calls! {
    pogue_overlay_tick(milliseconds: u64) { () } |o| o.tick(milliseconds);
    pogue_overlay_set_size(width: i32, height: i32, scale: f32) { () } |o| o.set_size(width, height, scale);
    pogue_overlay_set_window_state(fullscreen: bool, maximized: bool, focused: bool) { () }
        |o| o.set_window_state(fullscreen, maximized, focused);
    pogue_overlay_set_dark(dark: bool) { () } |o| o.set_system_dark(dark);
    pogue_overlay_bar_height() -> i32 { 0 } |o| o.bar_height();
    pogue_overlay_spot(x: f32, y: f32) -> i32 { 0 } |o| match o.spot(x, y) {
        Spot::Picture => 0,
        Spot::Title => 1,
        Spot::Button => 2,
    };
    pogue_overlay_title_pressed(x: f32, y: f32) { () } |o| o.title_pressed(x, y);

    pogue_overlay_has_input() -> bool { false } |o| o.has_input();
    pogue_overlay_key(code: u32, down: bool, repeat: bool) -> bool { false } |o| o.key(code, down, repeat);
    pogue_overlay_pointer_moved(x: f32, y: f32) -> bool { false } |o| o.pointer_moved(x, y);
    pogue_overlay_pointer_left() { () } |o| o.pointer_left();
    pogue_overlay_pointer_button(button: u32, down: bool, x: f32, y: f32) -> bool { false }
        |o| o.pointer_button(button, down, x, y);
    pogue_overlay_wheel(up: f32) -> bool { false } |o| o.wheel(up);
    pogue_overlay_finger_down(id: u64, x: f32, y: f32) -> bool { false } |o| o.finger_down(id, x, y);
    pogue_overlay_finger_moved(id: u64, x: f32, y: f32) -> bool { false } |o| o.finger_moved(id, x, y);
    pogue_overlay_finger_up(id: u64, x: f32, y: f32, cancelled: bool) -> bool { false }
        |o| o.finger_up(id, x, y, cancelled);
    pogue_overlay_pad(id: u32, buttons: u32, left_x: i32, left_y: i32) -> u32 { buttons }
        |o| o.pad(id, buttons, left_x, left_y);
    pogue_overlay_pad_removed(id: u32) { () } |o| o.pad_removed(id);
    pogue_overlay_pad_elsewhere(id: u32) { () } |o| o.pad_elsewhere(id);
    pogue_overlay_set_pad_style(style: i32) { () } |o| o.set_pad_style(match style {
        1 => PadStyle::PlayStation,
        2 => PadStyle::Nintendo,
        _ => PadStyle::Xbox,
    });

    pogue_overlay_open() { () } |o| o.open();
    pogue_overlay_close() { () } |o| o.close();
    pogue_overlay_set_title(title: *const c_char) { () } |o| o.set_title(&text(title).unwrap_or_default());
    pogue_overlay_set_icon(width: i32, height: i32, rgba: *const u8) { () } |o| o.set_icon(picture(width, height, rgba));
    pogue_overlay_set_logo(width: i32, height: i32, rgba: *const u8) { () } |o| o.set_logo(picture(width, height, rgba));
    pogue_overlay_set_gamer(tag: *const c_char, width: i32, height: i32, rgba: *const u8) { () }
        |o| o.set_gamer(&text(tag).unwrap_or_default(), picture(width, height, rgba));
    pogue_overlay_set_state_slots(count: i32) { () } |o| o.set_state_slots(count.max(0) as usize);
    pogue_overlay_set_slot(slot: i32, saved: i64) { () } |o| if slot >= 0 { o.set_slot(slot as usize, saved) };
    pogue_overlay_state_result(worked: bool) { () } |o| o.state_result(worked);
    pogue_overlay_set_volume(volume: i32) { () } |o| o.set_volume(u32::try_from(volume).ok());
    pogue_overlay_set_screenshot(can: bool) { () } |o| o.set_screenshot(can);
    pogue_overlay_screenshot_result(worked: bool) { () } |o| o.screenshot_result(worked);
    pogue_overlay_set_battery(percent: i32, charging: bool) { () }
        |o| o.set_battery(u32::try_from(percent).ok().map(|p| (p, charging)));
    pogue_overlay_set_time(time: *const c_char) { () } |o| o.set_time(text(time).as_deref());
    pogue_overlay_remove_item(id: u32) { () } |o| o.remove_host_item(id);
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_next_change(overlay: *mut PogueOverlay) -> i32 {
    let wait = with(overlay, -1, |o| o.next_change().map_or(-1, |ms| ms.min(i32::MAX as u64) as i32));
    match overlay.as_ref() {
        // after a bug there may be actions to fetch, and the host mustn't wait with a paused game
        Some(held) if held.overlay.is_none() && (held.open || held.paused || !held.left.is_empty()) => 0,
        _ => wait,
    }
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new; `out` is null or points to an action to fill in.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_next_action(overlay: *mut PogueOverlay, out: *mut PogueOverlayAction) -> bool {
    let action = with(overlay, None, |o| o.next_action());
    let Some(held) = overlay.as_mut() else { return false };
    let action = match action {
        // after a bug the game mustn't stay as the menu left it
        None if held.overlay.is_none() => match std::iter::from_fn(|| held.left.pop_front()).find(|action| match action {
            // (only for a menu the host knows of)
            Action::SetPaused(_) => held.paused,
            Action::MenuClosed => held.open,
            _ => true,
        }) {
            None if held.paused => Some(Action::SetPaused(false)),
            None if held.open => Some(Action::MenuClosed),
            action => action,
        },
        action => action,
    };
    let Some(action) = action else { return false };
    match action {
        Action::MenuOpened => held.open = true,
        Action::MenuClosed => held.open = false,
        Action::SetPaused(on) => held.paused = on,
        _ => {}
    }
    let (kind, a, b, x, y) = match action {
        Action::MenuOpened => (1, 0, 0, 0.0, 0.0),
        Action::MenuClosed => (2, 0, 0, 0.0, 0.0),
        Action::SetPaused(on) => (3, on as i32, 0, 0.0, 0.0),
        Action::PauseSetting(on) => (4, on as i32, 0, 0.0, 0.0),
        Action::SaveState(slot) => (5, slot as i32, 0, 0.0, 0.0),
        Action::LoadState(slot) => (6, slot as i32, 0, 0.0, 0.0),
        Action::SetVolume(volume) => (7, volume as i32, 0, 0.0, 0.0),
        Action::Screenshot => (8, 0, 0, 0.0, 0.0),
        Action::HostItem(id, choice) => (9, id as i32, choice.map_or(-1, |c| c as i32), 0.0, 0.0),
        Action::Quit(bar) => (10, bar as i32, 0, 0.0, 0.0),
        Action::Minimise => (11, 0, 0, 0.0, 0.0),
        Action::SetFullScreen(on) => (12, on as i32, 0, 0.0, 0.0),
        Action::Restore => (13, 0, 0, 0.0, 0.0),
        Action::LeaveFullScreenByDrag { along, down } => (14, 0, 0, along, down),
    };
    if !out.is_null() {
        out.write(PogueOverlayAction { kind, a, b, x, y });
    }
    true
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new; `out` has room for three layers.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_layers(overlay: *mut PogueOverlay, out: *mut PogueOverlayLayer) -> i32 {
    if out.is_null() {
        return 0;
    }
    with(overlay, 0, |o| {
        let layers = o.layers();
        for (i, l) in layers.iter().enumerate() {
            out.add(i).write(PogueOverlayLayer {
                id: match l.id {
                    LayerId::Tint => 0,
                    LayerId::Panel => 1,
                    LayerId::Bar => 2,
                },
                x: l.x,
                y: l.y,
                width: l.width,
                height: l.height,
                pixel_width: l.canvas.width,
                pixel_height: l.canvas.height,
                pixels: l.canvas.pixels.as_ptr(),
                generation: l.canvas.generation,
                opacity: l.opacity,
                changed_x: l.changed.left,
                changed_y: l.changed.top,
                changed_width: l.changed.right - l.changed.left,
                changed_height: l.changed.bottom - l.changed.top,
            });
        }
        layers.len() as i32
    })
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new; the others are null or point to a number to fill in.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_picture_rect(overlay: *mut PogueOverlay, x: *mut i32, y: *mut i32, width: *mut i32, height: *mut i32) {
    let r = with(overlay, crate::draw::Rect::new(0, 0, 0, 0), |o| o.picture_rect());
    for (to, value) in [(x, r.left), (y, r.top), (width, r.right - r.left), (height, r.bottom - r.top)] {
        if !to.is_null() {
            to.write(value);
        }
    }
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new; `item` is null or points to an item with valid texts.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_set_item(overlay: *mut PogueOverlay, item: *const PogueOverlayItem) {
    let Some(item) = item.as_ref() else { return };
    let choices = if item.choices.is_null() { 0 } else { item.choice_count.clamp(0, 1000) as usize };
    let item = HostItem {
        id: item.id,
        text: text(item.text).unwrap_or_default(),
        detail: text(item.detail).unwrap_or_default(),
        choices: (0..choices).map(|i| text(*item.choices.add(i)).unwrap_or_default()).collect(),
        chosen: u32::try_from(item.chosen).ok(),
        disabled: item.disabled,
    };
    with(overlay, (), |o| o.set_host_item(item));
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new; `english` is a text; `buffer` has room for `size` bytes.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_text(
    overlay: *mut PogueOverlay, english: *const c_char, number: i32, buffer: *mut c_char, size: usize,
) -> usize {
    let english = text(english).unwrap_or_default();
    let result = with(overlay, english.clone(), |o| o.catalogue().with(&english, "number", number));
    give(&result, buffer, size)
}

/// SAFETY: `buffer` is null or has room for `size` bytes.
unsafe fn give(result: &str, buffer: *mut c_char, size: usize) -> usize {
    if !buffer.is_null() && size > 0 {
        let mut n = result.len().min(size - 1);
        while !result.is_char_boundary(n) {
            n -= 1;
        }
        std::ptr::copy_nonoverlapping(result.as_ptr().cast(), buffer, n);
        *buffer.add(n) = 0;
    }
    result.len()
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new; `original` is a text; `buffer` has room for `size` bytes.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_prepare(
    overlay: *mut PogueOverlay, original: *const c_char, across: f32, buffer: *mut c_char, size: usize,
) -> usize {
    let original = text(original).unwrap_or_default();
    let result = with(overlay, original.clone(), |o| o.prepare(&original, across));
    give(&result, buffer, size)
}

#[repr(C)]
pub struct PogueOverlayLetter {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    advance: f32,
}

/// # Safety
/// `overlay` is null or from pogue_overlay_new; `letter` is null or has room for one; `coverage` is null or has room for
/// `room` bytes.
#[no_mangle]
pub unsafe extern "C" fn pogue_overlay_letter(
    overlay: *mut PogueOverlay, character: u32, size: f32, letter: *mut PogueOverlayLetter, coverage: *mut u8, room: usize,
) -> bool {
    let Some(drawn) = with(overlay, None, |o| o.letter(character, size)) else { return false };
    if !letter.is_null() {
        let Drawn { left, top, width, height, advance, .. } = drawn;
        letter.write(PogueOverlayLetter { left, top, width, height, advance });
    }
    if !coverage.is_null() {
        if room < drawn.coverage.len() {
            return false;
        }
        std::ptr::copy_nonoverlapping(drawn.coverage.as_ptr(), coverage, drawn.coverage.len());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_function_of_the_header_is_here() {
        let names = |source: &str, before: &str| -> std::collections::BTreeSet<String> {
            let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
            source
                .lines()
                .filter(|l| l.starts_with(before) || before.is_empty() && !l.starts_with([' ', '/', '#', '*']))
                .filter_map(|l| l.find("pogue_overlay_").map(|at| &l[at..]))
                .filter_map(|l| l.split_once('('))
                .filter(|(name, _)| name.chars().all(is_name))
                .map(|(name, _)| name.to_string())
                .collect()
        };
        let header = names(include_str!("../../include/pogue_overlay.h"), "");
        let source = include_str!("capi.rs").split("#[cfg(test)]").next().unwrap();
        let mut here = names(source, "pub ");
        here.extend(names(source, "    pogue_overlay_"));
        assert!(header.len() > 40, "{header:?}");
        assert_eq!(header, here);
    }

    #[test]
    fn a_bug_only_takes_the_overlay_away() {
        unsafe {
            let mut settings = std::mem::zeroed();
            pogue_overlay_settings_init(&mut settings);
            let o = pogue_overlay_new(&settings);
            pogue_overlay_set_size(o, 1280, 720, 1.0);
            pogue_overlay_open(o);
            assert!(pogue_overlay_has_input(o));
            assert!(with(o, true, |_| panic!("on purpose")));
            assert!(!pogue_overlay_has_input(o));
            assert_eq!(pogue_overlay_pad(o, 0, 3, 0, 0), 3);
            pogue_overlay_free(o);
        }
        unsafe {
            let none = std::ptr::null_mut();
            assert_eq!(pogue_overlay_pad(none, 0, 3, 0, 0), 3);
            pogue_overlay_free(none);
        }
    }

    #[test]
    fn the_game_goes_on_after_a_bug_while_it_is_paused() {
        unsafe {
            let o = pogue_overlay_new(std::ptr::null());
            let next = || {
                let mut action = std::mem::zeroed::<PogueOverlayAction>();
                pogue_overlay_next_action(o, &mut action).then_some((action.kind, action.a))
            };
            pogue_overlay_set_size(o, 1280, 720, 1.0);
            pogue_overlay_open(o);
            assert_eq!([next(), next(), next()], [Some((1, 0)), Some((3, 1)), None]);
            with(o, (), |_| panic!("on purpose"));
            assert_eq!(pogue_overlay_next_change(o), 0);
            assert_eq!([next(), next(), next()], [Some((3, 0)), Some((2, 0)), None]);
            assert_eq!(pogue_overlay_next_change(o), -1);
            pogue_overlay_free(o);
            // what the player asked for just before isn't lost, and nothing is told twice
            let o = pogue_overlay_new(std::ptr::null());
            let next = || {
                let mut action = std::mem::zeroed::<PogueOverlayAction>();
                pogue_overlay_next_action(o, &mut action).then_some((action.kind, action.a))
            };
            pogue_overlay_set_size(o, 1280, 720, 1.0);
            pogue_overlay_open(o);
            assert_eq!([next(), next(), next()], [Some((1, 0)), Some((3, 1)), None]);
            pogue_overlay_close(o);
            pogue_overlay_title_pressed(o, 640.0, 10.0);
            pogue_overlay_title_pressed(o, 640.0, 10.0);
            with(o, (), |_| panic!("on purpose"));
            assert_eq!([next(), next(), next(), next()], [Some((3, 0)), Some((2, 0)), Some((12, 1)), None]);
            pogue_overlay_free(o);
            // the host was told nothing yet, so there is nothing to take back
            let o = pogue_overlay_new(std::ptr::null());
            pogue_overlay_set_size(o, 1280, 720, 1.0);
            pogue_overlay_open(o);
            pogue_overlay_close(o);
            pogue_overlay_open(o);
            with(o, (), |_| panic!("on purpose"));
            assert!(!pogue_overlay_next_action(o, std::ptr::null_mut()));
            assert_eq!(pogue_overlay_next_change(o), -1);
            pogue_overlay_free(o);
        }
    }

    #[test]
    fn texts_are_cut_between_letters() {
        unsafe {
            let mut settings = std::mem::zeroed();
            pogue_overlay_settings_init(&mut settings);
            settings.language = c"ru".as_ptr();
            let o = pogue_overlay_new(&settings);
            let mut buffer = [1 as c_char; 64];
            let n = pogue_overlay_text(o, c"Disc {number}".as_ptr(), 2, buffer.as_mut_ptr(), 64);
            assert_eq!(CStr::from_ptr(buffer.as_ptr()).to_str().unwrap(), "Диск 2");
            assert_eq!(n, "Диск 2".len());
            pogue_overlay_text(o, c"Disc {number}".as_ptr(), 2, buffer.as_mut_ptr(), 4);
            assert_eq!(CStr::from_ptr(buffer.as_ptr()).to_str().unwrap(), "Д");
            pogue_overlay_free(o);
        }
    }

    #[test]
    fn a_hosts_text_is_drawn_a_line_at_a_time() {
        unsafe {
            let mut settings = std::mem::zeroed();
            pogue_overlay_settings_init(&mut settings);
            settings.language = c"th".as_ptr();
            let o = pogue_overlay_new(&settings);
            let mut buffer = [1 as c_char; 16];
            assert_eq!(pogue_overlay_prepare(o, c"ตกลง".as_ptr(), 0.0, buffer.as_mut_ptr(), 16), 3);
            assert_eq!(CStr::from_ptr(buffer.as_ptr()).to_str().unwrap(), "\u{e000}");
            let mut letter: PogueOverlayLetter = std::mem::zeroed();
            let none = std::ptr::null_mut();
            assert!(pogue_overlay_letter(o, 0xe000, 20.0, &mut letter, none, 0));
            assert!(letter.width > 0 && letter.height > 0 && letter.top < 0 && letter.advance > 0.0);
            let mut coverage = vec![0; (letter.width * letter.height) as usize];
            assert!(!pogue_overlay_letter(o, 0xe000, 20.0, &mut letter, coverage.as_mut_ptr(), coverage.len() - 1));
            assert!(pogue_overlay_letter(o, 0xe000, 20.0, &mut letter, coverage.as_mut_ptr(), coverage.len()));
            assert!(coverage.iter().any(|c| *c > 0));
            assert!(!pogue_overlay_letter(o, 'a' as u32, 20.0, &mut letter, none, 0));
            pogue_overlay_free(o);
        }
    }
}
