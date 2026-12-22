//! Draws an invoice as an A4 PDF with the fonts every PDF reader has built in.
//! Those fonts cover Western European languages; `missing` finds anything else.

use super::{money, Printable, Stage};
use encoding_rs::WINDOWS_1252;
use pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str, TextStr};

const WIDTH: f32 = 595.0;
const HEIGHT: f32 = 842.0;
const LEFT: f32 = 50.0;
const RIGHT: f32 = 545.0;
const LAST_LINE: f32 = 775.0;
const BLACK: [f32; 3] = [0.1, 0.1, 0.1];
const GRAY: [f32; 3] = [0.4, 0.4, 0.43];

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

fn width(text: &str, size: f32, bold: bool) -> f32 {
    let table = if bold { &BOLD } else { &REGULAR };
    let units: u32 = text.chars().map(|c| u32::from(*table.get((base_letter(c) as usize).wrapping_sub(32)).unwrap_or(&600))).sum();
    units as f32 * size / 1000.0
}

/// Characters the built-in fonts can't show, each listed once.
pub fn missing(printable: &Printable) -> String {
    let (invoice, from, to) = (&printable.invoice, &printable.from, &printable.to);
    let mut texts = vec![invoice.number(), &invoice.tax_name, &invoice.notes, &printable.payment_details];
    for party in [from, to] {
        texts.extend([party.name.as_str(), &party.address, &party.email, &party.tax_id]);
    }
    texts.extend(invoice.lines.iter().map(|l| l.description.as_str()));
    let mut found = String::new();
    for c in texts.iter().flat_map(|t| t.chars()).filter(|c| !c.is_control()) {
        if !found.contains(c) && WINDOWS_1252.encode(c.encode_utf8(&mut [0; 4])).2 {
            found.push(c);
        }
    }
    found
}

