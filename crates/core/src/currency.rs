//! The currencies a shop prices in.

/// ISO-4217 codes, uppercase.
pub const CURRENCIES: &[&str] = &["EUR", "USD", "GBP", "CHF"];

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_currency_is_one_the_shops_price_in() {
        assert_eq!(normalize_currency(" eur ").as_deref(), Some("EUR"));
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
}
