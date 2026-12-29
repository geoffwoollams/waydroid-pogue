//! Mouse, keyboard and touch from X11, told as Wayland tells them (the other half of x11.rs).

use crate::wire::put;
use crate::x11::{Kind, Server};
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::os::fd::{FromRawFd, OwnedFd};
use x11rb::connection::Connection;
use x11rb::protocol::render::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _, DeviceClassData, Fp3232, XIEventMask};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::resource_manager::Database;
use x11rb::rust_connection::RustConnection;

/// (its values are 0 and 1, for "all devices" and "all that are not one of several made one")
const ALL_MASTERS: u16 = 1;
/// What a wheel's step is on Wayland.
const STEP: f64 = 10.0;

struct Axis {
    vertical: bool,
    /// What a wheel's step adds to it.
    step: f64,
    last: Option<f64>,
}

type Drawn = (Vec<u8>, u16, (i32, i32), (i32, i32));

pub struct Input {
    /// For copying to pixmaps of 32 bits, and to windows.
    pub gc: Gcontext,
    pub window_gc: Gcontext,
    pointer: u16,
    /// Wheels and touchpads: by device and number.
    axes: HashMap<(u16, u16), Axis>,
    /// Devices that say where they are rather than how far they moved.
    absolute: HashSet<u16>,
    has_touch: bool,

    cursors: x11rb::cursor::Handle,
    shapes: HashMap<u32, Cursor>,
    blank: Cursor,
    /// The one shown, the one made of the game's picture, and the surface with that picture.
    cursor: Cursor,
    drawn: Cursor,
    /// What `drawn` was made of: the pixels, their width, its size and its hot spot.
    drawn_of: Option<Drawn>,
    cursor_surface: u32,

    /// The surface the pointer is over, or 0.
    over: u32,
    /// Where X11 last had it in which window.
    at: Option<(Window, (i32, i32))>,
    buttons: HashSet<u32>,
    /// The surface with the keyboard, or 0.
    pub focus: u32,
    modifiers: [u32; 4],
    keymap: String,
    keymap_old: bool,
    /// X11's number for a touch: Wayland's, and the surface it came down on.
    touches: HashMap<u32, (u32, u32)>,
    /// The window that holds the pointer, and where the pointer was.
    locked: Option<(Window, (i16, i16))>,
    /// It has moved since it was last put back in the middle.
    off_centre: bool,
}

fn number(v: Fp3232) -> f64 {
    v.integral as f64 + v.frac as f64 / 4_294_967_296.0
}

/// The axes an event tells of, with their values.
fn axes_of(mask: &[u32], values: &[Fp3232]) -> Vec<(u16, f64)> {
    let set = (0..mask.len() * 32).filter(|i| mask[i / 32] >> (i % 32) & 1 == 1);
    set.zip(values).map(|(i, v)| (i as u16, number(*v))).collect()
}

fn mask(events: &[XIEventMask]) -> Vec<XIEventMask> {
    vec![events.iter().fold(0u32, |m, e| m | u32::from(*e)).into()]
}

impl Input {
    pub fn new(x: &RustConnection, screen: usize, root: Window, resources: &Database) -> Result<Input> {
        let v = x.xinput_xi_query_version(2, 2)?.reply().context("XInput 2")?;
        let cursors = x11rb::cursor::Handle::new(x, screen, resources)?.reply()?;
        // GCs are for one depth each.
        let (gc, window_gc, tiny, blank) = (x.generate_id()?, x.generate_id()?, x.generate_id()?, x.generate_id()?);
        x.create_pixmap(32, tiny, root, 1, 1)?;
        x.create_gc(gc, tiny, &CreateGCAux::new().graphics_exposures(0))?;
        x.free_pixmap(tiny)?;
        x.create_gc(window_gc, root, &CreateGCAux::new().graphics_exposures(0))?;
        let bit = x.generate_id()?;
        x.create_pixmap(1, bit, root, 1, 1)?;
        let bit_gc = x.generate_id()?;
        x.create_gc(bit_gc, bit, &CreateGCAux::new().foreground(0))?;
        x.poly_fill_rectangle(bit, bit_gc, &[Rectangle { x: 0, y: 0, width: 1, height: 1 }])?;
        x.create_cursor(blank, bit, bit, 0, 0, 0, 0, 0, 0, 0, 0)?;
        x.free_gc(bit_gc)?;
        x.free_pixmap(bit)?;

        let pointer = x.xinput_xi_get_client_pointer(x11rb::NONE)?.reply()?.deviceid;
        let root_events = xinput::EventMask { deviceid: 0, mask: mask(&[XIEventMask::HIERARCHY]) };
        x.xinput_xi_select_events(root, &[root_events])?;

        x.xkb_use_extension(1, 0)?.reply().context("XKB")?;
        let which = xkb::EventType::STATE_NOTIFY | xkb::EventType::NEW_KEYBOARD_NOTIFY | xkb::EventType::MAP_NOTIFY;
        let map = xkb::MapPart::from(0xffu16);
        x.xkb_select_events(xkb::ID::USE_CORE_KBD.into(), 0u16.into(), which, map, map, &Default::default())?;
        let s = x.xkb_get_state(xkb::ID::USE_CORE_KBD.into())?.reply()?;
        let mut input = Input {
            gc,
            window_gc,
            pointer,
            axes: HashMap::new(),
            absolute: HashSet::new(),
            has_touch: false,
            cursors,
            shapes: HashMap::new(),
            blank,
            cursor: x11rb::NONE,
            drawn: x11rb::NONE,
            drawn_of: None,
            cursor_surface: 0,
            over: 0,
            at: None,
            buttons: HashSet::new(),
            focus: 0,
            modifiers: [u16::from(s.base_mods) as u32, u16::from(s.latched_mods) as u32, u16::from(s.locked_mods) as u32, u8::from(s.group) as u32],
            keymap: keymap(x)?,
            keymap_old: false,
            touches: HashMap::new(),
            locked: None,
            off_centre: false,
        };
        input.devices(x, (v.major_version, v.minor_version) >= (2, 2))?;
        Ok(input)
    }

