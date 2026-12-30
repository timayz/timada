//! Where a shop's products stand in Merchant Center, as a campaign and a
//! launch path read it.
//!
//! Merchant Center holds a product through every feed that lists it. A
//! country the shop prices apart has a feed of its own, which leaves out
//! what has no price there (a combination the supplier does not quote for
//! that country is not on sale there). Such a product is in the account,
//! through the other countries' feeds, and not in this country's: counted
//! off the account alone it reads as « not sent there », for good, and a
//! campaign that waits for nothing to be missing never starts.
//!
//! So the products the account lacks for a country are held against that
//! country's own prices: one with no price there is left out on purpose,
//! and is not missing. What is counted as not sent is what the country's
//! feed lists and Merchant Center does not have.

use std::collections::HashMap;

use timada_google::MerchantStanding;

use crate::db::Db;

/// Where the shop's products stand in the account `account_id`: in
/// `country`, or its countries together for `None`. `None` before the
/// first read, as [`timada_google::merchant_standing`].
pub async fn standing(
    db: &Db,
    tenant_id: &str,
    account_id: &str,
    country: Option<&str>,
) -> anyhow::Result<Option<MerchantStanding>> {
    let Some(standing) =
        timada_google::merchant_standing(db, tenant_id, account_id, country).await?
    else {
        return Ok(None);
    };
    let Some(country) = country else {
        return Ok(Some(standing));
    };
    if standing.ads.absent == 0 && standing.listings.absent == 0 {
        return Ok(Some(standing));
    }
    // Only a country priced apart has a feed that leaves products out.
    let Some(market) = timada_catalog::markets_of_tenant(db, tenant_id)
        .await?
        .into_iter()
        .find(|market| market.country == country)
    else {
        return Ok(Some(standing));
    };
    let absent = timada_google::merchant_absent_in(db, tenant_id, account_id, country).await?;
    if absent.is_empty() {
        return Ok(Some(standing));
    }
    // An item of the feed is a product sold as it is, or one of its
    // combinations.
    let items = timada_catalog::feed_items(db, tenant_id).await?;
    let mut prices: HashMap<String, timada_catalog::CountryPrices> = HashMap::new();
    let mut not_on_sale = 0;
    for item in &absent {
        // One the catalog no longer has is no feed's to list: Merchant
        // Center drops it by itself, and until then it stays counted.
        let Some((product_id, _)) = items.product_of(item) else {
            continue;
        };
        if !prices.contains_key(product_id) {
            let there =
                timada_catalog::market_prices(db, tenant_id, product_id, country, &market.currency)
                    .await?;
            prices.insert(product_id.to_owned(), there);
        }
        let sold_as_it_is = item.eq_ignore_ascii_case(product_id);
        let priced = prices[product_id]
            .amounts
            .iter()
            .any(|amount| match &amount.variant_id {
                None => sold_as_it_is,
                Some(variant_id) => variant_id.eq_ignore_ascii_case(item),
            });
        if !priced {
            not_on_sale += 1;
        }
    }
    Ok(Some(standing.without(not_on_sale)))
}

#[cfg(test)]
mod tests;
