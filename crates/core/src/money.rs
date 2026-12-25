//! Amounts in minor units, written for a person: locale-neutral where a
//! merchant reads them ([`format_money`]), and as a language writes them
//! where a shopper does, on a storefront's page and in a mail alike
//! ([`write_money`]).

/// Minor units as `12.50`, locale-neutral, without the currency.
pub fn format_amount(cents: u64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

/// The sign a currency is written with (`€`), or its code when it has no
/// sign in common use (`CHF`).
pub fn currency_symbol(currency: &str) -> &str {
    match currency {
        "EUR" => "€",
        "USD" => "$",
        "GBP" => "£",
        other => other,
    }
}

/// Minor units with their currency, `12.50 €`, locale-neutral.
pub fn format_money(cents: u64, currency: &str) -> String {
    format!("{} {}", format_amount(cents), currency_symbol(currency))
}

/// Two amounts of one currency as a range, `12.00–18.00 €`.
pub fn format_money_range(min_cents: u64, max_cents: u64, currency: &str) -> String {
    format!(
        "{}–{} {}",
        format_amount(min_cents),
        format_amount(max_cents),
        currency_symbol(currency)
    )
}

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
/// to the amount, as the storefront always wrote it. A language with no way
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

/// The sign English sets before an amount of a currency other than the
/// euro, where it has one in common use: a shopper in the United Kingdom
/// reads `£43.90`, one in Canada `CA$43.90`.
fn english_sign(currency: &str) -> Option<&'static str> {
    Some(match currency {
        "USD" => "$",
        "GBP" => "£",
        "CAD" => "CA$",
        "AUD" => "A$",
        _ => return None,
    })
}

/// An amount as a reader of `language` expects it: `1 234,50€` in French,
/// `€1,234.50` in English, `1.234,50 €` in German, `€ 1.234,50` in Dutch,
/// `1234,50 €` in Italian and in Spanish. Another currency is written by
/// its sign before the amount in English, where it has one (`$12.50`,
/// `£12.50`, `CA$12.50`, `A$12.50`), and by its code after the amount
/// everywhere else (`12,50 USD`, `549.00 SEK`). Every other language is
/// written as English until it has a way of its own.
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
        (other, _) => match english_sign(other).filter(|_| writing.decimal == '.') {
            Some(sign) => format!("{sign}{amount}"),
            None => format!("{amount}\u{a0}{other}"),
        },
    }
}

/// Two amounts of one currency as a reader of `language` expects a range:
/// both written in full, `12,00 € – 18,00 €` in German.
pub fn write_money_range(language: &str, min_cents: u64, max_cents: u64, currency: &str) -> String {
    format!(
        "{} – {}",
        write_money(language, min_cents, currency),
        write_money(language, max_cents, currency)
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_amount_reads_with_two_decimals() {
        assert_eq!(format_amount(1250), "12.50");
        assert_eq!(format_amount(5), "0.05");
        assert_eq!(format_amount(0), "0.00");
    }

    #[test]
    fn money_is_written_with_its_sign() {
        assert_eq!(format_money(1250, "EUR"), "12.50 €");
        assert_eq!(format_money(1250, "USD"), "12.50 $");
        assert_eq!(format_money(1250, "GBP"), "12.50 £");
        assert_eq!(format_money(1250, "CHF"), "12.50 CHF");
        assert_eq!(format_money_range(1200, 1800, "EUR"), "12.00–18.00 €");
    }
}

#[cfg(test)]
mod writing_tests {
    use super::{write_money, write_money_range, write_rate};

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
        assert_eq!(write_money("en", 5, "USD"), "$0.05");
        assert_eq!(write_money("en", 4390, "GBP"), "£43.90");
        assert_eq!(write_money("en", 123_450, "CAD"), "CA$1,234.50");
        assert_eq!(write_money("en", 4390, "AUD"), "A$43.90");
        assert_eq!(write_money("en", 54_900, "SEK"), "549.00\u{a0}SEK");
        assert_eq!(write_money("fr", 4390, "GBP"), "43,90\u{a0}GBP");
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

    #[test]
    fn a_range_writes_both_amounts_in_full() {
        assert_eq!(
            write_money_range("de", 1200, 1800, "EUR"),
            "12,00\u{a0}€ – 18,00\u{a0}€"
        );
        assert_eq!(
            write_money_range("en", 1200, 1800, "EUR"),
            "€12.00 – €18.00"
        );
    }
}
