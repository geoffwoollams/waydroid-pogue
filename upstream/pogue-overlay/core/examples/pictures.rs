//! Draws the menu and bar over a test picture into PNG files, without a window: to look at every language.
//!
//! cargo run --release --example pictures -- FOLDER [WIDTHxHEIGHT[@SCALE] ...]

use std::path::Path;

use pogue_overlay::draw::{over, fade, Picture};
use pogue_overlay::i18n::LANGUAGES;
use pogue_overlay::menu::HostItem;
use pogue_overlay::overlay::{key, Layer, Overlay, Source};
use pogue_overlay::settings::Settings;

fn background(width: i32, height: i32) -> Vec<u32> {
    let point = |x: i32, y: i32| {
        let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
        let check = ((x / 40 + y / 40) % 2) as f32 * 24.0;
        let c = |f: f32| (f * 200.0 + check).clamp(0.0, 255.0) as u32;
        0xff000000 | c(0.3 + 0.7 * u) << 16 | c(0.4 + 0.6 * v) << 8 | c(1.0 - 0.6 * u)
    };
    (0..height).flat_map(|y| (0..width).map(move |x| point(x, y))).collect()
}

fn compose(target: &mut [u32], width: i32, height: i32, l: &Layer) {
    for y in l.y.max(0)..(l.y + l.height).min(height) {
        for x in l.x.max(0)..(l.x + l.width).min(width) {
            let px = (x - l.x) as usize * l.canvas.width as usize / l.width as usize;
            let py = (y - l.y) as usize * l.canvas.height as usize / l.height as usize;
            let from = l.canvas.pixels[py * l.canvas.width as usize + px];
            let to = &mut target[(y * width + x) as usize];
            *to = over(fade(from, (l.opacity * 255.0) as u32), *to);
        }
    }
}

fn save(path: &Path, width: i32, height: i32, pixels: &[u32]) {
    let file = std::io::BufWriter::new(std::fs::File::create(path).expect("a file to write"));
    let mut encoder = png::Encoder::new(file, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    encoder.write_header().and_then(|mut w| w.write_image_data(&bytes)).expect("a picture");
}

/// A square with a disc, as an icon.
fn icon() -> Picture {
    let bytes: Vec<u8> = (0..128 * 128)
        .flat_map(|i| {
            let (x, y) = ((i % 128) as f32 - 63.5, (i / 128) as f32 - 63.5);
            let r = (x * x + y * y).sqrt();
            if r < 18.0 || (r > 50.0 && r < 60.0) { [255, 255, 255, 255] } else { [220, 90, 30, 255] }
        })
        .collect();
    Picture::from_rgba(128, 128, &bytes).expect("an icon")
}

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = args.next().expect("usage: pictures FOLDER [WIDTHxHEIGHT[@SCALE] ...]");
    std::fs::create_dir_all(&folder).expect("the folder");
    let mut sizes: Vec<String> = args.collect();
    if sizes.is_empty() {
        sizes = ["1280x720@1", "1920x1080@1", "1280x800@1", "1920x1080@2"].map(String::from).to_vec();
    }
    for size in &sizes {
        let (wh, scale) = size.split_once('@').unwrap_or((size, "1"));
        let (w, h) = wh.split_once('x').expect("WIDTHxHEIGHT");
        let (w, h, scale): (i32, i32, f32) = (w.parse().unwrap(), h.parse().unwrap(), scale.parse().unwrap());
        let back = background(w, h);
        for language in LANGUAGES {
            let settings = Settings {
                language: language.code.into(),
                title: "Paper Lanterns 2: The Harbour".into(),
                gamertag: "Player One".into(),
                time_left: std::env::var_os("POGUE_OVERLAY_TIME_LEFT").map(Into::into),
                ..Settings::default()
            };
            let mut o = Overlay::new(settings, |v| std::env::var(v).ok(), Box::new(|l| eprintln!("{l}")));
            o.set_size(w, h, scale);
            o.set_icon(Source::Picture(icon()));
            o.set_state_slots(5);
            o.set_slot(0, 1_760_000_000);
            o.set_slot(2, 1_700_000_000);
            o.set_volume(Some(70));
            o.set_screenshot(true);
            o.set_battery(Some((84, true)));
            let text = |id: &str, n: u32| o.catalogue().with(id, "number", n);
            let item = HostItem {
                id: 1,
                text: text("Change Disc", 0),
                choices: vec![text("Disc {number}", 1), text("Disc {number}", 2)],
                chosen: Some(0),
                ..HostItem::default()
            };
            o.set_host_item(item);
            o.open();
            o.tick(1);
            o.tick(1000);
            let pages: [(&str, &[u32]); 5] = [
                ("main", &[]),
                ("save", &[key::DOWN, key::DOWN, key::ENTER, key::ENTER]),
                ("disc", &[key::ESCAPE, key::DOWN, key::DOWN, key::ENTER]),
                ("volume", &[key::ESCAPE, key::DOWN, key::ENTER]),
                ("quit", &[key::ESCAPE, key::Q]),
            ];
            for (page, keys) in pages {
                for &k in keys {
                    o.key(k, true, false);
                    o.key(k, false, false);
                }
                let mut picture = back.clone();
                for layer in o.layers() {
                    compose(&mut picture, w, h, &layer);
                }
                let name = format!("{w}x{h}@{scale}-{}-{page}.png", language.code);
                save(&Path::new(&folder).join(name), w, h, &picture);
            }
        }
    }
}
