//! The whole overlay: takes a host's events, keeps the menu's and the bar's from the game, and says what the host has to
//! do. The rules for controllers and for Steam's keys are wine-pogue's (programs/pogueoverlay/main.c, LGPL-3.0-or-later).

use std::borrow::Cow;
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;

use crate::bar::{Bar, BarEvent, Button, ZONE};
use crate::clock::Clock;
use crate::draw::{Canvas, Picture, Rect};
use crate::i18n::{self, Catalogue};
use crate::letters::{Drawn, Letters};
use crate::menu::{self, Act, HostItem, Layout, Menu, Note, PadStyle, Page, Pictures, State};
use crate::settings::{Disconnect, Settings, Theme};
use crate::text::Fonts;

/// What the host has to do. The numbers are the C interface's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// The menu has the input now: release every key and button the game holds.
    MenuOpened,
    MenuClosed,
    SetPaused(bool),
    /// The player changed whether the menu pauses the game: for hosts that remember it.
    PauseSetting(bool),
    SaveState(u32),
    LoadState(u32),
    SetVolume(u32),
    Screenshot,
    /// An item of the host's, and which of its choices.
    HostItem(u32, Option<u32>),
    /// From the menu, or (true) with the bar's button.
    Quit(bool),
    Minimise,
    SetFullScreen(bool),
    /// Out of a maximised window.
    Restore,
    /// The title was dragged in full screen: a window under the pointer, held where the title was.
    LeaveFullScreenByDrag { along: f32, down: f32 },
}

pub mod pad {
    pub const A: u32 = 1 << 0;
    pub const B: u32 = 1 << 1;
    pub const BACK: u32 = 1 << 4;
    pub const START: u32 = 1 << 6;
    pub const UP: u32 = 1 << 11;
    pub const DOWN: u32 = 1 << 12;
    pub const LEFT: u32 = 1 << 13;
    pub const RIGHT: u32 = 1 << 14;
    pub const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
    pub const CHORD: u32 = BACK | B;
    pub const ACTIONS: u32 = A | B | START;
}

/// Keys, as USB numbers them (SDL's scancodes).
pub mod key {
    pub const A: u32 = 4;
    pub const D: u32 = 7;
    pub const Q: u32 = 20;
    pub const R: u32 = 21;
    pub const S: u32 = 22;
    pub const W: u32 = 26;
    pub const ENTER: u32 = 40;
    pub const ESCAPE: u32 = 41;
    pub const BACKSPACE: u32 = 42;
    pub const TAB: u32 = 43;
    pub const SPACE: u32 = 44;
    pub const RIGHT: u32 = 79;
    pub const LEFT: u32 = 80;
    pub const DOWN: u32 = 81;
    pub const UP: u32 = 82;
    pub const KEYPAD_ENTER: u32 = 88;
    pub const LEFT_SHIFT: u32 = 225;
    pub const RIGHT_SHIFT: u32 = 229;
}

const STICK: i32 = 16000;
/// Steam may type the arrows at a lighter tilt than the menu moves at.
const LIGHT_TILT: i32 = 6000;
const REPEAT_FIRST: u64 = 400;
const REPEAT: u64 = 120;
/// The two buttons of the menu, held this long, quit the game.
const QUIT_HOLD: u64 = 5000;
const STEAM_AFTER_PAD: u64 = 150;
const STEAM_BEFORE_PAD: u64 = 100;
const PAD_STEADY: u64 = 3000;
const PAD_LOST: u64 = 1500;
const STATE_TIMEOUT: u64 = 15000;
/// A finger that starts this close to the top (in the scale's units) may be bringing the bar.
const SWIPE_FROM: f32 = 16.0;
const SWIPE: f32 = 24.0;

#[derive(Clone, Default)]
pub enum Source {
    #[default]
    None,
    File(PathBuf),
    Picture(Picture),
}

/// When a file was last written, and its size.
type Written = Option<(std::time::SystemTime, u64)>;

impl Source {
    fn written(&self) -> Written {
        let Self::File(path) = self else { return None };
        let about = std::fs::metadata(path).ok()?;
        Some((about.modified().ok()?, about.len()))
    }

    /// Surely the same: what is in a file may have changed.
    fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::Picture(a), Self::Picture(b)) => a == b,
            _ => false,
        }
    }
}

struct Pad {
    id: u32,
    buttons: u32,
    x: i32,
    y: i32,
    /// Kept from the game until let go.
    blocked: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Closed,
    Opening(u64),
    Open,
    Closing(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum Holder {
    Game,
    Bar,
    Menu,
    /// The game's until the menu opened: it does nothing in it.
    Stale,
}

struct Finger {
    id: u64,
    holder: Holder,
    y: f32,
    moved: bool,
    edge: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayerId {
    Tint,
    Panel,
    Bar,
}

/// A picture to draw over the game, stretched to `width` x `height` at `x`, `y`.
pub struct Layer<'a> {
    pub id: LayerId,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub canvas: &'a Canvas,
    pub opacity: f32,
    /// What changed since the last time; nothing if empty.
    pub changed: Rect,
}

/// Where a point in the window is, for moving and resizing it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    Picture,
    Title,
    Button,
}

type Log = Box<dyn Fn(&str)>;

/// The picture of `source`, which is none from then on if it can't be read.
fn load<'a>(source: &'a mut Source, log: &Log) -> Option<Cow<'a, Picture>> {
    if let Source::File(path) = &*source {
        match Picture::load(path) {
            Ok(picture) => return Some(Cow::Owned(picture)),
            Err(e) => log(&format!("can't read the picture {}: {e}", path.display())),
        }
        *source = Source::None;
    }
    match source {
        Source::Picture(picture) => Some(Cow::Borrowed(picture)),
        _ => None,
    }
}

pub struct Overlay {
    settings: Settings,
    log: Log,
    now: u64,
    started: bool,
    width: i32,
    height: i32,
    full_screen: bool,
    maximised: bool,
    system_dark: bool,
    focus: bool,
    catalogue: Catalogue,
    clock: Clock,
    fonts: Fonts,
    letters: Letters,
    state: State,
    icon: Source,
    logo: Source,
    gamerpic: Source,
    pictures: Pictures,
    /// The sizes and files `pictures` were made for. They stay while the menu is closed, or each opening would read the
    /// files again.
    pictures_for: Option<([i32; 4], [Written; 3])>,
    menu: Option<Menu>,
    phase: Phase,
    bar: Option<Bar>,
    actions: VecDeque<Action>,
    time_shown: String,
    time_checked: u64,
    drifted: u64,
    /// How fast the stripes move, 0 to 1.
    drift_speed: f32,
    /// When the player last did something.
    active_at: u64,
    pointer: Option<(f32, f32)>,
    volume_before_mute: u32,
    /// A state being saved, or (true) loaded, and until when.
    busy: Option<(u32, bool, u64)>,

    keys_held: BTreeSet<u32>,
    keys_blocked: BTreeSet<u32>,
    /// Held since before the menu opened: they do nothing in it.
    keys_stale: BTreeSet<u32>,
    steam_keys: Vec<(u32, u64)>,

    pads: Vec<Pad>,
    pad_last: u32,
    pad_armed: u32,
    pad_seen: u32,
    pad_changed: Option<u64>,
    pad_repeat_at: u64,
    /// The menu's two buttons are down: when they quit, once the clock has said when they came down.
    quit_hold: Option<Option<u64>>,
    pads_steady: usize,
    pads_changed_at: u64,
    pads_lost_at: Option<u64>,

    mouse: Vec<(u32, Holder)>,
    fingers: Vec<Finger>,
}

impl Overlay {
    pub fn new(settings: Settings, get: impl Fn(&str) -> Option<String>, log: Log) -> Self {
        let language = i18n::find(&settings.language).unwrap_or_else(|| {
            if !settings.language.is_empty() {
                log(&format!("no language {}", settings.language));
            }
            i18n::from_environment(get)
        });
        let file = |path: &Option<PathBuf>| path.clone().map_or(Source::None, Source::File);
        let mut overlay = Self {
            log: Box::new(|_| {}),
            now: 0,
            started: false,
            width: 0,
            height: 0,
            full_screen: false,
            maximised: false,
            system_dark: true,
            focus: true,
            catalogue: Catalogue::new(language),
            clock: Clock::new(),
            fonts: Fonts::new(language.code, settings.font.as_deref(), &log),
            letters: Letters::default(),
            state: State {
                title: settings.title.clone(),
                slots: Vec::new(),
                volume: None,
                screenshot: false,
                pause_item: settings.pause_item,
                paused: false,
                host_items: Vec::new(),
                battery: None,
                time: None,
                gamertag: settings.gamertag.clone(),
                left: None,
                colour: settings.colour,
                pad_style: PadStyle::Xbox,
            },
            icon: file(&settings.icon),
            logo: file(&settings.logo),
            gamerpic: file(&settings.gamerpic),
            pictures: Pictures { logo: None, icon: None, gamer: None },
            pictures_for: None,
            menu: None,
            phase: Phase::Closed,
            bar: settings.bar.then(|| Bar::new(settings.menu)),
            actions: VecDeque::new(),
            time_shown: String::new(),
            time_checked: 0,
            drifted: 0,
            drift_speed: 1.0,
            active_at: 0,
            pointer: None,
            volume_before_mute: 100,
            busy: None,
            keys_held: BTreeSet::new(),
            keys_blocked: BTreeSet::new(),
            keys_stale: BTreeSet::new(),
            steam_keys: Vec::new(),
            pads: Vec::new(),
            pad_last: 0,
            pad_armed: 0,
            pad_seen: 0,
            pad_changed: None,
            pad_repeat_at: 0,
            quit_hold: None,
            pads_steady: 0,
            pads_changed_at: 0,
            pads_lost_at: None,
            mouse: Vec::new(),
            fingers: Vec::new(),
            settings,
        };
        overlay.log = log;
        overlay.bar_changed();
        overlay
    }

    pub fn has_bar(&self) -> bool {
        self.bar.is_some()
    }

    /// One of the host's own texts, for `letter` to draw.
    pub fn prepare(&mut self, text: &str, across: f32) -> String {
        self.letters.prepare(&mut self.fonts, text, across)
    }

    pub fn letter(&mut self, letter: u32, size: f32) -> Option<Drawn> {
        self.letters.draw(&mut self.fonts, letter, size)
    }

