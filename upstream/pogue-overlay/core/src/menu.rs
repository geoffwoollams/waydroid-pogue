//! The in-game menu: its pages, and how they are drawn. Sizes are in units of 1/720 of the picture's height, as in
//! wine-pogue's (programs/pogueoverlay/main.c, LGPL-3.0-or-later), which the look, wording and timings are from.

use crate::clock::{Clock, Left};
use crate::draw::{over, premultiply, Canvas, Picture, Point, Rect};
use crate::i18n::Catalogue;
use crate::text::{Align, Fonts, Style};

pub const SLIDE_IN: u64 = 220;
pub const SLIDE_OUT: u64 = 180;
pub const FADE_IN: u64 = 96;
/// The stripes move 8 units a second, 15 times a second.
pub const DRIFT_STEP: u64 = 66;
/// Without any input for this long they slow to a stop, and with the next they come up to speed again.
pub const DRIFT_REST: u64 = 5 * 60 * 1000;
pub const DRIFT_SLOWING: u64 = 2000;
pub const DRIFT_STARTING: u64 = 1000;
const WHITE: u32 = 0xffffff;
/// More items than this scroll.
const MOST_ROWS: usize = 8;
/// The tint over the game is smooth, so a small picture of it is enough, stretched.
const TINT_SHARE: i32 = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Main,
    Save,
    Load,
    Volume,
    Quit,
    /// The choices of a host's item.
    Host(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Resume,
    Pause,
    Open(Page),
    SaveSlot(u32),
    LoadSlot(u32),
    Louder,
    Quieter,
    Mute,
    Screenshot,
    Quit,
    Back,
    Host(u32),
    Choose(u32, u32),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub act: Act,
    pub text: String,
    /// On the right: when a slot was saved, On or Off.
    pub detail: String,
    /// The detail is between arrows: left and right change it.
    pub arrows: bool,
    pub disabled: bool,
}

/// An item of the host's own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostItem {
    pub id: u32,
    pub text: String,
    pub detail: String,
    pub choices: Vec<String>,
    pub chosen: Option<u32>,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Note {
    Disconnected,
    Saving(u32),
    Saved(u32),
    SaveFailed(u32),
    Loading(u32),
    LoadFailed(u32),
    ScreenshotSaved,
    ScreenshotFailed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PadStyle {
    Xbox,
    PlayStation,
    Nintendo,
}

/// What the menu shows, kept by the overlay.
pub struct State {
    pub title: String,
    /// When each slot was saved, in seconds since 1970; 0: empty.
    pub slots: Vec<i64>,
    pub volume: Option<u32>,
    pub screenshot: bool,
    pub pause_item: bool,
    pub paused: bool,
    pub host_items: Vec<HostItem>,
    pub battery: Option<(u32, bool)>,
    pub time: Option<String>,
    pub gamertag: String,
    /// How long the player may still play, where somebody gives them time.
    pub left: Option<Left>,
    pub colour: u32,
    pub pad_style: PadStyle,
}

pub struct Pictures {
    pub logo: Option<Picture>,
    pub icon: Option<Picture>,
    pub gamer: Option<Picture>,
}

/// Where things are, for a picture of one size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub s: f32,
    /// The width the panel is a share of: the picture's, but at least a 16:10 one's, so that a narrow window's panel has
    /// room for the items.
    wide: f32,
    /// The panel is at the right, and all in it the other way round. The numbers here still count from the panel's side.
    pub mirrored: bool,
}

impl Layout {
    pub fn new(width: i32, height: i32, mirrored: bool) -> Self {
        let (w, h) = (width.max(1) as f32, height.max(1) as f32);
        let s = (h / 720.0).min(w / 720.0);
        Self { width: width.max(1), height: height.max(1), s, wide: w.max(1152.0 * s), mirrored }
    }

    /// The panel's slanted right edge on line `y`.
    pub fn edge(&self, y: f32) -> f32 {
        self.wide * (0.44 - 0.10 * y / self.height as f32)
    }

