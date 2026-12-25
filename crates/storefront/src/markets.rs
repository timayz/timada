//! The countries the shop prices apart, as the merchant opened them in the
//! back office (`timada-catalog`), and what each product costs there. The
//! catalog subscription copies both: `storefront_markets` is the list,
//! `storefront_country_prices` a row a product and a country.
//!
//! A request is priced for the country its visitor chose
//! ([`shopper_country`](crate::browser::shopper_country)): when the shop
//! prices that country apart ([`priced_for`]), the library's readers show
//! its prices in its currency, and the cart is quoted in them. Any other
//! visitor reads the shop's own prices.

use evento::{Executor, metadata::RawEvent, subscription::Context};
use timada_catalog::aggregator::market::{CountryPrice, Markets};
use timada_catalog::{CountryAmount, country_price_projection, markets_projection};
use timada_core::db::Db;
use topcoat_core::context::Cx;
use topcoat_core::error::{Error, Result};

use crate::context::store;
use crate::query::Product;
use crate::read_model::Reflected;

/// A country the shop prices apart, and what its shoppers pay in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ShopMarket {
    /// Two letters, upper case.
    pub country: String,
    pub currency: String,
}

/// The countries the shop prices apart, in the order it opened them.
pub async fn published_markets(db: &Db) -> anyhow::Result<Vec<ShopMarket>> {
    let row: Option<(String,)> = db
        .fetch_optional("SELECT markets_json FROM storefront_markets", ())
        .await?;
    Ok(row
        .and_then(|(markets,)| serde_json::from_str(&markets).ok())
        .unwrap_or_default())
}

/// The countries the shop prices apart; see [`published_markets`].
pub async fn shop_markets(cx: &Cx) -> Result<Vec<ShopMarket>> {
    published_markets(store(cx).db())
        .await
        .map_err(Error::from_anyhow)
}

/// The market this request is priced for: the one of the country its
/// visitor chose, when the shop prices that country apart.
pub async fn priced_for(cx: &Cx) -> Result<Option<ShopMarket>> {
    let Some(country) = crate::browser::shopper_country(cx) else {
        return Ok(None);
    };
    Ok(shop_markets(cx)
        .await?
        .into_iter()
        .find(|market| market.country == country))
}

/// What a product costs in a country: the amount of each thing it sells
/// there, in `currency`; `None` while nothing was copied for it.
pub async fn published_country_prices(
    db: &Db,
    product_id: &str,
    country: &str,
) -> anyhow::Result<Option<(String, Vec<CountryAmount>)>> {
    let row: Option<(String, String)> = db
        .fetch_optional(
            "SELECT currency, amounts_json FROM storefront_country_prices
             WHERE product_id = ?1 AND country = ?2",
            (product_id, country),
        )
        .await?;
    Ok(row
        .map(|(currency, amounts)| (currency, serde_json::from_str(&amounts).unwrap_or_default())))
}

/// Prices a product as `market` buys it. A thing with no price there is
/// not on sale there: a combination goes, and a product left with nothing
/// to buy shows no price, in no currency, rather than the shop's own in a
/// country that pays in another.
pub fn price_product(product: &mut Product, market: &ShopMarket, amounts: &[CountryAmount]) {
    let amount = |variant_id: Option<&str>| {
        amounts
            .iter()
            .find(|amount| amount.variant_id.as_deref() == variant_id)
    };
    let cents = |cents: u64| i64::try_from(cents).unwrap_or(i64::MAX);
    product.currency = Some(market.currency.clone());
    if product.variants.is_empty() {
        let theirs = amount(None);
        product.amount_cents = theirs.map(|amount| cents(amount.amount_cents));
        product.compare_at_cents = theirs.and_then(|amount| amount.compare_at_cents).map(cents);
        product.min_amount_cents = product.amount_cents;
        product.max_amount_cents = product.amount_cents;
        return;
    }
    product.variants.retain_mut(|variant| {
        let Some(theirs) = amount(Some(&variant.id)) else {
            return false;
        };
        variant.amount_cents = cents(theirs.amount_cents);
        variant.currency = market.currency.clone();
        variant.compare_at_cents = theirs.compare_at_cents.map(cents);
        true
    });
    product.amount_cents = None;
    product.compare_at_cents = None;
    product.min_amount_cents = product.variants.iter().map(|v| v.amount_cents).min();
    product.max_amount_cents = product.variants.iter().map(|v| v.amount_cents).max();
}

/// Prices each product as `market` buys it, each through the primary key: a
/// page of a listing at most.
pub(crate) async fn products_for(
    db: &Db,
    market: &ShopMarket,
    products: &mut [Product],
) -> anyhow::Result<()> {
    for product in products.iter_mut() {
        let amounts = match published_country_prices(db, &product.id, &market.country).await? {
            Some((currency, amounts)) if currency == market.currency => amounts,
            _ => Vec::new(),
        };
        price_product(product, market, &amounts);
    }
    Ok(())
}

