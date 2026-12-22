//! Exact money. Amounts are whole numbers of the smallest unit (cents), never fractions.

use crate::error::{AppError, Result};
use crate::ui::select;
use maud::Markup;
use std::collections::BTreeMap;

/// Currency codes offered, with the number of decimals each one uses.
pub const CURRENCIES: [(&str, u32); 34] = [
    ("AED", 2), ("AUD", 2), ("BGN", 2), ("BHD", 3), ("BRL", 2), ("CAD", 2), ("CHF", 2), ("CNY", 2), ("CZK", 2),
    ("DKK", 2), ("EGP", 2), ("EUR", 2), ("GBP", 2), ("HKD", 2), ("HUF", 2), ("IDR", 2), ("ILS", 2), ("INR", 2),
    ("JPY", 0), ("KES", 2), ("KRW", 0), ("KWD", 3), ("MXN", 2), ("MYR", 2), ("NGN", 2), ("NOK", 2), ("NZD", 2),
    ("PLN", 2), ("SAR", 2), ("SEK", 2), ("SGD", 2), ("TRY", 2), ("USD", 2), ("ZAR", 2),
];

/// Quantities have up to 3 decimals and tax rates up to 2, kept as whole numbers too.
pub const QUANTITY_DECIMALS: u32 = 3;
pub const RATE_DECIMALS: u32 = 2;

pub fn decimals(currency: &str) -> Option<u32> {
    CURRENCIES.iter().find(|(code, _)| *code == currency).map(|(_, decimals)| *decimals)
}

/// Reads "1234.5" as a whole number with `decimals` places. Commas are refused,
/// because "1,50" means different amounts to different people.
pub fn parse(text: &str, decimals: u32) -> Option<i64> {
    let text = text.trim();
    let (negative, digits) = text.strip_prefix('-').map_or((false, text), |rest| (true, rest));
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || whole.len() > 12 || part.len() > decimals as usize || !all_digits(whole) || !all_digits(part)
        || (digits.contains('.') && part.is_empty())
    {
        return None;
    }
    let value: i64 = format!("{whole}{part:0<width$}", width = decimals as usize).parse().ok()?;
    Some(if negative { -value } else { value })
}

/// Shows a whole number with its decimals: 150 with 2 is "1.50".
pub fn plain(value: i64, decimals: u32) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let digits = format!("{:0>width$}", value.unsigned_abs(), width = decimals as usize + 1);
    let (whole, part) = digits.split_at(digits.len() - decimals as usize);
    if decimals == 0 { format!("{sign}{whole}") } else { format!("{sign}{whole}.{part}") }
}

/// The same without needless zeros: "2", "1.5".
pub fn short(value: i64, decimals: u32) -> String {
    let text = plain(value, decimals);
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

/// "EUR 1,234.50"
pub fn show(value: i64, currency: &str) -> String {
    format!("{currency} {}", grouped(value, currency))
}

/// "1,234.50". Rupees are grouped the Indian way: "1,23,456.00".
pub fn grouped(value: i64, currency: &str) -> String {
    let text = plain(value, decimals(currency).unwrap_or(2));
    let (sign, text) = text.strip_prefix('-').map_or(("", text.as_str()), |rest| ("-", rest));
    let (whole, part) = text.split_at(text.find('.').unwrap_or(text.len()));
    let mut grouped = String::new();
    for (i, digit) in whole.chars().enumerate() {
        let left = whole.len() - i;
        let split = if currency == "INR" { left == 3 || (left > 3 && left % 2 == 1) } else { left % 3 == 0 };
        if i > 0 && split {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{sign}{grouped}{part}")
}

/// Adds amounts per currency, one per line, because different currencies can't be summed.
pub fn sums<'a>(amounts: impl Iterator<Item = (&'a str, i64)>) -> String {
    let mut all: BTreeMap<&str, i64> = BTreeMap::new();
    for (currency, amount) in amounts {
        *all.entry(currency).or_default() += amount;
    }
    let shown: Vec<_> = all.iter().filter(|(_, v)| **v != 0).map(|(currency, v)| show(*v, currency)).collect();
    if shown.is_empty() { "–".into() } else { shown.join("\n") }
}

/// Divides and rounds halves away from zero, as invoices usually do.
pub fn divide(value: i128, by: i128) -> i128 {
    let half = if value < 0 { -by / 2 } else { by / 2 };
    (value + half) / by
}

pub fn amount(value: &str, label: &str, decimals: u32) -> Result<i64> {
    parse(value, decimals).ok_or_else(|| {
        let example = if decimals == 0 { "1234".to_owned() } else { format!("1234.{}", &"567"[..decimals as usize]) };
        AppError::invalid(format!("{label} must be a number like {example}, without commas"))
    })
}

pub fn currency_decimals(currency: &str) -> Result<u32> {
    decimals(currency).ok_or_else(|| AppError::invalid("Choose a currency from the list"))
}

pub fn currency_select(chosen: &str) -> Markup {
    select("Currency", "currency", &CURRENCIES.map(|(code, _)| (code, code)), chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_read_exactly() {
        assert_eq!(parse("1234.5", 2), Some(123_450));
        assert_eq!((parse("0.07", 2), parse("-3", 2), parse("500", 0), parse("1.234", 3)), (Some(7), Some(-300), Some(500), Some(1234)));
        for bad in ["", "1,50", "1.234", "1.", ".5", "abc", "1e3", "--1", "1 000", "+1", "9999999999999", "١"] {
            assert_eq!(parse(bad, 2), None, "{bad}");
        }
    }

    #[test]
    fn amounts_are_shown_in_groups() {
        assert_eq!(show(123_456_789, "EUR"), "EUR 1,234,567.89");
        assert_eq!(show(123_456_789, "INR"), "INR 12,34,567.89");
        assert_eq!((show(99_900, "INR"), show(100_000, "INR")), ("INR 999.00".into(), "INR 1,000.00".into()));
        assert_eq!((show(-5, "USD"), show(1000, "JPY"), show(1500, "KWD")), ("USD -0.05".into(), "JPY 1,000".into(), "KWD 1.500".into()));
        assert_eq!((short(1500, 3), short(2000, 3), short(1000, 0)), ("1.5".into(), "2".into(), "1000".into()));
    }

    #[test]
    fn halves_round_away_from_zero() {
        assert_eq!([divide(5, 10), divide(4, 10), divide(-5, 10), divide(-4, 10)], [1, 0, -1, 0]);
    }
}
