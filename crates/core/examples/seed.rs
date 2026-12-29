//! Fills an empty data directory with made-up entries, for looking at windows.
//!   COPYFERRY_DIR=... seed [count] [line]
//! With `line`, the newest is a single line of 1 MiB.

use copyferry_core::content::{self, Content};
use copyferry_core::history::History;
use copyferry_core::{data_dir, now_ms};
use image::{ImageFormat, Rgb, RgbImage};

fn picture(width: u32, height: u32, color: [u8; 3]) -> Content {
    let image = RgbImage::from_fn(width, height, |x, y| {
        let light = (255 * (x + y) / (width + height)) as u8;
        Rgb(color.map(|c| c.max(light)))
    });
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
        .expect("encodes");
    content::image(&png).expect("a valid image")
}

fn text(s: &str) -> Content {
    content::text(s.into()).expect("valid text")
}

fn main() {
    let count: i64 = std::env::args()
        .nth(1)
        .map_or(0, |n| n.parse().expect("a number"));
    let mut items: Vec<Content> = (0..count)
        .map(|i| match i % 12 {
            0 => picture(2560 - i as u32, 1440, [40, (i % 256) as u8, 160]),
            _ => text(&format!("entry {i} {}", "x".repeat(300))),
        })
        .collect();
    items.extend([
        text("scripts/mac.sh release"),
        picture(640, 400, [30, 140, 160]),
        text(&"很长的文字，用来检查换行、滚动和占用。\n".repeat(3000)),
        text("https://github.com/GiggleWang/copyferry"),
        text("👨‍👩‍👧 表情和 العربية 混排"),
        text("   "),
        text("fn menu_title(e: &Entry) -> String {\n    e.preview.clone()\n}"),
        picture(300, 1200, [90, 80, 220]),
        text(
            "明天下午三点在二楼会议室开会，记得带上打印好的合同和上次讨论的修改意见，另外请提前十分钟到",
        ),
        text("copyferry list -n 20"),
        picture(2560, 1440, [230, 130, 40]),
        text("10.88.0.1"),
    ]);
    if std::env::args().nth(2).is_some() {
        items.push(text(&"{\"键\":[1,2]},".repeat(1 << 16)));
    }
    let dir = data_dir().expect("a private directory");
    let mut history = History::open(&dir).expect("opens");
    let start = now_ms() - 60_000 * items.len() as i64;
    for (i, item) in items.iter().enumerate() {
        let time = start + 60_000 * i as i64;
        history.record(item, "ultra", time).expect("records");
    }
}
