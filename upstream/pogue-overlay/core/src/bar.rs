//! The title bar. Its sizes, colours and timings are those of wine-pogue's (dlls/twinapi.appcore/core_gen.c,
//! LGPL-3.0-or-later), in units of the display's scale.

use crate::draw::{Canvas, Picture, Rect};
use crate::text::{Align, Fonts, Style};

pub const HEIGHT: f32 = 32.0;
const BUTTON_WIDTH: f32 = 46.0;
/// The pointer this close to the top brings the bar down in full screen.
pub const ZONE: f32 = 8.0;
/// How long the bar stays after the pointer has left it, and after a finger, which can't hover, has.
const LINGER: u64 = 750;
const LINGER_TOUCH: u64 = 3000;
/// Units a millisecond as it slides down, and away twice as fast.
const DOWN_SPEED: f32 = 8.0 / 15.0;
const UP_SPEED: f32 = 16.0 / 15.0;
/// How far a press moves before it is a drag.
const DRAG: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Menu,
    Minimise,
    FullScreen,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BarEvent {
    Press(Button),
    DoubleClick,
    /// The title was dragged in full screen: where along it (0 to 1), and how far down it in pixels, it was taken.
    DragOut(f32, f32),
}

pub struct Bar {
    pub buttons: Vec<Button>,
    pub width: i32,
    pub scale: f32,
    pub full_screen: bool,
    pub maximised: bool,
    pub inactive: bool,
    pub dark: bool,
    pub icon: Option<Picture>,
    pub title: String,
    pub canvas: Option<Canvas>,
    /// What has to be drawn again: nothing, the buttons, or all of it.
    dirty: Dirty,
    open: bool,
    /// How much of the bar has slid into view, in pixels.
    shown: f32,
    active_at: u64,
    touched: bool,
    hot: Option<Button>,
    pressed: Option<Button>,
    /// Where the title was pressed in full screen.
    drag_from: Option<(f32, f32)>,
    /// The left button went down in the bar: until it is up, the pointer is the bar's.
    pub captured: bool,
    last_click: Option<(u64, f32, f32)>,
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Dirty {
    No,
    Buttons,
    All,
}

struct Palette {
    back: u32,
    text: u32,
    hot: u32,
    pressed: u32,
}

fn mix(a: u32, b: u32, percent: u32) -> u32 {
    let channel = |s: u32| (((a >> s) & 0xff) * (100 - percent) + ((b >> s) & 0xff) * percent) / 100;
    channel(16) << 16 | channel(8) << 8 | channel(0)
}

fn palette(dark: bool, inactive: bool) -> Palette {
    let back = if dark { 0x202020 } else { 0xf3f3f3 };
    let text = match (dark, inactive) {
        (true, false) => 0xffffff,
        (false, false) => 0x000000,
        (true, true) => 0x969696,
        (false, true) => 0x808080,
    };
    Palette { back, text, hot: mix(back, text, 12), pressed: mix(back, text, 22) }
}

impl Bar {
    pub fn new(menu: bool) -> Self {
        let mut buttons = vec![Button::Minimise, Button::FullScreen, Button::Close];
        if menu {
            buttons.insert(0, Button::Menu);
        }
        Self {
            buttons,
            width: 0,
            scale: 1.0,
            full_screen: false,
            maximised: false,
            inactive: false,
            dark: false,
            icon: None,
            title: String::new(),
            canvas: None,
            dirty: Dirty::All,
            open: false,
            shown: 0.0,
            active_at: 0,
            touched: false,
            hot: None,
            pressed: None,
            drag_from: None,
            captured: false,
            last_click: None,
        }
    }

    pub fn height(&self) -> i32 {
        (HEIGHT * self.scale).round() as i32
    }

    /// How much of the window's top the bar takes from the picture.
    pub fn above(&self) -> i32 {
        if self.full_screen { 0 } else { self.height() }
    }

    /// How many of its pixels show.
    pub fn visible(&self) -> i32 {
        if self.full_screen { self.shown.round() as i32 } else { self.height() }
    }

    pub fn redraw(&mut self) {
        self.dirty = Dirty::All;
    }

