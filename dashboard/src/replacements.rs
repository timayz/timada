//! Replacements for goods a supplier no longer has (#973): what an order's
//! page proposes in their place, and the offer a member approves.
//!
//! What is proposed comes from the catalog's read model: the other things
//! the shop sells from the same shelves, nearest in price, with enough on
//! the shelf as it was last counted. What is offered is checked for real
//! first, against the products' own streams (on sale, in the order's
//! currency, enough left) and, for goods bought on AliExpress, against
//! AliExpress itself, as an order is before it is placed there: still
//! sold, enough of it, a delivery to the order's country that can be
//! followed. Nothing reaches the shopper that could not be sent.
//!
//! An order is replaced as its country buys: where the shop prices that
//! country apart, in the currency the order was paid in, a replacement
//! costs the shopper what it costs there, and what has no price there is
//! not offered. What it costs the shop is what its supplier asks for it
//! delivered there, and its delivery time the one to that country.

pub mod proposed;

use timada_catalog::{Replaced, ReplacementCandidate, Sellable, replacement_candidates};
use timada_orders::{OrderError, OrderLine, OrderState, ReplacementChoice};

use crate::aliexpress::Aliexpress;
use crate::cluster::Executor;
use crate::db::Db;

/// How many candidates a page lists for one of the order's goods.
pub const CANDIDATES_SHOWN: usize = 12;

/// Goods of an order its supplier cannot fill: every line of one product
/// and variant, together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub product_id: String,
    pub variant_id: Option<String>,
    pub name: String,
    pub variant_label: Option<String>,
    /// How many, all its lines together.
    pub quantity: u32,
    /// The dearest any of its lines cost a unit: what a replacement is
    /// compared with.
    pub unit_cents: u64,
    /// Why, as the supplier's side told it; empty when a member said so.
    pub reason: String,
}

impl Missing {
    /// The goods of that product and variant in `order`, if it holds any.
    pub fn of(order: &OrderState, product_id: &str, variant_id: Option<&str>) -> Option<Self> {
        let mut lines = order.lines.iter().filter(|line| {
            line.product_id == product_id && line.variant_id.as_deref() == variant_id
        });
        let first = lines.next()?;
        let mut missing = Self {
            product_id: first.product_id.clone(),
            variant_id: first.variant_id.clone(),
            name: first.name.clone(),
            variant_label: first.variant_label.clone(),
            quantity: first.quantity,
            unit_cents: first.unit_amount_cents,
            reason: order
                .unfilled
                .iter()
                .find(|line| {
                    line.product_id == product_id && line.variant_id.as_deref() == variant_id
                })
                .map(|line| line.reason.clone())
                .unwrap_or_default(),
        };
        for line in lines {
            missing.quantity = missing.quantity.saturating_add(line.quantity);
            missing.unit_cents = missing.unit_cents.max(line.unit_amount_cents);
        }
        Some(missing)
    }

    /// Every one of the order's goods said missing, in the order they were.
    pub fn all(order: &OrderState) -> Vec<Self> {
        order
            .unfilled
            .iter()
            .filter_map(|line| Self::of(order, &line.product_id, line.variant_id.as_deref()))
            .collect()
    }

    /// One line standing for them all, as a replacement is checked with.
    fn as_line(&self) -> OrderLine {
        OrderLine {
            product_id: self.product_id.clone(),
            variant_id: self.variant_id.clone(),
            name: self.name.clone(),
            variant_label: self.variant_label.clone(),
            unit_amount_cents: self.unit_cents,
            quantity: self.quantity,
            ..Default::default()
        }
    }
}

/// What the shop could send in place of `missing`, as the read model has
/// it, the nearest in price first.
pub async fn candidates(
    db: &Db,
    tenant_id: &str,
    order: &OrderState,
    missing: &Missing,
) -> anyhow::Result<Vec<ReplacementCandidate>> {
    replacement_candidates(
        db,
        tenant_id,
        Replaced {
            product_id: &missing.product_id,
            variant_id: missing.variant_id.as_deref(),
            variant_label: missing.variant_label.as_deref(),
            currency: &order.currency,
            country: &order.shipping.country,
            unit_cents: missing.unit_cents,
            quantity: missing.quantity,
        },
        CANDIDATES_SHOWN,
    )
    .await
}