    fn devices(&mut self, x: &RustConnection, touch: bool) -> Result<()> {
        (self.axes, self.absolute, self.has_touch) = Default::default();
        for d in x.xinput_xi_query_device(0u16)?.reply()?.infos {
            let master = matches!(d.type_, xinput::DeviceType::MASTER_POINTER | xinput::DeviceType::MASTER_KEYBOARD);
            for c in &d.classes {
                match &c.data {
                    DeviceClassData::Scroll(s) if number(s.increment) != 0.0 => {
                        let last = d.classes.iter().find_map(|c| match &c.data {
                            DeviceClassData::Valuator(v) if v.number == s.number => Some(number(v.value)),
                            _ => None,
                        });
                        let axis = Axis { vertical: s.scroll_type == xinput::ScrollType::VERTICAL, step: number(s.increment), last };
                        self.axes.insert((d.deviceid, s.number), axis);
                    }
                    DeviceClassData::Valuator(v) if v.number == 0 && !master && v.mode == xinput::ValuatorMode::ABSOLUTE => {
                        self.absolute.insert(d.deviceid);
                    }
                    DeviceClassData::Touch(t) => self.has_touch |= touch && !master && t.mode == xinput::TouchMode::DIRECT,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// As wl_seat has them: a pointer, a keyboard, a touch screen.
    pub fn capabilities(&self) -> u32 {
        3 | if self.has_touch { 4 } else { 0 }
    }
}

impl Server {
    /// A new window's share of input.
    pub fn select_input(&self, window: Window) -> Result<()> {
        use XIEventMask as M;
        let mut events = vec![M::KEY_PRESS, M::KEY_RELEASE, M::BUTTON_PRESS, M::BUTTON_RELEASE, M::MOTION, M::ENTER, M::LEAVE, M::FOCUS_IN, M::FOCUS_OUT];
        if self.input.has_touch {
            events.extend([M::TOUCH_BEGIN, M::TOUCH_UPDATE, M::TOUCH_END]);
        }
        self.x.xinput_xi_select_events(window, &[xinput::EventMask { deviceid: ALL_MASTERS, mask: mask(&events) }])?;
        self.x.change_window_attributes(window, &ChangeWindowAttributesAux::new().cursor(self.input.cursor))?;
        Ok(())
    }

    pub fn input_event(&mut self, e: Event) -> Result<()> {
        match e {
            Event::XinputMotion(e) => {
                self.scroll(e.sourceid, e.time, &axes_of(&e.valuator_mask, &e.axisvalues));
                let emulated = u32::from(e.flags) & u32::from(xinput::PointerEventFlags::POINTER_EMULATED) != 0;
                if !emulated {
                    self.pointer_at(e.event, (e.event_x, e.event_y), e.time)?;
                }
            }
            Event::XinputEnter(e) => {
                // (it may have been scrolled elsewhere since)
                let touch = self.input.has_touch;
                self.input.devices(&self.x, true)?;
                self.input.has_touch = touch;
                self.pointer_at(e.event, (e.event_x, e.event_y), e.time)?;
            }
            Event::XinputLeave(_) => {
                self.input.at = None;
                if self.input.buttons.is_empty() && self.input.locked.is_none() {
                    self.pointer_over(0, (0, 0));
                }
            }
            Event::XinputButtonPress(e) => self.button(e, true)?,
            Event::XinputButtonRelease(e) => self.button(e, false)?,
            Event::XinputRawMotion(e) => self.raw_motion(e),
            Event::XinputKeyPress(e) => {
                let repeat = u32::from(e.flags) & u32::from(xinput::KeyEventFlags::KEY_REPEAT) != 0;
                if !repeat {
                    self.key(e.event, e.detail, e.time, 1);
                }
            }
            Event::XinputKeyRelease(e) => self.key(e.event, e.detail, e.time, 0),
            Event::XinputFocusIn(e) => {
                if !of_pointer(e.detail) {
                    self.focus(e.event, true, of_grab(e.mode))?;
                }
            }
            Event::XinputFocusOut(e) => {
                if !of_pointer(e.detail) {
                    self.focus(e.event, false, of_grab(e.mode))?;
                }
            }
            Event::XinputTouchBegin(e) => {
                let Some((surface, at)) = self.hit(e.event, (e.event_x, e.event_y)) else { return Ok(()) };
                let used: HashSet<u32> = self.input.touches.values().map(|t| t.0).collect();
                let finger = (0..).find(|f| !used.contains(f)).unwrap();
                self.input.touches.insert(e.detail, (finger, surface));
                let serial = self.next_serial();
                for t in self.all(Kind::Touch) {
                    self.say(t, 0, &[serial, e.time, surface, finger, at.0 as u32, at.1 as u32]);
                    self.say(t, 3, &[]);
                }
            }
            Event::XinputTouchUpdate(e) => {
                let Some(&(finger, surface)) = self.input.touches.get(&e.detail) else { return Ok(()) };
                let at = self.within(e.event, surface, (e.event_x, e.event_y));
                for t in self.all(Kind::Touch) {
                    self.say(t, 2, &[e.time, finger, at.0 as u32, at.1 as u32]);
                    self.say(t, 3, &[]);
                }
            }
            Event::XinputTouchEnd(e) => {
                let Some((finger, _)) = self.input.touches.remove(&e.detail) else { return Ok(()) };
                let serial = self.next_serial();
                for t in self.all(Kind::Touch) {
                    self.say(t, 1, &[serial, e.time, finger]);
                    self.say(t, 3, &[]);
                }
            }
            Event::XinputHierarchy(_) => {
                let before = self.input.capabilities();
                self.input.devices(&self.x, true)?;
                let now = self.input.capabilities();
                if now != before {
                    self.all(Kind::Seat).into_iter().for_each(|s| self.say(s, 0, &[now]));
                    for w in self.wins.iter().filter(|w| w.mapped) {
                        self.select_input(w.id)?;
                    }
                }
            }
            Event::XkbStateNotify(e) => {
                self.input.modifiers = [u16::from(e.base_mods) as u32, u16::from(e.latched_mods) as u32, u16::from(e.locked_mods) as u32, u8::from(e.group) as u32];
                self.tell_modifiers();
            }
            Event::XkbMapNotify(_) | Event::XkbNewKeyboardNotify(_) => self.input.keymap_old = true,
            _ => {}
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // The pointer

    /// The surface at a place in a window (in X11's 65536ths of a pixel), and where on it that is
    /// (in Wayland's 256ths).
    fn hit(&self, window: Window, at: (i32, i32)) -> Option<(u32, (i32, i32))> {
        let w = self.wins.iter().find(|w| w.id == window && w.mapped)?;
        self.stack(w).into_iter().rev().find_map(|(id, _)| {
            let p = self.within(window, id, at);
            let (x, y) = (p.0.div_euclid(256), p.1.div_euclid(256));
            let (w, h) = self.size_of(id)?;
            let inside = |r: &[i32; 4]| x >= r[0] && y >= r[1] && x - r[0] < r[2] && y - r[1] < r[3];
            let takes = self.surfaces.get(&id)?.input.as_ref().is_none_or(|rects| rects.iter().any(inside));
            (inside(&[0, 0, w, h]) && takes).then_some((id, p))
        })
    }

    fn within(&self, window: Window, surface: u32, at: (i32, i32)) -> (i32, i32) {
        let place = self.wins.iter().find(|w| w.id == window).and_then(|w| self.stack(w).into_iter().find(|s| s.0 == surface)).map_or((0, 0), |s| s.1);
        let on = |v: i32, from: i32| (v as f64 / 65536.0 / self.scale * 256.0).round() as i32 - from * 256;
        (on(at.0, place.0), on(at.1, place.1))
    }

    fn pointer_at(&mut self, window: Window, at: (i32, i32), time: u32) -> Result<()> {
        if self.input.locked.is_some() {
            return Ok(());
        }
        self.input.at = Some((window, at));
        let over = self.input.over;
        // (what a button went down on keeps the pointer)
        let hit = if over != 0 && !self.input.buttons.is_empty() { Some((over, self.within(window, over, at))) } else { self.hit(window, at) };
        let (surface, at) = hit.unwrap_or_default();
        if surface != over {
            self.pointer_over(surface, at);
            self.lock_pointer()?;
        } else if surface != 0 {
            for p in self.all(Kind::Pointer) {
                self.say(p, 2, &[time, at.0 as u32, at.1 as u32]);
                self.say(p, 5, &[]);
            }
        }
        Ok(())
    }

    /// What is under the pointer can change without its moving: the title bar comes and goes.
    pub fn look_again(&mut self, window: Window) {
        let Some((_, at)) = self.input.at.filter(|a| a.0 == window && self.input.buttons.is_empty() && self.input.locked.is_none()) else { return };
        let (surface, at) = self.hit(window, at).unwrap_or_default();
        self.pointer_over(surface, at);
    }

    fn pointer_over(&mut self, surface: u32, at: (i32, i32)) {
        let old = std::mem::replace(&mut self.input.over, surface);
        if old == surface {
            return;
        }
        let serial = self.next_serial();
        for p in self.all(Kind::Pointer) {
            if old != 0 {
                self.say(p, 1, &[serial, old]);
            }
            if surface != 0 {
                self.say(p, 0, &[serial, surface, at.0 as u32, at.1 as u32]);
            }
            self.say(p, 5, &[]);
        }
    }

    fn button(&mut self, e: xinput::ButtonPressEvent, down: bool) -> Result<()> {
        let emulated = u32::from(e.flags) & u32::from(xinput::PointerEventFlags::POINTER_EMULATED) != 0;
        let button = match e.detail {
            // A wheel without axes of its own. (Else they told already.)
            4..=7 => {
                if down && !emulated {
                    let steps = if e.detail % 2 == 0 { -1.0 } else { 1.0 };
                    self.scrolled(e.time, e.detail < 6, steps);
                }
                return Ok(());
            }
            _ if emulated => return Ok(()),
            1 => 0x110,
            2 => 0x112,
            3 => 0x111,
            n @ 8..=15 => 0x113 + n - 8,
            _ => return Ok(()),
        };
        if down {
            self.pointer_at(e.event, (e.event_x, e.event_y), e.time)?;
            if self.input.over == 0 {
                return Ok(());
            }
            self.input.buttons.insert(button);
        } else if !self.input.buttons.remove(&button) {
            return Ok(());
        }
        let serial = self.next_serial();
        for p in self.all(Kind::Pointer) {
            self.say(p, 3, &[serial, e.time, button, down as u32]);
            self.say(p, 5, &[]);
        }
        if !down {
            // It may have been let go over something else.
            self.pointer_at(e.event, (e.event_x, e.event_y), e.time)?;
        }
        Ok(())
    }

    fn scroll(&mut self, device: u16, time: u32, axes: &[(u16, f64)]) {
        for (number, value) in axes {
            let Some(a) = self.input.axes.get_mut(&(device, *number)) else { continue };
            let Some(last) = a.last.replace(*value) else { continue };
            let (vertical, steps) = (a.vertical, (value - last) / a.step);
            if steps != 0.0 {
                self.scrolled(time, vertical, steps);
            }
        }
    }

    fn scrolled(&mut self, time: u32, vertical: bool, steps: f64) {
        if self.input.over == 0 {
            return;
        }
        let axis = !vertical as u32;
        let whole = steps.round();
        for p in self.all(Kind::Pointer) {
            if (steps - whole).abs() < 0.01 {
                self.say(p, 6, &[0]);
                self.say(p, 8, &[axis, whole as i32 as u32]);
            } else {
                self.say(p, 6, &[2]);
            }
            self.say(p, 4, &[time, axis, (steps * STEP * 256.0).round() as i32 as u32]);
            self.say(p, 5, &[]);
        }
    }

    // -----------------------------------------------------------------------------------
    // A pointer that only moves (to look around in a game)

    /// Holds the pointer if the game asks for that, is in front and has the pointer, else lets it go.
    pub fn lock_pointer(&mut self) -> Result<()> {
        let asked = self.all(Kind::Locked);
        let front = self.wins.iter().find(|w| w.mapped && w.active).map(|w| w.id);
        let window = front.filter(|_| !asked.is_empty() && (self.input.locked.is_some() || self.input.over != 0));
        if window == self.input.locked.map(|l| l.0) {
            return Ok(());
        }
        let raw = |on: bool| {
            let events = if on { mask(&[XIEventMask::RAW_MOTION]) } else { vec![0u32.into()] };
            self.x.xinput_xi_select_events(self.root, &[xinput::EventMask { deviceid: ALL_MASTERS, mask: events }])
        };
        if let Some((_, was)) = self.input.locked.take() {
            raw(false)?;
            self.x.warp_pointer(x11rb::NONE, self.root, 0, 0, 0, 0, was.0, was.1)?;
            self.x.xinput_xi_ungrab_device(x11rb::CURRENT_TIME, self.input.pointer)?;
            asked.iter().for_each(|l| self.say(*l, 1, &[]));
        }
        if let Some(window) = window {
            use XIEventMask as M;
            let events: Vec<u32> = mask(&[M::BUTTON_PRESS, M::BUTTON_RELEASE, M::MOTION]).into_iter().map(u32::from).collect();
            let mode = GrabMode::ASYNC;
            let grab = self.x.xinput_xi_grab_device(window, x11rb::CURRENT_TIME, self.input.blank, self.input.pointer, mode, mode, xinput::GrabOwner::NO_OWNER, &events)?;
            if grab.reply()?.status != GrabStatus::SUCCESS {
                return Ok(());
            }
            let raw = xinput::EventMask { deviceid: ALL_MASTERS, mask: mask(&[M::RAW_MOTION]) };
            self.x.xinput_xi_select_events(self.root, &[raw])?;
            let p = self.x.query_pointer(self.root)?.reply()?;
            self.input.locked = Some((window, (p.root_x, p.root_y)));
            self.centre(window)?;
            asked.iter().for_each(|l| self.say(*l, 0, &[]));
        }
        Ok(())
    }

    /// Away from the screen's edges, which would stop some devices.
    fn centre(&self, window: Window) -> Result<()> {
        let (width, height) = self.wins.iter().find(|w| w.id == window).map_or((0, 0), |w| w.size());
        self.x.warp_pointer(x11rb::NONE, window, 0, 0, 0, 0, (width / 2) as i16, (height / 2) as i16)?;
        Ok(())
    }

    /// Once for all the movements that came together: a mouse can tell of a thousand in a second.
    pub fn recentre(&mut self) -> Result<()> {
        match self.input.locked {
            Some((window, _)) if std::mem::take(&mut self.input.off_centre) => self.centre(window),
            _ => Ok(()),
        }
    }

    fn raw_motion(&mut self, e: xinput::RawButtonPressEvent) {
        if self.input.locked.is_none() || self.input.absolute.contains(&e.sourceid) {
            return;
        }
        let of = |values: &[Fp3232]| {
            let axes = axes_of(&e.valuator_mask, values);
            [0, 1].map(|n| axes.iter().find(|a| a.0 == n).map_or(0.0, |a| a.1))
        };
        let (moved, unaccelerated) = (of(&e.axisvalues), of(&e.axisvalues_raw));
        if moved == [0.0; 2] {
            return;
        }
        let us = e.time as u64 * 1000;
        let fixed = |v: f64| (v * 256.0).round() as i32 as u32;
        let args = [(us >> 32) as u32, us as u32, fixed(moved[0] / self.scale), fixed(moved[1] / self.scale), fixed(unaccelerated[0]), fixed(unaccelerated[1])];
        self.all(Kind::Relative).into_iter().for_each(|r| self.say(r, 0, &args));
        self.all(Kind::Pointer).into_iter().for_each(|p| self.say(p, 5, &[]));
        self.input.off_centre = true;
    }

    /// The window manager takes over what the player holds down.
    pub fn release_grabs(&mut self) -> Result<()> {
        self.x.xinput_xi_ungrab_device(x11rb::CURRENT_TIME, self.input.pointer)?;
        self.x.ungrab_pointer(x11rb::CURRENT_TIME)?;
        self.input.buttons.clear();
        self.input.at = None;
        self.pointer_over(0, (0, 0));
        if !std::mem::take(&mut self.input.touches).is_empty() {
            self.all(Kind::Touch).into_iter().for_each(|t| self.say(t, 4, &[]));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // The pointer's picture

    fn show_cursor(&mut self, cursor: Cursor) -> Result<()> {
        self.input.cursor = cursor;
        for w in self.wins.iter().filter(|w| w.mapped) {
            self.x.change_window_attributes(w.id, &ChangeWindowAttributesAux::new().cursor(cursor))?;
        }
        Ok(())
    }

    pub fn set_cursor(&mut self, surface: u32, hot: (i32, i32)) -> Result<()> {
        self.input.cursor_surface = surface;
        match self.surfaces.get_mut(&surface) {
            Some(s) => {
                s.cursor = Some(hot);
                self.draw_cursor(surface)
            }
            None => self.show_cursor(self.input.blank),
        }
    }

    /// The game's picture for the pointer is new.
    pub fn draw_cursor(&mut self, surface: u32) -> Result<()> {
        if self.input.cursor_surface != surface {
            return Ok(());
        }
        let hot = self.surfaces.get(&surface).and_then(|s| s.cursor).unwrap_or_default();
        let Some(size) = self.size_of(surface) else { return self.show_cursor(self.input.blank) };
        let size = (self.px(size.0).clamp(1, 256), self.px(size.1).clamp(1, 256));
        let hot = (self.px(hot.0).clamp(0, size.0 - 1), self.px(hot.1).clamp(0, size.1 - 1));
        // Android hands the same picture over with every frame. A new cursor makes X11 wait for the graphics card.
        let buffer = self.surfaces[&surface].buffer;
        let of = self.shared_pixels(buffer).map(|p| (p, self.buffer_width(buffer), size, hot));
        if of.is_some() && of == self.input.drawn_of {
            return if self.input.cursor == self.input.drawn { Ok(()) } else { self.show_cursor(self.input.drawn) };
        }
        self.copy_shared(buffer)?;
        let Some(picture) = self.scaled(surface, size)? else { return Ok(()) };
        self.input.drawn_of = of;
        let cursor = self.x.generate_id()?;
        self.x.render_create_cursor(cursor, picture, hot.0 as u16, hot.1 as u16)?;
        self.x.render_free_picture(picture)?;
        let old = std::mem::replace(&mut self.input.drawn, cursor);
        self.show_cursor(cursor)?;
        if old != x11rb::NONE {
            self.x.free_cursor(old)?;
        }
        Ok(())
    }

    /// One of the desktop's own. (The title bar asks for the arrow and the ones for a window's edges.)
    pub fn set_cursor_shape(&mut self, shape: u32) -> Result<()> {
        let name = match shape {
            18 => "right_side",
            22 => "bottom_side",
            23 => "bottom_right_corner",
            24 => "bottom_left_corner",
            25 => "left_side",
            _ => "left_ptr",
        };
        let cursor = match self.input.shapes.get(&shape) {
            Some(c) => *c,
            None => {
                let c = self.input.cursors.load_cursor(&self.x, name)?;
                self.input.shapes.insert(shape, c);
                c
            }
        };
        self.input.cursor_surface = 0;
        self.show_cursor(cursor)
    }

    // -----------------------------------------------------------------------------------
    // The keyboard

    fn focus(&mut self, window: Window, on: bool, grab: bool) -> Result<()> {
        let Some(w) = self.wins.iter_mut().find(|w| w.id == window && w.closed().is_none()) else { return Ok(()) };
        // (a grab, as for switching windows, takes the keyboard but leaves the window in front)
        if !grab {
            w.active = on;
        }
        let surface = w.surface;
        if on {
            self.keyboard_to(surface);
        } else if self.input.focus == surface {
            self.keyboard_to(0);
        }
        self.lock_pointer()
    }

    fn keyboard_to(&mut self, surface: u32) {
        let old = std::mem::replace(&mut self.input.focus, surface);
        if old == surface {
            return;
        }
        let serial = self.next_serial();
        for k in self.all(Kind::Keyboard) {
            if old != 0 {
                self.say(k, 2, &[serial, old]);
            }
            if surface != 0 {
                self.say(k, 1, &[serial, surface, 0]);
            }
        }
        if surface != 0 {
            self.tell_modifiers();
        }
    }

    fn tell_modifiers(&mut self) {
        if self.input.focus == 0 {
            return;
        }
        let (serial, m) = (self.next_serial(), self.input.modifiers);
        for k in self.all(Kind::Keyboard) {
            self.say(k, 4, &[serial, m[0], m[1], m[2], m[3]]);
        }
    }

    fn key(&mut self, window: Window, code: u32, time: u32, state: u32) {
        if code < 8 || !self.wins.iter().any(|w| w.id == window && w.surface == self.input.focus) {
            return;
        }
        let serial = self.next_serial();
        // (X11's numbers are Linux's and 8)
        self.all(Kind::Keyboard).into_iter().for_each(|k| self.say(k, 3, &[serial, time, code - 8, state]));
    }

    pub fn new_keyboard(&mut self, id: u32) -> Result<()> {
        self.tell_keymap(id)?;
        // (Android does the repeating itself; these are the usual ones)
        self.say(id, 5, &[25, 600]);
        if self.input.focus != 0 {
            let serial = self.next_serial();
            self.say(id, 1, &[serial, self.input.focus, 0]);
            self.tell_modifiers();
        }
        Ok(())
    }

    fn tell_keymap(&mut self, id: u32) -> Result<()> {
        let fd = unsafe { libc::memfd_create(c"pogue-keymap".as_ptr(), libc::MFD_CLOEXEC) };
        crate::sys::check(fd, "memory for the keyboard layout")?;
        let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        file.write_all(self.input.keymap.as_bytes())?;
        file.write_all(&[0])?;
        self.sending.push(file.into());
        put(&mut self.out, id, 0, &[1, self.input.keymap.len() as u32 + 1]);
        Ok(())
    }

    /// The player may have another keyboard or layout now.
    pub fn refresh_keymap(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.input.keymap_old) {
            return Ok(());
        }
        let new = keymap(&self.x)?;
        if new != self.input.keymap {
            self.input.keymap = new;
            for k in self.all(Kind::Keyboard) {
                self.tell_keymap(k)?;
            }
            self.tell_modifiers();
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Ends

    pub fn input_window_gone(&mut self, surface: u32) {
        if self.window_of(self.input.over).is_some_and(|i| self.wins[i].surface == surface) {
            self.input.buttons.clear();
            self.pointer_over(0, (0, 0));
        }
        if self.input.focus == surface {
            self.keyboard_to(0);
        }
    }

    pub fn input_surface_gone(&mut self, id: u32) {
        if self.input.over == id {
            self.input.buttons.clear();
            self.input.over = 0;
        }
        if self.input.focus == id {
            self.input.focus = 0;
        }
        self.input.touches.retain(|_, t| t.1 != id);
    }
}

fn of_pointer(d: xinput::NotifyDetail) -> bool {
    matches!(d, xinput::NotifyDetail::POINTER | xinput::NotifyDetail::POINTER_ROOT | xinput::NotifyDetail::NONE)
}

fn of_grab(m: xinput::NotifyMode) -> bool {
    matches!(m, xinput::NotifyMode::GRAB | xinput::NotifyMode::UNGRAB)
}

// ---------------------------------------------------------------------------------------
// The keyboard layout, as text

struct Layout {
    /// For each kind of key: the modifiers it looks at, and which of them give which level.
    types: Vec<(u32, Vec<(u32, u8)>)>,
    /// For each key: its number, and for each layout its kind and symbols.
    keys: Vec<(u8, Vec<(u8, Vec<u32>)>)>,
    /// Which modifier a key is.
    modifiers: Vec<(u8, u32)>,
    names: Vec<String>,
}

fn keymap(x: &RustConnection) -> Result<String> {
    let core = xkb::ID::USE_CORE_KBD.into();
    let full = xkb::MapPart::KEY_TYPES | xkb::MapPart::KEY_SYMS | xkb::MapPart::MODIFIER_MAP;
    let none = xkb::MapPart::from(0u16);
    let m = x.xkb_get_map(core, full, none, 0, 0, 0, 0, 0, 0, 0, 0, 0u16.into(), 0, 0, 0, 0, 0, 0)?.reply().context("the keyboard's layout")?;
    let groups = x.xkb_get_names(core, xkb::NameDetail::GROUP_NAMES)?.reply().ok().and_then(|n| n.value_list.groups).unwrap_or_default();
    let mut names = vec![];
    for g in groups {
        names.push(x.get_atom_name(g)?.reply().map(|r| String::from_utf8_lossy(&r.name).into_owned()).unwrap_or_default());
    }
    let mods = |m: ModMask| u16::from(m) as u32 & 0xff;
    let types = m.map.types_rtrn.unwrap_or_default();
    let types = types.iter().map(|t| (mods(t.mods_mask), t.map.iter().filter(|e| e.active).map(|e| (mods(e.mods_mask), e.level)).collect())).collect();
    let keys = m.map.syms_rtrn.unwrap_or_default();
    let keys = keys.iter().enumerate().map(|(i, k)| {
        let groups = (k.group_info & 15).min(4) as usize;
        let of = |g: usize| k.syms.iter().skip(g * k.width as usize).take(k.width as usize).copied().collect();
        (m.first_key_sym + i as u8, (0..groups).map(|g| (k.kt_index[g], of(g))).collect())
    });
    let modifiers = m.map.modmap_rtrn.unwrap_or_default().iter().map(|k| (k.keycode, mods(k.mods))).collect();
    Ok(text(&Layout { types, keys: keys.collect(), modifiers, names }))
}

fn text(l: &Layout) -> String {
    const MODIFIERS: [&str; 8] = ["Shift", "Lock", "Control", "Mod1", "Mod2", "Mod3", "Mod4", "Mod5"];
    let mods = |m: u32| {
        let v: Vec<&str> = (0..8).filter(|i| m >> i & 1 == 1).map(|i| MODIFIERS[i]).collect();
        if v.is_empty() { "none".to_string() } else { v.join("+") }
    };
    let mut s = String::from("xkb_keymap {\nxkb_keycodes \"x11\" {\nminimum = 8;\nmaximum = 255;\n");
    let used: Vec<_> = l.keys.iter().filter(|(_, g)| g.iter().any(|g| g.1.iter().any(|s| *s != 0))).collect();
    for (code, _) in &used {
        let _ = writeln!(s, "<K{code}> = {code};");
    }
    s.push_str("};\nxkb_types \"x11\" {\n");
    for (i, (all, map)) in l.types.iter().enumerate() {
        let _ = writeln!(s, "type \"T{i}\" {{\nmodifiers = {};", mods(*all));
        for (m, level) in map {
            let _ = writeln!(s, "map[{}] = Level{};", mods(*m), level + 1);
        }
        s.push_str("};\n");
    }
    s.push_str("};\nxkb_compatibility \"x11\" {\n");
    s.push_str("indicator \"Caps Lock\" { whichModState = locked; modifiers = Lock; };\n");
    s.push_str("indicator \"Num Lock\" { whichModState = locked; modifiers = Mod2; };\n");
    s.push_str("};\nxkb_symbols \"x11\" {\n");
    for (i, n) in l.names.iter().enumerate() {
        let _ = writeln!(s, "name[Group{}] = \"{}\";", i + 1, n.replace(['"', '\\', '\n'], " "));
    }
    for (code, groups) in &used {
        let _ = write!(s, "key <K{code}> {{ ");
        let parts = groups.iter().enumerate().map(|(g, (kind, syms))| {
            let syms: Vec<String> = syms.iter().map(|s| if *s == 0 { "NoSymbol".into() } else { format!("{s:#x}") }).collect();
            format!("type[Group{0}] = \"T{kind}\", symbols[Group{0}] = [ {1} ]", g + 1, syms.join(", "))
        });
        let _ = writeln!(s, "{} }};", parts.collect::<Vec<_>>().join(", "));
    }
    for (code, m) in l.modifiers.iter().filter(|(c, _)| used.iter().any(|(u, _)| u == c)) {
        for i in (0..8).filter(|i| m >> i & 1 == 1) {
            let _ = writeln!(s, "modifier_map {} {{ <K{code}> }};", MODIFIERS[i]);
        }
    }
    s.push_str("};\n};\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_becomes_text() {
        let l = Layout {
            types: vec![(0, vec![]), (3, vec![(1, 1), (2, 1)])],
            keys: vec![(24, vec![(1, vec![0x71, 0x51])]), (25, vec![(0, vec![0])]), (50, vec![(0, vec![0xffe1])])],
            modifiers: vec![(50, 1)],
            names: vec!["English \"US\"".into()],
        };
        let t = text(&l);
        for line in [
            "<K24> = 24;",
            "modifiers = Shift+Lock;\nmap[Shift] = Level2;\nmap[Lock] = Level2;",
            "modifiers = none;",
            "name[Group1] = \"English  US \";",
            "key <K24> { type[Group1] = \"T1\", symbols[Group1] = [ 0x71, 0x51 ] };",
            "modifier_map Shift { <K50> };",
        ] {
            assert!(t.contains(line), "{line} is not in\n{t}");
        }
        assert!(!t.contains("K25"), "a key without a symbol");
    }

    /// Shows the layout of the X11 there is: `cargo test real_layout -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_real_layout() {
        let (x, _) = x11rb::connect(None).unwrap();
        x.xkb_use_extension(1, 0).unwrap().reply().unwrap();
        println!("{}", keymap(&x).unwrap());
    }

    #[test]
    fn axes_come_with_their_values() {
        let v = |integral, frac| Fp3232 { integral, frac };
        assert_eq!(axes_of(&[0b1001], &[v(5, 0), v(-1, 1 << 31)]), [(0, 5.0), (3, -0.5)]);
    }
}