    fn redraw_buttons(&mut self) {
        if self.dirty < Dirty::Buttons {
            self.dirty = Dirty::Buttons;
        }
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.shown = 0.0;
        self.hot = None;
        self.pressed = None;
        self.drag_from = None;
        self.captured = false;
        if self.full_screen {
            self.canvas = None;
        }
        self.dirty = Dirty::All;
    }

    pub fn animating(&self) -> bool {
        self.full_screen && (self.open || self.shown > 0.0)
    }

    /// Brings the bar down in full screen.
    fn bring_down(&mut self, now: u64) {
        if !self.full_screen || self.inactive {
            return;
        }
        self.active_at = now;
        self.open = true;
    }

    pub fn tick(&mut self, now: u64, elapsed: u64) {
        if !self.animating() {
            return;
        }
        let linger = if self.touched { LINGER_TOUCH } else { LINGER };
        if self.captured {
            self.active_at = now;
        } else if now.saturating_sub(self.active_at) > linger {
            self.open = false;
        }
        let (elapsed, height) = (elapsed.min(100) as f32 * self.scale, self.height() as f32);
        self.shown = if self.open {
            (self.shown + elapsed * DOWN_SPEED).min(height)
        } else {
            (self.shown - elapsed * UP_SPEED).max(0.0)
        };
        if !self.open && self.shown == 0.0 {
            self.hide();
        }
    }

    /// When `tick` will change something: at once while it slides, else when it leaves.
    pub fn next_change(&self, now: u64) -> u64 {
        if self.open && self.shown.round() as i32 == self.height() && !self.captured {
            self.active_at + if self.touched { LINGER_TOUCH } else { LINGER } + 1
        } else {
            now
        }
    }

    pub fn button_at(&self, x: f32) -> Option<Button> {
        let from_right = (self.width as f32 - x) / (BUTTON_WIDTH * self.scale);
        if from_right <= 0.0 || from_right > self.buttons.len() as f32 {
            return None;
        }
        self.buttons.iter().rev().nth((from_right.ceil() as usize).saturating_sub(1)).copied()
    }

    /// Whether a point is on the part of the bar that shows.
    pub fn is_over(&self, x: f32, y: f32) -> bool {
        y >= 0.0 && y < self.visible() as f32 && x >= 0.0 && x < self.width as f32
    }

    /// The pointer moved. Whether it is the bar's.
    pub fn pointer_moved(&mut self, x: f32, y: f32, now: u64, touch: bool) -> (bool, Option<BarEvent>) {
        let over = self.is_over(x, y);
        self.touched = touch;
        if over || (y < ZONE * self.scale && !touch) {
            self.bring_down(now);
        }
        if let Some((from_x, from_y)) = self.drag_from {
            if (x - from_x).abs() > DRAG * self.scale || (y - from_y).abs() > DRAG * self.scale {
                self.hide();
                return (true, Some(BarEvent::DragOut(from_x / self.width.max(1) as f32, from_y)));
            }
        }
        let hot = if over && (!touch || self.captured) { self.button_at(x) } else { None };
        if hot != self.hot {
            self.hot = hot;
            self.redraw_buttons();
        }
        (over || self.captured, None)
    }

    /// The left button or a finger went down. Whether that is the bar's.
    pub fn pointer_down(&mut self, x: f32, y: f32, now: u64, touch: bool) -> bool {
        if !self.is_over(x, y) {
            return false;
        }
        self.touched = touch;
        self.active_at = now;
        self.captured = true;
        self.pressed = self.button_at(x);
        self.hot = self.pressed;
        if self.pressed.is_none() && self.full_screen {
            self.drag_from = Some((x, y));
        }
        self.redraw_buttons();
        true
    }

    pub fn pointer_up(&mut self, x: f32, y: f32, now: u64) -> Option<BarEvent> {
        if !self.captured {
            return None;
        }
        self.captured = false;
        self.drag_from = None;
        self.active_at = now;
        let over = if self.is_over(x, y) { self.button_at(x) } else { None };
        let pressed = self.pressed.take();
        self.hot = if self.touched { None } else { over };
        self.redraw_buttons();
        if pressed.is_some() {
            self.last_click = None;
            return pressed.filter(|_| pressed == over).map(BarEvent::Press);
        }
        if over.is_some() || !self.is_over(x, y) {
            return None;
        }
        self.title_clicked(x, y, now)
    }

