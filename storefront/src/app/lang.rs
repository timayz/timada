//! The languages this storefront has words for, and what each calls the
//! pages.
//!
//! The pages are routed at their French addresses, the ones this
//! storefront is written under (`/boutique`, `/mentions-legales`); every
//! other language names them its own way (`/en/shop`, `/de/impressum`).
//! The library
//! does the rest from [`SPEAKS`]: which language an address is read in,
//! and the addresses of a page turned to it
//! ([`Localized`](timada_storefront::Localized)).

use crate::app::words::t;
use timada_storefront::{MoneyFormat, Spoken};
use topcoat::context::Cx;

/// The language the pages are routed in, and the one a shop that set no
/// language is read in.
pub const BASE: &str = "fr";

/// The languages this storefront has words for.
pub const SPOKEN: &[&str] = &["fr", "en", "de", "nl", "it", "es"];

/// What English calls the pages whose French address is a French word:
/// the first part of the path, French then English.
const ENGLISH_ROUTES: &[(&str, &str)] = &[
    ("boutique", "shop"),
    ("conditions-generales-de-vente", "terms-of-sale"),
    ("indisponible", "unavailable"),
    ("mentions-legales", "legal-notice"),
    ("politique-de-confidentialite", "privacy-policy"),
    ("politique-de-livraison", "shipping-policy"),
    ("politique-de-remboursement", "refund-policy"),
    ("qui-sommes-nous", "about-us"),
    ("support-client", "support"),
];

/// What German calls them.
const GERMAN_ROUTES: &[(&str, &str)] = &[
    ("boutique", "shop"),
    ("conditions-generales-de-vente", "agb"),
    ("indisponible", "nicht-verfuegbar"),
    ("mentions-legales", "impressum"),
    ("politique-de-confidentialite", "datenschutz"),
    ("politique-de-livraison", "versand"),
    ("politique-de-remboursement", "rueckerstattung"),
    ("qui-sommes-nous", "ueber-uns"),
    ("support-client", "kundenservice"),
];

/// What Dutch calls them.
const DUTCH_ROUTES: &[(&str, &str)] = &[
    ("boutique", "winkel"),
    ("conditions-generales-de-vente", "algemene-voorwaarden"),
    ("indisponible", "niet-beschikbaar"),
    ("mentions-legales", "juridische-informatie"),
    ("politique-de-confidentialite", "privacybeleid"),
    ("politique-de-livraison", "verzendbeleid"),
    ("politique-de-remboursement", "terugbetalingsbeleid"),
    ("qui-sommes-nous", "over-ons"),
    ("support-client", "klantenservice"),
];

/// What Italian calls them.
const ITALIAN_ROUTES: &[(&str, &str)] = &[
    ("boutique", "negozio"),
    (
        "conditions-generales-de-vente",
        "condizioni-generali-di-vendita",
    ),
    ("indisponible", "non-disponibile"),
    ("mentions-legales", "note-legali"),
    ("politique-de-confidentialite", "informativa-sulla-privacy"),
    ("politique-de-livraison", "spedizioni"),
    ("politique-de-remboursement", "rimborsi"),
    ("qui-sommes-nous", "chi-siamo"),
    ("support-client", "assistenza-clienti"),
];

/// What Spanish calls them.
const SPANISH_ROUTES: &[(&str, &str)] = &[
    ("boutique", "tienda"),
    (
        "conditions-generales-de-vente",
        "condiciones-generales-de-venta",
    ),
    ("indisponible", "no-disponible"),
    ("mentions-legales", "aviso-legal"),
    ("politique-de-confidentialite", "politica-de-privacidad"),
    ("politique-de-livraison", "politica-de-envios"),
    ("politique-de-remboursement", "politica-de-reembolso"),
    ("qui-sommes-nous", "quienes-somos"),
    ("support-client", "atencion-al-cliente"),
];

/// The attributes the pages' scripts read an address of the shop from.
const ADDRESS_ATTRIBUTES: &[&str] = &[
    "data-search",
    "data-start-path",
    "data-places-path",
    "data-return-path",
];

/// The pages a language names its own way, French then that language.
fn routes(language: &str) -> &'static [(&'static str, &'static str)] {
    match language {
        "en" => ENGLISH_ROUTES,
        "de" => GERMAN_ROUTES,
        "nl" => DUTCH_ROUTES,
        "it" => ITALIAN_ROUTES,
        "es" => SPANISH_ROUTES,
        _ => &[],
    }
}