/// The candidates proposed first, as many as an offer holds at most: the
/// nearest in price, one per product.
pub fn proposed(candidates: &[ReplacementCandidate]) -> Vec<&ReplacementCandidate> {
    let mut picked: Vec<&ReplacementCandidate> = Vec::new();
    for candidate in candidates {
        if picked.len() >= timada_orders::MAX_REPLACEMENT_CHOICES {
            break;
        }
        if !picked
            .iter()
            .any(|kept| kept.product_id == candidate.product_id)
        {
            picked.push(candidate);
        }
    }
    picked
}

/// A product, or one combination of it, picked to be offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub product_id: String,
    pub variant_id: Option<String>,
}

impl Pick {
    /// How a form carries it: `product` or `product:variant`.
    pub fn key(product_id: &str, variant_id: Option<&str>) -> String {
        match variant_id {
            Some(variant_id) => format!("{product_id}:{variant_id}"),
            None => product_id.to_owned(),
        }
    }

    /// Read back from a form; `None` for nothing picked.
    pub fn parse(key: &str) -> Option<Self> {
        let key = key.trim();
        if key.is_empty() {
            return None;
        }
        let (product_id, variant_id) = match key.split_once(':') {
            Some((product_id, variant_id)) => (product_id, Some(variant_id)),
            None => (key, None),
        };
        Some(Self {
            product_id: product_id.to_owned(),
            variant_id: variant_id.filter(|id| !id.is_empty()).map(str::to_owned),
        })
    }
}

/// Why an offer was not made.
#[derive(Debug)]
pub enum Refused {
    /// The order's own refusal.
    Order(OrderError),
    /// The pick at this place (from 1) is not on sale as picked, or not in
    /// the order's currency.
    NotSold(usize),
    /// The shop has not enough of it left.
    OutOfStock(usize),
    /// AliExpress cannot send it there now (why is in the log, worded as
    /// for an order).
    Supplier(usize),
}

impl Refused {
    /// The code a page words it by; `None` for a failure of the store's.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Order(err) => err.code(),
            Self::NotSold(1) => Some("replacement_1_not_sold"),
            Self::NotSold(2) => Some("replacement_2_not_sold"),
            Self::NotSold(_) => Some("replacement_3_not_sold"),
            Self::OutOfStock(1) => Some("replacement_1_out_of_stock"),
            Self::OutOfStock(2) => Some("replacement_2_out_of_stock"),
            Self::OutOfStock(_) => Some("replacement_3_out_of_stock"),
            Self::Supplier(1) => Some("replacement_1_not_at_supplier"),
            Self::Supplier(2) => Some("replacement_2_not_at_supplier"),
            Self::Supplier(_) => Some("replacement_3_not_at_supplier"),
        }
    }
}

/// The product as the country of `order` buys it, and the currency the shop
/// itself prices it in (what it pays for it is told in that one): at that
/// country's prices where the shop prices it apart in the currency the
/// order was paid in, at the shop's own otherwise, as for an order made
/// before the country was priced apart. `None` for no such product. What
/// has no price in the order's currency is left for
/// [`ReplacementChoice::of`] and the caller to refuse.
///
/// The one reading of a choice's price: the offer is made from it, and a
/// proposal is checked and worded from it (#1111), so that what is listed
/// as a candidate is not refused as a choice.
pub(crate) async fn sold_there(
    catalog: &timada_catalog::Command<Executor>,
    product_id: &str,
    order: &OrderState,
) -> anyhow::Result<Option<(Sellable, Option<String>)>> {
    let Some(product) = catalog.load_product(product_id).await? else {
        return Ok(None);
    };
    let sellable = Sellable::of(&product);
    let own_currency = sellable.currency().map(str::to_owned);
    let there = catalog
        .load_country_prices(product_id, &order.shipping.country)
        .await?
        .filter(|there| there.currency == order.currency);
    Ok(Some(match there {
        Some(there) => (sellable.priced_in(&there), own_currency),
        None => (sellable, own_currency),
    }))
}