    /// A click on the title, which may be the second of two. A helper whose desktop moves the window calls it as the button
    /// goes down, as it doesn't see the rest.
    pub fn title_clicked(&mut self, x: f32, y: f32, now: u64) -> Option<BarEvent> {
        let near = |a: f32, b: f32| (a - b).abs() <= DRAG * self.scale;
        if self.last_click.take().is_some_and(|(at, lx, ly)| now.saturating_sub(at) <= 500 && near(lx, x) && near(ly, y)) {
            return Some(BarEvent::DoubleClick);
        }
        self.last_click = Some((now, x, y));
        None
    }

    /// A finger went down from the very top: the bar comes.
    pub fn swiped(&mut self, now: u64) {
        self.touched = true;
        self.bring_down(now);
    }

    pub fn pointer_left(&mut self) {
        if self.hot.take().is_some() {
            self.redraw_buttons();
        }
    }

    /// Draws what changed, and returns where: nothing if the bar is as it was.
    pub fn draw(&mut self, fonts: &mut Fonts) -> Option<Rect> {
        let (width, height) = (self.width, self.height());
        if self.canvas.as_ref().is_none_or(|c| (c.width, c.height) != (width.max(1), height.max(1))) {
            self.canvas = Some(Canvas::new(width, height));
            self.dirty = Dirty::All;
        }
        if self.dirty == Dirty::No {
            return None;
        }
        let canvas = self.canvas.as_mut()?;
        let s = self.scale;
        let pal = palette(self.dark, self.inactive);
        let first_button = width - (self.buttons.len() as f32 * BUTTON_WIDTH * s).round() as i32;
        let mut changed = Rect::new(first_button.max(0), 0, width, height);
        if self.dirty == Dirty::All {
            changed = Rect::new(0, 0, width, height);
            canvas.set(changed, pal.back);
            let mut x = 12.0 * s;
            if let Some(icon) = &self.icon {
                let top = (height - icon.height) / 2;
                canvas.picture(icon, (8.0 * s) as i32 + ((20.0 * s) as i32 - icon.width) / 2, top);
                x = 36.0 * s;
            }
            let room = first_button as f32 - 8.0 * s - x;
            if room > 0.0 && fonts.can_draw(&self.title) {
                let line = fonts.fit_name(&self.title, 14.0 * s, false, room, false);
                let style = Style { size: 14.0 * s, bold: false, rgb: pal.text, alpha: 1.0 };
                fonts.draw(canvas, &line, x, height as f32 / 2.0, Align::Left, style);
            }
        }
        let count = self.buttons.len();
        for (slot, &button) in self.buttons.iter().enumerate() {
            let edge = |i: usize| width - ((count - i) as f32 * BUTTON_WIDTH * s).round() as i32;
            let rect = Rect::new(edge(slot), 0, edge(slot + 1), height);
            let (hot, pressed) = (self.hot == Some(button), self.pressed == Some(button));
            let close = button == Button::Close;
            let (back, glyph) = match (hot, pressed && hot) {
                (_, true) => if close { (0xc85046, 0xffffff) } else { (pal.pressed, pal.text) },
                (true, _) => if close { (0xc42b1c, 0xffffff) } else { (pal.hot, pal.text) },
                _ => (pal.back, pal.text),
            };
            canvas.set(rect, back);
            draw_glyph(canvas, button, self.full_screen || self.maximised, rect, s, glyph);
        }
        self.dirty = Dirty::No;
        Some(changed)
    }
}

/// Lines a pixel wide at 100 %, on whole pixels, so they are sharp.
fn draw_glyph(canvas: &mut Canvas, button: Button, restore: bool, rect: Rect, s: f32, rgb: u32) {
    let thick = (s.round() as i32).max(1);
    let (cx, cy) = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
    let u = |v: f32| (v * s).round() as i32;
    let across = |c: &mut Canvas, y: i32| c.set(Rect::new(cx - u(5.0), y, cx + u(5.0) + thick, y + thick), rgb);
    let frame = |c: &mut Canvas, l: i32, t: i32, size: i32| {
        let (r, b) = (l + size, t + size);
        c.set(Rect::new(l, t, r, t + thick), rgb);
        c.set(Rect::new(l, b - thick, r, b), rgb);
        c.set(Rect::new(l, t, l + thick, b), rgb);
        c.set(Rect::new(r - thick, t, r, b), rgb);
    };
    match button {
        Button::Menu => {
            for offset in [-4.0, 0.0, 4.0] {
                across(canvas, cy + u(offset));
            }
        }
        Button::Minimise => across(canvas, cy),
        Button::FullScreen if restore => {
            let size = u(7.0) + thick;
            frame(canvas, cx - u(2.0), cy - u(5.0), size);
            frame(canvas, cx - u(5.0), cy - u(2.0), size);
        }
        Button::FullScreen => frame(canvas, cx - u(5.0), cy - u(5.0), u(10.0) + thick),
        Button::Close => {
            let (x, y, r) = (cx as f32 + 0.5, cy as f32 + 0.5, 5.0 * s);
            canvas.line(x - r, y - r, x + r, y + r, 1.2 * s, rgb, 1.0);
            canvas.line(x + r, y - r, x - r, y + r, 1.2 * s, rgb, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(full_screen: bool) -> Bar {
        let mut b = Bar::new(true);
        b.width = 1000;
        b.full_screen = full_screen;
        b
    }

    fn run(b: &mut Bar, now: &mut u64, for_ms: u64) {
        let end = *now + for_ms;
        while *now < end {
            *now += 5;
            b.tick(*now, 5);
        }
    }

    #[test]
    fn buttons_are_where_they_are_drawn() {
        let b = bar(false);
        assert_eq!(b.button_at(999.0), Some(Button::Close));
        assert_eq!(b.button_at(954.5), Some(Button::Close));
        assert_eq!(b.button_at(953.0), Some(Button::FullScreen));
        assert_eq!(b.button_at(817.0), Some(Button::Menu));
        assert_eq!(b.button_at(815.0), None);
        assert_eq!(b.button_at(1000.0), None);
    }

    #[test]
    fn slides_down_at_the_top_and_away_after_a_while() {
        let mut b = bar(true);
        let mut now = 1000;
        assert_eq!(b.pointer_moved(500.0, 100.0, now, false), (false, None));
        assert!(!b.animating());
        b.pointer_moved(500.0, 7.0, now, false);
        run(&mut b, &mut now, 30);
        assert_eq!(b.visible(), 16);
        run(&mut b, &mut now, 40);
        assert_eq!(b.visible(), 32);
        run(&mut b, &mut now, 600);
        assert_eq!(b.visible(), 32);
        run(&mut b, &mut now, 200);
        assert_eq!(b.visible(), 0);
        assert!(!b.animating() && b.canvas.is_none());
    }

    #[test]
    fn a_press_counts_if_let_go_on_the_same_button() {
        let mut b = bar(false);
        assert!(b.pointer_down(980.0, 10.0, 0, false));
        assert_eq!(b.pointer_up(990.0, 20.0, 10), Some(BarEvent::Press(Button::Close)));
        assert!(b.pointer_down(980.0, 10.0, 0, false));
        assert_eq!(b.pointer_moved(980.0, 300.0, 5, false), (true, None));
        assert_eq!(b.pointer_up(980.0, 300.0, 10), None);
        assert!(!b.pointer_down(980.0, 40.0, 0, false));
        assert_eq!(b.pointer_up(980.0, 10.0, 0), None);
    }

    #[test]
    fn double_click_and_drag() {
        let mut b = bar(false);
        for (at, expect) in [(0, None), (200, Some(BarEvent::DoubleClick)), (300, None), (900, None)] {
            b.pointer_down(300.0, 10.0, at, false);
            assert_eq!(b.pointer_up(301.0, 10.0, at), expect, "at {at}");
        }
        let mut b = bar(true);
        let mut now = 0;
        b.pointer_moved(250.0, 1.0, now, false);
        run(&mut b, &mut now, 100);
        b.pointer_down(250.0, 12.0, now, false);
        assert_eq!(b.pointer_moved(252.0, 12.0, now, false).1, None);
        assert_eq!(b.pointer_moved(252.0, 40.0, now, false).1, Some(BarEvent::DragOut(0.25, 12.0)));
        assert_eq!(b.visible(), 0);
    }
}
