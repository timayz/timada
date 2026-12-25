use evento::Evento;
use timada_orders::NewShippingMethod;
use timada_tenancy::CreateTenant;

use super::super::{State, blocking};
use super::*;

const ALICE: &str = "user-alice";

#[test]
fn a_country_is_shown_in_the_first_of_its_languages_the_shop_has() {
    let others = |others: &[&str]| -> Vec<String> { others.iter().map(|o| (*o).into()).collect() };
    assert_eq!(
        shown_in("DE", "fr", &others(&["de"])).as_deref(),
        Some("de")
    );
    assert_eq!(shown_in("DE", "fr", &others(&["en"])), None);
    // Belgium reads Dutch first: a shop that has both shows it Dutch.
    assert_eq!(shown_in("BE", "fr", &others(&[])).as_deref(), Some("fr"));
    assert_eq!(
        shown_in("BE", "fr", &others(&["nl"])).as_deref(),
        Some("nl")
    );
    // A country nothing is known of is shown the main language.
    assert_eq!(
        shown_in("ZZ", "fr", &others(&["de"])).as_deref(),
        Some("fr")
    );
}

#[test]
fn what_a_country_expects_to_pay_with_is_told_apart_from_what_is_offered() {
    assert_eq!(expected_payments("NL"), ["iDEAL"]);
    assert!(expected_payments("FR").is_empty());
    // Germany's are offered, the Netherlands' is not.
    assert!(
        expected_payments("DE")
            .iter()
            .all(|method| OFFERED.contains(method))
    );
    assert!(!OFFERED.contains(&"iDEAL"));
}

#[tokio::test]
async fn a_country_reads_its_own_path_and_keeps_its_own_words() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso);
    let tenant = timada_tenancy::Command(store.clone())
        .create_tenant(CreateTenant {
            name: "Acme".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap();
    let state = |path: &CountryPath, key: &str| {
        path.steps
            .iter()
            .find(|step| step.key == key)
            .unwrap_or_else(|| panic!("no step {key}"))
            .clone()
    };
    // Nothing names a country yet.
    assert!(countries(&store, &db, &tenant.id).await.unwrap().is_empty());

    let germany = country_path(&store, &db, &tenant, "DE").await.unwrap();
    assert_eq!(germany.country, "DE");
    assert_eq!(germany.language, None);
    let keys: Vec<&str> = germany.steps.iter().map(|step| step.key).collect();
    assert_eq!(
        keys,
        vec![
            "study",
            "language",
            "products_translated",
            "categories_translated",
            "pages_translated",
            "shipping",
            "currency",
            "country_payments",
            "country_vat",
            "country_legal",
            "country_feed",
            "market_check",
            "campaign_prepared",
            "campaign_live",
        ]
    );
    for key in keys.iter().filter(|key| **key != "currency") {
        assert_eq!(state(&germany, key).state, State::ToDo, "{key}");
    }
    assert_eq!(
        state(&germany, "study").detail,
        "No study of Germany is linked to the shop: make the shop's study again for Germany, and link it."
    );
    assert_eq!(
        state(&germany, "language").detail,
        "The shop has not said which languages its storefront is read in."
    );
    assert_eq!(
        state(&germany, "shipping").detail,
        "No shipping method names Germany."
    );
    // Nothing is priced yet: nothing is priced in another currency.
    assert_eq!(state(&germany, "currency").state, State::Done);
    assert_eq!(
        blocking(&germany.steps),
        vec![
            "The storefront speaks the country's language",
            "Every product is translated",
            "Every category is translated",
            "A shipping method names the country",
            "Shoppers there are offered the payment methods they expect",
            "The VAT of a sale there is settled",
            "The legal pages and the return terms read in the language",
            "Merchant Center holds the country's feed and accepts it",
            "The market answers as a shopper there finds it",
        ]
    );

    // The storefront read in French only: Germany reads German.
    let pages = timada_pages::Command::new(store.clone(), &tenant.id);
    pages.set_languages(ALICE, "fr", &[]).await.unwrap();
    let germany = country_path(&store, &db, &tenant, "DE").await.unwrap();
    assert_eq!(
        state(&germany, "language").detail,
        "Germany reads German; the storefront is read in French."
    );
    // Belgium reads French too: nothing to translate there.
    let belgium = country_path(&store, &db, &tenant, "BE").await.unwrap();
    assert_eq!(belgium.language.as_deref(), Some("fr"));
    for key in [
        "language",
        "products_translated",
        "categories_translated",
        "pages_translated",
    ] {
        assert_eq!(state(&belgium, key).state, State::Done, "{key}");
    }
    assert_eq!(
        state(&belgium, "products_translated").detail,
        "Belgium reads the shop's main language."
    );

    // German added, and a method that names Germany: an empty catalog has
    // nothing left to translate, and the country is listed.
    pages
        .set_languages(ALICE, "fr", &["de".to_owned()])
        .await
        .unwrap();
    let orders = timada_orders::Command::new(store.clone(), &tenant.id);
    orders
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Paket".to_owned(),
                price_cents: 690,
                currency: "EUR".to_owned(),
                countries: vec!["DE".to_owned()],
                free_above_cents: Some(5_000),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        countries(&store, &db, &tenant.id).await.unwrap(),
        vec!["DE"]
    );
    let germany = country_path(&store, &db, &tenant, "DE").await.unwrap();
    assert_eq!(germany.language.as_deref(), Some("de"));
    assert_eq!(
        state(&germany, "language").detail,
        "Germany is shown the storefront in German."
    );
    for key in [
        "products_translated",
        "categories_translated",
        "pages_translated",
        "shipping",
    ] {
        assert_eq!(state(&germany, key).state, State::Done, "{key}");
    }
    assert_eq!(
        state(&germany, "shipping").detail,
        "« Paket »: 6.90 €, free from 50.00 €."
    );
    // A word on what timada can tell is missing changes nothing; one it
    // cannot check is kept, for Germany alone.
    let launches = timada_launch::Command::new(store.clone(), &tenant.id);
    assert_eq!(state(&germany, STEP_COUNTRY_VAT).state, State::ToDo);
    launches
        .confirm_country_step(ALICE, "DE", STEP_COUNTRY_VAT, true)
        .await
        .unwrap();
    let germany = country_path(&store, &db, &tenant, "DE").await.unwrap();
    let vat = state(&germany, STEP_COUNTRY_VAT);
    assert_eq!(vat.state, State::ToDo);
    assert_eq!(
        vat.detail,
        "The shop has no company with its legal identity."
    );

    // A method priced in euros for the United Kingdom is told.
    orders
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Parcel".to_owned(),
                price_cents: 990,
                currency: "EUR".to_owned(),
                countries: vec!["GB".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let kingdom = country_path(&store, &db, &tenant, "GB").await.unwrap();
    let currency = state(&kingdom, "currency");
    assert_eq!(currency.state, State::ToDo);
    assert!(!currency.before_ads);
    assert_eq!(
        currency.detail,
        "United Kingdom of Great Britain and Northern Ireland pays in GBP: « Parcel » is priced in EUR."
    );
    assert_eq!(
        countries(&store, &db, &tenant.id).await.unwrap(),
        vec!["DE", "GB"]
    );
}
