use evento::Evento;
use timada_google::aggregator::{MerchantCountries, MerchantProductCountries, MerchantProductRow};
use timada_google::{
    ACCESS_MERCHANT_CENTER, Connect, MERCHANT_ACCEPTED, MERCHANT_PENDING, MerchantAccount,
    MerchantReport,
};
use timada_orders::NewShippingMethod;
use timada_tenancy::CreateTenant;

use super::super::{State, blocking};
use super::*;

/// No source of rates: every country here pays in the shop's currency.
const NO_RATES: timada_invoicing::rates::RateTable = timada_invoicing::rates::RateTable::new();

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
    // Germany's hold the payment; the Netherlands' takes it at once, and
    // says so; cash on delivery is the one Italy is not offered.
    assert!(
        expected_payments("DE")
            .iter()
            .all(|method| OFFERED.contains(method))
    );
    assert!(!OFFERED.contains(&"iDEAL"));
    assert!(taken_at_once(expected_payments("DE")).is_empty());
    assert_eq!(
        taken_at_once(expected_payments("NL")),
        " iDEAL cannot hold a payment: the money is taken when the shopper pays, and refunded if the order cannot be filled."
    );
    assert!(
        taken_at_once(expected_payments("CH")).starts_with(
            " TWINT (which needs prices in Swiss francs and Stripe's approval) cannot"
        )
    );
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

    let germany = country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap();
    assert_eq!(germany.country, "DE");
    assert_eq!(germany.language, None);
    let keys: Vec<&str> = germany.steps.iter().map(|step| step.key).collect();
    assert_eq!(
        keys,
        vec![
            "study",
            "country_name",
            "language",
            "products_translated",
            "categories_translated",
            "pages_translated",
            "mails_language",
            "shipping",
            "currency",
            "margins",
            "country_payments",
            "country_vat",
            "country_legal",
            "country_feed",
            "market_check",
            "campaign_prepared",
            "campaign_live",
        ]
    );
    for key in keys
        .iter()
        .filter(|key| !["currency", "country_name"].contains(key))
    {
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
    // Nothing ties « Acme » anywhere, and it has no storefront yet.
    let named = state(&germany, "country_name");
    assert_eq!(named.state, State::Done);
    assert!(!named.confirms && !named.before_ads);
    assert_eq!(
        named.detail,
        "Nothing in « Acme » ties the shop to another country or language: no small word of a language Germany does not read, no country named, no ending of another country. timada reads lists of words, not what a name means there."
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
            "Every product leaves something when it is sold there",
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
    let germany = country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap();
    assert_eq!(
        state(&germany, "language").detail,
        "Germany reads German; the storefront is read in French."
    );
    // Belgium reads French too: nothing to translate there.
    let belgium = country_path(&store, (&db, &NO_RATES), &tenant, "BE")
        .await
        .unwrap();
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
    let germany = country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap();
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
    // The mails follow the storefront's languages while the shop picked
    // none of its own: German's shoppers are mailed in German.
    assert_eq!(state(&germany, "mails_language").state, State::Done);
    // A list of the shop's own without German leaves its shoppers to the
    // default language, until German is ticked.
    let tenancy = timada_tenancy::Command(store.clone());
    tenancy
        .set_mail_languages(
            ALICE,
            &tenant.id,
            timada_tenancy::SetMailLanguages {
                default: "fr".to_owned(),
                others: Vec::new(),
            },
        )
        .await
        .unwrap();
    let tenant = tenancy.load_tenant(&tenant.id).await.unwrap().unwrap();
    let germany = country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap();
    assert_eq!(state(&germany, "mails_language").state, State::ToDo);
    assert_eq!(
        state(&germany, "mails_language").detail,
        "The shop does not mail in German: a shopper of Germany gets their sign-in code, their order's confirmation and their parcels' news in French. Tick German among the mails' languages."
    );
    tenancy
        .set_mail_languages(
            ALICE,
            &tenant.id,
            timada_tenancy::SetMailLanguages {
                default: "fr".to_owned(),
                others: vec!["de".to_owned()],
            },
        )
        .await
        .unwrap();
    let tenant = tenancy.load_tenant(&tenant.id).await.unwrap().unwrap();
    let germany = country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap();
    assert_eq!(state(&germany, "mails_language").state, State::Done);
    assert_eq!(
        state(&germany, "mails_language").detail,
        "The shop's mails go out in German."
    );
    // A word on what timada can tell is missing changes nothing; one it
    // cannot check is kept, for Germany alone.
    let launches = timada_launch::Command::new(store.clone(), &tenant.id);
    assert_eq!(state(&germany, STEP_COUNTRY_VAT).state, State::ToDo);
    launches
        .confirm_country_step(ALICE, "DE", STEP_COUNTRY_VAT, true)
        .await
        .unwrap();
    let germany = country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap();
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
    let kingdom = country_path(&store, (&db, &NO_RATES), &tenant, "GB")
        .await
        .unwrap();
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

/// The VAT step of a country in the EU says what the company's Import
/// One-Stop Shop number covers, and what the other goods follow (#1093):
/// with the One-Stop Shop too it holds by itself, without it the merchant
/// still answers for the threshold of the goods sent from inside the EU.
#[tokio::test]
async fn the_vat_step_says_what_the_import_one_stop_shop_covers() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso);
    let tenancy = timada_tenancy::Command(store.clone());
    let tenant = tenancy
        .create_tenant(CreateTenant {
            name: "Acme".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap();
    let identity = |oss_registered: bool| timada_tenancy::LegalIdentity {
        legal_name: "Acme SAS".into(),
        legal_form: "SAS".into(),
        siret: "12002701600092".into(),
        line1: "1 rue de la Paix".into(),
        postal_code: "75002".into(),
        city: "Paris".into(),
        country: "FR".into(),
        contact_email: "shop@example.org".into(),
        vat_number: Some("FR85120027016".into()),
        oss_registered,
        ..Default::default()
    };
    let company = tenancy
        .create_company(ALICE, identity(false))
        .await
        .unwrap();
    tenancy
        .link_tenant(ALICE, &company.id, &tenant.id, None)
        .await
        .unwrap();
    let vat = |country: &'static str| {
        let (store, db, tenant_id) = (store.clone(), db.clone(), tenant.id.clone());
        async move {
            let tenant = timada_tenancy::Command(store.clone())
                .load_tenant(&tenant_id)
                .await
                .unwrap()
                .unwrap();
            let path = country_path(&store, (&db, &NO_RATES), &tenant, country)
                .await
                .unwrap();
            path.steps
                .iter()
                .find(|step| step.key == STEP_COUNTRY_VAT)
                .unwrap()
                .clone()
        }
    };

    // Without the number: the threshold alone, as before.
    let before = vat("DE").await;
    assert_eq!(before.state, State::NotChecked);
    assert!(
        before
            .detail
            .starts_with("The company is not registered with the One-Stop Shop: a sale to Germany"),
        "{}",
        before.detail
    );
    assert!(!before.detail.contains("Import One-Stop Shop"));

    // With it: what it covers first, then what the other goods follow,
    // which is still the merchant's to answer for.
    tenancy
        .set_company_ioss(ALICE, &company.id, Some("IM2501234567"))
        .await
        .unwrap();
    let with = vat("DE").await;
    assert_eq!(with.state, State::NotChecked);
    for text in [
        "registered with the Import One-Stop Shop (IM2501234567)",
        "goods sent to Germany from outside the EU",
        "the shop's own goods marked as sent from outside it",
        "carry Germany's VAT in a parcel of them worth 150 € or less",
        "A dearer parcel carries none",
        "The other goods are not under that scheme",
        "or that the shop sends Germany nothing from inside the EU",
    ] {
        assert!(with.detail.contains(text), "{text}: {}", with.detail);
    }
    // Outside the EU the number says nothing.
    assert!(!vat("US").await.detail.contains("Import One-Stop Shop"));
    assert!(!vat("GB").await.detail.contains("Import One-Stop Shop"));

    // With the One-Stop Shop too, every sale there is settled.
    tenancy
        .set_company_identity(ALICE, &company.id, identity(true))
        .await
        .unwrap();
    let both = vat("DE").await;
    assert_eq!(both.state, State::Done);
    for text in [
        "registered with the Import One-Stop Shop (IM2501234567)",
        "The other goods follow the One-Stop Shop",
    ] {
        assert!(both.detail.contains(text), "{text}: {}", both.detail);
    }
}

/// The feed step reads where Merchant Center has the products in the
/// country itself: what France accepts says nothing of Germany.
/// A country's path reads what a sale leaves there (#1114): a product
/// that earns at home and loses money once the country's own costs are
/// paid holds the country's ads back, and the shop's own path says
/// nothing of it.
#[tokio::test]
async fn a_product_sold_at_a_loss_in_the_country_holds_its_ads_back() {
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
    let catalog = timada_catalog::Command::new(store.clone(), &tenant.id);
    let margins = async || {
        timada_catalog::read_model_subscription::<Evento>(db.clone())
            .run_once(&store)
            .await
            .unwrap();
        country_path(&store, (&db, &NO_RATES), &tenant, "DE")
            .await
            .unwrap()
            .steps
            .into_iter()
            .find(|step| step.key == "margins")
            .unwrap()
    };
    let nothing = margins().await;
    assert_eq!(nothing.state, State::ToDo);
    assert_eq!(nothing.detail, "No product is on sale in Germany.");
    assert!(nothing.before_ads);

    // A mug sold 20.00 that costs 8.00, and 4.00 to send.
    let mug = catalog
        .create_product(
            ALICE,
            timada_catalog::CreateProduct {
                name: "Blue Mug".into(),
                slug: None,
            },
        )
        .await
        .unwrap();
    catalog
        .price_product(ALICE, &mug.id, 2_000, "EUR")
        .await
        .unwrap();
    catalog.publish_product(ALICE, &mug.id).await.unwrap();
    let unknown = margins().await;
    assert_eq!(unknown.state, State::ToDo);
    assert_eq!(
        unknown.detail,
        "The cost is not known of: Blue Mug. Without it there is no break-even."
    );
    catalog.set_cost(ALICE, &mug.id, Some(800)).await.unwrap();
    catalog
        .set_sale_costs(
            ALICE,
            timada_catalog::ShopCosts {
                currency: "EUR".to_owned(),
                shipping_cents: 400,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let earns = margins().await;
    assert_eq!(earns.state, State::Done, "{}", earns.detail);
    assert_eq!(
        earns.detail,
        "Every product on sale in Germany leaves something once its costs there are paid."
    );

    // Sending a parcel to Germany costs 15.00: the mug loses money there.
    catalog
        .set_country_costs(
            ALICE,
            "DE",
            timada_catalog::CountryCosts {
                shipping_cents: Some(1_500),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let loses = margins().await;
    assert_eq!(loses.state, State::ToDo);
    assert_eq!(loses.detail, "Sold at a loss in Germany: Blue Mug.");
    // Another country still pays the shop's usual.
    let belgium = country_path(&store, (&db, &NO_RATES), &tenant, "BE")
        .await
        .unwrap();
    let there = belgium
        .steps
        .iter()
        .find(|step| step.key == "margins")
        .unwrap();
    assert_eq!(there.state, State::Done, "{}", there.detail);
}

#[tokio::test]
async fn the_feed_step_holds_once_the_country_accepts_every_product() {
    const ACCOUNT: &str = "5550001";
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
    timada_pages::Command::new(store.clone(), &tenant.id)
        .set_languages(ALICE, "fr", &["de".to_owned()])
        .await
        .unwrap();
    timada_orders::Command::new(store.clone(), &tenant.id)
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Paket".to_owned(),
                price_cents: 690,
                currency: "EUR".to_owned(),
                countries: vec!["DE".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let feed = async || {
        timada_google::read_model_subscription::<Evento>(db.clone())
            .run_once(&store)
            .await
            .unwrap();
        country_path(&store, (&db, &NO_RATES), &tenant, "DE")
            .await
            .unwrap()
            .steps
            .into_iter()
            .find(|step| step.key == "country_feed")
            .unwrap()
    };
    assert_eq!(feed().await.detail, "Merchant Center is not connected.");

    let google = timada_google::Command(store.clone());
    google
        .connect(
            ALICE,
            &tenant.id,
            Connect {
                refresh_token_sealed: b"sealed".to_vec(),
                account: "alice@example.com".to_owned(),
                accesses: vec![ACCESS_MERCHANT_CENTER.to_owned()],
            },
        )
        .await
        .unwrap();
    google
        .choose_merchant_account(
            ALICE,
            &tenant.id,
            MerchantAccount {
                account_id: ACCOUNT.to_owned(),
                name: "Acme".to_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(feed().await.detail, "Merchant Center was not read yet.");

    let listed = |countries: &[&str]| MerchantCountries {
        accepted: countries
            .iter()
            .map(|country| (*country).to_owned())
            .collect(),
        ..MerchantCountries::default()
    };
    let read = |ads: &str, tree: MerchantCountries, post: MerchantCountries| {
        let product = |item_id: &str, ads: &str| MerchantProductRow {
            item_id: item_id.to_owned(),
            ads: ads.to_owned(),
            listings: MERCHANT_ACCEPTED.to_owned(),
            issues: Vec::new(),
        };
        let countries = |item_id: &str, ads: MerchantCountries| MerchantProductCountries {
            item_id: item_id.to_owned(),
            ads,
            listings: listed(&["FR"]),
        };
        MerchantReport {
            products: vec![product("01TREE", ads), product("01POST", MERCHANT_ACCEPTED)],
            countries: vec![countries("01TREE", tree), countries("01POST", post)],
            account_issues: Vec::new(),
        }
    };
    // France takes both; Germany is sent nothing.
    google
        .record_merchant_read(
            "timada-dashboard",
            &tenant.id,
            ACCOUNT,
            read(MERCHANT_ACCEPTED, listed(&["FR"]), listed(&["FR"])),
        )
        .await
        .unwrap();
    let step = feed().await;
    assert_eq!(step.state, State::ToDo);
    assert!(!step.confirms);
    assert_eq!(
        step.detail,
        "Merchant Center lists no product for Germany. Add the feed « de-de » (on the Shopping feed's page) for Germany in German in Merchant Center."
    );
    // A member's word, from before the read told the countries apart, is
    // not taken any more.
    assert!(
        timada_launch::Command::new(store.clone(), &tenant.id)
            .confirm_country_step(ALICE, "DE", "country_feed", true)
            .await
            .is_err()
    );

    // Germany's feed is added: one product is still looked at there, the
    // other is not sent yet.
    let mut tree = listed(&["FR"]);
    tree.pending.push("DE".to_owned());
    google
        .record_merchant_read(
            "timada-dashboard",
            &tenant.id,
            ACCOUNT,
            read(MERCHANT_PENDING, tree, listed(&["FR"])),
        )
        .await
        .unwrap();
    assert_eq!(
        feed().await.detail,
        "For Germany: 0 refused, 1 still looked at, 1 not sent there. Add the feed « de-de » (on the Shopping feed's page) for Germany in German in Merchant Center."
    );

    // Germany takes both.
    google
        .record_merchant_read(
            "timada-dashboard",
            &tenant.id,
            ACCOUNT,
            read(
                MERCHANT_ACCEPTED,
                listed(&["FR", "DE"]),
                listed(&["FR", "DE"]),
            ),
        )
        .await
        .unwrap();
    let step = feed().await;
    assert_eq!(step.state, State::Done);
    assert_eq!(
        step.detail,
        "Every product is accepted for Shopping ads in Germany."
    );
}

/// The name step reads the shop's name and its storefront's address as the
/// country does, holds nothing back, and is done once a member says they
/// stay: a word that is the country's, and says nothing once nothing is
/// found.
#[tokio::test]
async fn a_name_tied_elsewhere_is_told_and_a_member_may_keep_it() {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso.clone());
    let store = Evento::new(turso);
    let tenancy = timada_tenancy::Command(store.clone());
    let tenant = tenancy
        .create_tenant(CreateTenant {
            name: "Chez Lulu".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap();
    timada_pages::Command::new(store.clone(), &tenant.id)
        .set_languages(ALICE, "fr", &["de".to_owned()])
        .await
        .unwrap();
    timada_orders::Command::new(store.clone(), &tenant.id)
        .set_storefront_address(ALICE, Some("https://chez-lulu.fr"))
        .await
        .unwrap();
    let named = |path: CountryPath| {
        path.steps
            .into_iter()
            .find(|step| step.key == STEP_COUNTRY_NAME)
            .unwrap()
    };

    let germany = country_path(&store, (&db, &NO_RATES), &tenant, "DE")
        .await
        .unwrap();
    assert!(!blocking(&germany.steps).contains(&"The shop's name and its address read well there"));
    let step = named(germany);
    assert_eq!(step.state, State::ToDo);
    assert!(step.confirms && !step.before_ads);
    assert_eq!(
        step.detail,
        "The name holds French words (« Chez »): Germany reads German. The storefront's address ends in .fr, the ending of France: search engines show such a site there before Germany, and a shopper in Germany reads a shop from abroad. Rename the shop or move its storefront before Germany knows it under this name, or say they stay as they are."
    );
    // Belgium reads French: the ending alone is told there.
    let belgium = named(
        country_path(&store, (&db, &NO_RATES), &tenant, "BE")
            .await
            .unwrap(),
    );
    assert_eq!(belgium.state, State::ToDo);
    assert!(
        belgium
            .detail
            .starts_with("The storefront's address ends in .fr")
    );

    // A member's word settles it, for Germany alone.
    let launches = timada_launch::Command::new(store.clone(), &tenant.id);
    launches
        .confirm_country_step(ALICE, "DE", STEP_COUNTRY_NAME, true)
        .await
        .unwrap();
    let step = named(
        country_path(&store, (&db, &NO_RATES), &tenant, "DE")
            .await
            .unwrap(),
    );
    assert_eq!(step.state, State::Done);
    assert_eq!(
        step.confirmed.as_ref().map(|(by, _)| by.as_str()),
        Some(ALICE)
    );
    assert!(
        step.detail
            .ends_with("A member said they stay as they are.")
    );
    assert!(step.detail.starts_with("The name holds French words"));
    let belgium = named(
        country_path(&store, (&db, &NO_RATES), &tenant, "BE")
            .await
            .unwrap(),
    );
    assert_eq!(belgium.state, State::ToDo);

    // Renamed and moved: nothing is found, and the word is not shown.
    let tenant_id = tenant.id.clone();
    tenancy
        .rename_tenant(ALICE, &tenant_id, "Lulu")
        .await
        .unwrap();
    timada_orders::Command::new(store.clone(), &tenant_id)
        .set_storefront_address(ALICE, Some("https://lulu.com"))
        .await
        .unwrap();
    let tenant = tenancy.load_tenant_any(&tenant_id).await.unwrap().unwrap();
    let step = named(
        country_path(&store, (&db, &NO_RATES), &tenant, "DE")
            .await
            .unwrap(),
    );
    assert_eq!(step.state, State::Done);
    assert!(!step.confirms);
    assert_eq!(step.confirmed, None);
    assert!(
        step.detail
            .starts_with("Nothing in « Lulu » or in lulu.com ties the shop")
    );
}

/// The payments step goes by what the shop's Stripe account had turned on
/// when it was last read (#1113): it names the expected method that is
/// missing and waits for a member's word, and holds by itself once
/// nothing is. Without a reading, or with one too old, it asks for one.
#[tokio::test]
async fn the_payments_step_reads_what_the_stripe_account_has_turned_on() {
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
    let orders = timada_orders::Command::new(store.clone(), &tenant.id);
    let step = async |country: &str| {
        country_path(&store, (&db, &NO_RATES), &tenant, country)
            .await
            .unwrap()
            .steps
            .into_iter()
            .find(|step| step.key == "country_payments")
            .unwrap()
    };
    let read = async |methods: &[&str], at: u64| {
        let methods: Vec<String> = methods.iter().map(|method| (*method).to_owned()).collect();
        orders
            .record_payment_offer(ALICE, &methods, at)
            .await
            .unwrap();
    };

    // A reading says nothing of a shop that takes no payments.
    read(&["card", "ideal"], crate::auth::now()).await;
    let dutch = step("NL").await;
    assert_eq!(dutch.state, State::ToDo);
    assert_eq!(dutch.detail, "The shop takes no payments yet.");
    orders
        .set_payment_method(
            ALICE,
            Some(timada_orders::PaymentSetup {
                provider: "stripe".to_owned(),
                publishable_key: "pk_test_1".to_owned(),
            }),
        )
        .await
        .unwrap();

    // iDEAL is on: the Netherlands hold by themselves, nobody's word asked.
    let dutch = step("NL").await;
    assert_eq!(dutch.state, State::Done, "{}", dutch.detail);
    assert!(!dutch.confirms);
    assert!(
        dutch
            .detail
            .contains(" expect iDEAL. The shop's Stripe account has them turned on, as read on "),
        "{}",
        dutch.detail
    );
    assert!(dutch.detail.contains("iDEAL cannot hold a payment"));
    assert!(dutch.before_ads);
    // Germany expects Klarna and PayPal, which are not: named, and a
    // member says whether Germany is worth it without.
    let german = step("DE").await;
    assert_eq!(german.state, State::NotChecked);
    assert!(german.confirms);
    assert!(
        german
            .detail
            .contains("Klarna, PayPal are not turned on in the shop's Stripe account, as read on "),
        "{}",
        german.detail
    );
    assert!(
        german
            .detail
            .ends_with("Say it holds only if Germany is worth advertising in without.")
    );
    // Italy pays on delivery too, which the checkout never offers.
    read(&["card", "paypal", "scalapay"], crate::auth::now() + 1).await;
    let italian = step("IT").await;
    assert_eq!(italian.state, State::NotChecked);
    assert!(
        italian
            .detail
            .contains("The shop's Stripe account has the others turned on, as read on ")
            && italian
                .detail
                .contains("but the checkout does not offer cash on delivery."),
        "{}",
        italian.detail
    );
    // Turned off since: the Netherlands wait for a word again.
    let dutch = step("NL").await;
    assert_eq!(dutch.state, State::NotChecked);
    assert!(
        dutch
            .detail
            .contains("iDEAL is not turned on in the shop's Stripe account, as read on "),
        "{}",
        dutch.detail
    );
    // A country nothing is known of is the member's to look at, as before.
    let french = step("FR").await;
    assert_eq!(french.state, State::NotChecked);
    assert!(
        french
            .detail
            .starts_with("The checkout offers the methods turned on"),
        "{}",
        french.detail
    );
}

/// A reading older than a month is not gone by: the step asks for another.
#[tokio::test]
async fn a_reading_of_the_stripe_account_stands_for_a_month() {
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
    let orders = timada_orders::Command::new(store.clone(), &tenant.id);
    orders
        .set_payment_method(
            ALICE,
            Some(timada_orders::PaymentSetup {
                provider: "stripe".to_owned(),
                publishable_key: "pk_test_1".to_owned(),
            }),
        )
        .await
        .unwrap();
    let step = async || {
        country_path(&store, (&db, &NO_RATES), &tenant, "NL")
            .await
            .unwrap()
            .steps
            .into_iter()
            .find(|step| step.key == "country_payments")
            .unwrap()
    };
    // Never read: the member looks, and is told where to have it read.
    let unread = step().await;
    assert_eq!(unread.state, State::NotChecked);
    assert!(
        unread
            .detail
            .ends_with("The shop's Stripe account was not read lately: read it under Payments, and this step says which of them is turned on."),
        "{}",
        unread.detail
    );
    // Read: what the reading holds is what the pure reckoning goes by.
    orders
        .record_payment_offer(ALICE, &["card".to_owned(), "ideal".to_owned()], 0)
        .await
        .unwrap();
    assert_eq!(step().await.state, State::Done);
    let read = orders.load_payment_offer().await.unwrap().unwrap();
    let month = crate::payments::offer::OFFER_STANDS_SECS;
    assert!(crate::payments::offer::stands(&read, read.read_at + month));
    assert!(!crate::payments::offer::stands(
        &read,
        read.read_at + month + 1
    ));
}
