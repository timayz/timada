//! Whether a shop's name and the address of its storefront read well in
//! another country (#1062).
//!
//! A name and a domain are chosen once, for the first country. What ties
//! them there is read from fixed lists, with no outside call, so the same
//! name gets the same answer each time:
//!
//! - words of a language the country does not read: the small words a
//!   name is built with (« des », « chez », « und », « het ») and a few
//!   words for a shop (« maison », « haus », « tienda »);
//! - a country or a city named in it;
//! - letters the country's languages do not write (« é », « ß », « ñ »);
//! - the ending of the storefront's domain, when it is another country's.
//!
//! It is a list of words, not a dictionary: an ordinary noun (« sabot »)
//! passes, and nothing is said of what a name means elsewhere. English
//! words are not held against a name: a shop is named in English in every
//! country. What is found is advice; nothing here refuses a name.

use timada_core::db::search_key;
use timada_core::languages::language_name;
use timada_invoicing::tax::is_export;

use crate::campaigns::spoken_in;
use crate::sales_report::countries::country_name;

/// The words that tell a language, as [`search_key`] writes them, each
/// with the languages it is a word of: every language of the list that has
/// the word, so that « des » is not held against a German name nor « en »
/// against a Danish one. A word English also has (« die », « van »,
/// « pour », « con ») is left out: it would be held against an English
/// name. « für » is told by its « ü » ([`languages_of`]): without it the
/// word is English.
const WORDS: &[(&str, &[&str])] = &[
    // French.
    ("l'", &["fr", "it"]),
    ("d'", &["fr", "it"]),
    ("le", &["fr", "it"]),
    ("la", &["fr", "es", "it"]),
    ("les", &["fr"]),
    ("un", &["fr", "es", "it"]),
    ("une", &["fr"]),
    ("du", &["fr", "de"]),
    ("de", &["fr", "es", "pt", "nl", "da", "no", "sv"]),
    ("des", &["fr", "de"]),
    ("au", &["fr"]),
    ("aux", &["fr"]),
    ("et", &["fr", "da", "no"]),
    ("en", &["fr", "es", "nl", "da", "no", "sv"]),
    ("chez", &["fr"]),
    ("avec", &["fr"]),
    ("sous", &["fr"]),
    ("mon", &["fr"]),
    ("mes", &["fr"]),
    ("petit", &["fr"]),
    ("petite", &["fr"]),
    ("maison", &["fr"]),
    ("magasin", &["fr"]),
    ("comptoir", &["fr"]),
    // German.
    ("der", &["de"]),
    ("das", &["de", "pt"]),
    ("dem", &["de"]),
    ("und", &["de"]),
    ("fur", &["de"]),
    ("mit", &["de"]),
    ("von", &["de"]),
    ("vom", &["de"]),
    ("zum", &["de"]),
    ("zur", &["de"]),
    ("haus", &["de"]),
    ("mein", &["de"]),
    ("meine", &["de"]),
    ("kleine", &["de", "nl"]),
    // Dutch.
    ("het", &["nl"]),
    ("een", &["nl"]),
    ("voor", &["nl"]),
    ("mijn", &["nl"]),
    ("huis", &["nl"]),
    ("winkel", &["nl"]),
    // Italian.
    ("il", &["it"]),
    ("gli", &["it"]),
    ("del", &["it", "es"]),
    ("della", &["it"]),
    ("delle", &["it"]),
    ("dei", &["it"]),
    ("degli", &["it"]),
    ("mio", &["it"]),
    ("casa", &["it", "es", "pt"]),
    ("bottega", &["it"]),
    ("negozio", &["it"]),
    // Spanish.
    ("el", &["es"]),
    ("los", &["es"]),
    ("las", &["es"]),
    ("para", &["es", "pt"]),
    ("tienda", &["es"]),
    // Portuguese.
    ("dos", &["pt", "es"]),
    ("loja", &["pt"]),
];

