//! The time and date as the player's desktop writes them. The locale is read without changing the process's own, which
//! belongs to the host.

use std::ffi::{c_char, CStr, CString};

extern "C" {
    fn strftime_l(s: *mut c_char, max: usize, format: *const c_char, tm: *const libc::tm, locale: libc::locale_t) -> usize;
}

/// How long the player may still play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Minutes(u64),
    Unlimited,
}

/// The whole minutes until the moment a file names: milliseconds of the clock that counts from the computer's start, sleep
/// included; or the word "unlimited". The file changes while the game runs; without it, or with anything else in it, there is nothing to show.
pub fn time_left(file: &std::path::Path) -> Option<Left> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(file).ok()?.take(32).read_to_string(&mut text).ok()?;
    if text.trim() == "unlimited" {
        return Some(Left::Unlimited);
    }
    let until: u64 = text.trim().parse().ok()?;
    // SAFETY: the time is plain data that the call fills in.
    let now = unsafe {
        let mut t: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t);
        t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
    };
    // (as a countdown is read: the last minute is 1)
    Some(until.saturating_sub(now).div_ceil(60_000)).filter(|m| *m < 100_000).map(Left::Minutes)
}

pub struct Clock {
    locale: libc::locale_t,
    twelve_hours: bool,
}

impl Clock {
    pub fn new() -> Self {
        // SAFETY: plain libc calls with valid arguments; a null locale is handled below.
        unsafe {
            let mut locale = libc::newlocale(libc::LC_TIME_MASK | libc::LC_CTYPE_MASK, c"".as_ptr(), std::ptr::null_mut());
            if locale.is_null() {
                locale = libc::newlocale(libc::LC_TIME_MASK | libc::LC_CTYPE_MASK, c"C".as_ptr(), std::ptr::null_mut());
            }
            let mut twelve_hours = false;
            if !locale.is_null() {
                let format = CStr::from_ptr(libc::nl_langinfo_l(libc::T_FMT, locale)).to_string_lossy();
                twelve_hours = ["%r", "%I", "%l", "%p", "%P"].iter().any(|f| format.contains(f));
            }
            Self { locale, twelve_hours }
        }
    }

    fn format(&self, tm: &libc::tm, format: &str) -> String {
        if self.locale.is_null() {
            return String::new();
        }
        let format = CString::new(format).unwrap_or_default();
        let mut buffer = [0u8; 128];
        // SAFETY: the buffer's size is given, and the result is the length written.
        let n = unsafe { strftime_l(buffer.as_mut_ptr().cast(), buffer.len(), format.as_ptr(), tm, self.locale) };
        String::from_utf8_lossy(&buffer[..n]).trim().to_string()
    }

    fn local(seconds: i64) -> libc::tm {
        let time = seconds as libc::time_t;
        // SAFETY: tm is plain data and localtime_r fills it in.
        unsafe {
            let mut tm = std::mem::zeroed();
            libc::localtime_r(&time, &mut tm);
            tm
        }
    }

    pub fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
    }

    /// "18:42", or "6:42 pm" where the clock has twelve hours.
    pub fn time(&self, seconds: i64) -> String {
        let tm = Self::local(seconds);
        let half = if self.twelve_hours { self.format(&tm, "%p") } else { String::new() };
        write_time(tm.tm_hour, tm.tm_min, &half)
    }

    /// The time alone for today, else with the date.
    pub fn date_and_time(&self, seconds: i64, now: i64) -> String {
        let (then, today) = (Self::local(seconds), Self::local(now));
        let time = self.time(seconds);
        if (then.tm_year, then.tm_yday) == (today.tm_year, today.tm_yday) {
            return time;
        }
        format!("{}  {time}", self.format(&then, "%x"))
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        if !self.locale.is_null() {
            // SAFETY: made by newlocale, and not used again.
            unsafe { libc::freelocale(self.locale) };
        }
    }
}

/// `half`: the locale's word for the half of the day, empty for a 24-hour clock.
fn write_time(hour: i32, minute: i32, half: &str) -> String {
    if half.is_empty() {
        return format!("{hour}:{minute:02}");
    }
    let twelve = if hour % 12 == 0 { 12 } else { hour % 12 };
    if half.eq_ignore_ascii_case("am") || half.eq_ignore_ascii_case("pm") {
        format!("{twelve}:{minute:02} {}", half.to_ascii_lowercase())
    } else if half.chars().all(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)) {
        format!("{half} {twelve}:{minute:02}")
    } else if half.chars().all(|c| c >= '\u{4e00}') {
        format!("{half}{twelve}:{minute:02}")
    } else {
        format!("{twelve}:{minute:02} {half}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_that_is_left() {
        let f = std::env::temp_dir().join(format!("pogue-overlay-left-{}", std::process::id()));
        let now = || {
            let up = std::fs::read_to_string("/proc/uptime").unwrap();
            (up.split(' ').next().unwrap().parse::<f64>().unwrap() * 1000.0) as u64
        };
        let left = |text: String| {
            std::fs::write(&f, text).unwrap();
            time_left(&f)
        };
        assert_eq!(left(format!("{}\n", now() + 30 * 60_000 - 5_000)), Some(Left::Minutes(30)));
        assert_eq!(left((now() + 1_000).to_string()), Some(Left::Minutes(1)));
        assert_eq!(left("5".into()), Some(Left::Minutes(0)));
        assert_eq!(left("unlimited\n".into()), Some(Left::Unlimited));
        for nothing in ["", "soon", "-5", "99999999999999999999999999999999999999", &u64::MAX.to_string()] {
            assert_eq!(left(nothing.into()), None, "{nothing}");
        }
        std::fs::remove_file(&f).unwrap();
        assert_eq!(time_left(&f), None);
    }

    #[test]
    fn times_are_written_as_people_do() {
        assert_eq!(write_time(3, 0, ""), "3:00");
        assert_eq!(write_time(0, 5, "AM"), "12:05 am");
        assert_eq!(write_time(12, 5, "pm"), "12:05 pm");
        assert_eq!(write_time(15, 7, "오후"), "오후 3:07");
        assert_eq!(write_time(15, 7, "下午"), "下午3:07");
        assert_eq!(write_time(15, 7, "CH"), "3:07 CH");
        assert_eq!(write_time(15, 7, "م"), "3:07 م");
        let clock = Clock::new();
        let now = Clock::now();
        assert!(clock.time(now).contains(':'));
        assert_eq!(clock.date_and_time(now, now), clock.time(now));
        assert!(clock.date_and_time(now - 40 * 86400, now).len() > clock.time(now).len());
    }
}
