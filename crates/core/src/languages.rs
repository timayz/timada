//! The languages a shop may word its mails, its products and its pages in.

/// The languages a shop may pick, as ISO 639-1 codes with their English
/// names, in the order the pickers list them.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("fr", "French"),
    ("de", "German"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("sv", "Swedish"),
    ("da", "Danish"),
    ("fi", "Finnish"),
    ("no", "Norwegian"),
    ("cs", "Czech"),
    ("sk", "Slovak"),
    ("hu", "Hungarian"),
    ("ro", "Romanian"),
    ("bg", "Bulgarian"),
    ("el", "Greek"),
    ("hr", "Croatian"),
    ("sl", "Slovenian"),
    ("et", "Estonian"),
    ("lv", "Latvian"),
    ("lt", "Lithuanian"),
    ("ca", "Catalan"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("ru", "Russian"),
    ("ar", "Arabic"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("id", "Indonesian"),
    ("vi", "Vietnamese"),
    ("th", "Thai"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
];

/// The English name of a language a shop may pick; `None` for any other code.
pub fn language_name(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, name)| *name)
}

/// Whether `code` is a language a shop may pick.
pub fn is_language(code: &str) -> bool {
    language_name(code).is_some()
}

/// Where `code` comes in [`LANGUAGES`], for a stable order; unknown codes last.
pub fn language_rank(code: &str) -> usize {
    LANGUAGES
        .iter()
        .position(|(known, _)| *known == code)
        .unwrap_or(LANGUAGES.len())
}

/// A language as one country reads it, written `en-gb`: the language's
/// code, a hyphen, the country's two letters in lower case. It is what an
/// address starts with (`/en-gb/…`) and what a translation is kept under;
/// [`hreflang`] writes it the way a search engine reads it.
///
/// The language and the country (upper case) of such a code; `None` for a
/// language alone and for anything else.
pub fn country_language(code: &str) -> Option<(&'static str, String)> {
    let (language, country) = code.split_once('-')?;
    let language = LANGUAGES
        .iter()
        .map(|(known, _)| *known)
        .find(|known| *known == language)?;
    let lower = country.len() == 2 && country.bytes().all(|byte| byte.is_ascii_lowercase());
    let country = country.to_ascii_uppercase();
    (lower && rust_iso3166::from_alpha2(&country).is_some()).then_some((language, country))
}

/// Whether `code` is a language as one country reads it (`en-gb`).
pub fn is_country_language(code: &str) -> bool {
    country_language(code).is_some()
}

/// Whether a text may be worded in `code`: a language of the list, or one
/// as a country reads it.
pub fn is_wording(code: &str) -> bool {
    is_language(code) || is_country_language(code)
}

/// The language `code` is in: `en` for `en-gb` as for `en`.
pub fn language_of(code: &str) -> &str {
    code.split_once('-').map_or(code, |(language, _)| language)
}

/// The country `code` is worded for, upper case: `GB` for `en-gb`, none for
/// `en`.
pub fn country_of(code: &str) -> Option<String> {
    country_language(code).map(|(_, country)| country)
}

/// What `code` falls back to, nearest first: `en-gb` reads what `en` says
/// where it says nothing itself. A language alone has none (the shop's
/// main wording comes after either).
pub fn fallback_of(code: &str) -> Option<&'static str> {
    country_language(code).map(|(language, _)| language)
}

/// `code` as a search engine reads it in `hreflang` and a browser in
/// `lang`: `en-GB`, and `en` as it is.
pub fn hreflang(code: &str) -> String {
    match code.split_once('-') {
        Some((language, country)) => format!("{language}-{}", country.to_ascii_uppercase()),
        None => code.to_owned(),
    }
}

/// What a person calls `code`: `English`, `English (United Kingdom)`; the
/// code itself when it names nothing.
pub fn wording_name(code: &str) -> String {
    match country_language(code) {
        Some((language, country)) => format!(
            "{} ({})",
            language_name(language).unwrap_or(language),
            country_name(&country)
        ),
        None => language_name(code).unwrap_or(code).to_owned(),
    }
}

