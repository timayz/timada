//! What a shop could send in place of a product its supplier no longer has:
//! the product's other combinations (another colour, another size), and
//! the other things it sells from the same shelves, the nearest in price
//! first, as the read model holds them. A page proposes them; whoever
//! offers one to a shopper checks it again where it is bought.

use anyhow::Result;
use timada_core::db::Db;

use crate::value_object::DeliveryDays;

use super::markets::market_prices;
use super::{filed_under, on_hand, product_costs, sellable};

/// How many products of the same shelves are looked at: a shelf holds a few
/// hundred at most, and the nearest in price are found well before.
const LOOKED_AT: usize = 300;

/// One thing the shop sells that could go in place of another: a product
/// sold as is, or one combination of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementCandidate {
    pub product_id: String,
    pub variant_id: Option<String>,
    pub name: String,
    /// The combination's values, as the shop shows them.
    pub variant_label: Option<String>,
    pub sku: Option<String>,
    /// The shop's price of one.
    pub amount_cents: u64,
    pub tax_category: String,
    /// Its own delivery time; `None` is the shop's default.
    pub delivery_days: Option<DeliveryDays>,
    /// What is on the shelf; `None` when it is not counted.
    pub on_hand: Option<u32>,
    /// What the shop pays for one, when it said.
    pub unit_cost_cents: Option<u64>,
    /// Its combination reads as the one that went (the same size and
    /// colour, say).
    pub same_label: bool,
}

impl ReplacementCandidate {
    /// How far its price is from `unit_cents`.
    fn distance(&self, unit_cents: u64) -> u64 {
        self.amount_cents.abs_diff(unit_cents)
    }
}

/// What went, and what is looked for in its place.
#[derive(Debug, Clone, Copy)]
pub struct Replaced<'a> {
    pub product_id: &'a str,
    /// The combination that went, for a product sold through them: its
    /// other combinations are candidates.
    pub variant_id: Option<&'a str>,
    /// Its combination's values, as it was sold.
    pub variant_label: Option<&'a str>,
    /// The currency it was sold in: a candidate is priced in it.
    pub currency: &'a str,
    /// The country it was sold to: where the shop prices that country
    /// apart, in that currency, a candidate costs what it costs there, and
    /// what has no price there is none. Empty when it is not known.
    pub country: &'a str,
    /// What one of it was sold for.
    pub unit_cents: u64,
    /// How many are needed: a candidate whose shelf is counted holds as
    /// many.
    pub quantity: u32,
}

/// Up to `limit` things the tenant sells that could go in place of
/// `replaced`: published, priced in its currency (at its country's prices
/// where the shop prices that country apart), with enough on the shelf,
/// the other combinations of its product and what the categories it is
/// filed under hold (the main one first), the nearest in price first, a
/// combination that reads as the one that went before another of the same
/// price. Empty for a product sold as one thing that is filed nowhere, or
/// alone on its shelves.
pub async fn replacement_candidates(
    db: &Db,
    tenant_id: &str,
    replaced: Replaced<'_>,
    limit: usize,
) -> Result<Vec<ReplacementCandidate>> {
    // Its own product first: another colour of it is the nearest thing.
    let mut product_ids: Vec<String> = vec![replaced.product_id.to_owned()];
    for category_id in filed_under(db, tenant_id, replaced.product_id).await? {
        if product_ids.len() >= LOOKED_AT {
            break;
        }
        let rows: Vec<(String,)> = db
            .fetch_all(
                "SELECT product_id FROM catalog_product_categories
                 WHERE tenant_id = ?1 AND category_id = ?2 LIMIT ?3",
                (tenant_id, category_id.as_str(), LOOKED_AT as i64),
            )
            .await?;
        for (id,) in rows {
            if product_ids.len() < LOOKED_AT && !product_ids.contains(&id) {
                product_ids.push(id);
            }
        }
    }
    // Whether the order's country pays prices of its own, in the currency
    // the order was paid in: an order made before the country was priced
    // apart in another currency is replaced at the shop's own prices.
    let market: Option<(String,)> = match replaced.country {
        "" => None,
        country => {
            db.fetch_optional(
                "SELECT currency FROM catalog_markets WHERE tenant_id = ?1 AND country = ?2",
                (tenant_id, country),
            )
            .await?
        }
    };
    let priced_apart = market.is_some_and(|(currency,)| currency == replaced.currency);
    let mut candidates = Vec::new();
    for product_id in &product_ids {
        let Some(mut product) = sellable(db, tenant_id, product_id).await? else {
            continue;
        };
        if priced_apart {
            let there = market_prices(
                db,
                tenant_id,
                product_id,
                replaced.country,
                replaced.currency,
            )
            .await?;
            product = product.priced_in(&there);
        }
        if !product.published || product.currency() != Some(replaced.currency) {
            continue;
        }
        let costs = product_costs(db, tenant_id, product_id).await?;
        let candidate = |variant_id: Option<&str>,
                         label: Option<&str>,
                         sku: Option<&str>,
                         amount_cents: u64| ReplacementCandidate {
            product_id: product.id.clone(),
            variant_id: variant_id.map(str::to_owned),
            name: product.name.clone(),
            variant_label: label.map(str::to_owned),
            sku: sku.map(str::to_owned),
            amount_cents,
            tax_category: product.tax_category.clone(),
            delivery_days: product.delivery_days,
            on_hand: None,
            unit_cost_cents: costs.unit_costs(variant_id).cost_cents,
            same_label: label.is_some() && label == replaced.variant_label,
        };
        if product.has_variants() {
            for variant in &product.variants {
                candidates.push(candidate(
                    Some(&variant.id),
                    variant.label.as_deref(),
                    variant.sku.as_deref(),
                    variant.price.amount_cents,
                ));
            }
        } else if let Some(price) = &product.price {
            candidates.push(candidate(None, None, None, price.amount_cents));
        }
    }
    // Not what went itself.
    candidates.retain(|candidate| {
        candidate.amount_cents > 0
            && !(candidate.product_id == replaced.product_id
                && candidate.variant_id.as_deref() == replaced.variant_id)
    });
    candidates.sort_by(|a, b| {
        (
            a.distance(replaced.unit_cents),
            !a.same_label,
            &a.name,
            &a.variant_label,
        )
            .cmp(&(
                b.distance(replaced.unit_cents),
                !b.same_label,
                &b.name,
                &b.variant_label,
            ))
    });
    // The shelf is read for the nearest only, until enough hold as many.
    let mut kept = Vec::new();
    for mut candidate in candidates {
        if kept.len() >= limit {
            break;
        }
        candidate.on_hand = on_hand(
            db,
            tenant_id,
            &candidate.product_id,
            candidate.variant_id.as_deref(),
        )
        .await?;
        if candidate
            .on_hand
            .is_none_or(|on_hand| on_hand >= replaced.quantity)
        {
            kept.push(candidate);
        }
    }
    Ok(kept)
}