/// The countries a name may name, each with the words that name it, its
/// people or its capital, as [`search_key`] writes them.
const PLACES: &[(&str, &[&str])] = &[
    (
        "FR",
        &[
            "france",
            "french",
            "francais",
            "francaise",
            "francaises",
            "frankreich",
            "francia",
            "paris",
            "parisien",
            "parisienne",
        ],
    ),
    (
        "DE",
        &[
            "deutschland",
            "germany",
            "german",
            "deutsch",
            "deutsche",
            "allemagne",
            "allemand",
            "berlin",
        ],
    ),
    (
        "IT",
        &[
            "italia", "italy", "italian", "italiano", "italiana", "italie", "italien", "roma",
            "milano",
        ],
    ),
    (
        "ES",
        &[
            "espana",
            "spain",
            "spanish",
            "espanol",
            "espanola",
            "espagne",
            "spanien",
            "madrid",
            "barcelona",
        ],
    ),
    (
        "PT",
        &["portugal", "portuguese", "portugues", "lisboa", "lisbon"],
    ),
    (
        "NL",
        &[
            "nederland",
            "netherlands",
            "dutch",
            "holland",
            "hollande",
            "amsterdam",
        ],
    ),
    (
        "BE",
        &[
            "belgique",
            "belgie",
            "belgium",
            "belgian",
            "belge",
            "bruxelles",
            "brussels",
            "brussel",
        ],
    ),
    (
        "CH",
        &["suisse", "schweiz", "switzerland", "swiss", "svizzera"],
    ),
    (
        "GB",
        &[
            "britain", "british", "england", "english", "scotland", "scottish", "london", "londres",
        ],
    ),
    ("US", &["usa", "america", "american"]),
];

/// The letters each language writes beside the twenty-six, lower case.
const LETTERS: &[(&str, &str)] = &[
    ("en", ""),
    ("fr", "àâæçéèêëîïôœùûüÿ"),
    ("de", "äöüßé"),
    ("nl", "éëèïóöü"),
    ("it", "àèéìíòóù"),
    ("es", "áéíñóúü"),
    ("pt", "ãáâàçéêíóôõú"),
    ("sv", "åäöé"),
    ("da", "æøåé"),
    ("no", "æøåéòóô"),
    ("fi", "äöå"),
    ("pl", "ąćęłńóśźż"),
];

/// The endings that are a country's on paper and anyone's in use: search
/// engines read a domain under them as tied to no country.
const OPEN_ENDINGS: &[&str] = &[
    "ad", "ai", "as", "bz", "cc", "cd", "co", "dj", "fm", "gg", "io", "la", "ly", "me", "ms", "nu",
    "sc", "sh", "sr", "su", "tk", "to", "tv", "ws",
];

/// One word of a name, as it was written.
struct Word {
    written: String,
    /// As the lists hold it: lower case, without its accents; « l' » and
    /// « d' » keep their apostrophe.
    key: String,
}

/// The words of `text`: what stands between spaces, dashes, dots and other
/// signs. A lone « l » or « d » before an apostrophe is the article it is.
fn words(text: &str) -> Vec<Word> {
    let mut found = Vec::new();
    let mut current = String::new();
    let mut close = |current: &mut String, apostrophe: bool| {
        if current.is_empty() {
            return;
        }
        let written = std::mem::take(current);
        let mut key = search_key(&written);
        if apostrophe && (key == "l" || key == "d") {
            key.push('\'');
            found.push(Word {
                written: format!("{written}'"),
                key,
            });
        } else {
            found.push(Word { written, key });
        }
    };
    for letter in text.chars() {
        if letter.is_alphanumeric() {
            current.push(letter);
        } else {
            close(&mut current, matches!(letter, '\'' | '’'));
        }
    }
    close(&mut current, false);
    found
}

/// The languages `word` is a word of; none for a word no list holds.
/// « fur » is the German word only as it is written there, « für »: the
/// key drops the accent, and « Fur & Feathers » is an English name.
fn languages_of(word: &Word) -> &'static [&'static str] {
    if word.key == "fur" && !word.written.to_lowercase().contains('ü') {
        return &[];
    }
    WORDS
        .iter()
        .find(|(listed, _)| *listed == word.key)
        .map_or(&[], |(_, languages)| *languages)
}