/// Breaks text into lines that fit, keeping its own line breaks.
fn wrap(text: &str, room: f32, size: f32, bold: bool) -> Vec<String> {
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

struct Canvas {
    pages: Vec<Content>,
    /// Distance from the top of the page.
    y: f32,
    accent: [f32; 3],
}

impl Canvas {
    fn page(&mut self) -> &mut Content {
        self.pages.last_mut().expect("there is always a page")
    }

    fn next_page(&mut self) {
        self.pages.push(Content::new());
        self.y = 60.0;
    }

    fn text(&mut self, x: f32, y: f32, size: f32, bold: bool, color: [f32; 3], text: &str) {
        let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let bytes = WINDOWS_1252.encode(&clean).0;
        let page = self.page();
        page.set_fill_rgb(color[0], color[1], color[2]);
        page.begin_text();
        page.set_font(Name(if bold { b"Bold" } else { b"Regular" }), size);
        page.next_line(x, HEIGHT - y);
        page.show(Str(&bytes));
        page.end_text();
    }

    fn right(&mut self, x: f32, y: f32, size: f32, bold: bool, color: [f32; 3], text: &str) {
        self.text(x - width(text, size, bold), y, size, bold, color, text);
    }

    fn rule(&mut self, y: f32, thickness: f32, color: [f32; 3]) {
        let page = self.page();
        page.set_fill_rgb(color[0], color[1], color[2]);
        page.rect(LEFT, HEIGHT - y, RIGHT - LEFT, thickness);
        page.fill_nonzero();
    }

    fn table_head(&mut self) {
        let y = self.y;
        self.text(LEFT, y, 9.0, true, GRAY, "Description");
        self.right(355.0, y, 9.0, true, GRAY, "Quantity");
        self.right(450.0, y, 9.0, true, GRAY, "Price");
        self.right(RIGHT, y, 9.0, true, GRAY, "Amount");
        self.rule(y + 8.0, 0.8, GRAY);
        self.y += 24.0;
    }

    /// Someone's details from `y` down. Returns where they end.
    fn party(&mut self, x: f32, mut y: f32, title: &str, party: &super::Party) -> f32 {
        self.text(x, y, 9.0, true, GRAY, title);
        y += 15.0;
        for line in wrap(&party.name, 230.0, 11.0, true) {
            self.text(x, y, 11.0, true, BLACK, &line);
            y += 14.0;
        }
        for text in [&party.address, &party.email, &party.tax_id] {
            for line in wrap(text, 230.0, 10.0, false).iter().take(12) {
                self.text(x, y, 10.0, false, BLACK, line);
                y += 13.0;
            }
        }
        y
    }

    fn block(&mut self, title: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.y + 40.0 > LAST_LINE {
            self.next_page();
        }
        let y = self.y;
        self.text(LEFT, y, 9.0, true, GRAY, title);
        self.y += 15.0;
        for line in wrap(text, RIGHT - LEFT, 10.0, false) {
            if self.y > LAST_LINE {
                self.next_page();
            }
            let y = self.y;
            self.text(LEFT, y, 10.0, false, BLACK, &line);
            self.y += 13.5;
        }
        self.y += 14.0;
    }
}

pub fn draw(printable: &Printable, stage: Stage, color: &str) -> Vec<u8> {
    let Printable { invoice, from, to, payment_details } = printable;
    let part = |i: usize| f32::from(u8::from_str_radix(&color[i..i + 2], 16).unwrap_or(0)) / 255.0;
    let mut c = Canvas { pages: vec![Content::new()], y: 0.0, accent: [part(1), part(3), part(5)] };
    let accent = c.accent;
    let amount = |value: i64| money::grouped(value, &invoice.currency);
    let full = |value: i64| money::show(value, &invoice.currency);

    c.rule(50.0, 3.0, accent);
    c.text(LEFT, 88.0, 24.0, true, BLACK, "Invoice");
    if matches!(stage, Stage::Draft | Stage::Paid | Stage::Void) {
        c.text(LEFT + 100.0, 88.0, 14.0, true, accent, &stage.name().to_uppercase());
    }
    for (i, (label, value)) in [("Number", invoice.number()), ("Date", &invoice.date.to_string()), ("Due", &invoice.due.to_string())]
        .into_iter().enumerate()
    {
        let y = 72.0 + i as f32 * 15.0;
        c.text(390.0, y, 10.0, false, GRAY, label);
        c.right(RIGHT, y, 10.0, true, BLACK, value);
    }
    let end = c.party(LEFT, 135.0, "From", from).max(c.party(310.0, 135.0, "Bill to", to));
    c.y = end + 25.0;

    c.table_head();
    for line in &invoice.lines {
        let texts = wrap(&line.description, 240.0, 10.0, false);
        for (i, text) in texts.iter().enumerate() {
            if c.y > LAST_LINE {
                c.next_page();
                c.table_head();
            }
            let y = c.y;
            c.text(LEFT, y, 10.0, false, BLACK, text);
            if i == 0 {
                c.right(355.0, y, 10.0, false, BLACK, &money::short(line.quantity, money::QUANTITY_DECIMALS));
                c.right(450.0, y, 10.0, false, BLACK, &amount(line.price));
                c.right(RIGHT, y, 10.0, false, BLACK, &amount(line.total()));
            }
            c.y += 13.5;
        }
        c.y += 6.0;
    }

    let totals = invoice.totals();
    let mut rows = vec![("Subtotal".to_owned(), full(totals.subtotal), false)];
    if invoice.tax_rate > 0 {
        let rate = money::short(invoice.tax_rate, money::RATE_DECIMALS);
        rows.push((format!("{} {rate}%", invoice.tax_name), full(totals.tax), false));
    }
    rows.push(("Total".into(), full(totals.total), true));
    if totals.paid > 0 {
        rows.push(("Paid".into(), full(totals.paid), false));
        rows.push(("Amount due".into(), full(totals.due), true));
    }
    if c.y + rows.len() as f32 * 18.0 + 10.0 > LAST_LINE {
        c.next_page();
    }
    let y = c.y;
    c.rule(y - 4.0, 0.8, GRAY);
    c.y += 14.0;
    for (label, value, bold) in rows {
        let (y, size) = (c.y, if bold { 11.5 } else { 10.0 });
        c.text(310.0, y, size, bold, BLACK, &label);
        c.right(RIGHT, y, size, bold, BLACK, &value);
        c.y += 18.0;
    }
    c.y += 18.0;
    if stage != Stage::Void {
        c.block("How to pay", payment_details);
    }
    c.block("Notes", &invoice.notes);
    finish(c, &format!("Invoice {}", invoice.number()), &from.name)
}

fn finish(mut canvas: Canvas, title: &str, footer: &str) -> Vec<u8> {
    let total = canvas.pages.len();
    let name = wrap(footer, 380.0, 8.5, false).into_iter().next().unwrap_or_default();
    let pages = std::mem::take(&mut canvas.pages);
    let mut done = Vec::new();
    for (i, page) in pages.into_iter().enumerate() {
        canvas.pages = vec![page];
        canvas.text(LEFT, 808.0, 8.5, false, GRAY, &name);
        canvas.right(RIGHT, 808.0, 8.5, false, GRAY, &format!("Page {} of {total}", i + 1));
        done.append(&mut canvas.pages);
    }

    let (catalog, tree, info, regular, bold) = (Ref::new(1), Ref::new(2), Ref::new(3), Ref::new(4), Ref::new(5));
    let page_ref = |i: usize| Ref::new(6 + 2 * i as i32);
    let content_ref = |i: usize| Ref::new(7 + 2 * i as i32);
    let mut pdf = Pdf::new();
    pdf.catalog(catalog).pages(tree);
    pdf.pages(tree).kids((0..total).map(page_ref)).count(total as i32);
    pdf.document_info(info).title(TextStr(title)).creator(TextStr(env!("CARGO_PKG_NAME")));
    for (id, name) in [(regular, Name(b"Helvetica")), (bold, Name(b"Helvetica-Bold"))] {
        pdf.type1_font(id).base_font(name).encoding_predefined(Name(b"WinAnsiEncoding"));
    }
    for (i, content) in done.into_iter().enumerate() {
        let mut page = pdf.page(page_ref(i));
        page.media_box(Rect::new(0.0, 0.0, WIDTH, HEIGHT)).parent(tree).contents(content_ref(i));
        page.resources().fonts().pair(Name(b"Regular"), regular).pair(Name(b"Bold"), bold);
        page.finish();
        pdf.stream(content_ref(i), &content.finish());
    }
    pdf.finish()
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