    /// The panel with the lines along its edge.
    pub fn panel_width(&self) -> i32 {
        (self.edge(0.0) + self.wide * 0.045).ceil() as i32 + 2
    }

    /// How far a point is from the panel's side of the picture.
    fn across(&self, x: f32) -> f32 {
        if self.mirrored { self.width as f32 - x } else { x }
    }

    /// Where the panel's left is while `away` pixels of it are out of the picture.
    pub fn panel_left(&self, away: i32) -> i32 {
        if self.mirrored { self.width - self.panel_width() + away } else { -away }
    }

    fn empty_panel(&self) -> Canvas {
        let mut canvas = Canvas::new(self.panel_width(), self.height);
        canvas.mirrored = self.mirrored;
        canvas
    }

    fn unit(&self, v: f32) -> i32 {
        (v * self.s) as i32
    }

    /// How dark a point is, from 0 at the top left to 1 at the bottom right.
    fn diagonal(&self, x: f32, y: f32) -> f32 {
        ((x / self.width as f32 + 0.35 * y / self.height as f32) / 1.35).clamp(0.0, 1.0)
    }

    /// The `row`th of `rows` items.
    fn item(&self, row: usize, rows: usize) -> Rect {
        // six or more start higher and come closer together, to end well clear of the hints
        let many = rows > 5;
        let top = if many { 292.0 } else { 324.0 };
        let step = if many { ((636.0 - top) / rows as f32).floor().min(56.0) } else { 64.0 };
        let y = self.unit(top + step * row as f32);
        let bottom = y + self.unit(step - if many { 8.0 } else { 10.0 });
        let right = self.unit(440.0).min((self.edge(bottom as f32) - 40.0 * self.s) as i32);
        Rect::new(self.unit(60.0), y, right, bottom)
    }
}

/// How far in the panel is, 0 to 1: in, slowing to a stop; and out, speeding up.
pub fn slide(elapsed: u64, closing: bool) -> f32 {
    if closing {
        let x = 1.0 - elapsed.min(SLIDE_OUT) as f32 / SLIDE_OUT as f32;
        x * x
    } else {
        let x = 1.0 - elapsed.min(SLIDE_IN) as f32 / SLIDE_IN as f32;
        1.0 - x * x * x
    }
}

pub struct Menu {
    pub page: Page,
    pub items: Vec<Item>,
    pub selected: usize,
    pub hover: Option<usize>,
    /// The first item that shows, when there are more than fit.
    first: usize,
    pub note: Option<Note>,
    pub layout: Layout,
    pub drift: f32,
    background: Canvas,
    pub panel: Canvas,
    pub tint: Canvas,
    pub dirty: bool,
    pub tint_is_new: bool,
    /// Whether the panel beside its edge is as in `background`. Nothing is drawn there, but a very long text can reach it.
    beside_is_plain: bool,
}

impl Menu {
    pub fn new(layout: Layout, state: &State, catalogue: &Catalogue, clock: &Clock) -> Self {
        let mut menu = Self {
            page: Page::Main,
            items: Vec::new(),
            selected: 0,
            hover: None,
            first: 0,
            note: None,
            layout,
            drift: 0.0,
            background: background(&layout, state.colour),
            panel: layout.empty_panel(),
            tint: tint(&layout),
            dirty: true,
            tint_is_new: true,
            beside_is_plain: false,
        };
        menu.build(state, catalogue, clock);
        menu
    }

    pub fn resize(&mut self, layout: Layout, state: &State) {
        if layout != self.layout {
            self.layout = layout;
            self.background = background(&layout, state.colour);
            self.panel = layout.empty_panel();
            self.tint = tint(&layout);
            self.tint_is_new = true;
            self.beside_is_plain = false;
            self.dirty = true;
        }
    }