/// Offers the shopper of `order_id` the products `picks` name in place of
/// its goods of that product and variant, once each is checked where it is
/// sold and where it is bought; the unix seconds their answer is due before.
/// An error is the store's. Nothing is held on the shelf for an offer (up
/// to three choices would be, for as long as the answer may take): what
/// the shop counts is looked at again when one is taken ([`take`]).
#[allow(clippy::too_many_arguments)]
pub async fn offer(
    aliexpress: &Aliexpress,
    store: &Executor,
    tenant_id: &str,
    actor: &str,
    order_id: &str,
    product_id: &str,
    variant_id: Option<&str>,
    picks: &[Pick],
    now: u64,
) -> anyhow::Result<Result<u64, Refused>> {
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let Some(order) = orders.load_order(order_id).await? else {
        return Ok(Err(Refused::Order(OrderError::OrderNotFound)));
    };
    // Said before anything is asked of AliExpress.
    if !order.may_replace() {
        return Ok(Err(Refused::Order(OrderError::NotReplaceable)));
    }
    let Some(missing) = Missing::of(&order, product_id, variant_id) else {
        return Ok(Err(Refused::Order(OrderError::LineNotFound)));
    };
    let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
    let country = order.shipping.country.as_str();
    // The shop's time to that country, before its usual one.
    let shop_delivery = match catalog
        .load_country_delivery_defaults()
        .await?
        .get(&country.to_ascii_uppercase())
    {
        Some(days) => Some(*days),
        None => catalog.load_default_delivery_days().await?,
    };
    let mut choices = Vec::new();
    for (n, pick) in picks.iter().enumerate() {
        let place = n + 1;
        let variant = pick.variant_id.as_deref();
        let Some((mut sellable, own_currency)) =
            sold_there(&catalog, &pick.product_id, &order).await?
        else {
            return Ok(Err(Refused::NotSold(place)));
        };
        if let Some(days) = catalog
            .load_country_delivery_days(&pick.product_id, country)
            .await?
        {
            sellable.delivery_days = Some(days);
        }
        let unit_cost = catalog
            .load_product_costs_in(&pick.product_id, country)
            .await?
            .unit_costs(variant)
            .cost_cents;
        // Kept with the order's costs, which are in the currency it was
        // paid in: turned at the day's reference rate, as a checkout's
        // are. Without a rate the cost is not known.
        let unit_cost = match (unit_cost, own_currency) {
            (Some(cents), Some(own)) if own != order.currency => {
                let day = timada_core::civil::format_date(now);
                match crate::ecb::cross(aliexpress.euro_rates(), &own, &order.currency, &day).await
                {
                    Ok(rate) => rate.convert(cents),
                    Err(reason) => {
                        tracing::warn!(tenant = %tenant_id, order = %order_id, product = %pick.product_id, currency = %order.currency, costs_currency = %own, ?reason, "no rate between the order's currency and the shop's costs: the replacement is offered without its cost");
                        None
                    }
                }
            }
            (cost, _) => cost,
        };
        let choice = ReplacementChoice::of(&sellable, variant, shop_delivery, unit_cost)
            .filter(|_| sellable.currency() == Some(order.currency.as_str()));
        let Some(choice) = choice else {
            return Ok(Err(Refused::NotSold(place)));
        };
        let left = catalog
            .load_stock(&pick.product_id, variant)
            .await?
            .and_then(|stock| stock.available_at(now));
        if left.is_some_and(|left| left < missing.quantity) {
            return Ok(Err(Refused::OutOfStock(place)));
        }
        let line = choice.in_place_of(&missing.as_line());
        if let Some(reason) = aliexpress
            .replacement_refusal(store, tenant_id, &order, &[line])
            .await?
        {
            tracing::info!(tenant = %tenant_id, order = %order_id, product = %pick.product_id, %reason, "a replacement cannot be bought on AliExpress now: not offered");
            return Ok(Err(Refused::Supplier(place)));
        }
        choices.push(choice);
    }
    // The time the shop gives to answer, once the order's money is taken.
    let answer_days = aliexpress
        .active_tenant(store, tenant_id)
        .await?
        .map_or(timada_tenancy::REPLACEMENT_ANSWER_DAYS, |tenant| {
            tenant.replacement_answer_days()
        });
    let answer_secs = u64::from(answer_days) * 24 * 60 * 60;
    match orders
        .offer_replacement(
            actor,
            order_id,
            product_id,
            variant_id,
            choices,
            now,
            answer_secs,
        )
        .await
    {
        Ok(answer_before) => Ok(Ok(answer_before)),
        Err(err @ OrderError::Other(_)) => Err(err.into()),
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => Ok(Err(Refused::Order(err))),
    }
}