/// A country's name as people say it: the standard's own for most, a
/// shorter one for those it names at length.
pub fn country_name(country: &str) -> &str {
    match country {
        "GB" => "United Kingdom",
        "US" => "United States",
        "NL" => "Netherlands",
        "CZ" => "Czechia",
        "KR" => "South Korea",
        "RU" => "Russia",
        "TW" => "Taiwan",
        "TR" => "Türkiye",
        "MD" => "Moldova",
        "VN" => "Vietnam",
        "IR" => "Iran",
        "BO" => "Bolivia",
        "VE" => "Venezuela",
        "TZ" => "Tanzania",
        other => rust_iso3166::from_alpha2(other).map_or(country, |known| known.name),
    }
}

/// Every country a language may be worded for, as its two letters and its
/// name, by name.
pub fn countries() -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<(&'static str, &'static str)> = rust_iso3166::ALL
        .iter()
        .map(|country| (country.alpha2, country_name(country.alpha2)))
        .collect();
    all.sort_by_key(|(_, name)| *name);
    all
}

/// Where `code` comes among the wordings, for a stable order: by its
/// language's place in [`LANGUAGES`], the language alone before its
/// countries, these by their letters.
pub fn wording_rank(code: &str) -> (usize, String) {
    (
        language_rank(language_of(code)),
        code.split_once('-')
            .map_or_else(String::new, |(_, country)| country.to_owned()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_names_each_language_once() {
        let mut codes: Vec<_> = LANGUAGES.iter().map(|(code, _)| *code).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), LANGUAGES.len());
        assert!(
            LANGUAGES
                .iter()
                .all(|(code, _)| code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase()))
        );
        assert_eq!(language_name("fr"), Some("French"));
        assert_eq!(language_name("FR"), None);
        assert!(!is_language("zz"));
        assert!(language_rank("en") < language_rank("fr"));
        assert_eq!(language_rank("zz"), LANGUAGES.len());
    }

    #[test]
    fn a_language_may_be_worded_for_a_country() {
        assert_eq!(country_language("en-gb"), Some(("en", "GB".to_owned())));
        assert_eq!(country_language("de-ch"), Some(("de", "CH".to_owned())));
        // A language alone, an unknown language or country, another case.
        for code in [
            "en", "zz-gb", "en-zz", "en-GB", "EN-gb", "en-gbr", "en-", "-gb", "en-gb-x",
        ] {
            assert_eq!(country_language(code), None, "{code}");
        }
        assert!(is_wording("en") && is_wording("en-gb") && !is_wording("en-zz"));
        assert_eq!((language_of("en-gb"), language_of("en")), ("en", "en"));
        assert_eq!(
            (country_of("en-gb"), country_of("en")),
            (Some("GB".to_owned()), None)
        );
        assert_eq!(
            (fallback_of("en-gb"), fallback_of("en")),
            (Some("en"), None)
        );
        assert_eq!(
            (hreflang("en-gb"), hreflang("en")),
            ("en-GB".to_owned(), "en".to_owned())
        );
        assert_eq!(wording_name("en-gb"), "English (United Kingdom)");
        assert_eq!(wording_name("de-ch"), "German (Switzerland)");
        assert_eq!(wording_name("fr"), "French");
        assert_eq!(wording_name("zz"), "zz");
        assert_eq!(country_name("ZZ"), "ZZ");
    }

    #[test]
    fn wordings_come_by_language_then_country() {
        let mut codes = vec!["fr-be", "en-us", "fr", "en-gb", "en"];
        codes.sort_by_key(|code| wording_rank(code));
        assert_eq!(codes, ["en", "en-gb", "en-us", "fr", "fr-be"]);
        let countries = countries();
        assert!(countries.contains(&("GB", "United Kingdom")));
        assert!(countries.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    }
}
