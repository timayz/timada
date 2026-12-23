//! The countries the shop ships to, as the checkout's select lists them.

use std::{borrow::Cow, sync::LazyLock};

use topcoat::{
    context::Cx,
    l10n::{Catalog, locale, try_locale},
};

/// The names of the countries in each language the storefront speaks, as
/// Fluent files beside this one (`countries/fr.ftl`), keyed by country
/// code: a list read by code, apart from the sentences of the pages.
static NAMES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::new([
        (locale!("fr"), &[include_str!("countries/fr.ftl")][..]),
        (locale!("en"), &[include_str!("countries/en.ftl")][..]),
        (locale!("de"), &[include_str!("countries/de.ftl")][..]),
        (locale!("nl"), &[include_str!("countries/nl.ftl")][..]),
        (locale!("it"), &[include_str!("countries/it.ftl")][..]),
        (locale!("es"), &[include_str!("countries/es.ftl")][..]),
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
    use timada_storefront::{COUNTRIES, OTHER_COUNTRIES};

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