/// The country `key` names, when it names one.
fn place_of(key: &str) -> Option<&'static str> {
    PLACES
        .iter()
        .find(|(_, words)| words.contains(&key))
        .map(|(country, _)| *country)
}

/// The letters `language` writes beside the twenty-six; `None` for a
/// language nothing is known of.
fn letters_of(language: &str) -> Option<&'static str> {
    LETTERS
        .iter()
        .find(|(known, _)| *known == language)
        .map(|(_, letters)| *letters)
}

/// `things` in quotes, in a row, each once: « des », « chez ».
fn quoted<T: std::fmt::Display>(things: impl IntoIterator<Item = T>) -> String {
    let mut seen: Vec<String> = Vec::new();
    for thing in things {
        let thing = format!("« {thing} »");
        if !seen.contains(&thing) {
            seen.push(thing);
        }
    }
    seen.join(", ")
}

/// The language every one of `told` is a word of, `prefer` when it is one
/// of them: what a row of words is called (« French words »). `None` when
/// they share none.
fn shared_language(told: &[&'static [&'static str]], prefer: &str) -> Option<&'static str> {
    let (first, rest) = told.split_first()?;
    let shared: Vec<&'static str> = first
        .iter()
        .copied()
        .filter(|language| rest.iter().all(|languages| languages.contains(language)))
        .collect();
    shared
        .iter()
        .copied()
        .find(|language| *language == prefer)
        .or(shared.first().copied())
}

/// The letters of `text` beside the twenty-six, lower case, each once.
fn marked_letters(text: &str) -> Vec<char> {
    let mut letters: Vec<char> = Vec::new();
    for letter in text.chars().flat_map(char::to_lowercase) {
        if letter.is_alphabetic() && !letter.is_ascii() && !letters.contains(&letter) {
            letters.push(letter);
        }
    }
    letters
}

