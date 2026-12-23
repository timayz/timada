//! How the shop writes an amount of money.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use topcoat_core::context::Cx;

pub use timada_catalog::format_money;

type Formatter = dyn Fn(u64, &str) -> String + Send + Sync;

/// What is written where shipping costs nothing, unless the host says
/// otherwise.
pub const DEFAULT_FREE: &str = "Free";

/// How an amount of money is written wherever a person reads one: a cart's
/// totals, what a discount takes off, a shipping price, an offer's price,
/// the VAT a total includes, an order's total. The default writes
/// `12.50 €` ([`format_money`]); a shop hands its own through
/// [`StoreConfig::money`](crate::StoreConfig::money) so the library writes
/// prices the way its own pages do (`12,50€`). Shipping that costs nothing
/// is a word rather than an amount: [`free`](Self::free) sets it.
///
/// Every view the library builds carries the store's format, so a page
/// never formats a total itself; code outside a request reads it with
/// [`Store::money`](crate::Store::money).
#[derive(Clone)]
pub struct MoneyFormat {
    format: Format,
    free: Cow<'static, str>,
}

#[derive(Clone)]
enum Format {
    Default,
    Custom(Arc<Formatter>),
}

impl MoneyFormat {
    /// Writes amounts with `format`, given the cents and the ISO 4217 code
    /// (`EUR`).
    pub fn new(format: impl Fn(u64, &str) -> String + Send + Sync + 'static) -> Self {
        Self {
            format: Format::Custom(Arc::new(format)),
            free: Cow::Borrowed(DEFAULT_FREE),
        }
    }

    /// The word written where shipping costs nothing (`Free`).
    pub fn free(mut self, word: impl Into<Cow<'static, str>>) -> Self {
        self.free = word.into();
        self
    }

    /// `cents` of `currency` as a person reads them.
    pub fn format(&self, cents: u64, currency: &str) -> String {
        match &self.format {
            Format::Default => format_money(cents, currency),
            Format::Custom(format) => format(cents, currency),
        }
    }

    /// Two amounts of `currency` as a range: `12.00–18.00 €` by default,
    /// and both amounts written in full (`12,00€–18,00€`) with a host's
    /// format, which the library cannot take apart.
    pub fn range(&self, min_cents: u64, max_cents: u64, currency: &str) -> String {
        match &self.format {
            Format::Default => timada_core::format_money_range(min_cents, max_cents, currency),
            Format::Custom(format) => {
                format!(
                    "{}–{}",
                    format(min_cents, currency),
                    format(max_cents, currency)
                )
            }
        }
    }

    /// What is written where shipping costs nothing.
    pub fn free_word(&self) -> &str {
        &self.free
    }
}

impl Default for MoneyFormat {
    fn default() -> Self {
        Self {
            format: Format::Default,
            free: Cow::Borrowed(DEFAULT_FREE),
        }
    }
}

impl fmt::Debug for MoneyFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MoneyFormat")
            .field("sample", &self.format(1250, "EUR"))
            .field("free", &self.free)
            .finish()
    }
}

/// Two formats are the same when they are the default, or the very same
/// closure: a view's equality is about what it shows, and the store hands
/// every view one clone of its format.
impl PartialEq for MoneyFormat {
    fn eq(&self, other: &Self) -> bool {
        let same_format = match (&self.format, &other.format) {
            (Format::Default, Format::Default) => true,
            (Format::Custom(mine), Format::Custom(theirs)) => Arc::ptr_eq(mine, theirs),
            _ => false,
        };
        same_format && self.free == other.free
    }
}

impl Eq for MoneyFormat {}

/// How a language writes a number and sets the euro sign beside it.
struct Writing {
    /// What parts the thousands, and from how many digits on: Italian and
    /// Spanish leave four digits whole (`1234,50 €`, `12.345,50 €`).
    group: char,
    grouped_from: usize,
    decimal: char,
    euro: Euro,
}