    /// The page's items, from what the host has said.
    pub fn build(&mut self, state: &State, catalogue: &Catalogue, clock: &Clock) {
        let tr = |english: &'static str| catalogue.text(english).to_string();
        let mut items: Vec<Item> = Vec::new();
        let mut add = |act: Act, text: String, detail: String| {
            items.push(Item { act, text, detail, arrows: false, disabled: false });
            items.len() - 1
        };
        match self.page {
            Page::Main => {
                add(Act::Resume, tr("Resume"), String::new());
                if state.pause_item {
                    add(Act::Pause, tr("Pause Game"), if state.paused { tr("On") } else { tr("Off") });
                }
                if !state.slots.is_empty() {
                    add(Act::Open(Page::Save), tr("Save State"), String::new());
                    add(Act::Open(Page::Load), tr("Load State"), String::new());
                }
                let mut disabled = Vec::new();
                for item in &state.host_items {
                    let act = if item.choices.is_empty() { Act::Host(item.id) } else { Act::Open(Page::Host(item.id)) };
                    let chosen = item.chosen.and_then(|c| item.choices.get(c as usize));
                    let detail = if item.detail.is_empty() { chosen.cloned().unwrap_or_default() } else { item.detail.clone() };
                    let at = add(act, item.text.clone(), detail);
                    if item.disabled {
                        disabled.push(at);
                    }
                }
                let volume = state.volume.map(|v| {
                    let detail = if v == 0 { tr("Muted") } else { catalogue.with("{percent}%", "percent", v) };
                    add(Act::Open(Page::Volume), tr("Volume"), detail)
                });
                if state.screenshot {
                    add(Act::Screenshot, tr("Screenshot"), String::new());
                }
                add(Act::Open(Page::Quit), tr("Quit Game"), String::new());
                if let Some(at) = volume {
                    items[at].arrows = true;
                }
                for at in disabled {
                    items[at].disabled = true;
                }
            }
            Page::Volume => {
                let volume = state.volume.unwrap_or(0);
                let louder = add(Act::Louder, tr("Louder"), String::new());
                let quieter = add(Act::Quieter, tr("Quieter"), String::new());
                add(Act::Mute, if volume > 0 { tr("Mute") } else { tr("Unmute") }, String::new());
                add(Act::Back, tr("Back"), String::new());
                items[louder].disabled = volume >= 100;
                items[quieter].disabled = volume == 0;
            }
            Page::Quit => {
                // asked first: a stray A would lose what wasn't saved
                add(Act::Back, tr("Cancel"), String::new());
                add(Act::Quit, tr("Quit Game"), String::new());
            }
            Page::Save | Page::Load => {
                let now = Clock::now();
                for (i, &saved) in state.slots.iter().enumerate() {
                    let when = if saved == 0 { tr("Empty") } else { clock.date_and_time(saved, now) };
                    let act = if self.page == Page::Save { Act::SaveSlot(i as u32) } else { Act::LoadSlot(i as u32) };
                    add(act, catalogue.with("Slot {number}", "number", i + 1), when);
                }
                add(Act::Back, tr("Back"), String::new());
                if self.page == Page::Load {
                    for (item, &saved) in items.iter_mut().zip(&state.slots) {
                        item.disabled = saved == 0;
                    }
                }
            }
            Page::Host(id) => {
                if let Some(item) = state.host_items.iter().find(|i| i.id == id) {
                    for (i, choice) in item.choices.iter().enumerate() {
                        add(Act::Choose(id, i as u32), choice.clone(), String::new());
                    }
                }
                add(Act::Back, tr("Back"), String::new());
            }
        }
        self.items = items;
        self.selected = self.selected.min(self.items.len() - 1);
        self.settle(1);
        self.hover = None;
        self.dirty = true;
    }

    /// Off an item that can't be chosen, and into view.
    fn settle(&mut self, direction: isize) {
        let count = self.items.len() as isize;
        for _ in 0..count {
            if !self.items[self.selected].disabled {
                break;
            }
            self.selected = (self.selected as isize + direction).rem_euclid(count) as usize;
        }
        let rows = self.rows();
        self.first = self.first.clamp((self.selected + 1).saturating_sub(rows), self.selected).min(self.items.len() - rows);
    }