/// The host of the address `url`, lower case: what stands between the
/// scheme and the first slash, without a port.
pub fn host_of(url: &str) -> String {
    let rest = url
        .trim()
        .split_once("://")
        .map_or(url.trim(), |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split_once(':').map_or(host, |(host, _)| host);
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// The country the ending of `host` is the ending of: `("fr", "FR")` for
/// `shop.example.fr`. `None` for an ending that is no country's (`.com`,
/// `.shop`), for one anyone uses (`.co`, `.io`), and for a host that is no
/// domain (`localhost`, an IP address).
pub fn ending_country(host: &str) -> Option<(&str, String)> {
    let (_, ending) = host.rsplit_once('.')?;
    if ending.len() != 2
        || !ending.bytes().all(|byte| byte.is_ascii_lowercase())
        || OPEN_ENDINGS.contains(&ending)
    {
        return None;
    }
    let country = match ending {
        "uk" => "GB".to_owned(),
        other => other.to_ascii_uppercase(),
    };
    rust_iso3166::from_alpha2(&country).map(|_| (ending, country))
}

/// What ties `name` to one language or one country, whatever country reads
/// it: a sentence for where a name is chosen. `None` for a name nothing
/// here ties anywhere.
pub fn tied(name: &str) -> Option<String> {
    let words = words(name);
    let mut said = Vec::new();
    let telling: Vec<&Word> = words
        .iter()
        .filter(|word| !languages_of(word).is_empty())
        .collect();
    if !telling.is_empty() {
        let told: Vec<_> = telling.iter().map(|word| languages_of(word)).collect();
        let row = quoted(telling.iter().map(|word| &word.written));
        said.push(match shared_language(&told, "").and_then(language_name) {
            Some(language) if telling.len() == 1 => format!("{row} is a {language} word"),
            Some(language) => format!("{row} are {language} words"),
            None => format!("{row} are words of one language each"),
        });
    }
    for word in &words {
        if let Some(country) = place_of(&word.key) {
            said.push(format!(
                "« {} » names {}",
                word.written,
                country_name(country)
            ));
        }
    }
    let letters = marked_letters(name);
    if !letters.is_empty() {
        said.push(format!(
            "{} {} not written in every language",
            quoted(&letters),
            if letters.len() == 1 { "is" } else { "are" }
        ));
    }
    if said.is_empty() {
        return None;
    }
    Some(format!(
        "{}. Fine where the shop starts; in a country that reads another language, the name is read as a shop from elsewhere.",
        said.join("; ")
    ))
}

/// What ties the storefront's address `url` to one country: a sentence for
/// where the address is given. `None` for an ending that is no country's.
pub fn address_tied(url: &str) -> Option<String> {
    let host = host_of(url);
    let (ending, country) = ending_country(&host)?;
    Some(format!(
        ".{ending} is the ending of {}: search engines show a site under it there first, and a shopper elsewhere reads it as a shop from abroad.",
        country_name(&country)
    ))
}

/// What in `text` (a shop's name, or the words of its domain) a shopper in
/// `country` reads as from elsewhere, each in a sentence. `what` names the
/// text: « The name », « The storefront's address ».
fn read_in(what: &str, text: &str, country: &str, main_language: &str) -> Vec<String> {
    let reads = spoken_in(country);
    let there = country_name(country);
    let words = words(text);
    let mut found = Vec::new();
    // Nothing is known of what the country reads: its words and letters
    // cannot be held against the name.
    if !reads.is_empty() {
        let foreign: Vec<&Word> = words
            .iter()
            .filter(|word| {
                let told = languages_of(word);
                !told.is_empty() && !told.iter().any(|language| reads.contains(language))
            })
            .collect();
        if !foreign.is_empty() {
            let told: Vec<_> = foreign.iter().map(|word| languages_of(word)).collect();
            let row = quoted(foreign.iter().map(|word| &word.written));
            let read = reads
                .iter()
                .map(|language| language_name(language).unwrap_or(language))
                .collect::<Vec<_>>()
                .join(", ");
            found.push(
                match shared_language(&told, main_language).and_then(language_name) {
                    Some(language) => {
                        format!("{what} holds {language} words ({row}): {there} reads {read}.")
                    }
                    None => format!(
                        "{what} holds words of other languages ({row}): {there} reads {read}."
                    ),
                },
            );
        }
        let unwritten: Vec<char> = marked_letters(text)
            .into_iter()
            .filter(|letter| {
                !reads.iter().any(|language| {
                    letters_of(language).is_none_or(|letters| letters.contains(*letter))
                })
            })
            .collect();
        if !unwritten.is_empty() {
            found.push(format!(
                "{what} is written with {}, which {there} does not write: a shopper there types it without, or not at all.",
                quoted(&unwritten)
            ));
        }
    }
    let mut named: Vec<&str> = Vec::new();
    for word in &words {
        if let Some(place) = place_of(&word.key)
            && place != country
            && !named.contains(&place)
        {
            named.push(place);
            found.push(format!(
                "{what} names {} (« {} »): a shopper in {there} reads a shop from there.",
                country_name(place),
                word.written
            ));
        }
    }
    found
}

/// What a shopper in `country` (two letters, upper case) reads as from
/// elsewhere in the shop's `name` and in the address of its storefront,
/// each in a sentence; empty when nothing here ties either to another
/// country or language. `main_language` is the one the shop is written in,
/// which a word of several languages is taken for; empty when not known.
pub fn abroad(
    name: &str,
    address: Option<&str>,
    country: &str,
    main_language: &str,
) -> Vec<String> {
    let mut found = read_in("The name", name, country, main_language);
    let Some(host) = address.map(host_of).filter(|host| !host.is_empty()) else {
        return found;
    };
    let there = country_name(country);
    // The words of the domain, without its ending and a leading « www ».
    let labels = host
        .rsplit_once('.')
        .map_or(host.as_str(), |(labels, _)| labels);
    let labels = labels.strip_prefix("www.").unwrap_or(labels);
    for line in read_in(
        "The storefront's address",
        &labels.replace('.', " "),
        country,
        main_language,
    ) {
        // Said of the name already, of the same words.
        let of_the_name = line
            .replacen("The storefront's address", "The name", 1)
            .to_lowercase();
        if !found.iter().any(|said| said.to_lowercase() == of_the_name) {
            found.push(line);
        }
    }
    match ending_country(&host) {
        Some((ending, ends_in)) if ends_in != country => found.push(format!(
            "The storefront's address ends in .{ending}, the ending of {}: search engines show such a site there before {there}, and a shopper in {there} reads a shop from abroad.",
            country_name(&ends_in)
        )),
        None if host.ends_with(".eu") && is_export(country) => found.push(format!(
            "The storefront's address ends in .eu, the European Union's ending: {there} is outside it."
        )),
        _ => {}
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_of_french_words_is_read_as_french_where_french_is_not_read() {
        let found = abroad("Chez Lulu et Compagnie", None, "DE", "fr");
        assert_eq!(
            found,
            ["The name holds French words (« Chez », « et »): Germany reads German."]
        );
        // Belgium reads French among its languages, and France does.
        assert!(abroad("Chez Lulu et Compagnie", None, "BE", "fr").is_empty());
        assert!(abroad("Chez Lulu et Compagnie", None, "FR", "fr").is_empty());
    }

    #[test]
    fn a_word_of_several_languages_is_taken_for_the_shops_own() {
        // « de » and « la » are French and Spanish: the shop says which.
        let french = abroad("Sabot de la Plage", None, "DE", "fr");
        assert!(french[0].starts_with("The name holds French words (« de », « la »)"));
        let spanish = abroad("Sabot de la Plage", None, "DE", "es");
        assert!(spanish[0].starts_with("The name holds Spanish words"));
        // Spain reads one of the languages both are a word of.
        assert!(abroad("Sabot de la Plage", None, "ES", "fr").is_empty());
        // Words that share no language are words of other languages.
        let mixed = abroad("Chez und Haus", None, "IT", "");
        assert!(mixed[0].starts_with("The name holds words of other languages"));
    }

    #[test]
    fn an_article_before_an_apostrophe_is_a_word_and_a_lone_letter_is_not() {
        let found = abroad("L'Atelier d’Anna", None, "DE", "fr");
        assert!(found[0].contains("(« L' », « d' »)"), "{found:?}");
        assert!(abroad("Plan D", None, "DE", "fr").is_empty());
    }

    #[test]
    fn an_english_name_and_an_ordinary_noun_pass() {
        assert!(abroad("The Tea Shop", None, "DE", "en").is_empty());
        assert!(abroad("Van Life Supply", None, "FR", "en").is_empty());
        // No list holds « sabot »: the check reads small words, not nouns.
        assert!(abroad("Sabot", None, "DE", "fr").is_empty());
        assert_eq!(tied("Acme Moto"), None);
    }

    /// The false alarms of #1115: a small word is a word of every
    /// language that has it, and « fur » is not « für ».
    #[test]
    fn a_small_word_the_countrys_own_language_has_passes() {
        assert!(abroad("Haus des Tees", None, "AT", "de").is_empty());
        assert!(abroad("Nur Du", None, "DE", "de").is_empty());
        assert!(abroad("Fur & Feathers", None, "US", "en").is_empty());
        assert!(abroad("Casa das Flores", None, "PT", "pt").is_empty());
        assert!(abroad("Café Central", None, "DE", "de").is_empty());
        assert!(abroad("En Lille Butik", None, "DK", "da").is_empty());
        assert!(abroad("Hus et Hjem", None, "NO", "no").is_empty());
        assert!(abroad("De Gode Ting", None, "DK", "da").is_empty());
        // « für » is still German to who does not read it, and « des »
        // still French to Spain.
        let found = abroad("Alles für Katzen", None, "FR", "de");
        assert!(
            found[0].starts_with("The name holds German words (« für »)"),
            "{found:?}"
        );
        let found = abroad("Maison des Fleurs", None, "ES", "fr");
        assert!(
            found[0].starts_with("The name holds French words"),
            "{found:?}"
        );
    }

    #[test]
    fn letters_a_country_does_not_write_are_named() {
        let found = abroad("Sabot Îlien", None, "DE", "fr");
        assert_eq!(
            found,
            [
                "The name is written with « î », which Germany does not write: a shopper there types it without, or not at all."
            ]
        );
        // German writes « ü », and so does French.
        assert!(abroad("Grün", None, "FR", "de").is_empty());
        assert!(!abroad("Straße 9", None, "FR", "de").is_empty());
    }

    #[test]
    fn a_country_named_is_held_against_the_name_everywhere_else() {
        let found = abroad("Savons France", None, "DE", "fr");
        assert_eq!(
            found,
            ["The name names France (« France »): a shopper in Germany reads a shop from there."]
        );
        assert!(abroad("Savons France", None, "FR", "fr").is_empty());
        // Also of a country timada does not know the languages of.
        assert_eq!(abroad("Savons de Paris", None, "JP", "fr").len(), 1);
    }

    #[test]
    fn the_ending_of_another_country_is_held_against_the_address() {
        let found = abroad("Acme", Some("https://www.acme.fr"), "DE", "fr");
        assert_eq!(found.len(), 1);
        assert!(
            found[0].starts_with("The storefront's address ends in .fr, the ending of France:")
        );
        // Its own ending, one that is no country's, one anyone uses.
        assert!(abroad("Acme", Some("https://acme.de"), "DE", "fr").is_empty());
        assert!(abroad("Acme", Some("https://acme.com/"), "DE", "fr").is_empty());
        assert!(abroad("Acme", Some("https://acme.co"), "DE", "fr").is_empty());
        assert!(abroad("Acme", Some("https://shop.acme.io:8443/x"), "DE", "fr").is_empty());
        // The United Kingdom's ending is not its code.
        assert!(abroad("Acme", Some("https://acme.co.uk"), "GB", "en").is_empty());
        assert_eq!(
            abroad("Acme", Some("https://acme.co.uk"), "FR", "en").len(),
            1
        );
        // A host that is no domain says nothing.
        assert!(abroad("Acme", Some("http://localhost:4000"), "DE", "fr").is_empty());
        assert!(abroad("Acme", Some("http://127.0.0.1:4000"), "DE", "fr").is_empty());
    }

    #[test]
    fn the_unions_ending_is_held_against_the_address_outside_it() {
        assert!(abroad("Acme", Some("https://acme.eu"), "DE", "fr").is_empty());
        let found = abroad("Acme", Some("https://acme.eu"), "GB", "fr");
        assert_eq!(
            found,
            [
                "The storefront's address ends in .eu, the European Union's ending: United Kingdom of Great Britain and Northern Ireland is outside it."
            ]
        );
    }

    #[test]
    fn the_words_of_the_address_are_read_like_the_names() {
        let found = abroad("Acme", Some("https://maison-acme.com"), "DE", "fr");
        assert_eq!(
            found,
            ["The storefront's address holds French words (« maison »): Germany reads German."]
        );
        // « www » and the ending are no words of it.
        assert!(abroad("Acme", Some("https://www.acme.com"), "FR", "fr").is_empty());
    }

    #[test]
    fn where_a_name_is_chosen_what_ties_it_is_said_in_one_sentence() {
        assert_eq!(
            tied("Sabot des Îles").as_deref(),
            Some(
                "« des » is a French word; « î » is not written in every language. Fine where the shop starts; in a country that reads another language, the name is read as a shop from elsewhere."
            )
        );
        let named = tied("Chez Lulu et Fils Paris").unwrap();
        assert!(named.starts_with("« Chez », « et » are French words; « Paris » names France."));
        assert_eq!(
            address_tied("https://acme.fr").as_deref(),
            Some(
                ".fr is the ending of France: search engines show a site under it there first, and a shopper elsewhere reads it as a shop from abroad."
            )
        );
        assert_eq!(address_tied("https://acme.com"), None);
    }
}