/// Where the euro sign goes.
enum Euro {
    /// `€12.50`, or `€ 12,50` with what stands between.
    Before(&'static str),
    /// `12,50€`, or `12,50 €`.
    After(&'static str),
}

/// The way of `language`, as the CLDR has it; French keeps the sign close
/// to the amount, as this library always wrote it. A language with no way
/// of its own here is written as English.
fn writing(language: &str) -> Writing {
    let (group, grouped_from, decimal, euro) = match language {
        "fr" => ('\u{a0}', 4, ',', Euro::After("")),
        "de" => ('.', 4, ',', Euro::After("\u{a0}")),
        "nl" => ('.', 4, ',', Euro::Before("\u{a0}")),
        "it" | "es" => ('.', 5, ',', Euro::After("\u{a0}")),
        _ => (',', 4, '.', Euro::Before("")),
    };
    Writing {
        group,
        grouped_from,
        decimal,
        euro,
    }
}

/// An amount as a reader of `language` expects it: `1 234,50€` in French,
/// `€1,234.50` in English, `1.234,50 €` in German, `€ 1.234,50` in Dutch,
/// `1234,50 €` in Italian and in Spanish; another currency by its code
/// after the amount (`12,50 USD`). Every other language is written as
/// English until it has a way of its own.
pub fn write_money(language: &str, cents: u64, currency: &str) -> String {
    let writing = writing(language);
    let whole = (cents / 100).to_string();
    let mut amount = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && whole.len() >= writing.grouped_from && (whole.len() - i).is_multiple_of(3) {
            amount.push(writing.group);
        }
        amount.push(digit);
    }
    amount.push(writing.decimal);
    amount.push_str(&format!("{:02}", cents % 100));
    match (currency, writing.euro) {
        ("EUR", Euro::Before(between)) => format!("€{between}{amount}"),
        ("EUR", Euro::After(between)) => format!("{amount}{between}€"),
        (other, _) => format!("{amount}\u{a0}{other}"),
    }
}

/// A rate in basis points as a reader of `language` expects it: `20`,
/// `5,5` where the decimals follow a comma, `5.5` in English.
pub fn write_rate(language: &str, rate_bps: u32) -> String {
    let rate = format!("{:.2}", f64::from(rate_bps) / 100.0);
    let rate = rate.trim_end_matches('0').trim_end_matches('.');
    match writing(language).decimal {
        '.' => rate.to_owned(),
        decimal => rate.replace('.', &decimal.to_string()),
    }
}

/// A product's price line as the request writes its amounts: `19,90€`, or
/// `19,90€ – 29,90€` across its variants; nothing for a product with no
/// price.
pub fn price_line(cx: &Cx, product: &crate::Product) -> String {
    let format = crate::money(cx);
    let cents = |cents: i64| cents.max(0) as u64;
    match product.price_range() {
        Some(range) if range.varies() => format!(
            "{} – {}",
            format.format(cents(range.min_cents), &range.currency),
            format.format(cents(range.max_cents), &range.currency)
        ),
        Some(range) => format.format(cents(range.max_cents), &range.currency),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_writes_the_locale_neutral_form() {
        let money = MoneyFormat::default();
        assert_eq!(money.format(1250, "EUR"), "12.50 €");
        assert_eq!(money.free_word(), "Free");
        assert_eq!(money, MoneyFormat::default());
        assert!(format!("{money:?}").contains("12.50 €"));
    }

    #[test]
    fn a_shop_writes_amounts_its_own_way() {
        let money = MoneyFormat::new(|cents, currency| match currency {
            "EUR" => format!("{},{:02}€", cents / 100, cents % 100),
            other => format!("{},{:02} {other}", cents / 100, cents % 100),
        })
        .free("Offerte");
        assert_eq!(money.format(1250, "EUR"), "12,50€");
        assert_eq!(money.format(5, "USD"), "0,05 USD");
        assert_eq!(money.free_word(), "Offerte");
        assert_eq!(money.clone(), money, "a clone is the same format");
        assert_ne!(money, MoneyFormat::default());
        assert_ne!(
            money,
            MoneyFormat::new(|cents, _| cents.to_string()).free("Offerte"),
            "another closure is another format"
        );
    }
}

#[cfg(test)]
mod writing_tests {
    use super::{write_money, write_rate};

    #[test]
    fn an_amount_is_written_as_its_reader_expects() {
        assert_eq!(write_money("fr", 1250, "EUR"), "12,50€");
        assert_eq!(
            write_money("fr", 123_456_705, "EUR"),
            "1\u{a0}234\u{a0}567,05€"
        );
        assert_eq!(write_money("fr", 5, "USD"), "0,05\u{a0}USD");
        assert_eq!(write_money("en", 1250, "EUR"), "€12.50");
        assert_eq!(write_money("en", 123_456_705, "EUR"), "€1,234,567.05");
        assert_eq!(write_money("en", 5, "USD"), "0.05\u{a0}USD");
        // A language with no way of its own yet reads as English does.
        assert_eq!(write_money("pt", 1250, "EUR"), "€12.50");
    }

    #[test]
    fn german_dutch_italian_and_spanish_have_their_own_way() {
        assert_eq!(write_money("de", 123_450, "EUR"), "1.234,50\u{a0}€");
        assert_eq!(write_money("de", 5, "EUR"), "0,05\u{a0}€");
        assert_eq!(write_money("de", 123_450, "USD"), "1.234,50\u{a0}USD");
        assert_eq!(write_money("nl", 123_450, "EUR"), "€\u{a0}1.234,50");
        assert_eq!(write_money("nl", 1250, "USD"), "12,50\u{a0}USD");
        // Four digits stay whole in Italian and in Spanish.
        for language in ["it", "es"] {
            assert_eq!(write_money(language, 123_450, "EUR"), "1234,50\u{a0}€");
            assert_eq!(write_money(language, 1_234_550, "EUR"), "12.345,50\u{a0}€");
            assert_eq!(
                write_money(language, 123_456_705, "EUR"),
                "1.234.567,05\u{a0}€"
            );
            assert_eq!(write_money(language, 1250, "USD"), "12,50\u{a0}USD");
        }
    }

    #[test]
    fn a_rate_drops_the_decimals_it_does_not_need() {
        assert_eq!(write_rate("fr", 2000), "20");
        assert_eq!(write_rate("fr", 550), "5,5");
        assert_eq!(write_rate("en", 550), "5.5");
        assert_eq!(write_rate("en", 2125), "21.25");
        for language in ["de", "nl", "it", "es"] {
            assert_eq!(write_rate(language, 550), "5,5");
            assert_eq!(write_rate(language, 2100), "21");
        }
        assert_eq!(write_rate("pt", 550), "5.5");
    }
}
