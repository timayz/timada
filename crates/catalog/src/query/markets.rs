//! The countries a shop prices apart and what its products cost there, as
//! the read model holds them: what prices the cart a shopper of a country
//! is shown, and the country's feed. A payment is priced from the streams
//! ([`load_country_prices`](crate::load_country_prices)).

use anyhow::Result;
use timada_core::db::{Db, Json, execute};

use crate::command::CountryPriceState;
use crate::market::{CountryAmount, CountryPrices, Market, PriceEnding};

/// Writes a shop's markets whole, in the order it opened them.
pub(crate) async fn settle_markets(db: &Db, tenant_id: &str, markets: &[Market]) -> Result<()> {
    let env = (tenant_id.to_owned(), markets.to_vec());
    db.write(&env, |tx, (tenant_id, markets)| {
        Box::pin(async move {
            execute(
                tx,
                "DELETE FROM catalog_markets WHERE tenant_id = ?1",
                (tenant_id.as_str(),),
            )
            .await?;
            for (position, market) in markets.iter().enumerate() {
                execute(
                    tx,
                    "INSERT INTO catalog_markets
                        (tenant_id, country, currency, multiplier_bps, ending, position)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    (
                        tenant_id.as_str(),
                        market.country.as_str(),
                        market.currency.as_str(),
                        i64::from(market.multiplier_bps),
                        market.ending.as_str(),
                        position as i64,
                    ),
                )
                .await?;
            }
            Ok(())
        })
    })
    .await
}

/// Writes what a product costs in a country as its stream has it.
pub(crate) async fn settle_country_price(
    db: &Db,
    tenant_id: &str,
    state: &CountryPriceState,
) -> Result<()> {
    let json = Json(state.amounts()).to_text()?;
    db.execute(
        "INSERT INTO catalog_country_prices
            (tenant_id, product_id, country, currency, amounts_json)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (tenant_id, product_id, country) DO UPDATE SET
            currency = excluded.currency, amounts_json = excluded.amounts_json",
        (
            tenant_id,
            state.product_id.as_str(),
            state.country.as_str(),
            state.currency.as_str(),
            json.as_str(),
        ),
    )
    .await?;
    Ok(())
}

/// The countries a tenant prices apart, in the order it opened them.
pub async fn markets_of_tenant(db: &Db, tenant_id: &str) -> Result<Vec<Market>> {
    let rows: Vec<(String, String, i64, String)> = db
        .fetch_all(
            "SELECT country, currency, multiplier_bps, ending FROM catalog_markets
             WHERE tenant_id = ?1 ORDER BY position",
            (tenant_id,),
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|(country, currency, multiplier_bps, ending)| Market {
            country,
            currency,
            multiplier_bps: multiplier_bps.clamp(0, i64::from(u32::MAX)) as u32,
            ending: PriceEnding::parse(&ending).unwrap_or_default(),
        })
        .collect())
}

/// What a product costs in the market of `country`, which pays in
/// `currency`, as the read model has it: no amount for a product with no
/// price there yet, or only prices of the currency the market had before.
/// For a reader that already knows the market, a seek a product.
pub async fn market_prices(
    db: &Db,
    tenant_id: &str,
    product_id: &str,
    country: &str,
    currency: &str,
) -> Result<CountryPrices> {
    let held: Option<(String, Json<Vec<CountryAmount>>)> = db
        .fetch_optional(
            "SELECT currency, amounts_json FROM catalog_country_prices
             WHERE tenant_id = ?1 AND product_id = ?2 AND country = ?3",
            (tenant_id, product_id, country),
        )
        .await?;
    let amounts = match held {
        Some((held_in, Json(amounts))) if held_in == currency => amounts,
        _ => Vec::new(),
    };
    Ok(CountryPrices {
        currency: currency.to_owned(),
        amounts,
    })
}

/// What a product costs in `country`, as the read model has it: `None` for
/// a country the tenant does not price apart, which pays the shop's own
/// price. A market the product has no price in yet, or only prices of the
/// currency the market had before, answers no amount.
pub async fn country_prices(
    db: &Db,
    tenant_id: &str,
    product_id: &str,
    country: &str,
) -> Result<Option<CountryPrices>> {
    let market: Option<(String,)> = db
        .fetch_optional(
            "SELECT currency FROM catalog_markets WHERE tenant_id = ?1 AND country = ?2",
            (tenant_id, country),
        )
        .await?;
    let Some((currency,)) = market else {
        return Ok(None);
    };
    let held: Option<(String, Json<Vec<CountryAmount>>)> = db
        .fetch_optional(
            "SELECT currency, amounts_json FROM catalog_country_prices
             WHERE tenant_id = ?1 AND product_id = ?2 AND country = ?3",
            (tenant_id, product_id, country),
        )
        .await?;
    let amounts = match held {
        Some((held_in, Json(amounts))) if held_in == currency => amounts,
        _ => Vec::new(),
    };
    Ok(Some(CountryPrices { currency, amounts }))
}
