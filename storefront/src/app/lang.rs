//! The languages this storefront has words for, and what each calls the
//! pages.
//!
//! The pages are routed at their French addresses, the ones this
//! storefront is written under (`/boutique`, `/mentions-legales`); English
//! names them its own way (`/en/shop`, `/en/legal-notice`). The library
//! does the rest from [`SPEAKS`]: which language an address is read in,
//! and the addresses of a page turned to it
//! ([`Localized`](timada_storefront::Localized)).

use crate::app::words::t;
use timada_storefront::{MoneyFormat, Product, Spoken, languages, paths_in, product_slugs};
use topcoat::context::Cx;

/// The language the pages are routed in, and the one a shop that set no
/// language is read in.
pub const BASE: &str = "fr";

/// The languages this storefront has words for.
pub const SPOKEN: &[&str] = &["fr", "en"];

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
        other => other,
    }
}

/// How an amount is written for a visitor reading `language`, by the pages
/// and by the library's totals alike (cart, checkout, orders, shipping,
/// offers), with the catalogue's word for shipping that costs nothing.
/// `cx` already carries the language's catalogue.
fn amounts(cx: &Cx, language: &str) -> MoneyFormat {
    let language = language.to_owned();
    MoneyFormat::new(move |cents, currency| super::write_money(&language, cents, currency))
        .free(t!(checkout_shipping_free).resolve(cx))
}

/// Where each language of the shop reads a product's default address:
/// under its main category, by the slug it goes by in each language.
/// Nothing for a shop read in one language.
pub async fn product_elsewhere(
    cx: &Cx,
    product: &Product,
) -> topcoat::Result<Vec<(&'static str, String)>> {
    let languages = languages(cx).await;
    let mut there = Vec::new();
    if languages.others.is_empty() {
        return Ok(there);
    }
    let slugs = product_slugs(cx, &product.id).await?;
    for language in languages.all() {
        let paths = paths_in(cx, (language != languages.main).then_some(language)).await?;
        let slug = slugs.in_language(language);
        there.push((
            language,
            super::address::filed_href(cx, &paths, &product.categories, slug),
        ));
    }
    Ok(there)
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
}
