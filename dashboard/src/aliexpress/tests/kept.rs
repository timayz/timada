//! What a read of the supplier kept of a product for a country (its cost
//! delivered there, how long that takes) is forgotten once nothing reads
//! it there any more (#1104).

use std::collections::BTreeSet;

use timada_catalog::{CountryCosts, Market, PriceEnding, SAME_PRICE_BPS, ShopCosts};
use timada_tenancy::ConfigureAliexpress;

use super::*;

fn euros(country: &str) -> Market {
    Market {
        country: country.into(),
        currency: "EUR".into(),
        multiplier_bps: SAME_PRICE_BPS,
        ending: PriceEnding::Cent,
    }
}

/// The saga that forgets, caught up, after the read models it asks.
async fn settle(shop: &Shop) {
    timada_catalog::read_model_subscription::<Evento>(shop.db.clone())
        .run_once(&shop.store)
        .await
        .unwrap();
    crate::country_reads::subscription::<Evento>(shop.store.clone(), shop.db.clone())
        .run_once(&shop.store)
        .await
        .unwrap();
}

/// A shop that prices Switzerland apart, its product read for it: whether
/// the supplier's cost and days are kept for Switzerland.
struct Kept {
    shop: Shop,
    catalog: timada_catalog::Command<Evento>,
}

impl Kept {
    async fn new() -> Self {
        let shop = Shop::charging(300, 200).await;
        let synced = shop.sync(SyncMode::Asked { by: ALICE }).await;
        assert!(matches!(synced, SyncResult::Synced { .. }), "{synced:?}");
        let catalog = timada_catalog::Command::new(shop.store.clone(), &shop.tenant.id);
        catalog.open_market(ALICE, euros("CH")).await.unwrap();
        let kept = Self { shop, catalog };
        kept.read().await;
        assert_eq!(kept.there("CH").await, (true, true));
        kept
    }

    /// Reads the product for the countries the shop reads apart, as it is
    /// set up now.
    async fn read(&self) {
        let shop = &self.shop;
        let tenant = timada_tenancy::Command(shop.store.clone())
            .load_tenant(&shop.tenant.id)
            .await
            .unwrap()
            .unwrap();
        let company = shop
            .aliexpress
            .company_of(&shop.store, &tenant)
            .await
            .unwrap()
            .unwrap();
        shop.aliexpress
            .read_countries(&shop.store, &tenant, &company, &shop.link_id, false)
            .await
            .unwrap();
    }

    /// Whether the supplier's cost, and its days, are kept for `country`.
    async fn there(&self, country: &str) -> (bool, bool) {
        let product = &self.shop.product_id;
        (
            self.catalog
                .load_supplier_costs(product, country)
                .await
                .unwrap()
                .is_some(),
            self.catalog
                .load_country_delivery_days(product, country)
                .await
                .unwrap()
                .is_some(),
        )
    }
}

/// The merchant stops following the supplier: the product's own cost and
/// delivery time count in Switzerland again.
#[tokio::test]
async fn a_link_that_ends_forgets_what_was_read_for_each_country() {
    let kept = Kept::new().await;
    let shop = &kept.shop;
    let own = kept
        .catalog
        .load_product_costs(&shop.product_id)
        .await
        .unwrap();
    assert_ne!(
        kept.catalog
            .load_product_costs_in(&shop.product_id, "CH")
            .await
            .unwrap(),
        own
    );
    shop.links().unlink(ALICE, &shop.link_id).await.unwrap();
    settle(shop).await;
    assert_eq!(kept.there("CH").await, (false, false));
    assert_eq!(
        kept.catalog
            .load_product_costs_in(&shop.product_id, "CH")
            .await
            .unwrap(),
        own
    );
}

/// A product archived is read by nobody: nothing stays of it by country.
#[tokio::test]
async fn an_archived_product_forgets_what_was_read_for_each_country() {
    let kept = Kept::new().await;
    kept.catalog
        .archive_product(ALICE, &kept.shop.product_id)
        .await
        .unwrap();
    settle(&kept.shop).await;
    assert_eq!(kept.there("CH").await, (false, false));
    // And a read that still comes for its link keeps nothing again.
    kept.read().await;
    assert_eq!(kept.there("CH").await, (false, false));
}