    pub fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    /// The menu has the input: nothing of it may reach the game.
    pub fn has_input(&self) -> bool {
        matches!(self.phase, Phase::Opening(_) | Phase::Open)
    }

    pub fn next_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }

    /// All of them, for when nothing else of the overlay can be used any more.
    pub(crate) fn take_actions(&mut self) -> VecDeque<Action> {
        std::mem::take(&mut self.actions)
    }

    // ---- the window

    /// The window's size in pixels, and the display's scale.
    pub fn set_size(&mut self, width: i32, height: i32, scale: f32) {
        let scale = if scale.is_finite() { scale.clamp(0.5, 8.0) } else { 1.0 };
        let (width, height) = (width.clamp(0, 16384), height.clamp(0, 16384));
        if let Some(bar) = &mut self.bar {
            if (bar.scale, bar.width) != (scale, width) {
                let fit = bar.scale != scale || bar.icon.is_none();
                bar.scale = scale;
                bar.width = width;
                bar.redraw();
                if fit {
                    self.fit_bar_icon();
                }
            }
        }
        (self.width, self.height) = (width, height);
        self.lay_out();
    }

    pub fn set_window_state(&mut self, full_screen: bool, maximised: bool, focus: bool) {
        if (full_screen, maximised) != (self.full_screen, self.maximised) {
            (self.full_screen, self.maximised) = (full_screen, maximised);
            if let Some(bar) = &mut self.bar {
                bar.hide();
                bar.full_screen = full_screen;
                bar.maximised = maximised;
                bar.canvas = None;
            }
            self.mouse.retain(|m| m.1 != Holder::Bar);
            self.lay_out();
        }
        if focus != self.focus {
            self.focus = focus;
            self.bar_changed();
            if !focus {
                self.release_input();
            }
        }
    }

    /// The window lost the keyboard, so what goes up now isn't seen.
    fn release_input(&mut self) {
        self.keys_held.clear();
        self.keys_blocked.clear();
        self.keys_stale.clear();
        self.steam_keys.clear();
        self.mouse.clear();
        self.fingers.clear();
        if let Some(bar) = &mut self.bar {
            if self.full_screen || bar.captured {
                bar.hide();
            }
        }
    }

    pub fn set_system_dark(&mut self, dark: bool) {
        self.system_dark = dark;
        self.bar_changed();
    }

    fn bar_changed(&mut self) {
        let dark = match self.settings.theme {
            Theme::Auto => self.system_dark,
            theme => theme == Theme::Dark,
        };
        let (title, inactive) = (&self.state.title, !self.focus);
        if let Some(bar) = &mut self.bar {
            if (bar.dark, bar.inactive, &bar.title) != (dark, inactive, title) {
                (bar.dark, bar.inactive) = (dark, inactive);
                bar.title.clone_from(title);
                bar.redraw();
            }
        }
    }

    /// Where the game's picture goes: below the bar in a window.
    pub fn picture_rect(&self) -> Rect {
        let top = self.bar.as_ref().map_or(0, |b| b.above()).min(self.height);
        Rect::new(0, top, self.width, self.height)
    }

    pub fn bar_height(&self) -> i32 {
        self.bar.as_ref().map_or(0, |b| b.height())
    }

    pub fn spot(&self, x: f32, y: f32) -> Spot {
        match &self.bar {
            Some(bar) if bar.is_over(x, y) => if bar.button_at(x).is_some() { Spot::Button } else { Spot::Title },
            _ => Spot::Picture,
        }
    }

    /// For a helper whose desktop moves the window: the title was pressed, which the overlay doesn't see otherwise.
    pub fn title_pressed(&mut self, x: f32, y: f32) {
        let now = self.now;
        if let Some(BarEvent::DoubleClick) = self.bar.as_mut().and_then(|b| b.title_clicked(x, y, now)) {
            self.toggle_full_screen();
        }
    }

    fn toggle_full_screen(&mut self) {
        self.actions.push_back(if self.maximised && !self.full_screen {
            Action::Restore
        } else {
            Action::SetFullScreen(!self.full_screen)
        });
    }

    // ---- what the menu shows

    fn fit_bar_icon(&mut self) {
        let Some(bar) = &mut self.bar else { return };
        let size = (20.0 * bar.scale) as i32;
        bar.icon = load(&mut self.icon, &self.log).map(|i| i.fitted(size, size));
        bar.redraw();
    }

    fn fit_pictures(&mut self) {
        let s = self.layout().s;
        let sizes = [340.0, 132.0, 30.0, 26.0].map(|v| ((v * s) as i32).max(1));
        let made_for = Some((sizes, [&self.icon, &self.logo, &self.gamerpic].map(Source::written)));
        if self.pictures_for == made_for {
            return;
        }
        self.pictures_for = made_for;
        let [width, height, small, player] = sizes;
        let icon = load(&mut self.icon, &self.log);
        let logo = load(&mut self.logo, &self.log);
        let gamer = load(&mut self.gamerpic, &self.log);
        self.pictures = Pictures {
            icon: icon.as_ref().filter(|_| logo.is_some()).map(|i| i.fitted(small, small)),
            logo: logo.or(icon).map(|l| l.fitted(width, height)),
            gamer: gamer.map(|g| g.fitted(player, player)),
        };
    }

    pub fn set_title(&mut self, title: &str) {
        if self.state.title == title {
            return;
        }
        self.state.title = title.to_string();
        self.bar_changed();
        self.redraw();
    }

    pub fn set_icon(&mut self, icon: Source) {
        if self.icon.is(&icon) {
            return;
        }
        self.icon = icon;
        self.fit_bar_icon();
        self.pictures_changed();
    }

    pub fn set_logo(&mut self, logo: Source) {
        if self.logo.is(&logo) {
            return;
        }
        self.logo = logo;
        self.pictures_changed();
    }

    pub fn set_gamer(&mut self, tag: &str, picture: Source) {
        if self.state.gamertag == tag && self.gamerpic.is(&picture) {
            return;
        }
        self.state.gamertag = tag.to_string();
        self.gamerpic = picture;
        self.pictures_changed();
    }

    fn pictures_changed(&mut self) {
        self.pictures_for = None;
        self.pictures = Pictures { logo: None, icon: None, gamer: None };
        if self.menu.is_some() {
            self.fit_pictures();
            self.redraw();
        }
    }

    /// How many states the host can save; 0: none, and no such items.
    pub fn set_state_slots(&mut self, count: usize) {
        let count = count.min(100);
        if count != self.state.slots.len() {
            self.state.slots.resize(count, 0);
            self.rebuild();
        }
    }

    /// When a slot was saved, in seconds since 1970; 0: it is empty.
    pub fn set_slot(&mut self, slot: usize, saved: i64) {
        let saved = saved.max(0);
        if let Some(s) = self.state.slots.get_mut(slot).filter(|s| **s != saved) {
            *s = saved;
            self.rebuild();
        }
    }

    /// How the last save or load went. The menu closes once a state is loaded.
    pub fn state_result(&mut self, worked: bool) {
        let Some((slot, loading, _)) = self.busy.take() else { return };
        if worked && loading {
            return self.close();
        }
        if worked {
            if let Some(s) = self.state.slots.get_mut(slot as usize) {
                *s = Clock::now();
            }
            self.rebuild();
        }
        self.set_note(match (loading, worked) {
            (true, _) => Note::LoadFailed(slot),
            (false, true) => Note::Saved(slot),
            (false, false) => Note::SaveFailed(slot),
        });
    }

    pub fn screenshot_result(&mut self, worked: bool) {
        self.set_note(if worked { Note::ScreenshotSaved } else { Note::ScreenshotFailed });
    }

    fn set_note(&mut self, note: Note) {
        if let Some(menu) = &mut self.menu {
            menu.note = Some(note);
            menu.dirty = true;
        }
    }

    pub fn set_volume(&mut self, volume: Option<u32>) {
        let volume = volume.map(|v| v.min(100));
        if volume != self.state.volume {
            self.state.volume = volume;
            self.rebuild();
        }
    }

    pub fn set_screenshot(&mut self, can: bool) {
        if can != self.state.screenshot {
            self.state.screenshot = can;
            self.rebuild();
        }
    }

    pub fn set_battery(&mut self, battery: Option<(u32, bool)>) {
        if battery != self.state.battery {
            self.state.battery = battery;
            self.redraw();
        }
    }

    pub fn set_time(&mut self, time: Option<&str>) {
        if time != self.state.time.as_deref() {
            self.state.time = time.map(str::to_string);
            self.time_checked = 0;
        }
    }

    pub fn set_pad_style(&mut self, style: PadStyle) {
        if style != self.state.pad_style {
            self.state.pad_style = style;
            self.redraw();
        }
    }

    /// Adds an item of the host's before Volume, or changes it.
    pub fn set_host_item(&mut self, item: HostItem) {
        match self.state.host_items.iter_mut().find(|i| i.id == item.id) {
            Some(old) if *old == item => return,
            Some(old) => *old = item,
            None => self.state.host_items.push(item),
        }
        self.rebuild();
    }

    pub fn remove_host_item(&mut self, id: u32) {
        self.state.host_items.retain(|i| i.id != id);
        if self.menu.as_ref().is_some_and(|m| m.page == Page::Host(id)) {
            self.go(Page::Main, None);
        }
        self.rebuild();
    }

    fn redraw(&mut self) {
        if let Some(menu) = &mut self.menu {
            menu.dirty = true;
        }
    }

    fn rebuild(&mut self) {
        if let Some(menu) = &mut self.menu {
            menu.build(&self.state, &self.catalogue, &self.clock);
        }
    }

    fn go(&mut self, page: Page, select: Option<Act>) {
        if let Some(menu) = &mut self.menu {
            menu.go(page, select, &self.state, &self.catalogue, &self.clock);
        }
    }

    // ---- opening and closing

    fn layout(&self) -> Layout {
        let picture = self.picture_rect();
        Layout::new(picture.right - picture.left, picture.bottom - picture.top, self.catalogue.language.rtl)
    }

    fn lay_out(&mut self) {
        let layout = self.layout();
        if self.menu.as_ref().is_some_and(|m| m.layout != layout) {
            self.fonts.forget();
            self.fit_pictures();
            if let Some(menu) = &mut self.menu {
                menu.resize(layout, &self.state);
            }
        }
    }

    pub fn open(&mut self) {
        self.open_menu(self.settings.pause);
    }

    fn open_menu(&mut self, pause: bool) {
        if !self.settings.menu || self.has_input() || self.width <= 0 || self.height <= 0 {
            return;
        }
        // what the game holds is the menu's from here, until it is let go
        self.keys_stale = self.keys_held.clone();
        self.keys_blocked.extend(self.keys_held.iter().copied());
        self.steam_keys.clear();
        for pad in &mut self.pads {
            pad.blocked |= pad.buttons;
        }
        for held in self.mouse.iter_mut().filter(|m| m.1 == Holder::Game) {
            held.1 = Holder::Stale;
        }
        for finger in self.fingers.iter_mut().filter(|f| f.holder == Holder::Game) {
            finger.holder = Holder::Stale;
        }
        self.pad_armed = 0;
        self.actions.push_back(Action::MenuOpened);
        self.state.paused = false;
        self.busy = None;
        if pause {
            self.pause(true);
        }
        // one still sliding out comes back as a new one
        self.fit_pictures();
        self.menu = Some(Menu::new(self.layout(), &self.state, &self.catalogue, &self.clock));
        self.phase = if self.settings.motion { Phase::Opening(self.now) } else { Phase::Open };
        self.drifted = self.now;
        self.drift_speed = 1.0;
        self.active_at = self.now;
        self.time_checked = 0;
        self.check_time();
    }

    /// Gives the game its input back at once; the panel slides out over it.
    pub fn close(&mut self) {
        if !self.has_input() {
            return;
        }
        self.busy = None;
        self.pause(false);
        self.actions.push_back(Action::MenuClosed);
        for pad in &mut self.pads {
            pad.blocked |= pad.buttons;
        }
        self.pad_armed = 0;
        self.steam_keys.clear();
        self.phase = Phase::Closing(self.now);
        if !self.settings.motion {
            self.closed();
        }
    }

    fn closed(&mut self) {
        self.phase = Phase::Closed;
        self.menu = None;
        self.fonts.forget();
    }

    fn pause(&mut self, pause: bool) {
        if self.state.paused != pause {
            self.state.paused = pause;
            self.actions.push_back(Action::SetPaused(pause));
        }
    }

    fn toggle_menu(&mut self) {
        if self.has_input() {
            self.close();
        } else {
            self.open();
        }
    }

    // ---- choosing

    fn back(&mut self) {
        let from = match self.menu.as_ref().map(|m| m.page) {
            None => return,
            Some(Page::Main) => return self.close(),
            Some(page) => page,
        };
        self.go(Page::Main, Some(Act::Open(from)));
    }

    fn activate(&mut self, item: usize) {
        let Some(item) = self.menu.as_ref().and_then(|m| m.items.get(item)).filter(|i| !i.disabled) else { return };
        match item.act {
            Act::Resume => self.close(),
            Act::Back => self.back(),
            Act::Pause => {
                self.settings.pause = !self.state.paused;
                self.pause(self.settings.pause);
                self.actions.push_back(Action::PauseSetting(self.settings.pause));
                self.rebuild();
            }
            Act::Open(page) => {
                let select = match page {
                    Page::Quit => Some(Act::Back),
                    Page::Host(id) => {
                        let item = self.state.host_items.iter().find(|i| i.id == id);
                        item.and_then(|i| i.chosen).map(|c| Act::Choose(id, c))
                    }
                    _ => None,
                };
                self.go(page, select);
            }
            // one at a time
            Act::SaveSlot(_) | Act::LoadSlot(_) if self.busy.is_some() => {}
            Act::SaveSlot(slot) => {
                self.busy = Some((slot, false, self.now + STATE_TIMEOUT));
                self.set_note(Note::Saving(slot));
                self.actions.push_back(Action::SaveState(slot));
            }
            Act::LoadSlot(slot) => {
                self.busy = Some((slot, true, self.now + STATE_TIMEOUT));
                self.set_note(Note::Loading(slot));
                self.actions.push_back(Action::LoadState(slot));
            }
            Act::Louder => self.change_volume(true),
            Act::Quieter => self.change_volume(false),
            Act::Mute => {
                let volume = self.state.volume.unwrap_or(0);
                if volume > 0 {
                    self.volume_before_mute = volume;
                }
                self.volume(if volume > 0 { 0 } else { self.volume_before_mute.max(10) });
            }
            Act::Screenshot => self.actions.push_back(Action::Screenshot),
            Act::Quit => {
                // before the game runs again, so it can stay still
                self.actions.push_back(Action::Quit(false));
                self.close();
            }
            Act::Host(id) => self.actions.push_back(Action::HostItem(id, None)),
            Act::Choose(id, choice) => {
                self.actions.push_back(Action::HostItem(id, Some(choice)));
                self.go(Page::Main, Some(Act::Open(Page::Host(id))));
            }
        }
    }

    /// To the next whole 10 %.
    fn change_volume(&mut self, up: bool) {
        let volume = self.state.volume.unwrap_or(0);
        self.volume(if up { (volume / 10 + 1) * 10 } else { (volume.div_ceil(10) * 10).saturating_sub(10) });
    }

    fn volume(&mut self, volume: u32) {
        let volume = volume.min(100);
        if self.state.volume.is_some_and(|v| v != volume) {
            self.state.volume = Some(volume);
            self.actions.push_back(Action::SetVolume(volume));
            self.rebuild();
        }
    }

    /// Left and right set the volume while its item is selected: it rises the way the language is written.
    fn sideways(&mut self, right: bool) {
        if self.menu.as_ref().is_some_and(|m| m.items[m.selected].arrows) {
            self.change_volume(right != self.catalogue.language.rtl);
        }
    }

    fn step(&mut self, direction: isize) {
        if let Some(menu) = &mut self.menu {
            menu.step(direction);
        }
    }

    fn activate_selected(&mut self) {
        if let Some(selected) = self.menu.as_ref().map(|m| m.selected) {
            self.activate(selected);
        }
    }

    // ---- the keyboard

    /// Returns whether the key is the overlay's: the game must not see it then.
    pub fn key(&mut self, code: u32, down: bool, repeat: bool) -> bool {
        self.active_at = self.now;
        if !down {
            self.keys_held.remove(&code);
            self.keys_stale.remove(&code);
            return self.keys_blocked.remove(&code) || self.has_input();
        }
        let shift = [key::LEFT_SHIFT, key::RIGHT_SHIFT].iter().any(|k| self.keys_held.contains(k));
        let first = self.keys_held.insert(code) && !repeat;
        if code == key::ESCAPE && shift && self.settings.menu && first {
            self.keys_blocked.insert(code);
            self.toggle_menu();
            return true;
        }
        if !self.has_input() {
            return self.keys_blocked.contains(&code);
        }
        self.keys_blocked.insert(code);
        let direction = matches!(code, key::UP | key::DOWN | key::LEFT | key::RIGHT | key::W | key::A | key::S | key::D);
        if self.keys_stale.contains(&code) || (!first && !direction) {
            return true;
        }
        let steam = matches!(code, key::UP | key::DOWN | key::LEFT | key::RIGHT | key::ENTER | key::ESCAPE | key::TAB
            | key::SPACE | key::BACKSPACE);
        if steam && !self.pads.is_empty() {
            let just = self.pad_changed.is_some_and(|at| self.now - at < STEAM_AFTER_PAD);
            if self.pad_seen == 0 && !just && self.steam_keys.len() < 8 {
                self.steam_keys.push((code, self.now));
            }
            return true;
        }
        self.menu_key(code);
        true
    }

    fn menu_key(&mut self, code: u32) {
        let main = self.menu.as_ref().is_some_and(|m| m.page == Page::Main);
        match code {
            key::UP | key::W => self.step(-1),
            key::DOWN | key::S | key::TAB => self.step(1),
            key::LEFT | key::A => self.sideways(false),
            key::RIGHT | key::D => self.sideways(true),
            key::ENTER | key::KEYPAD_ENTER | key::SPACE => self.activate_selected(),
            key::ESCAPE | key::BACKSPACE => self.back(),
            key::R if main => self.close(),
            key::Q if main => self.go(Page::Quit, Some(Act::Back)),
            _ => {}
        }
    }

    // ---- controllers

    /// A controller's buttons and left stick now. Returns the buttons the game may see.
    pub fn pad(&mut self, id: u32, buttons: u32, x: i32, y: i32) -> u32 {
        let at = match self.pads.iter().position(|p| p.id == id) {
            Some(at) => at,
            None => {
                self.pads.push(Pad { id, buttons: 0, x: 0, y: 0, blocked: 0 });
                self.pads_changed_at = self.now;
                self.pads_came_back();
                self.pads.len() - 1
            }
        };
        let pad = &mut self.pads[at];
        (pad.buttons, pad.x, pad.y) = (buttons, x, y);
        // let go: the next press is the game's again
        pad.blocked &= buttons;
        // that B is never the game's
        if self.settings.menu && buttons & pad::CHORD == pad::CHORD {
            pad.blocked |= pad::B;
        }
        self.pads_changed();
        if self.has_input() {
            self.pads[at].blocked |= buttons;
            return 0;
        }
        buttons & !self.pads[at].blocked
    }

    pub fn pad_removed(&mut self, id: u32) {
        let before = self.pads.len();
        self.pads.retain(|p| p.id != id);
        if self.pads.len() != before {
            self.pads_changed_at = self.now;
            self.pads_changed();
        }
    }

    /// It is another program's now, and `pad` tells of it again once it is this one's: not lost, whatever becomes of it there.
    pub fn pad_elsewhere(&mut self, id: u32) {
        self.pad_removed(id);
        self.pads_steady = self.pads_steady.min(self.pads.len());
    }

    /// "Controller disconnected" is over.
    fn pads_came_back(&mut self) {
        if self.pads.len() >= self.pads_steady {
            if let Some(menu) = self.menu.as_mut().filter(|m| m.note == Some(Note::Disconnected)) {
                menu.note = None;
                menu.dirty = true;
            }
        }
    }

    fn pads_together(&self, threshold: i32) -> u32 {
        self.pads.iter().fold(0, |all, p| {
            all | p.buttons
                | if p.y < -threshold { pad::UP } else { 0 }
                | if p.y > threshold { pad::DOWN } else { 0 }
                | if p.x < -threshold { pad::LEFT } else { 0 }
                | if p.x > threshold { pad::RIGHT } else { 0 }
        })
    }

    fn pads_changed(&mut self) {
        let light = self.pads_together(LIGHT_TILT);
        if light != self.pad_seen {
            self.pad_seen = light;
            self.pad_changed = Some(self.now);
            self.active_at = self.now;
            // Steam typed these for it
            self.steam_keys.clear();
        }
        let buttons = self.pads_together(STICK);
        let last = std::mem::replace(&mut self.pad_last, buttons);
        let is_chord = |b: u32| b & pad::CHORD == pad::CHORD;
        if !is_chord(buttons) {
            self.quit_hold = None;
        } else if !is_chord(last) {
            // the host may have slept until now: the next tick says when this was
            self.quit_hold = self.settings.menu.then_some(None);
            self.toggle_menu();
            return;
        }
        if !self.has_input() {
            return;
        }
        let pressed = buttons & !last;
        let released = last & !buttons & self.pad_armed;
        // they act when let go, so the game, back in front, doesn't get the press
        self.pad_armed = (self.pad_armed | (pressed & pad::ACTIONS)) & buttons;
        if pressed & pad::DIRECTIONS != 0 {
            self.pad_repeat_at = self.now + REPEAT_FIRST;
            self.pad_direction(pressed);
        }
        if released & pad::A != 0 {
            self.activate_selected();
        } else if released & pad::B != 0 {
            self.back();
        } else if released & pad::START != 0 {
            self.close();
        }
    }

    fn pad_direction(&mut self, buttons: u32) {
        if buttons & pad::UP != 0 {
            self.step(-1);
        } else if buttons & pad::DOWN != 0 {
            self.step(1);
        } else if buttons & pad::LEFT != 0 {
            self.sideways(false);
        } else if buttons & pad::RIGHT != 0 {
            self.sideways(true);
        }
    }

    // ---- the pointer

    fn bar_event(&mut self, event: Option<BarEvent>) {
        match event {
            None => {}
            Some(BarEvent::Press(Button::Menu)) => self.toggle_menu(),
            Some(BarEvent::Press(Button::Minimise)) => self.actions.push_back(Action::Minimise),
            Some(BarEvent::Press(Button::FullScreen)) => self.toggle_full_screen(),
            Some(BarEvent::Press(Button::Close)) => self.actions.push_back(Action::Quit(true)),
            Some(BarEvent::DoubleClick) => self.toggle_full_screen(),
            Some(BarEvent::DragOut(along, down)) => {
                self.actions.push_back(Action::LeaveFullScreenByDrag { along, down });
            }
        }
    }

    /// The pointer in the window, in pixels. Returns whether it is the overlay's.
    pub fn pointer_moved(&mut self, x: f32, y: f32) -> bool {
        // some hosts tell where it is at every frame
        if self.pointer.replace((x, y)) != Some((x, y)) {
            self.active_at = self.now;
        }
        // a drag begun in the game stays the game's, and doesn't bring the bar
        if self.mouse.iter().any(|m| m.1 == Holder::Game) {
            return false;
        }
        let now = self.now;
        let (mut on_bar, mut event) = (false, None);
        if let Some(bar) = &mut self.bar {
            (on_bar, event) = bar.pointer_moved(x, y, now, false);
        }
        self.bar_event(event);
        if !self.has_input() {
            return on_bar || self.mouse.iter().any(|m| m.1 != Holder::Game);
        }
        let top = self.picture_rect().top as f32;
        if let Some(menu) = &mut self.menu {
            let item = if on_bar { None } else { menu.item_at(x, y - top) };
            menu.point_at(item);
        }
        true
    }

    pub fn pointer_left(&mut self) {
        if let Some(bar) = &mut self.bar {
            bar.pointer_left();
        }
        if let Some(menu) = &mut self.menu {
            menu.point_at(None);
        }
    }

    /// A mouse button: 1 is the left, 3 the right.
    pub fn pointer_button(&mut self, button: u32, down: bool, x: f32, y: f32) -> bool {
        self.active_at = self.now;
        let now = self.now;
        if down {
            let on_bar = match &mut self.bar {
                Some(bar) if button == 1 => bar.pointer_down(x, y, now, false),
                Some(bar) => bar.is_over(x, y),
                None => false,
            };
            let holder = if on_bar {
                Holder::Bar
            } else if self.has_input() {
                Holder::Menu
            } else {
                Holder::Game
            };
            self.mouse.retain(|m| m.0 != button);
            self.mouse.push((button, holder));
            return holder != Holder::Game;
        }
        let holder = match self.mouse.iter().position(|m| m.0 == button) {
            Some(at) => self.mouse.remove(at).1,
            // pressed before the overlay saw anything
            None => return self.has_input(),
        };
        match holder {
            Holder::Game => return false,
            Holder::Bar if button == 1 => {
                let event = self.bar.as_mut().and_then(|b| b.pointer_up(x, y, now));
                self.bar_event(event);
            }
            Holder::Bar | Holder::Stale => {}
            Holder::Menu if !self.has_input() => {}
            Holder::Menu if button == 1 => self.click(x, y),
            Holder::Menu if button == 3 => self.back(),
            Holder::Menu => {}
        }
        true
    }

    fn click(&mut self, x: f32, y: f32) {
        let y = y - self.picture_rect().top as f32;
        let Some(menu) = &mut self.menu else { return };
        if let Some(item) = menu.item_at(x, y) {
            menu.point_at(Some(item));
            self.activate(item);
        } else if menu.is_beside(x, y) {
            self.back();
        }
    }

    /// The wheel: up is more than 0.
    pub fn wheel(&mut self, up: f32) -> bool {
        if self.has_input() && up != 0.0 {
            self.active_at = self.now;
            self.step(if up > 0.0 { -1 } else { 1 });
        }
        self.has_input()
    }

    pub fn finger_down(&mut self, id: u64, x: f32, y: f32) -> bool {
        self.active_at = self.now;
        let now = self.now;
        let mut finger = Finger { id, holder: Holder::Game, y, moved: false, edge: false };
        if let Some(bar) = &mut self.bar {
            if bar.pointer_down(x, y, now, true) {
                finger.holder = Holder::Bar;
            } else if self.full_screen && y < SWIPE_FROM.max(ZONE) * bar.scale {
                finger.holder = Holder::Bar;
                finger.edge = true;
            }
        }
        if finger.holder == Holder::Game && self.has_input() {
            finger.holder = Holder::Menu;
            let top = self.picture_rect().top as f32;
            if let Some(menu) = &mut self.menu {
                let item = menu.item_at(x, y - top);
                menu.point_at(item);
            }
        }
        let ours = finger.holder != Holder::Game;
        self.fingers.retain(|f| f.id != id);
        self.fingers.push(finger);
        ours
    }

    pub fn finger_moved(&mut self, id: u64, x: f32, y: f32) -> bool {
        self.active_at = self.now;
        let now = self.now;
        let row = 48.0 * self.layout().s;
        let Some(finger) = self.fingers.iter_mut().find(|f| f.id == id) else { return self.has_input() };
        match finger.holder {
            Holder::Game => return false,
            Holder::Stale => {}
            Holder::Bar if finger.edge => {
                if let Some(bar) = self.bar.as_mut().filter(|b| y - finger.y > SWIPE * b.scale) {
                    bar.swiped(now);
                }
            }
            Holder::Bar => {
                let event = self.bar.as_mut().and_then(|b| b.pointer_moved(x, y, now, true).1);
                self.bar_event(event);
            }
            Holder::Menu => {
                // dragging scrolls a long list
                let rows = ((finger.y - y) / row) as i32;
                if rows != 0 {
                    finger.y -= rows as f32 * row;
                    finger.moved = true;
                    if let Some(menu) = &mut self.menu {
                        menu.scroll(rows);
                    }
                }
            }
        }
        true
    }

    /// `cancelled`: the desktop took it over, so it does nothing.
    pub fn finger_up(&mut self, id: u64, x: f32, y: f32, cancelled: bool) -> bool {
        self.active_at = self.now;
        let now = self.now;
        let Some(at) = self.fingers.iter().position(|f| f.id == id) else { return self.has_input() };
        let finger = self.fingers.remove(at);
        match finger.holder {
            Holder::Game => return false,
            Holder::Stale => {}
            Holder::Bar if finger.edge => {}
            Holder::Bar => {
                let event = self.bar.as_mut().and_then(|b| b.pointer_up(x, y, now));
                self.bar_event(event.filter(|_| !cancelled));
            }
            Holder::Menu => {
                if self.has_input() && !finger.moved && !cancelled {
                    self.click(x, y);
                }
                if let Some(menu) = &mut self.menu {
                    menu.point_at(None);
                }
            }
        }
        true
    }

    // ---- time

    fn check_time(&mut self) {
        let time = self.state.time.clone().unwrap_or_else(|| self.clock.time(Clock::now()));
        self.time_checked = self.now;
        if time != self.time_shown {
            self.time_shown = time;
            self.redraw();
        }
        let left = self.settings.time_left.as_ref().and_then(|f| crate::clock::time_left(f));
        if left != self.state.left {
            self.state.left = left;
            self.redraw();
        }
    }

    /// Moves everything on to `now`, in milliseconds of any clock that never goes back.
    pub fn tick(&mut self, now: u64) {
        let elapsed = if self.started { now.saturating_sub(self.now) } else { 0 };
        if !self.started {
            self.started = true;
            self.pads_changed_at = now;
        }
        self.now = now.max(self.now);
        let now = self.now;
        if let Some(bar) = &mut self.bar {
            bar.tick(now, elapsed);
        }
        self.watch_pads();
        self.watch_quit_hold();
        match self.phase {
            Phase::Closed => return,
            Phase::Closing(start) => {
                if now - start >= menu::SLIDE_OUT {
                    self.closed();
                }
                return;
            }
            Phase::Opening(start) if now - start >= menu::SLIDE_IN => self.phase = Phase::Open,
            _ => {}
        }
        if self.pad_last & pad::DIRECTIONS != 0 && now >= self.pad_repeat_at {
            self.pad_repeat_at = now + REPEAT;
            self.pad_direction(self.pad_last);
        }
        while let Some(at) = self.steam_keys.iter().position(|k| now - k.1 >= STEAM_BEFORE_PAD) {
            let (code, _) = self.steam_keys.remove(at);
            self.menu_key(code);
        }
        if let Some((slot, loading, _)) = self.busy.filter(|b| now >= b.2) {
            self.busy = None;
            (self.log)(&format!("no answer from the host about slot {}", slot + 1));
            self.set_note(if loading { Note::LoadFailed(slot) } else { Note::SaveFailed(slot) });
        }
        if now - self.time_checked >= 1000 {
            self.check_time();
        }
        if self.drifting() && now - self.drifted >= menu::DRIFT_STEP {
            // the time they stood still doesn't count
            let step = if self.drift_speed == 0.0 { menu::DRIFT_STEP } else { now - self.drifted } as f32;
            self.drifted = now;
            let before = self.drift_speed;
            self.drift_speed = if self.is_idle() {
                (before - step / menu::DRIFT_SLOWING as f32).max(0.0)
            } else {
                (before + step / menu::DRIFT_STARTING as f32).min(1.0)
            };
            if let Some(menu) = &mut self.menu {
                menu.drift = (menu.drift + 0.008 * step * (before + self.drift_speed) / 2.0) % 22.0;
                menu.dirty = true;
            }
        }
    }

    fn watch_quit_hold(&mut self) {
        let Some(hold) = &mut self.quit_hold else { return };
        if self.now < *hold.get_or_insert(self.now + QUIT_HOLD) {
            return;
        }
        self.quit_hold = None;
        // as the menu's Quit Game does it; the buttons are kept from the game already
        self.actions.push_back(Action::Quit(false));
        self.close();
    }

    /// The stripes move while the game doesn't, until the player has been away for a while.
    fn drifting(&self) -> bool {
        self.state.paused && self.settings.motion && self.has_input() && (self.drift_speed > 0.0 || !self.is_idle())
    }

    fn is_idle(&self) -> bool {
        self.now - self.active_at >= menu::DRIFT_REST
    }

    /// Opens the menu if a controller that was there for a while is gone for a moment.
    fn watch_pads(&mut self) {
        let (now, count) = (self.now, self.pads.len());
        if count > self.pads_steady && now - self.pads_changed_at >= PAD_STEADY {
            self.pads_steady = count;
        }
        if count >= self.pads_steady {
            self.pads_lost_at = None;
            return;
        }
        let since = *self.pads_lost_at.get_or_insert(now);
        if now - since < PAD_LOST {
            return;
        }
        self.pads_lost_at = None;
        self.pads_steady = count;
        if self.settings.disconnect != Disconnect::Nothing && !self.has_input() {
            self.open_menu(self.settings.pause || self.settings.disconnect == Disconnect::OpenAndPause);
            self.set_note(Note::Disconnected);
        }
    }

    /// In how many milliseconds something will have changed by itself; nothing: only an event can.
    pub fn next_change(&self) -> Option<u64> {
        let mut next: Option<u64> = None;
        let mut at = |time: u64| next = Some(next.map_or(time, |n| n.min(time)));
        if let Some(bar) = self.bar.as_ref().filter(|b| b.animating()) {
            at(bar.next_change(self.now));
        }
        if self.pads.len() > self.pads_steady {
            at(self.pads_changed_at + PAD_STEADY);
        } else if self.pads.len() < self.pads_steady {
            at(self.pads_lost_at.unwrap_or(self.now) + PAD_LOST);
        }
        if let Some(hold) = self.quit_hold {
            at(hold.unwrap_or(self.now));
        }
        match self.phase {
            Phase::Closed => {}
            Phase::Opening(_) | Phase::Closing(_) => at(self.now),
            Phase::Open => {
                at(self.time_checked + 1000);
                if self.drifting() {
                    at(self.drifted + menu::DRIFT_STEP);
                }
                if self.pad_last & pad::DIRECTIONS != 0 {
                    at(self.pad_repeat_at);
                }
                if let Some(key) = self.steam_keys.first() {
                    at(key.1 + STEAM_BEFORE_PAD);
                }
                if let Some(busy) = self.busy {
                    at(busy.2);
                }
            }
        }
        next.map(|n| n.saturating_sub(self.now))
    }

    // ---- drawing

    /// What to draw over the game, in order. Draws what changed first.
    pub fn layers(&mut self) -> Vec<Layer<'_>> {
        let mut layers = Vec::new();
        let picture = self.picture_rect();
        if self.phase == Phase::Closed && self.bar.as_ref().is_none_or(|b| b.visible() == 0) {
            return layers;
        }
        if let Some(menu) = &mut self.menu {
            let elapsed = |start| self.now - start;
            let (amount, opacity) = match self.phase {
                Phase::Opening(start) => {
                    let e = elapsed(start);
                    (menu::slide(e, false), (e as f32 / menu::FADE_IN as f32).min(1.0))
                }
                Phase::Closing(start) => {
                    let amount = menu::slide(elapsed(start), true);
                    (amount, amount)
                }
                _ => (1.0, 1.0),
            };
            let whole = |c: &Canvas, changed: bool| if changed { Rect::new(0, 0, c.width, c.height) } else { Rect::new(0, 0, 0, 0) };
            let changed = if menu.dirty {
                menu.draw(&self.state, &self.pictures, &self.catalogue, &mut self.fonts, &self.time_shown)
            } else {
                Rect::new(0, 0, 0, 0)
            };
            let new_tint = std::mem::take(&mut menu.tint_is_new);
            let away = ((1.0 - amount) * menu.layout.panel_width() as f32) as i32;
            layers.push(Layer {
                id: LayerId::Tint,
                x: picture.left,
                y: picture.top,
                width: menu.layout.width,
                height: menu.layout.height,
                changed: whole(&menu.tint, new_tint),
                canvas: &menu.tint,
                opacity,
            });
            layers.push(Layer {
                id: LayerId::Panel,
                x: picture.left + menu.layout.panel_left(away),
                y: picture.top,
                width: menu.panel.width,
                height: menu.panel.height,
                changed,
                canvas: &menu.panel,
                opacity,
            });
        }
        if let Some(bar) = self.bar.as_mut().filter(|b| b.visible() > 0) {
            let changed = bar.draw(&mut self.fonts).unwrap_or(Rect::new(0, 0, 0, 0));
            let y = bar.visible() - bar.height();
            if let Some(canvas) = &bar.canvas {
                let (width, height) = (canvas.width, canvas.height);
                layers.push(Layer { id: LayerId::Bar, x: 0, y, width, height, canvas, opacity: 1.0, changed });
            }
        }
        layers
    }

    /// For the tests: nothing is kept for the menu.
    pub fn is_at_rest(&self) -> bool {
        self.phase == Phase::Closed && self.menu.is_none() && self.fonts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    struct Host {
        o: Overlay,
        now: u64,
    }

    fn host_with(change: impl Fn(&mut Settings)) -> Host {
        let mut settings = Settings { title: "Crash".into(), language: "en".into(), ..Settings::default() };
        change(&mut settings);
        let mut o = Overlay::new(settings, |_| None, Box::new(|_| {}));
        o.set_size(1280, 752, 1.0);
        let mut host = Host { o, now: 0 };
        host.run(20);
        host
    }

    fn host() -> Host {
        host_with(|_| {})
    }

    #[test]
    fn the_menu_shows_the_time_that_is_left() {
        let f = std::env::temp_dir().join(format!("pogue-overlay-menu-left-{}", std::process::id()));
        let mut h = host_with(|s| s.time_left = Some(f.clone()));
        h.o.open();
        h.run(1500);
        assert_eq!(h.o.state.left, None);
        // (more time is given while it is open)
        std::fs::write(&f, "1").unwrap();
        h.run(1500);
        assert_eq!(h.o.state.left, Some(crate::clock::Left::Minutes(0)));
        std::fs::write(&f, "unlimited").unwrap();
        h.run(1500);
        assert_eq!(h.o.state.left, Some(crate::clock::Left::Unlimited));
        std::fs::remove_file(&f).unwrap();
        h.run(1500);
        assert_eq!(h.o.state.left, None);
    }

    impl Host {
        fn run(&mut self, ms: u64) {
            let end = self.now + ms;
            while self.now < end {
                self.now += 10;
                self.o.tick(self.now);
            }
        }
        fn actions(&mut self) -> Vec<Action> {
            std::iter::from_fn(|| self.o.next_action()).collect()
        }
        fn press(&mut self, code: u32) {
            assert!(self.o.key(code, true, false));
            assert!(self.o.key(code, false, false));
        }
        fn tap(&mut self, button: u32) {
            self.o.pad(0, button, 0, 0);
            self.o.pad(0, 0, 0, 0);
        }
        fn open(&mut self) {
            self.o.open();
            self.run(300);
            self.actions();
        }
        fn selected(&self) -> &str {
            let m = self.o.menu.as_ref().expect("menu");
            &m.items[m.selected].text
        }
        fn labels(&self) -> Vec<&str> {
            self.o.menu.as_ref().expect("menu").items.iter().map(|i| i.text.as_str()).collect()
        }
        fn status_note(&self) -> Option<Note> {
            self.o.menu.as_ref().and_then(|m| m.note)
        }
        /// The middle of the item called `text`, in the window.
        fn at(&self, text: &str) -> (f32, f32) {
            let m = self.o.menu.as_ref().expect("menu");
            (0..752).map(|y| (200.0, y as f32)).find(|p| m.item_at(p.0, p.1 - 32.0).is_some_and(|i| m.items[i].text == text)).expect(text)
        }
    }

    #[test]
    fn shift_escape_opens_and_closes() {
        let mut h = host();
        assert!(!h.o.key(key::W, true, false));
        assert!(!h.o.key(key::LEFT_SHIFT, true, false));
        assert!(h.o.key(key::ESCAPE, true, false));
        assert_eq!(h.actions(), [Action::MenuOpened, Action::SetPaused(true)]);
        assert!(h.o.has_input());
        // held since the game: nothing in the menu, and nothing for the game when let go
        let selected = h.selected().to_string();
        assert!(h.o.key(key::W, true, true));
        assert_eq!(h.selected(), selected);
        assert!(h.o.key(key::ESCAPE, false, false));
        assert!(h.o.key(key::ESCAPE, true, false));
        assert_eq!(h.actions(), [Action::SetPaused(false), Action::MenuClosed]);
        assert!(!h.o.has_input());
        for code in [key::ESCAPE, key::LEFT_SHIFT, key::W] {
            assert!(h.o.key(code, false, false), "{code} was let go for the game");
        }
        assert!(!h.o.key(key::W, true, false));
        h.run(300);
        assert!(h.o.is_at_rest() || h.o.has_bar());
    }

    #[test]
    fn plain_escape_is_the_games() {
        let mut h = host();
        assert!(!h.o.key(key::ESCAPE, true, false));
        assert!(!h.o.key(key::ESCAPE, false, false));
        assert!(h.actions().is_empty());
    }

    #[test]
    fn view_and_b_open_and_the_game_never_sees_that_b() {
        let mut h = host();
        assert_eq!(h.o.pad(0, pad::A | pad::BACK, 0, 0), pad::A | pad::BACK);
        assert_eq!(h.o.pad(0, pad::A | pad::BACK | pad::B, 0, 0), 0);
        assert!(h.o.has_input());
        // let go in any order: neither acts
        assert_eq!(h.o.pad(0, pad::A | pad::B, 0, 0), 0);
        assert_eq!(h.o.pad(0, 0, 0, 0), 0);
        assert!(h.o.has_input());
        assert_eq!(h.selected(), "Resume");
        h.actions();
        h.o.pad(0, pad::BACK, 0, 0);
        assert_eq!(h.o.pad(0, pad::CHORD, 0, 0), 0);
        assert_eq!(h.actions(), [Action::SetPaused(false), Action::MenuClosed]);
        assert_eq!(h.o.pad(0, pad::B, 0, 0), 0);
        assert_eq!(h.o.pad(0, 0, 0, 0), 0);
        assert_eq!(h.o.pad(0, pad::B, 0, 0), pad::B);
    }

    #[test]
    fn the_two_buttons_held_for_five_seconds_quit() {
        let quit = |actions: Vec<Action>| actions.iter().filter(|a| **a == Action::Quit(false)).count();
        // closed by this press or opened by it
        for open_before in [false, true] {
            let mut h = host();
            if open_before {
                h.open();
            }
            h.o.pad(0, pad::BACK, 0, 0);
            h.o.pad(0, pad::CHORD, 0, 0);
            assert_eq!(h.o.has_input(), !open_before, "the press still opens or closes at once");
            h.run(4900);
            assert_eq!(quit(h.actions()), 0);
            h.run(110);
            let actions = h.actions();
            assert_eq!(quit(actions.clone()), 1);
            if !open_before {
                // before the game runs again
                assert_eq!(actions, [Action::Quit(false), Action::SetPaused(false), Action::MenuClosed]);
            }
            assert!(!h.o.has_input());
            h.run(20000);
            assert_eq!(quit(h.actions()), 0, "once a hold");
            assert_eq!(h.o.pad(0, pad::CHORD, 0, 0), 0);
            assert_eq!(h.o.pad(0, pad::B, 0, 0), 0);
        }
    }

    #[test]
    fn letting_go_or_unplugging_ends_the_hold() {
        let mut h = host();
        let quits = |h: &mut Host| h.actions().contains(&Action::Quit(false));
        for left in [0, pad::BACK, pad::B] {
            h.o.pad(0, pad::CHORD, 0, 0);
            h.run(4900);
            h.o.pad(0, left, 0, 0);
            h.run(200);
            h.o.pad(0, 0, 0, 0);
            assert!(!quits(&mut h));
        }
        // pressed again, it counts from there
        h.o.pad(0, pad::CHORD, 0, 0);
        h.run(3000);
        h.o.pad(0, pad::BACK, 0, 0);
        h.o.pad(0, pad::CHORD, 0, 0);
        h.run(4900);
        assert!(!quits(&mut h));
        h.run(110);
        assert!(quits(&mut h));
        h.o.pad(0, 0, 0, 0);
        h.o.pad(0, pad::CHORD, 0, 0);
        h.run(4000);
        h.o.pad_removed(0);
        h.run(10000);
        assert!(!quits(&mut h));
    }

    #[test]
    fn a_host_that_waits_is_woken_to_quit() {
        let mut h = host_with(|s| s.bar = false);
        // asleep for long, then the buttons: the five seconds begin now
        assert_eq!(h.o.next_change(), None);
        h.o.pad(0, pad::CHORD, 0, 0);
        h.o.pad(0, pad::BACK, 0, 0);
        h.o.pad(0, pad::CHORD, 0, 0);
        h.run(300);
        assert!(!h.o.has_input());
        h.actions();
        assert!(h.o.next_change().unwrap() <= QUIT_HOLD - 290);
        h.now += 60000;
        h.o.pad(0, 0, 0, 0);
        h.o.pad(0, pad::CHORD, 0, 0);
        h.o.tick(h.now);
        assert!(!h.actions().contains(&Action::Quit(false)));
        // paused, the stripes resting: it says itself when to wake it
        h.o.pad(0, 0, 0, 0);
        h.run(menu::DRIFT_REST + 3000);
        h.actions();
        h.o.pad(0, pad::CHORD, 0, 0);
        h.o.pad(0, 0, 0, 0);
        h.o.pad(0, pad::CHORD, 0, 0);
        assert!(h.o.has_input() && h.o.state.paused);
        h.o.tick(h.now);
        let start = h.now;
        while !h.actions().contains(&Action::Quit(false)) {
            // (while the menu slides it wants every frame)
            h.now += h.o.next_change().expect("woken").max(1);
            h.o.tick(h.now);
            assert!(h.now - start <= QUIT_HOLD);
        }
        assert_eq!(h.now - start, QUIT_HOLD);
    }

    #[test]
    fn without_a_menu_everything_is_the_games() {
        let mut h = host_with(|s| s.menu = false);
        assert_eq!(h.o.pad(0, pad::CHORD, 0, 0), pad::CHORD);
        h.o.key(key::LEFT_SHIFT, true, false);
        assert!(!h.o.key(key::ESCAPE, true, false));
        h.o.open();
        h.run(QUIT_HOLD + 100);
        assert!(!h.o.has_input() && h.actions().is_empty());
    }

    #[test]
    fn a_acts_when_let_go_and_isnt_seen_by_the_game() {
        let mut h = host();
        h.open();
        h.o.pad(0, pad::A, 0, 0);
        assert!(h.o.has_input());
        assert_eq!(h.o.pad(0, 0, 0, 0), 0);
        assert!(!h.o.has_input());
        h.open();
        h.o.pad(0, pad::DOWN | pad::A, 0, 0);
        h.o.pad(0, pad::A | pad::START, 0, 0);
        h.o.pad(0, pad::A, 0, 0);
        assert!(!h.o.has_input());
        assert_eq!(h.o.pad(0, pad::A, 0, 0), 0, "still held from the menu");
    }

    #[test]
    fn directions_repeat() {
        let mut h = host();
        h.o.set_state_slots(6);
        h.open();
        h.o.pad(0, 0, 0, 20000);
        assert_eq!(h.selected(), "Pause Game");
        h.run(390);
        assert_eq!(h.selected(), "Pause Game");
        h.run(20);
        assert_eq!(h.selected(), "Save State");
        h.run(120);
        assert_eq!(h.selected(), "Load State");
        h.o.pad(0, 0, 0, 0);
        h.run(500);
        assert_eq!(h.selected(), "Load State");
        h.tap(pad::UP);
        assert_eq!(h.selected(), "Save State");
    }

    #[test]
    fn items_are_what_the_host_can_do() {
        let mut h = host();
        h.open();
        assert_eq!(h.labels(), ["Resume", "Pause Game", "Quit Game"]);
        h.o.set_state_slots(2);
        h.o.set_volume(Some(50));
        h.o.set_screenshot(true);
        h.o.set_host_item(HostItem { id: 7, text: "Change Disc".into(), choices: vec!["Disc 1".into(), "Disc 2".into()], chosen: Some(0), ..Default::default() });
        assert_eq!(h.labels(), ["Resume", "Pause Game", "Save State", "Load State", "Change Disc", "Volume", "Screenshot", "Quit Game"]);
        let (x, y) = h.at("Change Disc");
        h.o.pointer_button(1, true, x, y);
        h.o.pointer_button(1, false, x, y);
        assert_eq!((h.labels(), h.selected()), (vec!["Disc 1", "Disc 2", "Back"], "Disc 1"));
        h.press(key::DOWN);
        h.press(key::ENTER);
        assert_eq!(h.actions(), [Action::HostItem(7, Some(1))]);
        assert_eq!(h.selected(), "Change Disc");
        h.o.remove_host_item(7);
        assert_eq!(h.labels().len(), 7);
        let mut h = host_with(|s| s.pause_item = false);
        h.open();
        assert_eq!(h.labels(), ["Resume", "Quit Game"]);
    }

    #[test]
    fn states_are_saved_and_loaded() {
        let mut h = host();
        h.o.set_state_slots(3);
        h.open();
        h.press(key::DOWN);
        h.press(key::DOWN);
        h.press(key::ENTER);
        assert_eq!(h.labels(), ["Slot 1", "Slot 2", "Slot 3", "Back"]);
        h.press(key::DOWN);
        h.press(key::ENTER);
        assert_eq!(h.actions(), [Action::SaveState(1)]);
        assert_eq!(h.status_note(), Some(Note::Saving(1)));
        h.press(key::ENTER);
        assert!(h.actions().is_empty(), "one at a time");
        h.o.state_result(true);
        assert_eq!(h.status_note(), Some(Note::Saved(1)));
        h.press(key::ESCAPE);
        h.press(key::DOWN);
        h.press(key::ENTER);
        // the first slot with something in it
        assert_eq!(h.selected(), "Slot 2");
        h.press(key::ENTER);
        assert_eq!(h.actions(), [Action::LoadState(1)]);
        h.o.state_result(false);
        assert_eq!(h.status_note(), Some(Note::LoadFailed(1)));
        h.press(key::ENTER);
        h.run(15100);
        assert_eq!(h.status_note(), Some(Note::LoadFailed(1)));
        h.press(key::ENTER);
        h.actions();
        h.o.state_result(true);
        assert_eq!(h.actions(), [Action::SetPaused(false), Action::MenuClosed]);
        h.o.state_result(true);
        assert!(h.actions().is_empty());
    }

    #[test]
    fn volume_goes_in_steps_of_ten() {
        let mut h = host();
        h.o.set_volume(Some(45));
        h.open();
        h.press(key::DOWN);
        h.press(key::RIGHT);
        assert!(h.actions().is_empty(), "only on its own item");
        h.press(key::DOWN);
        h.press(key::RIGHT);
        h.press(key::LEFT);
        h.press(key::LEFT);
        assert_eq!(h.actions(), [Action::SetVolume(50), Action::SetVolume(40), Action::SetVolume(30)]);
        h.press(key::ENTER);
        h.press(key::DOWN);
        h.press(key::DOWN);
        h.press(key::ENTER);
        assert_eq!(h.actions(), [Action::SetVolume(0)]);
        assert_eq!(h.selected(), "Unmute");
        h.press(key::ENTER);
        assert_eq!(h.actions(), [Action::SetVolume(30)]);
        h.o.set_volume(Some(100));
        h.press(key::UP);
        h.press(key::UP);
        assert_eq!(h.selected(), "Back", "Louder can't be chosen at 100 %");
    }

    #[test]
    fn quitting_is_asked_first() {
        let mut h = host();
        h.open();
        h.press(key::Q);
        assert_eq!(h.selected(), "Cancel");
        h.press(key::ENTER);
        assert_eq!(h.selected(), "Quit Game");
        h.press(key::ENTER);
        h.press(key::DOWN);
        h.press(key::ENTER);
        assert_eq!(h.actions(), [Action::Quit(false), Action::SetPaused(false), Action::MenuClosed]);
    }

    #[test]
    fn pausing_can_be_turned_off() {
        let mut h = host_with(|s| s.pause = false);
        h.o.open();
        assert_eq!(h.actions(), [Action::MenuOpened]);
        h.run(300);
        h.press(key::DOWN);
        h.press(key::ENTER);
        assert_eq!(h.actions(), [Action::SetPaused(true), Action::PauseSetting(true)]);
        h.press(key::ESCAPE);
        assert_eq!(h.actions(), [Action::SetPaused(false), Action::MenuClosed]);
        h.o.open();
        assert_eq!(h.actions(), [Action::MenuOpened, Action::SetPaused(true)]);
    }

    #[test]
    fn a_lost_controller_opens_the_menu() {
        let mut h = host();
        h.o.pad(3, 0, 0, 0);
        h.run(1000);
        h.o.pad_removed(3);
        h.run(3000);
        assert!(!h.o.has_input(), "it was only there for a moment");
        h.o.pad(3, 0, 0, 0);
        h.run(3100);
        h.o.pad_removed(3);
        h.run(1000);
        h.o.pad(4, 0, 0, 0);
        h.run(3100);
        assert!(!h.o.has_input(), "it came back");
        h.o.pad_removed(4);
        h.run(1600);
        assert_eq!(h.actions(), [Action::MenuOpened, Action::SetPaused(true)]);
        assert_eq!(h.status_note(), Some(Note::Disconnected));
        h.o.pad(5, 0, 0, 0);
        assert_eq!(h.status_note(), None);
        // another program has it, and there it is lost
        let mut h = host();
        h.o.pad(3, 0, 0, 0);
        h.run(3100);
        h.o.pad_elsewhere(3);
        h.run(3000);
        h.o.pad_removed(3);
        h.run(3000);
        assert!(!h.o.has_input());
        // it pauses as the menu does when the player opens it
        let paused = vec![Action::MenuOpened, Action::SetPaused(true)];
        for (setting, pause, expect) in [
            (Disconnect::Nothing, true, vec![]),
            (Disconnect::Open, false, vec![Action::MenuOpened]),
            (Disconnect::OpenAndPause, false, paused),
        ] {
            let mut h = host_with(|s| (s.disconnect, s.pause) = (setting, pause));
            h.o.pad(0, 0, 0, 0);
            h.run(3100);
            h.o.pad_removed(0);
            h.run(1600);
            assert_eq!(h.actions(), expect);
        }
    }

    #[test]
    fn keys_steam_types_for_a_controller_are_dropped() {
        let mut h = host();
        h.o.pad(0, 0, 0, 0);
        h.open();
        // with the button
        h.o.pad(0, pad::DOWN, 0, 0);
        h.press(key::DOWN);
        assert_eq!(h.selected(), "Pause Game");
        h.o.pad(0, 0, 0, 0);
        h.run(200);
        // before it
        h.press(key::UP);
        h.run(50);
        h.o.pad(0, pad::UP, 0, 0);
        h.o.pad(0, 0, 0, 0);
        h.run(300);
        assert_eq!(h.selected(), "Resume");
        // a real keyboard's, a moment later
        h.press(key::DOWN);
        assert_eq!(h.selected(), "Resume");
        h.run(110);
        assert_eq!(h.selected(), "Pause Game");
    }

    #[test]
    fn the_mouse_points_clicks_and_goes_back() {
        let mut h = host();
        assert!(!h.o.pointer_moved(600.0, 300.0));
        assert!(!h.o.pointer_button(1, true, 600.0, 300.0));
        h.open();
        assert!(h.o.pointer_button(1, false, 600.0, 300.0), "the game was told to let go");
        assert!(h.o.has_input());
        let (x, y) = h.at("Quit Game");
        assert!(h.o.pointer_moved(x, y));
        assert_eq!(h.selected(), "Quit Game");
        assert!(h.o.pointer_button(1, true, x, y) && h.o.pointer_button(1, false, x, y));
        assert_eq!(h.labels(), ["Cancel", "Quit Game"]);
        h.o.pointer_button(3, true, x, y);
        h.o.pointer_button(3, false, x, y);
        assert_eq!(h.labels().len(), 3);
        h.o.pointer_button(1, true, 1000.0, 400.0);
        assert!(h.o.has_input());
        assert!(h.o.pointer_button(1, false, 1000.0, 400.0));
        assert!(!h.o.has_input());
        assert!(!h.o.wheel(1.0));
    }

    #[test]
    fn fingers_tap_scroll_and_bring_the_bar() {
        let mut h = host();
        h.o.set_state_slots(12);
        h.open();
        let (x, y) = h.at("Save State");
        assert!(h.o.finger_down(1, x, y) && h.o.finger_up(1, x, y, false));
        assert_eq!(h.labels().len(), 13);
        let (x, y) = h.at("Slot 5");
        h.o.finger_down(1, x, y);
        h.o.finger_moved(1, x, y - 200.0);
        h.o.finger_up(1, x, y - 200.0, false);
        assert!(h.actions().is_empty(), "a drag chooses nothing");
        h.at("Slot 9");
        h.o.finger_down(1, x, y);
        h.o.finger_moved(1, x, -1e30);
        h.o.finger_up(1, x, -1e30, false);
        h.at("Slot 12");
        h.o.close();
        h.o.set_window_state(true, false, true);
        h.run(300);
        assert!(!h.o.finger_down(1, 500.0, 300.0) && !h.o.finger_up(1, 500.0, 300.0, false));
        assert!(h.o.finger_down(1, 500.0, 5.0));
        h.o.finger_moved(1, 500.0, 60.0);
        h.o.finger_up(1, 500.0, 60.0, false);
        h.run(1000);
        assert_eq!(h.o.layers().len(), 1);
        h.o.finger_down(2, 1270.0, 10.0);
        h.o.finger_up(2, 1270.0, 10.0, false);
        assert_eq!(h.actions().last(), Some(&Action::Quit(true)));
        h.run(3500);
        assert!(h.o.layers().is_empty());
    }

    #[test]
    fn the_bar_acts_and_makes_room() {
        let mut h = host();
        assert_eq!(h.o.picture_rect(), Rect::new(0, 32, 1280, 752));
        assert_eq!((h.o.spot(300.0, 10.0), h.o.spot(1270.0, 10.0), h.o.spot(300.0, 40.0)), (Spot::Title, Spot::Button, Spot::Picture));
        for (x, action) in [(1270.0, Action::Quit(true)), (1200.0, Action::SetFullScreen(true)), (1160.0, Action::Minimise), (1110.0, Action::MenuOpened)] {
            h.o.pointer_button(1, true, x, 10.0);
            h.o.pointer_button(1, false, x, 10.0);
            assert_eq!(h.actions().first(), Some(&action));
        }
        h.o.set_window_state(true, false, true);
        assert_eq!(h.o.picture_rect().top, 0);
        h.o.set_window_state(false, true, true);
        h.o.title_pressed(300.0, 10.0);
        h.o.title_pressed(300.0, 10.0);
        assert_eq!(h.actions(), [Action::Restore]);
        assert!(!host_with(|s| s.bar = false).o.has_bar());
    }

    #[test]
    fn a_drag_in_the_game_doesnt_bring_the_bar() {
        let mut h = host();
        h.o.set_window_state(true, false, true);
        h.o.pointer_button(1, true, 500.0, 300.0);
        assert!(!h.o.pointer_moved(500.0, 2.0));
        h.run(100);
        assert!(h.o.layers().is_empty());
        h.o.pointer_button(1, false, 500.0, 2.0);
        h.o.pointer_moved(500.0, 3.0);
        h.run(100);
        assert_eq!(h.o.layers().len(), 1);
    }

    #[test]
    fn nothing_is_drawn_or_kept_while_hidden() {
        let mut h = host_with(|s| s.bar = false);
        assert!(h.o.is_at_rest() && h.o.layers().is_empty() && h.o.next_change().is_none());
        h.o.open();
        assert_eq!(h.o.next_change(), Some(0));
        let ids: Vec<_> = h.o.layers().iter().map(|l| (l.id, l.x < 0, l.changed.right > 0)).collect();
        assert_eq!(ids, [(LayerId::Tint, false, true), (LayerId::Panel, true, true)]);
        h.run(300);
        h.o.layers();
        assert!(h.o.layers().iter().all(|l| l.x == 0 && l.opacity == 1.0 && l.changed.right == 0));
        assert!(h.o.next_change().unwrap() <= 66, "the stripes move while paused");
        h.o.close();
        h.run(200);
        assert!(h.o.is_at_rest() && h.o.layers().is_empty() && h.o.next_change().is_none());
    }

    #[test]
    fn the_stripes_rest_while_nobody_is_there() {
        let mut h = host();
        h.open();
        // how far they move in this time
        let moved = |h: &mut Host, ms: u64| {
            let (mut all, mut last) = (0.0, h.o.menu.as_ref().unwrap().drift);
            for _ in 0..ms / 10 {
                h.run(10);
                let drift = h.o.menu.as_ref().unwrap().drift;
                all += (drift - last).rem_euclid(22.0);
                last = drift;
            }
            all
        };
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1.2, "{a}, not {b}");
        let rest = |h: &mut Host| {
            h.run(menu::DRIFT_REST + 3000);
            assert_eq!(moved(h, 5000), 0.0);
        };
        h.press(key::DOWN);
        h.run(menu::DRIFT_REST - 2000);
        near(moved(&mut h, 1000), 8.0);
        h.run(1000);
        // half as far as at full speed, each half second slower than the one before
        let slower: Vec<f32> = (0..4).map(|_| moved(&mut h, 500)).collect();
        near(slower.iter().sum(), 8.0);
        assert!(slower.windows(2).all(|w| w[0] > w[1]), "{slower:?}");
        h.run(200);
        assert_eq!(moved(&mut h, 5000), 0.0);
        // nothing but the clock wakes the host, and nothing is drawn
        let drawn = |h: &mut Host| h.o.layers().iter().any(|l| l.changed.right > 0);
        h.o.set_time(Some("12:00"));
        h.run(1000);
        assert!(drawn(&mut h));
        h.run(500);
        assert!(!drawn(&mut h));
        assert!(h.o.next_change().unwrap() > 66);
        // where the pointer is, told again, and a stick that isn't quite still are nobody
        h.o.pointer_moved(600.0, 300.0);
        rest(&mut h);
        h.o.pointer_moved(600.0, 300.0);
        h.o.pad(1, 0, 900, -700);
        assert_eq!(moved(&mut h, 1000), 0.0);
        // the host slept for a second: no jump, and up to speed in another
        let input: [fn(&mut Overlay); 8] = [
            |o| _ = o.pointer_moved(601.0, 300.0),
            |o| _ = o.pointer_button(2, true, 600.0, 300.0),
            |o| _ = o.wheel(1.0),
            |o| _ = o.key(key::DOWN, true, false),
            |o| _ = o.pad(1, 0, 0, 32000),
            |o| _ = o.finger_down(1, 1200.0, 300.0),
            |o| _ = o.finger_moved(1, 1200.0, 301.0),
            |o| _ = o.finger_up(1, 1200.0, 301.0, true),
        ];
        for wake in input {
            rest(&mut h);
            let before = h.o.menu.as_ref().unwrap().drift;
            wake(&mut h.o);
            assert_eq!(h.o.next_change(), Some(0));
            h.now += 1000;
            h.o.tick(h.now);
            assert!((h.o.menu.as_ref().unwrap().drift - before).rem_euclid(22.0) < 0.1);
            near(moved(&mut h, 1000), 4.0);
            near(moved(&mut h, 1000), 8.0);
        }
        // opened again they move at once
        rest(&mut h);
        h.o.close();
        h.run(300);
        h.open();
        near(moved(&mut h, 1000), 8.0);
    }

    #[test]
    fn every_size_can_be_drawn() {
        for (w, h_, scale) in [(1, 1, 1.0), (10, 300, 1.0), (320, 240, 1.0), (640, 512, 2.0), (3840, 2160, 2.0), (600, 1200, 1.0), (0, 0, 1.0), (5120, 1440, f32::NAN)] {
            let mut h = host();
            h.o.set_state_slots(9);
            h.o.set_battery(Some((200, false)));
            h.open();
            h.o.set_size(w, h_, scale);
            for page in [Page::Main, Page::Save, Page::Quit] {
                h.o.go(page, None);
                h.o.layers();
            }
        }
    }

    #[test]
    fn a_missing_picture_is_logged_and_left_out() {
        let lines = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = lines.clone();
        let settings = Settings { logo: Some("/nowhere/logo.png".into()), ..Settings::default() };
        let mut o = Overlay::new(settings, |_| None, Box::new(move |l| log.borrow_mut().push(l.to_string())));
        o.set_size(1280, 720, 1.0);
        o.open();
        o.layers();
        o.close();
        o.tick(1000);
        o.open();
        assert_eq!(lines.borrow().len(), 1, "{:?}", lines.borrow());
        assert!(lines.borrow()[0].contains("/nowhere/logo.png"));
    }

    /// A picture of one colour, in a file of its own.
    fn picture_file(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("pogue-overlay-{name}-{}.png", std::process::id()));
        let mut encoder = png::Encoder::new(std::fs::File::create(&path).unwrap(), 64, 64);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&[200; 64 * 64 * 4]).unwrap();
        path
    }

    #[test]
    fn the_bar_has_the_icon_at_every_scale() {
        let file = picture_file("bar-icon");
        for scale in [1.0, 1.5, 2.0] {
            let mut h = host_with(|s| s.icon = Some(file.clone()));
            h.o.set_size(1280, 752, scale);
            let icon = h.o.bar.as_ref().unwrap().icon.as_ref().map(|i| i.width);
            assert_eq!(icon, Some((20.0 * scale) as i32), "at {scale}");
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn pictures_are_read_once_for_one_size() {
        let file = picture_file("menu-icon");
        let mut h = host_with(|s| (s.icon, s.bar) = (Some(file.clone()), false));
        h.open();
        assert!(h.o.pictures.logo.is_some());
        h.o.close();
        h.run(300);
        // (it can't be read again, but looks as it did)
        let (written, size) = Source::File(file.clone()).written().unwrap();
        std::fs::write(&file, vec![0; size as usize]).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(written).unwrap();
        h.open();
        assert!(h.o.pictures.logo.is_some());
        h.o.close();
        h.run(300);
        // another picture in its place is read the next time
        let mut encoder = png::Encoder::new(std::fs::File::create(&file).unwrap(), 16, 64);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&[90; 16 * 64 * 4]).unwrap();
        h.open();
        assert_eq!(h.o.pictures.logo.as_ref().map(|l| l.height / l.width), Some(4));
        std::fs::remove_file(&file).unwrap();
        h.o.set_icon(Source::Picture(Picture { width: 1, height: 2, pixels: vec![0; 2] }));
        assert_eq!(h.o.pictures.logo.as_ref().map(|l| l.height / l.width), Some(2));
        h.o.close();
        h.run(300);
        h.o.set_icon(Source::None);
        h.open();
        assert!(h.o.pictures.logo.is_none());
    }

    #[test]
    fn being_told_the_same_again_draws_nothing() {
        let mut h = host();
        let item = || HostItem { id: 7, text: "Change Disc".into(), choices: vec!["Disc 1".into()], ..Default::default() };
        let tell = |h: &mut Host| {
            h.o.set_title("A Game");
            h.o.set_gamer("Player", Source::None);
            h.o.set_state_slots(3);
            h.o.set_slot(1, 1_700_000_000);
            h.o.set_volume(Some(50));
            h.o.set_screenshot(true);
            h.o.set_battery(Some((50, false)));
            h.o.set_host_item(item());
            h.o.set_size(1280, 752, 1.0);
            h.o.set_window_state(false, false, true);
            h.o.set_system_dark(true);
        };
        tell(&mut h);
        h.open();
        h.o.layers();
        tell(&mut h);
        assert!(h.o.layers().iter().all(|l| l.changed.right == 0));
        h.o.set_host_item(HostItem { disabled: true, ..item() });
        assert!(h.o.layers().iter().any(|l| l.changed.right > 0));
    }

    /// What a host is told has changed is all it has to copy.
    #[test]
    fn an_arabic_menu_is_mirrored() {
        let mut h = host_with(|s| s.language = "ar".into());
        h.o.set_volume(Some(50));
        h.o.open();
        h.run(20);
        let place = |h: &mut Host| h.o.layers().iter().find(|l| l.id == LayerId::Panel).map(|l| (l.x, l.x + l.width)).unwrap();
        assert!(place(&mut h).1 > 1280, "it comes from the right");
        h.run(300);
        h.actions();
        assert_eq!(place(&mut h).1, 1280);
        // the items are at the right too, and the game at the left
        let volume = h.o.catalogue.text("Volume").to_string();
        let menu = h.o.menu.as_ref().unwrap();
        let y = (0..720).find(|&y| menu.item_at(1080.0, y as f32).is_some_and(|i| menu.items[i].text == volume)).unwrap() as f32;
        assert!(menu.item_at(200.0, y).is_none() && menu.is_beside(200.0, y) && !menu.is_beside(1080.0, y));
        h.o.pointer_moved(1080.0, y + 40.0);
        assert_eq!(h.selected(), volume);
        // the slider rises to the left
        h.press(key::LEFT);
        assert_eq!(h.actions(), [Action::SetVolume(60)]);
        h.press(key::RIGHT);
        assert_eq!(h.actions(), [Action::SetVolume(50)]);
        h.o.pointer_button(1, true, 200.0, 400.0);
        h.o.pointer_button(1, false, 200.0, 400.0);
        assert!(h.actions().contains(&Action::MenuClosed));
    }

    #[test]
    fn nothing_changes_outside_of_what_is_told() {
        nothing_changes_outside("en");
        nothing_changes_outside("ar");
    }

    fn nothing_changes_outside(language: &str) {
        let mut h = host_with(|s| s.language = language.into());
        h.o.set_state_slots(12);
        h.o.set_battery(Some((50, false)));
        let mut copy: Vec<u32> = Vec::new();
        let mut generation = 0;
        let mut look = |h: &mut Host| {
            let layers = h.o.layers();
            let l = layers.iter().find(|l| l.id == LayerId::Panel).unwrap();
            let c = l.changed;
            if l.canvas.generation != generation {
                assert_eq!(c, Rect::new(0, 0, l.canvas.width, l.canvas.height));
                (generation, copy) = (l.canvas.generation, vec![0; l.canvas.pixels.len()]);
            }
            for y in c.top..c.bottom {
                let row = y as usize * l.canvas.width as usize;
                let part = row + c.left as usize..row + c.right as usize;
                copy[part.clone()].copy_from_slice(&l.canvas.pixels[part]);
            }
            assert!(copy == l.canvas.pixels);
            c.right - c.left < l.canvas.width
        };
        h.o.open();
        assert!(!look(&mut h), "a new picture");
        h.run(70);
        assert!(look(&mut h), "only what is drawn");
        // something that reaches past the edge has to come and go
        let logo = |width| Some(Picture { width, height: 4, pixels: vec![0xffff_ffff; width as usize * 4] });
        h.o.pictures.logo = logo(3000);
        for all in [true, true, false] {
            h.o.menu.as_mut().unwrap().dirty = true;
            assert_eq!(look(&mut h), !all);
            if h.o.pictures.logo.as_ref().unwrap().width == 3000 {
                h.o.pictures.logo = logo(30);
            }
        }
        for code in [key::DOWN, key::DOWN, key::ENTER, key::UP, key::UP] {
            h.run(70);
            h.press(code);
            look(&mut h);
        }
        for (width, height, scale) in [(500, 900, 1.0), (1920, 1080, 1.5), (320, 200, 1.0)] {
            h.o.set_size(width, height, scale);
            look(&mut h);
            h.run(70);
            look(&mut h);
        }
    }
}
