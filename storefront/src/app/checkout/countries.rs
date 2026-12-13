//! The countries the shop ships to, as the checkout's select lists them.

use std::{borrow::Cow, sync::LazyLock};

use timada_storefront::ShippingOption;
use topcoat::{
    context::Cx,
    l10n::{Catalog, locale, try_locale},
};

/// The countries a form names first, by ISO 3166-1 alpha-2 code, in this
/// order: the EU, then its neighbours and a few more.
pub const COUNTRIES: &[&str] = &[
    "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV",
    "LT", "LU", "MT", "MC", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE", "CA", "NO", "CH", "GB",
    "US",
];

/// Every other country a shipping method can name, for those a shop ticks: its
/// shipping page offers them all.
const OTHER_COUNTRIES: &[&str] = &[
    "AF", "ZA", "AL", "DZ", "AD", "AO", "AI", "AQ", "AG", "SA", "AR", "AM", "AW", "AU", "AZ", "BS",
    "BH", "BD", "BB", "BZ", "BJ", "BM", "BT", "BY", "BO", "BA", "BW", "BR", "BN", "BF", "BI", "KH",
    "CM", "CV", "CL", "CN", "CO", "KM", "CG", "CD", "KP", "KR", "CR", "CI", "CU", "CW", "DJ", "DM",
    "EG", "AE", "EC", "ER", "SZ", "VA", "ET", "FJ", "GA", "GM", "GE", "GS", "GH", "GI", "GD", "GL",
    "GP", "GU", "GT", "GG", "GN", "GQ", "GW", "GY", "GF", "HT", "HN", "HK", "BV", "CX", "IM", "NF",
    "AX", "KY", "CC", "CK", "FO", "HM", "FK", "MP", "MH", "UM", "PN", "SB", "TC", "VG", "VI", "IN",
    "ID", "IQ", "IR", "IS", "IL", "JM", "JP", "JE", "JO", "KZ", "KE", "KG", "KI", "KW", "RE", "LA",
    "LS", "LB", "LR", "LY", "LI", "MO", "MK", "MG", "MY", "MW", "MV", "ML", "MA", "MQ", "MU", "MR",
    "YT", "MX", "FM", "MD", "MN", "ME", "MS", "MZ", "MM", "NA", "NR", "NP", "NI", "NE", "NG", "NU",
    "NC", "NZ", "OM", "UG", "UZ", "PK", "PW", "PS", "PA", "PG", "PY", "BQ", "PE", "PH", "PF", "PR",
    "QA", "CF", "DO", "RU", "RW", "EH", "BL", "KN", "SM", "MF", "SX", "PM", "VC", "SH", "LC", "SV",
    "WS", "AS", "ST", "SN", "RS", "SC", "SL", "SG", "SO", "SD", "SS", "LK", "SR", "SJ", "SY", "TJ",
    "TW", "TZ", "TD", "TF", "IO", "TH", "TL", "TG", "TK", "TO", "TT", "TN", "TM", "TR", "TV", "UA",
    "UY", "VU", "VE", "VN", "WF", "YE", "ZM", "ZW",
];

/// The countries a form can name for a shop with these shipping methods: the
/// usual ones, then any other that a method names. One that ships everywhere
/// keeps to the usual ones.
pub fn countries_for(methods: &[ShippingOption]) -> impl Iterator<Item = &'static str> + '_ {
    COUNTRIES
        .iter()
        .chain(OTHER_COUNTRIES.iter().filter(|code| {
            methods
                .iter()
                .any(|method| method.countries.iter().any(|c| c == *code))
        }))
        .copied()
}

/// The names of the countries in each language the storefront speaks, as
/// Fluent files beside this one (`countries/fr.ftl`), keyed by country
/// code: a list read by code, apart from the sentences of the pages.
static NAMES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::new([
        (locale!("fr"), &[include_str!("countries/fr.ftl")][..]),
        (locale!("en"), &[include_str!("countries/en.ftl")][..]),
    ])
});

/// What a shopper reads for the country `code`, in the language of the
/// request: its code, for one no file names.
pub fn country_name(cx: &Cx, code: &'static str) -> Cow<'static, str> {
    try_locale(cx)
        .and_then(|locale| NAMES.format(locale, code, None, &[]))
        .unwrap_or(Cow::Borrowed(code))
}

/// Where a checkout starts when the shopper has not said.
pub const DEFAULT_COUNTRY: &str = "FR";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_country_a_shipping_method_can_name_is_listed_once() {
        for country in rust_iso3166::ALL {
            let named = COUNTRIES
                .iter()
                .chain(OTHER_COUNTRIES)
                .filter(|code| **code == country.alpha2)
                .count();
            assert_eq!(named, 1, "{}", country.alpha2);
        }
    }

    #[test]
    fn every_country_has_a_name_in_each_language() {
        for language in crate::app::lang::SPOKEN {
            let cx = Cx::new().with(language.parse::<topcoat::l10n::Locale>().unwrap());
            for code in COUNTRIES.iter().chain(OTHER_COUNTRIES) {
                assert_ne!(country_name(&cx, code), *code, "{code} in {language}");
            }
        }
    }
}