    /// Moves a long list by `rows`, as a finger does.
    pub fn scroll(&mut self, rows: i32) {
        let most = self.items.len() - self.rows();
        self.first = (self.first as i32).saturating_add(rows).clamp(0, most as i32) as usize;
        self.selected = self.selected.clamp(self.first, self.first + self.rows() - 1);
        self.hover = None;
        self.dirty = true;
    }

    fn rows(&self) -> usize {
        self.items.len().min(MOST_ROWS)
    }

    pub fn go(&mut self, page: Page, select: Option<Act>, state: &State, catalogue: &Catalogue, clock: &Clock) {
        self.page = page;
        self.note = None;
        self.selected = 0;
        self.first = 0;
        self.build(state, catalogue, clock);
        if let Some(at) = self.items.iter().position(|i| Some(i.act) == select) {
            self.selected = at;
            self.settle(1);
        }
    }

    pub fn step(&mut self, direction: isize) {
        self.selected = (self.selected as isize + direction).rem_euclid(self.items.len() as isize) as usize;
        self.settle(direction);
        self.hover = None;
        self.dirty = true;
    }

    pub fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        let x = self.layout.across(x);
        (0..self.rows()).find(|&row| self.layout.item(row, self.rows()).contains(x, y)).map(|row| row + self.first)
    }

    /// On the game beside the panel, where a tap goes back.
    pub fn is_beside(&self, x: f32, y: f32) -> bool {
        self.layout.across(x) > self.layout.edge(y) + 40.0 * self.layout.s
    }

    pub fn point_at(&mut self, item: Option<usize>) {
        if item != self.hover {
            self.hover = item;
            if let Some(i) = item.filter(|&i| !self.items[i].disabled) {
                self.selected = i;
            }
            self.dirty = true;
        }
    }

    /// Draws the panel, and returns the part of it that may have changed: the lines beside its edge stay as they are.
    pub fn draw(&mut self, state: &State, pictures: &Pictures, catalogue: &Catalogue, fonts: &mut Fonts, time: &str) -> Rect {
        let l = self.layout;
        let s = l.s;
        self.panel.pixels.copy_from_slice(&self.background.pixels);
        self.draw_stripes();
        let canvas = &mut self.panel;
        let style = |size: f32, bold: bool, rgb: u32, alpha: f32| Style { size: size * s, bold, rgb, alpha };

        draw_status(canvas, &l, state, pictures, catalogue, fonts, time);

        // the picture at the top: the launcher's logo, else the game's own picture, else its name
        let left = l.unit(80.0);
        let (box_top, box_height) = (l.unit(96.0), l.unit(132.0));
        let title = if fonts.can_draw(&state.title) { state.title.as_str() } else { "" };
        let mut named = false;
        if let Some(top) = pictures.logo.as_ref().or(pictures.icon.as_ref()) {
            canvas.picture(top, left, box_top + (box_height - top.height) / 2);
        } else if !title.is_empty() {
            let cy = box_top as f32 + box_height as f32 / 2.0;
            let room = l.edge(cy) - 40.0 * s - left as f32;
            let line = fonts.fit_name(title, 48.0 * s, true, room, true);
            fonts.draw(canvas, &line, left as f32, cy, Align::Left, style(48.0, true, WHITE, 1.0));
            named = true;
        }

        // the game's icon and name, and what the menu is doing
        let rows = self.items.len().min(MOST_ROWS);
        let top = if rows > 5 { 236.0 } else { 248.0 };
        let cy = l.unit(top) as f32 + l.unit(32.0) as f32 / 2.0;
        let mut x = left as f32;
        if let (Some(_), Some(icon)) = (&pictures.logo, &pictures.icon) {
            canvas.picture(icon, x as i32, cy as i32 - icon.height / 2);
            x += icon.width as f32 + 10.0 * s;
        }
        let right = l.edge(cy) - 34.0 * s;
        let status = status(self.page, self.note, state, catalogue);
        let grey = style(18.0, false, WHITE, 0.65);
        let status_line = fonts.fit(&status, 18.0 * s, false, right - x, true);
        let gap = 26.0 * s;
        let room = right - x - status_line.width - gap;
        if !named && !title.is_empty() && room > 110.0 * s {
            let line = fonts.fit_name(title, 18.0 * s, false, room, false);
            fonts.draw(canvas, &line, x, cy, Align::Left, grey);
            x += line.width;
            let dot = fonts.line("·", 18.0 * s, false);
            fonts.draw(canvas, &dot, x + (gap - dot.width) / 2.0, cy, Align::Left, grey);
            x += gap;
        }
        fonts.draw(canvas, &status_line, x, cy, Align::Left, grey);

        for row in 0..rows {
            let i = row + self.first;
            let item = &self.items[i];
            let on = i == self.selected;
            let alpha = if item.disabled { 0.35 } else if on { 1.0 } else { 0.85 };
            let rect = l.item(row, rows);
            if on {
                canvas.gradient(rect, state.colour, 0.55, 0.0);
                let edge = l.unit(5.0).max(2);
                canvas.fill(Rect { right: rect.left + edge, ..rect }, state.colour, 1.0);
            } else if self.hover == Some(i) {
                canvas.gradient(rect, WHITE, 0.10, 0.0);
            }
            let (x, cy) = (rect.left as f32 + 24.0 * s, rect.middle());
            let mut right = rect.right as f32;
            if !item.detail.is_empty() {
                right -= 20.0 * s;
                let (triangle, pad) = (9.0 * s, 12.0 * s);
                let detail = fonts.fit(&item.detail, 18.0 * s, false, (right - x) * 0.55, true);
                if item.arrows {
                    canvas.triangle(right - triangle / 2.0, cy, triangle, Point::Right, WHITE, alpha * 0.75);
                    right -= triangle + pad;
                }
                fonts.draw(canvas, &detail, right, cy, Align::Right, style(18.0, false, WHITE, alpha * 0.75));
                right -= detail.width + pad;
                if item.arrows {
                    canvas.triangle(right - triangle / 2.0, cy, triangle, Point::Left, WHITE, alpha * 0.75);
                    right -= triangle + pad;
                }
            }
            let size = if rect.bottom - rect.top < l.unit(36.0) { 25.0 } else { 28.0 };
            let line = fonts.fit(&item.text, size * s, on, right - x, true);
            fonts.draw(canvas, &line, x, cy, Align::Left, style(size, on, WHITE, alpha));
        }
        // more above or below
        let mark = l.unit(60.0) as f32 + 12.0 * s;
        if self.first > 0 {
            let cy = l.item(0, rows).top as f32 - 5.0 * s;
            canvas.triangle(mark, cy, 9.0 * s, Point::Up, WHITE, 0.55);
        }
        if self.first + rows < self.items.len() {
            let cy = l.item(rows - 1, rows).bottom as f32 + 6.0 * s;
            canvas.triangle(mark, cy, 9.0 * s, Point::Down, WHITE, 0.55);
        }
        self.draw_hints(state, catalogue, fonts);
        self.dirty = false;
        let (width, height) = (self.panel.width, self.panel.height);
        let edge = (l.edge(0.0).ceil() as i32 + 1).min(width);
        let (drawn, before) = (self.panel.pixels.chunks_exact(width as usize), self.background.pixels.chunks_exact(width as usize));
        let beside = if l.mirrored { 0..(width - edge) as usize } else { edge as usize..width as usize };
        let plain = drawn.zip(before).all(|(a, b)| a[beside.clone()] == b[beside.clone()]);
        let changed = Rect::new(0, 0, if plain && self.beside_is_plain { edge } else { width }, height);
        let changed = self.panel.place(changed);
        self.beside_is_plain = plain;
        changed
    }

    /// The panel's faint diagonal stripes, 20 degrees off upright, moved along by `drift`.
    fn draw_stripes(&mut self) {
        let s = self.layout.s;
        let (slope, period, thick) = (0.364, 22.0 * s, 2.0 * s);
        let white = premultiply(WHITE, 0.035);
        for y in 0..self.layout.height {
            let edge = self.layout.edge(y as f32);
            let mirrored = self.layout.mirrored;
            let row = self.panel.row(y);
            let mut from = (self.drift * s - y as f32 * slope).rem_euclid(period) - period;
            while from < edge {
                let (a, b) = (from.ceil().max(0.0) as usize, (from + thick).min(edge).ceil().max(0.0) as usize);
                let b = b.min(row.len());
                let (a, b) = if mirrored { (row.len() - b, row.len().saturating_sub(a)) } else { (a, b) };
                for pixel in row.get_mut(a..b).into_iter().flatten() {
                    *pixel = over(white, *pixel);
                }
                from += period;
            }
        }
    }

    /// At the bottom: a button and what it does, as many as fit.
    fn draw_hints(&mut self, state: &State, catalogue: &Catalogue, fonts: &mut Fonts) {
        let l = self.layout;
        let s = l.s;
        let back = catalogue.text(if self.page == Page::Main { "Resume" } else { "Back" });
        let (select, go_back) = match state.pad_style {
            PadStyle::Xbox => ("A", "B"),
            PadStyle::PlayStation => ("cross", "circle"),
            PadStyle::Nintendo => ("B", "A"),
        };
        let hints = [(select, catalogue.text("Select")), (go_back, back), ("updown", catalogue.text("Move")), ("Esc", back)];
        let bottom = l.height - l.unit(28.0);
        let cy = (l.height - l.unit(56.0) + bottom) as f32 / 2.0;
        let right = l.edge(bottom as f32) - 24.0 * s;
        let style = Style { size: 15.0 * s, bold: false, rgb: WHITE, alpha: 0.55 };
        let mut x = l.unit(60.0) as f32;
        let mark = 9.0 * s;
        for (key, what) in hints {
            let what = fonts.line(what, 15.0 * s, false);
            let letters = fonts.line(if key.len() > 3 { "" } else { key }, 15.0 * s, false);
            let key_width = match key {
                "updown" => mark * 2.2,
                "cross" | "circle" => mark * 1.2,
                _ => letters.width,
            };
            if x + key_width + 10.0 * s + what.width > right {
                break;
            }
            let c = &mut self.panel;
            let (middle, r) = (x + mark * 0.6, mark / 2.0);
            match key {
                "updown" => {
                    c.triangle(x + mark / 2.0, cy, mark, Point::Up, WHITE, 0.55);
                    c.triangle(x + mark * 1.7, cy, mark, Point::Down, WHITE, 0.55);
                }
                "cross" => {
                    // both strokes at once, or their crossing would be brighter
                    let area = Rect::new((middle - r) as i32 - 1, (cy - r) as i32 - 1, (middle + r) as i32 + 2, (cy + r) as i32 + 2);
                    c.shape(area, WHITE, 0.55, |px, py| {
                        let (dx, dy) = (px - middle, py - cy);
                        dx.abs() <= r && dy.abs() <= r && ((dx - dy).abs().min((dx + dy).abs())) <= 1.1 * s
                    });
                }
                "circle" => c.ring(middle, cy, r, 1.6 * s, WHITE, 0.55),
                _ => fonts.draw(c, &letters, x, cy, Align::Left, style),
            }
            x += key_width + 10.0 * s;
            fonts.draw(c, &what, x, cy, Align::Left, style);
            x += what.width + 26.0 * s;
        }
    }
}

