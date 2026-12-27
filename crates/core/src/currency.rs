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

/// The smallest amount a card payment takes in `currency`, in minor units,
/// as the payment service has it (read 2026-12-25): 0.50 in most, 0.30 GBP,
/// 2.00 PLN, 2.50 DKK, 3.00 SEK and NOK.
pub fn min_charge_cents(currency: &str) -> u64 {
    match currency {
        "GBP" => 30,
        "PLN" => 200,
        "DKK" => 250,
        "SEK" | "NOK" => 300,
        _ => 50,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn the_smallest_charge_follows_the_currency() {
        assert_eq!(min_charge_cents("EUR"), 50);
        assert_eq!(min_charge_cents("GBP"), 30);
        assert_eq!(min_charge_cents("SEK"), 300);
        for currency in CURRENCIES {
            assert!(min_charge_cents(currency) >= 30);
        }
    }
}