/// Copies the shop's markets as they stand.
#[evento::subscription_all]
pub(crate) async fn on_markets_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<Markets>,
) -> anyhow::Result<()> {
    let db: Db = context.extract();
    let Some(state) = markets_projection()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let markets: Vec<ShopMarket> = state
        .markets
        .iter()
        .map(|market| ShopMarket {
            country: market.country.clone(),
            currency: market.currency.clone(),
        })
        .collect();
    db.execute(
        "INSERT INTO storefront_markets (id, markets_json) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET markets_json = excluded.markets_json",
        (serde_json::to_string(&markets)?,),
    )
    .await?;
    Ok(())
}

/// Copies what a product costs in a country as its stream has it.
#[evento::subscription_all]
pub(crate) async fn on_country_price_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<CountryPrice>,
) -> anyhow::Result<()> {
    let reflected: Reflected = context.extract();
    if reflected.covers(&event) {
        return Ok(());
    }
    let db: Db = context.extract();
    let Some(state) = country_price_projection()
        .load(&event.aggregate_id)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    db.execute(
        "INSERT INTO storefront_country_prices (product_id, country, currency, amounts_json)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (product_id, country) DO UPDATE SET
            currency = excluded.currency, amounts_json = excluded.amounts_json",
        (
            state.product_id.as_str(),
            state.country.as_str(),
            state.currency.as_str(),
            serde_json::to_string(&state.amounts())?,
        ),
    )
    .await?;
    reflected.note(&event, state.aggregate_version);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::query::Variant;

    fn product(variants: Vec<Variant>) -> Product {
        let sold_as_is = variants.is_empty();
        Product {
            id: "01MUG".into(),
            slug: "mug".into(),
            name: "Mug".into(),
            description: String::new(),
            amount_cents: sold_as_is.then_some(4990),
            currency: Some("EUR".into()),
            updated_at: 1,
            images: Vec::new(),
            options: Vec::new(),
            min_amount_cents: Some(if sold_as_is { 4990 } else { 1990 }),
            max_amount_cents: Some(if sold_as_is { 4990 } else { 2490 }),
            variants,
            attributes: Vec::new(),
            review_count: 0,
            rating_x100: 0,
            stock: BTreeMap::new(),
            in_stock: true,
            delivery_days: None,
            brand: None,
            gtin: None,
            mpn: None,
            compare_at_cents: sold_as_is.then_some(5990),
            categories: Vec::new(),
        }
    }

    fn variant(id: &str, amount_cents: i64) -> Variant {
        Variant {
            id: id.into(),
            selections: Vec::new(),
            sku: None,
            amount_cents,
            currency: "EUR".into(),
            image_id: None,
            gtin: None,
            mpn: None,
            compare_at_cents: None,
        }
    }

    fn amount(
        variant_id: Option<&str>,
        amount_cents: u64,
        compare_at: Option<u64>,
    ) -> CountryAmount {
        CountryAmount {
            variant_id: variant_id.map(str::to_owned),
            amount_cents,
            compare_at_cents: compare_at,
        }
    }

    fn pounds() -> ShopMarket {
        ShopMarket {
            country: "GB".into(),
            currency: "GBP".into(),
        }
    }

    #[test]
    fn a_product_sold_as_is_shows_the_markets_price() {
        let mut mug = product(Vec::new());
        price_product(&mut mug, &pounds(), &[amount(None, 4390, Some(5190))]);
        assert_eq!(mug.amount_cents, Some(4390));
        assert_eq!(mug.currency.as_deref(), Some("GBP"));
        assert_eq!(mug.compare_at_cents, Some(5190));
        let range = mug.price_range().unwrap();
        assert_eq!((range.min_cents, range.max_cents), (4390, 4390));
        assert_eq!(range.currency, "GBP");

        // Nothing worked out there yet: no price, rather than the shop's
        // own in a country that pays in pounds.
        let mut mug = product(Vec::new());
        price_product(&mut mug, &pounds(), &[]);
        assert_eq!(mug.amount_cents, None);
        assert_eq!(mug.compare_at_cents, None);
        assert_eq!(mug.price_range(), None);
    }

    #[test]
    fn each_variant_shows_its_price_there_and_one_without_is_not_sold() {
        let mut mat = product(vec![variant("beige", 1990), variant("blue", 2490)]);
        price_product(
            &mut mat,
            &pounds(),
            &[
                amount(Some("beige"), 1790, None),
                amount(Some("blue"), 2190, Some(2590)),
            ],
        );
        assert_eq!(mat.variants.len(), 2);
        assert_eq!(mat.variants[0].amount_cents, 1790);
        assert_eq!(mat.variants[0].currency, "GBP");
        assert_eq!(mat.variants[1].compare_at_cents, Some(2590));
        let range = mat.price_range().unwrap();
        assert_eq!((range.min_cents, range.max_cents), (1790, 2190));

        let mut mat = product(vec![variant("beige", 1990), variant("blue", 2490)]);
        price_product(&mut mat, &pounds(), &[amount(Some("blue"), 2190, None)]);
        assert_eq!(mat.variants.len(), 1);
        assert_eq!(mat.variants[0].id, "blue");
        let range = mat.price_range().unwrap();
        assert_eq!((range.min_cents, range.max_cents), (2190, 2190));
    }
}