/// After the game's name.
fn status(page: Page, note: Option<Note>, state: &State, catalogue: &Catalogue) -> String {
    if let Some(note) = note {
        return match note {
            Note::Disconnected => catalogue.text("Controller disconnected").into(),
            Note::Saving(slot) => catalogue.with("Saving to slot {number}…", "number", slot + 1),
            Note::Saved(slot) => catalogue.with("Saved to slot {number}", "number", slot + 1),
            Note::SaveFailed(slot) => catalogue.with("Couldn't save to slot {number}", "number", slot + 1),
            Note::Loading(slot) => catalogue.with("Loading slot {number}…", "number", slot + 1),
            Note::LoadFailed(slot) => catalogue.with("Couldn't load slot {number}", "number", slot + 1),
            Note::ScreenshotSaved => catalogue.text("Screenshot saved").into(),
            Note::ScreenshotFailed => catalogue.text("Couldn't take a screenshot").into(),
        };
    }
    match page {
        Page::Save => catalogue.text("Save State").into(),
        Page::Load => catalogue.text("Load State").into(),
        Page::Quit => catalogue.text("Quit? What isn't saved is lost").into(),
        Page::Volume => match state.volume.unwrap_or(0) {
            0 => catalogue.text("Volume: muted").into(),
            v => catalogue.with("Volume: {percent}%", "percent", v),
        },
        Page::Host(id) => state.host_items.iter().find(|i| i.id == id).map(|i| i.text.clone()).unwrap_or_default(),
        Page::Main if state.paused => catalogue.text("Paused").into(),
        Page::Main => catalogue.text("Still running").into(),
    }
}