/// A country leaves the ones read apart once it is neither priced apart
/// nor says its costs: while one of the two holds, what was read stays.
#[tokio::test]
async fn a_country_no_longer_read_apart_forgets_what_was_read_for_it() {
    let kept = Kept::new().await;
    let shop = &kept.shop;
    kept.catalog
        .set_sale_costs(
            ALICE,
            ShopCosts {
                currency: "EUR".into(),
                shipping_cents: 100,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let dearer = CountryCosts {
        shipping_cents: Some(250),
        ..Default::default()
    };
    kept.catalog
        .set_country_costs(ALICE, "CH", dearer)
        .await
        .unwrap();

    // No longer priced apart, it still says its costs: still read.
    kept.catalog.close_market(ALICE, "CH").await.unwrap();
    settle(shop).await;
    assert_eq!(kept.there("CH").await, (true, true));

    // Its costs forgotten too: nobody reads it any more.
    kept.catalog
        .set_country_costs(ALICE, "CH", CountryCosts::default())
        .await
        .unwrap();
    settle(shop).await;
    assert_eq!(kept.there("CH").await, (false, false));
}

/// What the saga did not see is caught by the next read of the product:
/// here a shop that comes to buy for the country it read apart.
#[tokio::test]
async fn a_read_forgets_what_is_kept_for_a_country_it_no_longer_reads() {
    let kept = Kept::new().await;
    let shop = &kept.shop;
    timada_tenancy::Command(shop.store.clone())
        .configure_aliexpress(
            ALICE,
            &shop.tenant.id,
            ConfigureAliexpress {
                ship_to_country: "CH".into(),
                currency: "EUR".into(),
                language: "fr".into(),
                pricing: shop.tenant.aliexpress_pricing.clone(),
                price_tolerance_bps: 0,
                duty_paid: false,
            },
        )
        .await
        .unwrap();
    let tenant = timada_tenancy::Command(shop.store.clone())
        .load_tenant(&shop.tenant.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        crate::country_reads::read_apart(&shop.store, &tenant)
            .await
            .unwrap(),
        BTreeSet::new()
    );
    timada_catalog::read_model_subscription::<Evento>(shop.db.clone())
        .run_once(&shop.store)
        .await
        .unwrap();
    let forgotten =
        crate::country_reads::forget_after_read(&shop.store, &shop.db, &tenant, &shop.product_id)
            .await
            .unwrap();
    assert_eq!(forgotten, 1);
    assert_eq!(kept.there("CH").await, (false, false));
}

/// « It delivers this item nowhere in CH » is what AliExpress answers for
/// that country, not a call that failed: the cost and the days it gave
/// before are nobody's any more. A call that fails keeps them.
#[tokio::test]
async fn no_delivery_to_a_country_is_an_answer() {
    let kept = Kept::new().await;
    let stand_in = &kept.shop.stand_in;
    stand_in.down.store(true, Ordering::SeqCst);
    kept.read().await;
    assert_eq!(kept.there("CH").await, (true, true));

    stand_in.down.store(false, Ordering::SeqCst);
    stand_in.nowhere.store(true, Ordering::SeqCst);
    kept.read().await;
    assert_eq!(kept.there("CH").await, (false, false));

    // Delivered there again: read again.
    stand_in.nowhere.store(false, Ordering::SeqCst);
    kept.read().await;
    assert_eq!(kept.there("CH").await, (true, true));
}

/// The shop comes to buy in dollars. Its product is priced and costed in
/// euros still (the main read refuses a quote in another currency), so
/// what the supplier now asks for Switzerland, in dollars, is no cost of
/// it: 4.31 $ is not counted as 4.31 €.
#[tokio::test]
async fn a_quote_in_another_currency_than_the_products_is_no_cost_of_it() {
    let kept = Kept::new().await;
    let shop = &kept.shop;
    timada_tenancy::Command(shop.store.clone())
        .configure_aliexpress(
            ALICE,
            &shop.tenant.id,
            ConfigureAliexpress {
                ship_to_country: "FR".into(),
                currency: "USD".into(),
                language: "fr".into(),
                pricing: shop.tenant.aliexpress_pricing.clone(),
                price_tolerance_bps: 0,
                duty_paid: false,
            },
        )
        .await
        .unwrap();
    *shop.stand_in.quotes_in.lock().unwrap() = "USD".to_owned();
    *shop.stand_in.cost.lock().unwrap() = "9.99".to_owned();
    kept.read().await;
    assert!(!kept.there("CH").await.0);
    let own = kept
        .catalog
        .load_product_costs(&shop.product_id)
        .await
        .unwrap();
    assert_eq!(
        kept.catalog
            .load_product_costs_in(&shop.product_id, "CH")
            .await
            .unwrap(),
        own
    );
}