/// What this storefront speaks, for the router's context.
pub const SPEAKS: Spoken = Spoken {
    base: BASE,
    languages: SPOKEN,
    routes,
    attributes: ADDRESS_ATTRIBUTES,
    amounts,
};

/// What a language calls itself, for the link that switches to it.
pub fn native_name(language: &str) -> &str {
    match language {
        "fr" => "Français",
        "en" => "English",
        "de" => "Deutsch",
        "nl" => "Nederlands",
        "it" => "Italiano",
        "es" => "Español",
        other => other,
    }
}

/// What the link to `code`'s addresses reads: the language as it calls
/// itself, and the country a language is worded for as the visitor's
/// language names it (`English (Royaume-Uni)`).
pub fn named(cx: &Cx, code: &str) -> String {
    let language = native_name(timada_storefront::language_of(code));
    match timada_storefront::country_of(code)
        .and_then(|country| timada_storefront::known_country(&country))
    {
        Some(country) => format!(
            "{language} ({})",
            crate::app::checkout::countries::country_name(cx, country)
        ),
        None => match code.split_once('-') {
            Some((_, country)) => format!("{language} ({})", country.to_ascii_uppercase()),
            None => language.to_owned(),
        },
    }
}

/// How an amount is written for a visitor reading `language`, by the pages
/// and by the library's totals alike (cart, checkout, orders, shipping,
/// offers), with the catalogue's word for shipping that costs nothing.
/// `cx` already carries the language's catalogue.
fn amounts(cx: &Cx, language: &str) -> MoneyFormat {
    let language = language.to_owned();
    MoneyFormat::new(move |cents, currency| {
        timada_storefront::write_money(&language, cents, currency)
    })
    .free(t!(checkout_shipping_free).resolve(cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use topcoat::l10n::Locale;

    #[test]
    fn every_language_spoken_has_its_sentences() {
        let worded = crate::app::words::catalogue::t::locales();
        for language in SPOKEN {
            let locale: Locale = language.parse().unwrap();
            assert!(worded.contains(&locale), "{language}");
        }
        assert_eq!(worded.len(), SPOKEN.len());
    }

    /// A language that left a page unnamed would serve it at its French
    /// address under its own prefix; one that named two pages alike would
    /// lose one of them.
    #[test]
    fn every_language_names_every_page_once() {
        let french: Vec<&str> = ENGLISH_ROUTES.iter().map(|(french, _)| *french).collect();
        for language in SPOKEN.iter().filter(|language| **language != BASE) {
            let named = routes(language);
            assert_eq!(
                named.iter().map(|(french, _)| *french).collect::<Vec<_>>(),
                french,
                "{language}"
            );
            let mut theirs: Vec<&str> = named.iter().map(|(_, theirs)| *theirs).collect();
            theirs.sort_unstable();
            theirs.dedup();
            assert_eq!(theirs.len(), french.len(), "{language}");
            for (_, name) in named {
                assert_ne!(native_name(language), *language);
                // No category may take the name of a page.
                assert!(
                    timada_storefront::RESERVED_SLUGS.contains(name),
                    "{name} of {language} is not a reserved slug"
                );
            }
        }
    }

    /// A delivery time is set after « in » in Italian, so it does not
    /// start with « da »; and one article is not « 1 articles » in French.
    #[test]
    fn a_range_of_days_and_a_count_read_right_in_their_sentence() {
        use topcoat::l10n::locale;

        let italian = Cx::new().with(locale!("it"));
        let days = |min, max| {
            crate::app::delivery_days(timada_storefront::DeliveryDays { min, max })
                .resolve(&italian)
        };
        assert_eq!(
            t!(cart_line_delivery, days: days(5, 10)).resolve(&italian),
            "Consegna in 5-10 giorni"
        );
        assert_eq!(
            t!(cart_delivery_estimate, days: days(5, 10)).resolve(&italian),
            "Consegna stimata: 5-10 giorni dall'ordine"
        );
        let french = Cx::new().with(locale!("fr"));
        let count = |count: u32| t!(home_tile_count, count: count).resolve(&french);
        assert_eq!(count(1), "1 article");
        assert_eq!(count(3), "3 articles");
    }
}