/// Top left: the time, how long the player has left, the battery (green while charging, red when low), and the player.
fn draw_status(canvas: &mut Canvas, l: &Layout, state: &State, pictures: &Pictures, catalogue: &Catalogue, fonts: &mut Fonts, time: &str) {
    let s = l.s;
    let cy = l.unit(38.0) as f32 + l.unit(34.0) as f32 / 2.0;
    let mut x = l.unit(80.0) as f32;
    let line = fonts.line(time, 24.0 * s, true);
    fonts.draw(canvas, &line, x, cy, Align::Left, Style { size: 24.0 * s, bold: true, rgb: WHITE, alpha: 0.95 });
    x += line.width + 22.0 * s;
    let small = |alpha| Style { size: 17.0 * s, bold: false, rgb: WHITE, alpha };
    if let Some(left) = state.left {
        let (rgb, text) = match left {
            Left::Minutes(m) => (if m <= 5 { 0xffb340 } else { WHITE }, catalogue.with("{minutes} min left", "minutes", m)),
            Left::Unlimited => (WHITE, catalogue.text("Unlimited").to_string()),
        };
        let line = fonts.fit(&text, 19.0 * s, true, l.edge(cy) - 34.0 * s - x, false);
        fonts.draw(canvas, &line, x, cy, Align::Left, Style { size: 19.0 * s, bold: true, rgb, alpha: 0.95 });
        x += line.width + 22.0 * s;
    }
    if let Some((percent, charging)) = state.battery {
        let (width, height, t) = (l.unit(30.0), l.unit(15.0), l.unit(2.0).max(1));
        let (bx, by) = (x as i32, cy as i32 - height / 2);
        let (right, bottom) = (bx + width, by + height);
        for side in [
            Rect::new(bx, by, right, by + t),
            Rect::new(bx, bottom - t, right, bottom),
            Rect::new(bx, by + t, bx + t, bottom - t),
            Rect::new(right - t, by + t, right, bottom - t),
            Rect::new(right, by + height / 3, right + t + 1, bottom - height / 3),
        ] {
            canvas.fill(side, WHITE, 0.85);
        }
        let colour = if charging { 0x4cd964 } else if percent <= 15 { 0xff453a } else { WHITE };
        let full = (width - 4 * t) * percent.min(100) as i32 / 100;
        canvas.fill(Rect::new(bx + 2 * t, by + 2 * t, bx + 2 * t + full, bottom - 2 * t), colour, 1.0);
        let text = fonts.line(&catalogue.with("{percent}%", "percent", percent), 17.0 * s, false);
        let after = right as f32 + 10.0 * s;
        fonts.draw(canvas, &text, after, cy, Align::Left, small(0.8));
        x = after + text.width.max(38.0 * s) + 22.0 * s;
    }
    // (nothing of the player where the rest left no room)
    let size = l.unit(26.0);
    if !state.gamertag.is_empty() && fonts.can_draw(&state.gamertag) && (x + size as f32) < l.edge(cy) - 34.0 * s {
        if let Some(picture) = &pictures.gamer {
            canvas.picture(picture, x as i32, cy as i32 - picture.height / 2);
        } else {
            let (left, top) = (x as i32, cy as i32 - size / 2);
            let area = Rect::new(left, top, left + size, top + size);
            canvas.set(area, 0x107c10);
            let (mx, u) = (left as f32 + size as f32 / 2.0, size as f32 / 26.0);
            canvas.shape(area, WHITE, 1.0, |px, py| {
                let (dx, dy) = ((px - mx) / u, (py - top as f32) / u);
                let head = dx * dx + (dy - 9.0) * (dy - 9.0) <= 20.0;
                let body = dx * dx / 64.0 + (dy - 23.0) * (dy - 23.0) / 56.0 <= 1.0 && dy <= 22.5;
                head || body
            });
        }
        x += size as f32 + 8.0 * s;
        let room = l.edge(cy) - 34.0 * s - x;
        if room > 30.0 * s {
            let line = fonts.fit_name(&state.gamertag, 17.0 * s, false, room, false);
            fonts.draw(canvas, &line, x, cy, Align::Left, small(0.9));
        }
    }
}

