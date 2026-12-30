use super::*;

const SHOP: &str = "shop-1";
const ACCOUNT: &str = "5550001";

/// The read models of a shop that sells a mug in two combinations and a
/// spoon as it is, prices Great Britain apart in pounds, and whose last
/// read of Merchant Center lists `listed` for Great Britain (each item
/// with where it stands for Shopping ads) beside everything for France.
async fn shop(listed: &[(&str, &str)]) -> Db {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso);
    for (id, name) in [("01MUG", "Mug"), ("01SPOON", "Spoon")] {
        db.execute(
            "INSERT INTO catalog_products (tenant_id, id, slug, name, status, created_by,
                created_at, updated_at, image_count, variant_count, tax_category,
                slug_search, name_search)
             VALUES (?1, ?2, ?2, ?3, 'published', 'alice', 0, 0, 0, 0, 'standard', ?2, ?3)",
            (SHOP, id, name),
        )
        .await
        .unwrap();
    }
    for (position, id) in ["01MUGBLUE", "01MUGRED"].into_iter().enumerate() {
        db.execute(
            "INSERT INTO catalog_variants (tenant_id, product_id, id, position, amount_cents,
                currency, on_sale)
             VALUES (?1, '01MUG', ?2, ?3, 1200, 'EUR', 1)",
            (SHOP, id, position as i64),
        )
        .await
        .unwrap();
    }
    db.execute(
        "INSERT INTO catalog_markets (tenant_id, country, currency, multiplier_bps, ending,
            position)
         VALUES (?1, 'GB', 'GBP', 10000, '', 0)",
        (SHOP,),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO google_merchant_feeds (tenant_id, account_id, read_at, more, by_country)
         VALUES (?1, ?2, 1000, 0, 1)",
        (SHOP, ACCOUNT),
    )
    .await
    .unwrap();
    for (rank, item) in ["01MUGBLUE", "01MUGRED", "01SPOON"].into_iter().enumerate() {
        db.execute(
            "INSERT INTO google_merchant_products (tenant_id, account_id, item_id, rank, ads,
                listings)
             VALUES (?1, ?2, ?3, ?4, 'accepted', 'accepted')",
            (SHOP, ACCOUNT, item, rank as i64),
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO google_merchant_country_products (tenant_id, account_id, country,
                item_id, rank, ads, listings)
             VALUES (?1, ?2, 'FR', ?3, ?4, 'accepted', 'accepted')",
            (SHOP, ACCOUNT, item, rank as i64),
        )
        .await
        .unwrap();
    }
    for country in ["FR", "GB"] {
        db.execute(
            "INSERT INTO google_merchant_countries (tenant_id, account_id, country, more_ads,
                more_listings)
             VALUES (?1, ?2, ?3, 0, 0)",
            (SHOP, ACCOUNT, country),
        )
        .await
        .unwrap();
    }
    for (rank, (item, ads)) in listed.iter().enumerate() {
        db.execute(
            "INSERT INTO google_merchant_country_products (tenant_id, account_id, country,
                item_id, rank, ads, listings)
             VALUES (?1, ?2, 'GB', ?3, ?4, ?5, 'accepted')",
            (SHOP, ACCOUNT, *item, rank as i64, *ads),
        )
        .await
        .unwrap();
    }
    db
}

/// What `product` costs in Great Britain: a price a combination (or the
/// product itself for `None`).
async fn priced(db: &Db, product: &str, combinations: &[Option<&str>]) {
    let amounts: Vec<timada_catalog::CountryAmount> = combinations
        .iter()
        .map(|variant_id| timada_catalog::CountryAmount {
            variant_id: variant_id.map(str::to_owned),
            amount_cents: 1_000,
            compare_at_cents: None,
        })
        .collect();
    db.execute(
        "INSERT INTO catalog_country_prices (tenant_id, product_id, country, currency,
            amounts_json)
         VALUES (?1, ?2, 'GB', 'GBP', ?3)",
        (SHOP, product, serde_json::to_string(&amounts).unwrap()),
    )
    .await
    .unwrap();
}

/// The red mug has no price in Great Britain (its supplier does not quote
/// it there): the country's feed leaves it out, and Merchant Center holds
/// it through France's. It is not « not sent there », and the country's
/// campaign does not wait for it.
#[tokio::test]
async fn a_combination_without_a_price_in_a_country_is_not_missing_there() {
    let db = shop(&[("01MUGBLUE", "accepted"), ("01SPOON", "accepted")]).await;
    priced(&db, "01MUG", &[Some("01MUGBLUE")]).await;
    priced(&db, "01SPOON", &[None]).await;

    // Counted off the account alone, it is missing.
    let raw = timada_google::merchant_standing(&db, SHOP, ACCOUNT, Some("GB"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(raw.ads.absent, 1);
    assert!(!raw.all_accepted_for_ads());

    let there = standing(&db, SHOP, ACCOUNT, Some("GB"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((there.ads.accepted, there.ads.absent), (2, 0));
    assert_eq!(there.listings.absent, 0);
    assert_eq!(there.not_on_sale, 1);
    assert!(there.all_accepted_for_ads());
    // France, and the countries together, read as before.
    for country in [Some("FR"), None] {
        let standing = standing(&db, SHOP, ACCOUNT, country)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((standing.ads.accepted, standing.not_on_sale), (3, 0));
    }
}

/// What the country's feed lists and Merchant Center does not have is
/// still missing: the spoon has a price in Great Britain and is not
/// listed there.
#[tokio::test]
async fn a_product_on_sale_there_that_is_not_listed_is_still_missing() {
    let db = shop(&[("01MUGBLUE", "accepted")]).await;
    priced(&db, "01MUG", &[Some("01MUGBLUE")]).await;
    priced(&db, "01SPOON", &[None]).await;
    let there = standing(&db, SHOP, ACCOUNT, Some("GB"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((there.ads.absent, there.not_on_sale), (1, 1));
    assert!(!there.all_accepted_for_ads());
}

/// A refusal in the country still holds its campaign back, and a country
/// with nothing on sale has no feed to accept.
#[tokio::test]
async fn a_refusal_there_and_an_empty_feed_still_hold_back() {
    let db = shop(&[("01MUGBLUE", "refused")]).await;
    priced(&db, "01MUG", &[Some("01MUGBLUE")]).await;
    let refused = standing(&db, SHOP, ACCOUNT, Some("GB"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((refused.ads.refused, refused.ads.absent), (1, 0));
    assert!(!refused.all_accepted_for_ads());

    // Nothing has a price there: nothing is missing, and nothing is
    // accepted either.
    let db = shop(&[]).await;
    let empty = standing(&db, SHOP, ACCOUNT, Some("GB"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((empty.ads.absent, empty.not_on_sale), (0, 3));
    assert!(!empty.all_accepted_for_ads());
}
