mod common;

use common::*;
use timada_pages::{MAX_LANGUAGE_COUNTRIES, MAX_OTHER_LANGUAGES, PageError, ShopLanguages};

fn codes(codes: &[&str]) -> Vec<String> {
    codes.iter().map(|code| (*code).to_owned()).collect()
}

#[tokio::test]
async fn a_shop_names_the_languages_its_storefront_is_read_in() {
    let pages = command().await;
    // Never set: the storefront's own language stands.
    assert_eq!(pages.languages().await.unwrap(), None);
    pages
        .set_languages(ALICE, " FR ", &codes(&["de", "en", "fr", "DE"]))
        .await
        .unwrap();
    let set = pages.languages().await.unwrap().unwrap();
    assert_eq!(
        set,
        ShopLanguages {
            main: "fr".to_owned(),
            // In the list's order, the main one and the repeat dropped.
            others: codes(&["en", "de"]),
            countries: Vec::new(),
        }
    );
    assert!(set.has("fr") && set.has("de") && !set.has("es"));

    // Another main language: the old one is a translation like any other.
    pages
        .set_languages(ALICE, "en", &codes(&["fr"]))
        .await
        .unwrap();
    assert_eq!(
        pages.languages().await.unwrap(),
        Some(ShopLanguages {
            main: "en".to_owned(),
            others: codes(&["fr"]),
            countries: Vec::new(),
        })
    );
}

#[tokio::test]
async fn a_language_off_the_list_and_too_many_of_them_are_refused() {
    let pages = command().await;
    for (main, others) in [
        ("zz", codes(&[])),
        ("fr", codes(&["english"])),
        ("", codes(&[])),
    ] {
        let set = pages.set_languages(ALICE, main, &others).await;
        assert!(matches!(set, Err(PageError::InvalidLanguage)), "{set:?}");
    }
    let many: Vec<String> = timada_core::languages::LANGUAGES
        .iter()
        .map(|(code, _)| (*code).to_owned())
        .filter(|code| code != "fr")
        .take(MAX_OTHER_LANGUAGES + 1)
        .collect();
    let set = pages.set_languages(ALICE, "fr", &many).await;
    assert!(matches!(set, Err(PageError::TooManyLanguages)), "{set:?}");
    pages
        .set_languages(ALICE, "fr", &many[..MAX_OTHER_LANGUAGES])
        .await
        .unwrap();
}

#[tokio::test]
async fn the_same_languages_write_nothing() {
    let pages = command().await;
    pages
        .set_languages(ALICE, "fr", &codes(&["en"]))
        .await
        .unwrap();
    pages
        .set_languages(ALICE, "fr", &codes(&["en", "fr"]))
        .await
        .unwrap();
    let state = timada_pages::languages_projection()
        .load(timada_pages::languages_id())
        .tenant(TENANT)
        .execute(pages.executor())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.aggregate_version, 1);
}

