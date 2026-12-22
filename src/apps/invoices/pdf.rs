//! Draws an invoice as an A4 PDF with the fonts every PDF reader has built in.
//! Those fonts cover Western European languages; `missing` finds anything else.

use super::{money, Printable, Stage};
use crate::paper::{rgb, unsupported, wrap, Canvas, BLACK, GRAY, HEIGHT, LAST_LINE, LEFT, RIGHT, WIDTH};
use pdf_writer::{Finish, Name, Pdf, Rect, Ref, TextStr};

/// Characters the built-in fonts can't show, each listed once.
pub fn missing(printable: &Printable) -> String {
    let (invoice, from, to) = (&printable.invoice, &printable.from, &printable.to);
    let mut texts = vec![invoice.number(), &invoice.tax_name, &invoice.notes, &printable.payment_details];
    for party in [from, to] {
        texts.extend([party.name.as_str(), &party.address, &party.email, &party.tax_id]);
    }
    texts.extend(invoice.lines.iter().map(|l| l.description.as_str()));
    unsupported(&texts)
}

impl Canvas {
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
    let (mut c, accent) = (Canvas::new(), rgb(color));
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
