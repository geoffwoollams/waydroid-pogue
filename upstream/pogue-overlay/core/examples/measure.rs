//! What the overlay costs, without a window: processor time a frame, and memory.
//!
//! cargo run --release --example measure

use std::time::Instant;

use pogue_overlay::overlay::Overlay;
use pogue_overlay::settings::Settings;

fn memory_kb() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("RssAnon")).unwrap_or("0");
    line.split_whitespace().nth(1).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Runs frames `step` ms apart, and gives the average and longest in microseconds.
fn frames(o: &mut Overlay, now: &mut u64, count: u32, step: u64) -> (f64, f64) {
    let (mut total, mut worst) = (0.0, 0.0f64);
    for _ in 0..count {
        *now += step;
        let start = Instant::now();
        o.tick(*now);
        std::hint::black_box(o.layers().len());
        let took = start.elapsed().as_secs_f64() * 1e6;
        total += took;
        worst = worst.max(took);
    }
    (total / f64::from(count), worst)
}

fn main() {
    for (w, h, scale) in [(1280, 720, 1.0), (1920, 1080, 1.0), (3840, 2160, 2.0)] {
        let before = memory_kb();
        let settings = Settings { title: "Crash Bandicoot".into(), language: "en".into(), ..Settings::default() };
        let mut o = Overlay::new(settings, |_| None, Box::new(|l| eprintln!("{l}")));
        o.set_window_state(true, false, true);
        o.set_size(w, h, scale);
        o.set_state_slots(5);
        o.set_volume(Some(50));
        let mut now = 1;
        let loaded = memory_kb() - before;
        let hidden = frames(&mut o, &mut now, 100_000, 1);
        let start = Instant::now();
        o.open();
        o.layers();
        let open = start.elapsed().as_secs_f64() * 1e3;
        frames(&mut o, &mut now, 30, 16);
        let shown = frames(&mut o, &mut now, 600, 16);
        let memory = memory_kb() - before;
        o.close();
        frames(&mut o, &mut now, 30, 16);
        let after = memory_kb() - before;
        let again = frames(&mut o, &mut now, 100_000, 1);
        println!("{w}x{h}: hidden {:.3} us a frame ({:.3} after the menu was open), opening {open:.1} ms, open {:.0} us a frame (longest {:.0})",
            hidden.0, again.0, shown.0, shown.1);
        println!("    memory: {loaded} KB loaded, {memory} KB with the menu open, {after} KB after");
    }
}