#[tokio::test]
async fn a_shop_is_worded_for_a_country_beside_its_languages() {
    let pages = command().await;
    pages
        .set_languages(
            ALICE,
            "fr",
            &codes(&["en-us", "de", " EN-GB ", "fr-be", "en-gb", "de-ch"]),
        )
        .await
        .unwrap();
    let set = pages.languages().await.unwrap().unwrap();
    assert_eq!(
        set,
        ShopLanguages {
            main: "fr".to_owned(),
            others: codes(&["de"]),
            // By language then country, each once; one of the main
            // language, and two of a language the shop is not read in
            // alone.
            countries: codes(&["en-gb", "en-us", "fr-be", "de-ch"]),
        }
    );
    assert!(set.has("en") && set.has("en-gb") && set.has("de") && !set.has("en-au"));
    assert_eq!(set.spoken(), codes(&["en", "de"]));
    // A visitor has an address in a language the shop is read in alone,
    // or words for their country: English is the United Kingdom's and
    // the United States', not Ireland's (#1136).
    assert_eq!(set.spoken_for("GB"), codes(&["en", "de"]));
    assert_eq!(set.spoken_for("CH"), codes(&["de"]));
    assert_eq!(set.spoken_for("IE"), codes(&["de"]));
    assert!(set.addresses("en", "US") && set.addresses("fr", "IE") && set.addresses("de", "IE"));
    assert!(!set.addresses("en", "IE") && !set.addresses("nl", "BE"));
    assert_eq!(
        set.worded(),
        codes(&["en", "en-gb", "en-us", "fr-be", "de", "de-ch"])
    );
    assert_eq!(
        set.addressed(),
        codes(&["en-gb", "en-us", "fr-be", "de", "de-ch"])
    );

    // The same again writes nothing; the countries alone, one event, on
    // the stream of their own: the languages' is the one a storefront
    // built before the countries reads whole.
    let version = || async {
        let languages = timada_pages::languages_projection()
            .load(timada_pages::languages_id())
            .tenant(TENANT)
            .execute(pages.executor())
            .await
            .unwrap()
            .unwrap()
            .aggregate_version;
        let countries = timada_pages::language_countries_projection()
            .load(timada_pages::language_countries_id())
            .tenant(TENANT)
            .execute(pages.executor())
            .await
            .unwrap()
            .unwrap()
            .aggregate_version;
        (languages, countries)
    };
    assert_eq!(version().await, (1, 1));
    pages
        .set_languages(
            ALICE,
            "fr",
            &codes(&["de", "de-ch", "en-gb", "en-us", "fr-be"]),
        )
        .await
        .unwrap();
    assert_eq!(version().await, (1, 1));
    pages
        .set_languages(ALICE, "fr", &codes(&["de", "de-ch"]))
        .await
        .unwrap();
    assert_eq!(version().await, (1, 2));
    let set = pages.languages().await.unwrap().unwrap();
    assert_eq!(
        (set.others, set.countries),
        (codes(&["de"]), codes(&["de-ch"]))
    );
    // The languages alone leave the countries as they are.
    pages
        .set_languages(ALICE, "en", &codes(&["de-ch"]))
        .await
        .unwrap();
    assert_eq!(version().await, (2, 2));
    let set = pages.languages().await.unwrap().unwrap();
    assert_eq!(set.main, "en");
    assert_eq!((set.others, set.countries), (codes(&[]), codes(&["de-ch"])));
}

#[tokio::test]
async fn a_country_off_the_list_and_too_many_wordings_are_refused() {
    let pages = command().await;
    for other in ["en-zz", "zz-gb", "en-gbr", "en_gb"] {
        let set = pages.set_languages(ALICE, "fr", &codes(&[other])).await;
        assert!(matches!(set, Err(PageError::InvalidLanguage)), "{other}");
    }
    // A country is never the main language's whole.
    let set = pages.set_languages(ALICE, "en-gb", &[]).await;
    assert!(matches!(set, Err(PageError::InvalidLanguage)), "{set:?}");
    let many: Vec<String> = timada_core::languages::countries()
        .iter()
        .map(|(country, _)| format!("en-{}", country.to_ascii_lowercase()))
        .take(MAX_LANGUAGE_COUNTRIES + 1)
        .collect();
    let set = pages.set_languages(ALICE, "fr", &many).await;
    assert!(
        matches!(set, Err(PageError::TooManyLanguageCountries)),
        "{set:?}"
    );
    pages
        .set_languages(ALICE, "fr", &many[..MAX_LANGUAGE_COUNTRIES])
        .await
        .unwrap();
}

#[tokio::test]
async fn a_language_is_opened_beside_the_ones_there_are() {
    let pages = command().await;
    // No main language yet: nothing to open one beside.
    let opened = pages.open_language(ALICE, "en").await;
    assert!(
        matches!(opened, Err(PageError::InvalidLanguage)),
        "{opened:?}"
    );
    pages
        .set_languages(ALICE, "fr", &codes(&["de"]))
        .await
        .unwrap();
    for language in ["en", "en-gb", "en", "fr"] {
        pages.open_language(ALICE, language).await.unwrap();
    }
    assert_eq!(
        pages.languages().await.unwrap(),
        Some(ShopLanguages {
            main: "fr".to_owned(),
            others: codes(&["en", "de"]),
            countries: codes(&["en-gb"]),
        })
    );
}

#[tokio::test]
async fn languages_opened_at_once_are_all_there() {
    let pages = command().await;
    pages.set_languages(ALICE, "fr", &[]).await.unwrap();
    let (en, de, es) = tokio::join!(
        pages.open_language(ALICE, "en"),
        pages.open_language(ALICE, "de"),
        pages.open_language(ALICE, "es"),
    );
    en.unwrap();
    de.unwrap();
    es.unwrap();
    let mut others = pages.languages().await.unwrap().unwrap().others;
    others.sort();
    assert_eq!(others, codes(&["de", "en", "es"]));
}
