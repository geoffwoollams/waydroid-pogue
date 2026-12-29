//! pogue_controllers.h for Rust, which says what each of these does.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

const ID: usize = 80;

extern "C" {
    fn pogue_controllers_new(runtime: *const c_char) -> *mut c_void;
    fn pogue_controllers_free(c: *mut c_void);
    fn pogue_controllers_window(c: *mut c_void, front: c_int);
    fn pogue_controllers_background(c: *mut c_void) -> bool;
    fn pogue_controllers_give(c: *mut c_void, ids: *const *const c_char, count: c_int);
    fn pogue_controllers_own(c: *mut c_void, devices: *const *const c_char, count: c_int);
    fn pogue_controllers_plugged(c: *mut c_void, devices: *const *const c_char, count: c_int);
    fn pogue_controllers_id(c: *mut c_void, device: *const c_char, id: *mut c_char) -> bool;
    fn pogue_controllers_start(c: *mut c_void, name: *const c_char);
    fn pogue_controllers_mine(c: *mut c_void, device: *const c_char) -> bool;
    fn pogue_controllers_ask(c: *mut c_void, start: *const c_char, device: *const c_char) -> c_int;
    fn pogue_controllers_fd(c: *mut c_void) -> c_int;
    fn pogue_controllers_wait(c: *mut c_void) -> c_int;
    fn pogue_controllers_changed(c: *mut c_void) -> bool;
    fn pogue_controllers_home(home: *mut Home, down: bool, others: bool, milliseconds: u64) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Elsewhere,
    AtRest,
    Yes,
}

/// The Xbox or PS button of one controller: PogueControllersHome.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Home {
    arrived: u64,
    pressed: u64,
    there: bool,
    down: bool,
    alone: bool,
}

impl Home {
    /// Whether to open the menu now, or to close it if it is open.
    pub fn changed(&mut self, down: bool, others: bool, milliseconds: u64) -> bool {
        unsafe { pogue_controllers_home(self, down, others, milliseconds) }
    }
}

pub struct Controllers(*mut c_void);

// (it has a lock of its own)
unsafe impl Send for Controllers {}
unsafe impl Sync for Controllers {}

fn text(of: &[u8]) -> CString {
    CString::new(of).unwrap_or_default()
}

fn with<T>(all: impl IntoIterator<Item = CString>, call: impl FnOnce(*const *const c_char, c_int) -> T) -> T {
    let all: Vec<CString> = all.into_iter().collect();
    let at: Vec<*const c_char> = all.iter().map(|t| t.as_ptr()).collect();
    call(at.as_ptr(), at.len() as c_int)
}

impl Controllers {
    /// `runtime`: the folder the shared one is in, or `$XDG_RUNTIME_DIR`.
    pub fn new(runtime: Option<&Path>) -> Controllers {
        let folder = runtime.map(|r| text(r.as_os_str().as_bytes()));
        Controllers(unsafe { pogue_controllers_new(folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr())) })
    }

    /// One that nobody else hears of, to ask for ids.
    pub fn alone() -> Controllers {
        Controllers::new(Some(Path::new("")))
    }

    pub fn window(&self, front: Option<bool>) {
        unsafe { pogue_controllers_window(self.0, front.map_or(-1, c_int::from)) }
    }

    pub fn background(&self) -> bool {
        unsafe { pogue_controllers_background(self.0) }
    }

    pub fn give(&self, ids: Option<&[String]>) {
        match ids {
            None => unsafe { pogue_controllers_give(self.0, std::ptr::null(), 0) },
            Some(ids) => with(ids.iter().map(|i| text(i.as_bytes())), |ids, count| unsafe { pogue_controllers_give(self.0, ids, count) }),
        }
    }

    pub fn own<P: AsRef<Path>>(&self, devices: &[P]) {
        with(devices.iter().map(|d| text(d.as_ref().as_os_str().as_bytes())), |all, count| unsafe { pogue_controllers_own(self.0, all, count) })
    }

    pub fn plugged<P: AsRef<Path>>(&self, devices: &[P]) {
        with(devices.iter().map(|d| text(d.as_ref().as_os_str().as_bytes())), |all, count| unsafe { pogue_controllers_plugged(self.0, all, count) })
    }

    pub fn id(&self, device: &Path) -> Option<String> {
        let mut id = [0 as c_char; ID];
        let known = unsafe { pogue_controllers_id(self.0, text(device.as_os_str().as_bytes()).as_ptr(), id.as_mut_ptr()) };
        known.then(|| unsafe { CStr::from_ptr(id.as_ptr()) }.to_string_lossy().into_owned())
    }

    pub fn mine(&self, device: &Path) -> bool {
        unsafe { pogue_controllers_mine(self.0, text(device.as_os_str().as_bytes()).as_ptr()) }
    }

    pub fn start(&self, name: Option<&str>) {
        let name = name.map(|n| text(n.as_bytes()));
        unsafe { pogue_controllers_start(self.0, name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr())) }
    }

    /// `start`: None is this program's own.
    pub fn ask(&self, start: Option<&str>, device: &Path) -> Answer {
        let (start, device) = (start.map(|s| text(s.as_bytes())), text(device.as_os_str().as_bytes()));
        match unsafe { pogue_controllers_ask(self.0, start.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()), device.as_ptr()) } {
            0 => Answer::Elsewhere,
            1 => Answer::AtRest,
            _ => Answer::Yes,
        }
    }

    pub fn fd(&self) -> Option<RawFd> {
        Some(unsafe { pogue_controllers_fd(self.0) }).filter(|fd| *fd >= 0)
    }

    pub fn wait(&self) -> Option<Duration> {
        u64::try_from(unsafe { pogue_controllers_wait(self.0) }).ok().map(Duration::from_millis)
    }

    pub fn changed(&self) -> bool {
        unsafe { pogue_controllers_changed(self.0) }
    }
}

impl Drop for Controllers {
    fn drop(&mut self) {
        unsafe { pogue_controllers_free(self.0) }
    }
}