/// The shopper of `order_id` takes `choice` in place of its goods of that
/// product and variant, once what the shop counts of it is looked at again
/// (#1112). An offer holds nothing on the shelf, and a choice may be taken
/// up to the last day to answer: with less of it left than the goods it
/// replaces, it is refused as a cart's line is (`out_of_stock`, with what
/// is left), and the offer stands, so the shopper takes another choice or
/// their money back. What the shop does not count has no limit, and what
/// is bought on AliExpress is checked there when the order is placed.
#[allow(clippy::too_many_arguments)]
pub async fn take(
    store: &Executor,
    tenant_id: &str,
    actor: &str,
    order_id: &str,
    product_id: &str,
    variant_id: Option<&str>,
    choice: &Pick,
    now: u64,
) -> Result<(), OrderError> {
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let chosen = choice.variant_id.as_deref();
    // Only an offer that stands and holds the choice is looked at: every
    // other answer is the order's own to give.
    if let Some(order) = orders.load_order(order_id).await?
        && order
            .replacement_offer(product_id, variant_id)
            .is_some_and(|offer| {
                offer
                    .choices
                    .iter()
                    .any(|offered| offered.is(&choice.product_id, chosen))
            })
        && let Some(missing) = Missing::of(&order, product_id, variant_id)
    {
        let left = timada_catalog::Command::new(store.clone(), tenant_id)
            .load_stock(&choice.product_id, chosen)
            .await?
            .and_then(|stock| stock.available_at(now));
        if let Some(available) = left.filter(|left| *left < missing.quantity) {
            tracing::info!(tenant = %tenant_id, order = %order_id, product = %choice.product_id, available, wanted = missing.quantity, "a replacement offered is no longer on the shelf: the choice is refused, the offer stands");
            return Err(OrderError::OutOfStock {
                product_id: choice.product_id.clone(),
                available,
            });
        }
    }
    orders
        .accept_replacement(
            actor,
            order_id,
            product_id,
            variant_id,
            &choice.product_id,
            chosen,
            now,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_travels_in_a_form_field() {
        assert_eq!(Pick::parse(" "), None);
        let plain = Pick::parse(&Pick::key("p1", None)).unwrap();
        assert_eq!((plain.product_id.as_str(), plain.variant_id), ("p1", None));
        let varied = Pick::parse(&Pick::key("p1", Some("v2"))).unwrap();
        assert_eq!(varied.variant_id.as_deref(), Some("v2"));
    }

    #[test]
    fn one_product_is_proposed_once() {
        let candidate = |product_id: &str, variant_id: Option<&str>| ReplacementCandidate {
            product_id: product_id.to_owned(),
            variant_id: variant_id.map(str::to_owned),
            name: product_id.to_owned(),
            variant_label: None,
            sku: None,
            amount_cents: 1000,
            tax_category: String::new(),
            delivery_days: None,
            on_hand: None,
            unit_cost_cents: None,
            same_label: false,
        };
        let candidates = [
            candidate("a", Some("1")),
            candidate("a", Some("2")),
            candidate("b", None),
            candidate("c", None),
            candidate("d", None),
        ];
        let picked: Vec<_> = proposed(&candidates)
            .iter()
            .map(|candidate| candidate.product_id.as_str())
            .collect();
        assert_eq!(picked, ["a", "b", "c"]);
    }
}
