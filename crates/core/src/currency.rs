//! The currencies a shop prices in.

/// ISO-4217 codes, uppercase. Every one of them has two minor digits, which
/// the amounts in minor units rely on everywhere: a currency without cents
/// (JPY, HUF as it is charged) is not one to add here.
pub const CURRENCIES: &[&str] = &[
    "EUR", "USD", "GBP", "CHF", "CAD", "AUD", "SEK", "DKK", "NOK", "PLN",
];

/// Uppercases a code and checks it is one of [`CURRENCIES`]; `None`
/// otherwise.
pub fn normalize_currency(currency: &str) -> Option<String> {
    let currency = currency.trim().to_ascii_uppercase();
    CURRENCIES.contains(&currency.as_str()).then_some(currency)
}

/// The currency shoppers of `country` (two letters, upper case) pay in,
/// whether or not a shop can price in it ([`CURRENCIES`]); `None` for a
/// country not listed here.
pub fn currency_of_country(country: &str) -> Option<&'static str> {
    Some(match country {
        "AT" | "BE" | "BG" | "CY" | "DE" | "EE" | "ES" | "FI" | "FR" | "GR" | "HR" | "IE"
        | "IT" | "LT" | "LU" | "LV" | "MT" | "NL" | "PT" | "SI" | "SK" | "MC" | "AD" | "SM"
        | "GP" | "MQ" | "RE" | "GF" | "YT" => "EUR",
        "GB" => "GBP",
        "CH" | "LI" => "CHF",
        "US" | "PR" => "USD",
        "SE" => "SEK",
        "DK" => "DKK",
        "NO" => "NOK",
        "PL" => "PLN",
        "CZ" => "CZK",
        "HU" => "HUF",
        "RO" => "RON",
        "CA" => "CAD",
        "AU" => "AUD",
        "NZ" => "NZD",
        "JP" => "JPY",
        _ => return None,
    })
}

/// The payment methods a checkout never offers, as the payment service
/// names them: the ones that say days later whether the money came (a bank
/// debit, a voucher paid at a counter). An order is placed once its payment
/// is held or taken, and nothing holds the goods that long. The payment the
/// dashboard opens and the form the storefront shows both leave them out.
pub const PAYMENTS_LEFT_OUT: [&str; 9] = [
    "sepa_debit",
    "bacs_debit",
    "us_bank_account",
    "au_becs_debit",
    "acss_debit",
    "multibanco",
    "boleto",
    "oxxo",
    "konbini",
];

/// The least an order leaves to pay in `currency`, in minor units: an amount
/// a card payment takes whatever currency the shop is paid out in.
///
/// The payment service has a smallest charge per currency (0.50 in most,
/// 0.30 GBP, 2.00 PLN, 2.50 DKK, 3.00 SEK and NOK), and a charge converted to the currency of the
/// payout must meet that one's too: 0.30 GBP is a charge in pounds and is
/// refused by an account paid out in euros, where 0.50 EUR is asked. The
/// shop's payout currency is not known here, so each amount is worth the
/// dearest of those smallest charges (0.50 CHF) and a quarter more for the
/// rate to move in: about 0.70 EUR in every currency.
pub fn min_charge_cents(currency: &str) -> u64 {
    match currency {
        "GBP" => 60,
        "USD" => 80,
        "CAD" => 110,
        "AUD" => 125,
        "PLN" => 300,
        "DKK" => 500,
        "SEK" => 750,
        "NOK" => 800,
        _ => 70,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest amount a card payment takes in a currency settled in that
    /// same currency, in minor units, as the payment service has it (read
    /// 2026-12-25).
    const SMALLEST_CHARGES: &[(&str, u64)] = &[
        ("EUR", 50),
        ("USD", 50),
        ("GBP", 30),
        ("CHF", 50),
        ("CAD", 50),
        ("AUD", 50),
        ("SEK", 300),
        ("DKK", 250),
        ("NOK", 300),
        ("PLN", 200),
    ];

    #[test]
    fn a_currency_is_one_the_shops_price_in() {
        assert_eq!(normalize_currency(" eur ").as_deref(), Some("EUR"));
        assert_eq!(normalize_currency("sek").as_deref(), Some("SEK"));
        assert_eq!(normalize_currency("JPY"), None);
        assert_eq!(normalize_currency(""), None);
    }

    #[test]
    fn a_country_pays_in_its_currency() {
        assert_eq!(currency_of_country("DE"), Some("EUR"));
        assert_eq!(currency_of_country("GB"), Some("GBP"));
        assert_eq!(currency_of_country("SE"), Some("SEK"));
        assert_eq!(currency_of_country("ZZ"), None);
    }

    #[test]
    fn every_country_listed_with_two_minor_digits_is_priced_in() {
        for country in ["GB", "CH", "US", "SE", "DK", "NO", "PL", "CA", "AU"] {
            let currency = currency_of_country(country).unwrap();
            assert!(
                CURRENCIES.contains(&currency),
                "{country} pays in {currency}"
            );
        }
    }

    /// Roughly what one euro buys, late 2026. The test below leaves a fifth
    /// for these to move: it fails when an amount is changed without thought
    /// for the others, not when a rate drifts by a few percent.
    const PER_EURO: &[(&str, f64)] = &[
        ("EUR", 1.0),
        ("USD", 1.17),
        ("GBP", 0.87),
        ("CHF", 0.93),
        ("CAD", 1.62),
        ("AUD", 1.78),
        ("SEK", 11.0),
        ("DKK", 7.46),
        ("NOK", 11.8),
        ("PLN", 4.25),
    ];

    fn in_euros(cents: u64, currency: &str) -> f64 {
        let (_, rate) = PER_EURO
            .iter()
            .find(|(code, _)| *code == currency)
            .unwrap_or_else(|| panic!("{currency} has no rate here"));
        cents as f64 / rate
    }

    #[test]
    fn the_least_to_pay_is_taken_whatever_the_payout_currency() {
        assert_eq!(min_charge_cents("EUR"), 70);
        assert_eq!(min_charge_cents("GBP"), 60);
        assert_eq!(min_charge_cents("SEK"), 750);
        for currency in CURRENCIES {
            let (_, own) = SMALLEST_CHARGES
                .iter()
                .find(|(code, _)| code == currency)
                .unwrap_or_else(|| panic!("{currency} has no smallest charge"));
            let least = min_charge_cents(currency);
            assert!(least >= *own, "{currency}");
            for (payout, smallest) in SMALLEST_CHARGES {
                assert!(
                    in_euros(least, currency) >= 1.2 * in_euros(*smallest, payout),
                    "{least} {currency} is too little for a shop paid out in {payout}"
                );
            }
        }
    }

    /// The case of the issue: thirty pence was the floor, and is under the
    /// fifty euro cents an account paid out in euros asks.
    #[test]
    fn a_currency_s_own_smallest_charge_is_not_enough_elsewhere() {
        assert!(in_euros(30, "GBP") < in_euros(50, "EUR"));
        assert!(in_euros(300, "SEK") < in_euros(50, "EUR"));
        assert!(in_euros(250, "DKK") < in_euros(50, "EUR"));
        assert!(in_euros(50, "USD") < in_euros(50, "EUR"));
    }
}