/// Darkens the game, most at the top left.
fn tint(l: &Layout) -> Canvas {
    let mut canvas = Canvas::new(l.width / TINT_SHARE, l.height / TINT_SHARE);
    let (across, down) = (l.width as f32 / canvas.width as f32, l.height as f32 / canvas.height as f32);
    for y in 0..canvas.height {
        for (x, pixel) in canvas.row(y).iter_mut().enumerate() {
            let diagonal = l.diagonal((x as f32 + 0.5) * across, (y as f32 + 0.5) * down);
            *pixel = premultiply(0x05070c, 0.82 - 0.37 * diagonal);
        }
    }
    if l.mirrored {
        canvas.mirror();
    }
    canvas
}

/// The panel without what changes: its shade, the accent line along its slanted edge and a fainter one beside it.
fn background(l: &Layout, accent: u32) -> Canvas {
    const STEPS: usize = 2048;
    let shades: Vec<u32> = (0..=STEPS).map(|i| premultiply(0x0d1220, 0.92 - 0.14 * i as f32 / STEPS as f32)).collect();
    let mut canvas = Canvas::new(l.panel_width(), l.height);
    let (wide, gap, thin) = (l.wide * 0.01, l.wide * 0.03, l.wide * 0.005);
    for y in 0..l.height {
        let edge = l.edge(y as f32);
        let start = l.diagonal(0.0, y as f32) * STEPS as f32;
        let per = STEPS as f32 / (l.width as f32 * 1.35);
        let row = canvas.row(y);
        for (x, pixel) in row.iter_mut().enumerate().take(edge as usize + 2) {
            let shade = shades[((start + x as f32 * per) as usize).min(STEPS)];
            let inside = (edge - x as f32 + 0.5).clamp(0.0, 1.0);
            *pixel = if inside >= 1.0 { shade } else { crate::draw::fade(shade, (inside * 255.0) as u32) };
        }
        for (from, to, alpha) in [(edge, edge + wide, 0.7), (edge + gap, edge + gap + thin, 0.18)] {
            for (x, pixel) in row.iter_mut().enumerate().take(to as usize + 2).skip((from - 1.0).max(0.0) as usize) {
                let x = x as f32;
                let cover = (x - from + 0.5).clamp(0.0, 1.0) * (to - x + 0.5).clamp(0.0, 1.0);
                *pixel = over(premultiply(accent, alpha * cover), *pixel);
            }
        }
    }
    if l.mirrored {
        canvas.mirror();
    }
    canvas
}
