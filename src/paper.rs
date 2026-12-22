//! Text and lines on A4 pages, with the fonts every PDF reader has built in.
//! Those fonts cover Western European languages; `unsupported` finds anything else.

use encoding_rs::WINDOWS_1252;
use pdf_writer::{Content, Name, Str};

pub const WIDTH: f32 = 595.0;
pub const HEIGHT: f32 = 842.0;
pub const LEFT: f32 = 50.0;
pub const RIGHT: f32 = 545.0;
pub const LAST_LINE: f32 = 775.0;
pub const BLACK: [f32; 3] = [0.1, 0.1, 0.1];
pub const GRAY: [f32; 3] = [0.4, 0.4, 0.43];

/// Letter widths in thousandths of the font size, from space to "~".
const REGULAR: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556,
    556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556,
    556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
const BOLD: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556,
    556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611,
    611, 278, 278, 556, 278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

/// Accented letters are as wide as the plain letter under the accent.
fn base_letter(c: char) -> char {
    const GROUPS: [(&str, char); 22] = [
        ("ÀÁÂÃÄÅ", 'A'), ("Ç", 'C'), ("ÈÉÊË", 'E'), ("ÌÍÎÏ", 'I'), ("ÐD", 'D'), ("Ñ", 'N'), ("ÒÓÔÕÖØ", 'O'), ("ÙÚÛÜ", 'U'),
        ("ÝŸ", 'Y'), ("Š", 'S'), ("Ž", 'Z'), ("àáâãäå", 'a'), ("ç", 'c'), ("èéêë", 'e'), ("ìíîï", 'i'), ("ñ", 'n'),
        ("òóôõöøð", 'o'), ("ùúûü", 'u'), ("ýÿ", 'y'), ("š", 's'), ("ž", 'z'), ("‘’‚\u{a0}·", '\''),
    ];
    match c {
        '—' | '…' | '™' | 'Æ' | 'Œ' | '‰' => '@', // the widest ones; slightly too much is harmless
        'æ' | 'œ' | '¼' | '½' | '¾' => 'W',
        _ => GROUPS.iter().find(|(all, _)| all.contains(c)).map_or(c, |(_, base)| *base),
    }
}

pub fn width(text: &str, size: f32, bold: bool) -> f32 {
    let table = if bold { &BOLD } else { &REGULAR };
    let units: u32 = text.chars().map(|c| u32::from(*table.get((base_letter(c) as usize).wrapping_sub(32)).unwrap_or(&600))).sum();
    units as f32 * size / 1000.0
}

/// Characters the built-in fonts can't show, each listed once.
pub fn unsupported(texts: &[&str]) -> String {
    let mut found = String::new();
    for c in texts.iter().flat_map(|t| t.chars()).filter(|c| !c.is_control()) {
        if !found.contains(c) && WINDOWS_1252.encode(c.encode_utf8(&mut [0; 4])).2 {
            found.push(c);
        }
    }
    found
}

/// A checked "#rrggbb" as a PDF colour.
pub fn rgb(color: &str) -> [f32; 3] {
    [1, 3, 5].map(|i| f32::from(u8::from_str_radix(&color[i..i + 2], 16).unwrap_or(0)) / 255.0)
}

/// Breaks text into lines that fit, keeping its own line breaks.
pub fn wrap(text: &str, room: f32, size: f32, bold: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let joined = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if width(&joined, size, bold) <= room {
                line = joined;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            // A word too long for a whole line is cut.
            for c in word.chars() {
                if !line.is_empty() && width(&format!("{line}{c}"), size, bold) > room {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        lines.push(line);
    }
    lines
}

pub struct Canvas {
    pub pages: Vec<Content>,
    /// Distance from the top of the page.
    pub y: f32,
}

impl Canvas {
    pub fn new() -> Self {
        Self { pages: vec![Content::new()], y: 0.0 }
    }

    pub fn page(&mut self) -> &mut Content {
        self.pages.last_mut().expect("there is always a page")
    }

    pub fn next_page(&mut self) {
        self.pages.push(Content::new());
        self.y = 60.0;
    }

    pub fn text(&mut self, x: f32, y: f32, size: f32, bold: bool, color: [f32; 3], text: &str) {
        self.write(x, y, size, if bold { b"Bold" } else { b"Regular" }, color, text);
    }

    fn write(&mut self, x: f32, y: f32, size: f32, font: &[u8], color: [f32; 3], text: &str) {
        let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let bytes = WINDOWS_1252.encode(&clean).0;
        let page = self.page();
        page.set_fill_rgb(color[0], color[1], color[2]);
        page.begin_text();
        page.set_font(Name(font), size);
        page.next_line(x, HEIGHT - y);
        page.show(Str(&bytes));
        page.end_text();
    }

    pub fn right(&mut self, x: f32, y: f32, size: f32, bold: bool, color: [f32; 3], text: &str) {
        self.text(x - width(text, size, bold), y, size, bold, color, text);
    }

    pub fn rule(&mut self, y: f32, thickness: f32, color: [f32; 3]) {
        let page = self.page();
        page.set_fill_rgb(color[0], color[1], color[2]);
        page.rect(LEFT, HEIGHT - y, RIGHT - LEFT, thickness);
        page.fill_nonzero();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_wrapped_to_fit() {
        let lines = wrap("one two three\n\nfour incomprehensibilities", 60.0, 10.0, false);
        assert!(lines.iter().all(|l| width(l, 10.0, false) <= 60.0), "{lines:?}");
        assert_eq!((lines[0].as_str(), lines[2].as_str(), lines[3].as_str()), ("one two", "", "four"));
        assert_eq!(lines[4..].concat(), "incomprehensibilities");
    }

    #[test]
    fn widths_match_the_font() {
        // From the published Helvetica measurements: digits 556, "." 278.
        assert_eq!(width("12.50", 10.0, false), (4.0 * 556.0 + 278.0) / 100.0);
        assert_eq!(width("é", 10.0, true), width("e", 10.0, true));
    }
}
