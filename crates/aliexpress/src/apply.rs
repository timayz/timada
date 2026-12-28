//! What a read of AliExpress changes in the catalog: each combination's
//! stock (counted up to [`PLENTY`]), its price when a rule prices it, the
//! days delivery takes, and the product taken off sale once AliExpress no
//! longer sells it. A read also finds the combinations
//! AliExpress sells and the shop does not; the merchant adds those as
//! variants ([`add_combinations`]) or ignores them. No HTTP here but the
//! pictures of what is added: the caller fetched the product.

use std::collections::HashMap;

use evento::{Executor, WriteError};
use timada_catalog::{
    AddImage, CatalogError, DefineVariant, MAX_OPTION_VALUES, MAX_VARIANTS, OptionSelection,
    ProductState, VariantCost, VariantPrice,
};
use timada_catalog_import::Images;
use timada_catalog_import::woocommerce::fit_sku;

use crate::aggregator::{NewSku, SkuLink};
use crate::command::LinkState;
use crate::map::{AtBorder, MappedSku, Pricer, picture_url, selections_of};
use crate::model::{AeProduct, AeSku};

/// How many of a combination AliExpress has before it is plenty: the shop's
/// stock stays at this many however many more there are.
pub const PLENTY: u32 = 20;

/// What AliExpress has of a combination, as the shop's stock counts it: the
/// count itself while it is few, [`PLENTY`] past that. Shoppers are told
/// how many are left under six, and a checkout may want every one left, so
/// few is counted exactly; a well-stocked item's daily sales elsewhere would
/// otherwise write its stock at every read, replicated to every storefront,
/// for nothing a shopper sees (#472). A checkout takes at most this many.
pub fn shelf_count(available: u32) -> u32 {
    available.min(PLENTY)
}

/// How many times a read is applied when one of its writes to the product
/// lost to another write.
const APPLY_ATTEMPTS: usize = 3;

/// What [`apply_sync`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    /// The combinations as now read, for the link to record.
    pub skus: Vec<SkuLink>,
    pub offline: bool,
    /// Prices changed.
    pub repriced: usize,
    /// Whether the product was taken off sale by this read.
    pub unpublished: bool,
    /// The priced combinations AliExpress sells that the link does not.
    pub found: Vec<NewSku>,
    /// What could not be done, for the merchant to read.
    pub warnings: Vec<String>,
}

impl SyncOutcome {
    /// Whether the link holds something else than this read found. What
    /// AliExpress has left is not part of it: it goes to the catalog's stock,
    /// and moves too often to be worth a record here.
    pub fn differs_from(&self, link: &LinkState) -> bool {
        self.offline != link.offline || self.skus != link.skus || self.found_differs_from(link)
    }

    /// Whether the combinations this read found are others, or cost something
    /// else, than the ones the link holds.
    pub fn found_differs_from(&self, link: &LinkState) -> bool {
        let same = |read: &NewSku, known: &NewSku| {
            read.sku_id == known.sku_id
                && read.selections == known.selections
                && read.cost_cents == known.cost_cents
                && read.image == known.image
        };
        self.found.len() != link.found.len()
            || !self
                .found
                .iter()
                .zip(&link.found)
                .all(|(read, known)| same(read, known))
    }
}

/// Counts what AliExpress has of each combination an import created: the
/// links the import records. `variant_ids` are the seed's, in its order
/// (`None` for one the catalog refused); empty for a product that does not
/// vary.
pub async fn track_imported<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    product_id: &str,
    variant_ids: &[Option<String>],
    skus: &[MappedSku],
) -> Result<Vec<SkuLink>, CatalogError> {
    let mut links = Vec::with_capacity(skus.len());
    if variant_ids.is_empty() {
        if let Some(sku) = skus.first() {
            catalog
                .set_stock(actor, product_id, None, shelf_count(sku.available))
                .await?;
            links.push(link_of(sku, None));
        }
        cost_loaded(catalog, actor, product_id, &links).await?;
        return Ok(links);
    }
    for (sku, variant_id) in skus.iter().zip(variant_ids) {
        let Some(variant_id) = variant_id else {
            continue;
        };
        catalog
            .set_stock(
                actor,
                product_id,
                Some(variant_id),
                shelf_count(sku.available),
            )
            .await?;
        links.push(link_of(sku, Some(variant_id.clone())));
    }
    cost_loaded(catalog, actor, product_id, &links).await?;
    Ok(links)
}

/// Tells the catalog what the linked things cost the shop: what AliExpress
/// asks for each, as `links` have it, so the product's margin and the
/// profit of its orders follow the supplier. A cost within `tolerance_bps`
/// of the one the catalog has is left alone, as a price is: a supplier's
/// cost moving by a cent a day must not fill the product's stream (#472).
/// A link whose variant is gone is skipped. What the catalog refuses for a
/// reason of the product's own is left for the next read.
async fn cost_linked<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    product: &ProductState,
    links: &[SkuLink],
    tolerance_bps: u32,
) -> Result<(), CatalogError> {
    let known = catalog.load_product_costs(&product.id).await?;
    let moved = |current: Option<u64>, cost_cents: u64| {
        !current.is_some_and(|current| within(current, cost_cents, tolerance_bps))
    };
    let mut costs: Vec<VariantCost> = Vec::new();
    let mut own: Option<u64> = None;
    for link in links {
        match link.variant_id.as_deref() {
            Some(variant_id) => {
                if product.variant(variant_id).is_some()
                    && moved(known.cost_of(Some(variant_id)), link.cost_cents)
                {
                    costs.push(VariantCost {
                        variant_id: variant_id.to_owned(),
                        amount_cents: Some(link.cost_cents),
                    });
                }
            }
            None if product.variants.is_empty() && moved(known.cost_cents, link.cost_cents) => {
                own = Some(link.cost_cents);
            }
            None => {}
        }
    }
    let written = async {
        if !costs.is_empty() {
            catalog
                .set_variant_costs(actor, &product.id, &costs)
                .await?;
        }
        if own.is_some() {
            catalog.set_cost(actor, &product.id, own).await?;
        }
        Ok::<(), CatalogError>(())
    };
    match written.await {
        Err(err) if err.is_user_facing() => {
            tracing::warn!(product = %product.id, %err, "the supplier's costs were not recorded");
            Ok(())
        }
        other => other,
    }
}

/// [`cost_linked`] for a product just imported or given new variants:
/// read as it stands now, every cost recorded as AliExpress says it.
async fn cost_loaded<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    product_id: &str,
    links: &[SkuLink],
) -> Result<(), CatalogError> {
    let Some(product) = catalog.load_product(product_id).await? else {
        return Ok(());
    };
    if product.is_archived() {
        return Ok(());
    }
    cost_linked(catalog, actor, &product, links, 0).await
}

fn link_of(sku: &MappedSku, variant_id: Option<String>) -> SkuLink {
    SkuLink {
        sku_id: sku.sku_id.clone(),
        variant_id,
        cost_cents: sku.cost_cents,
    }
}

/// Brings the linked product in step with `product` as just read (`None`:
/// AliExpress no longer has it). `pricer` is what applies, the link's own
/// rule or the shop's, with what the border adds to a cost; without a rule
/// prices are left alone, and so is a price the rule's stays within
/// `tolerance_bps` of (hundredths of a percent). Whether the goods pass the
/// border free is told to the catalog, for the product's margin.
///
/// The product is the merchant's to edit and other reads' to bring in step
/// at the same moment, so a write here that loses to another is no verdict
/// (#770): the product is read again and what is still to change decided
/// again, [`APPLY_ATTEMPTS`] times at most, after which the conflict is the
/// caller's.
pub async fn apply_sync<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    link: &LinkState,
    product: Option<&AeProduct>,
    pricer: impl Into<Pricer<'_>>,
    tolerance_bps: u32,
) -> Result<SyncOutcome, CatalogError> {
    let pricer = pricer.into();
    // What the tries that lost had repriced before they lost.
    let mut repriced = 0;
    for attempt in 1..=APPLY_ATTEMPTS {
        let mut outcome = SyncOutcome::default();
        match apply_once(
            catalog,
            actor,
            link,
            product,
            pricer,
            tolerance_bps,
            &mut outcome,
        )
        .await
        {
            Ok(()) => {
                outcome.repriced += repriced;
                return Ok(outcome);
            }
            Err(CatalogError::Write(WriteError::InvalidOriginalVersion))
                if attempt < APPLY_ATTEMPTS =>
            {
                repriced += outcome.repriced;
            }
            Err(err) => return Err(err),
        }
    }
    Err(WriteError::InvalidOriginalVersion.into())
}

/// One try of [`apply_sync`], from the product as it stands now; `outcome`
/// holds what it changed even when a later write of it failed.
async fn apply_once<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    link: &LinkState,
    product: Option<&AeProduct>,
    pricer: Pricer<'_>,
    tolerance_bps: u32,
    outcome: &mut SyncOutcome,
) -> Result<(), CatalogError> {
    *outcome = SyncOutcome {
        skus: link.skus.clone(),
        offline: product.is_none_or(|product| !product.on_sale()),
        found: link.found.clone(),
        ..Default::default()
    };
    let Some(product_id) = link.product_id.as_deref() else {
        return Ok(());
    };
    let Some(state) = catalog.load_product(product_id).await? else {
        outcome
            .warnings
            .push("the product is gone from the catalog".into());
        return Ok(());
    };
    if state.is_archived() {
        outcome.warnings.push("the product is archived".into());
        return Ok(());
    }
    let currency = state.currency().map(str::to_owned);
    // What the product says of its own border, read when the read has
    // something to say of it: whether it passes free or ships from inside
    // the country, which its margin then follows, and what the rule prices
    // from.
    let mut own = timada_catalog::ProductCosts::default();
    if product.is_some() && !outcome.offline {
        own = catalog.load_product_costs(product_id).await?;
        let free = pricer.at_border == AtBorder::Free;
        if own.border_free != free {
            match catalog.set_border_free(actor, product_id, free).await {
                Ok(()) => own.border_free = free,
                Err(err) if err.is_user_facing() => outcome.warnings.push(format!("border: {err}")),
                Err(err) => return Err(err),
            }
        }
        own.border_free = free;
        let inside = matches!(pricer.at_border, AtBorder::Inside(_));
        if own.shipped_inside != inside {
            match catalog.set_shipped_inside(actor, product_id, inside).await {
                Ok(()) => {}
                Err(err) if err.is_user_facing() => outcome.warnings.push(format!("border: {err}")),
                Err(err) => return Err(err),
            }
        }
        own.shipped_inside = inside;
    }
    let mut skus = Vec::with_capacity(link.skus.len());
    // The combinations' new prices, written in one event after the loop.
    let mut reprices: Vec<VariantPrice> = Vec::new();
    for linked in &link.skus {
        let read = product.and_then(|product| product.sku(&linked.sku_id));
        let available = if outcome.offline {
            0
        } else {
            read.map_or(0, |sku| sku.available)
        };
        // A quote in another currency than the product's is no cost the
        // shop can price from: the stock still counts, the cost and the
        // price stay as they were.
        let misquoted = read.and_then(|sku| quoted_elsewhere(sku, currency.as_deref()));
        let cost_cents = if misquoted.is_some() {
            linked.cost_cents
        } else {
            read.and_then(|sku| sku.cost_cents)
                .unwrap_or(linked.cost_cents)
        };
        if read.is_none() && !outcome.offline {
            outcome
                .warnings
                .push(format!("combination {} is no longer sold", linked.sku_id));
        }
        if let Some(quoted) = &misquoted
            && !outcome.offline
        {
            outcome.warnings.push(format!(
                "combination {} is quoted in {quoted}, not {}; its cost and price were left alone",
                linked.sku_id,
                currency.as_deref().unwrap_or_default()
            ));
        }
        match catalog
            .set_stock(
                actor,
                product_id,
                linked.variant_id.as_deref(),
                shelf_count(available),
            )
            .await
        {
            Ok(()) => {}
            Err(CatalogError::VariantNotFound) => {
                outcome.warnings.push(format!(
                    "the variant of combination {} was removed",
                    linked.sku_id
                ));
                skus.push(SkuLink {
                    cost_cents,
                    ..linked.clone()
                });
                continue;
            }
            Err(err) => return Err(err),
        }
        if let (Some(_), Some(currency)) = (pricer.pricing, currency.as_deref())
            && !outcome.offline
            && read.is_some()
            && misquoted.is_none()
        {
            let price = pricer.price(cost_cents, &own.unit_costs(linked.variant_id.as_deref()));
            let current = match linked.variant_id.as_deref() {
                Some(variant_id) => state
                    .variant(variant_id)
                    .map(|variant| variant.price.amount_cents),
                None => state.price.as_ref().map(|price| price.amount_cents),
            };
            if !current.is_some_and(|current| within(current, price, tolerance_bps)) {
                match linked.variant_id.as_deref() {
                    Some(variant_id) => reprices.push(VariantPrice {
                        variant_id: variant_id.to_owned(),
                        amount_cents: price,
                    }),
                    None => match catalog
                        .price_product(actor, product_id, price, currency)
                        .await
                    {
                        Ok(()) => outcome.repriced += 1,
                        Err(err) if err.is_user_facing() => outcome
                            .warnings
                            .push(format!("combination {}: {err}", linked.sku_id)),
                        Err(err) => return Err(err),
                    },
                }
            }
        }
        skus.push(SkuLink {
            cost_cents,
            ..linked.clone()
        });
    }
    // One event for every combination the read repriced, not one each: a
    // product of a hundred combinations whose supplier moves a quarter of
    // its prices daily would fill its stream in seven years (#472).
    if let Some(currency) = currency.as_deref()
        && !reprices.is_empty()
    {
        match catalog
            .price_variants(actor, product_id, &reprices, currency)
            .await
        {
            Ok(_) => outcome.repriced += reprices.len(),
            Err(err) if err.is_user_facing() => {
                outcome.warnings.push(format!("prices: {err}"));
            }
            Err(err) => return Err(err),
        }
    }
    // The days the delivery service takes: AliExpress's word, always; none
    // given falls back to the shop's default.
    if let Some(product) = product.filter(|_| !outcome.offline)
        && state.delivery_days != product.delivery_days
    {
        match catalog
            .set_product_delivery_days(actor, product_id, product.delivery_days)
            .await
        {
            Ok(()) => {}
            Err(err) if err.is_user_facing() => {
                outcome.warnings.push(format!("delivery time: {err}"))
            }
            Err(err) => return Err(err),
        }
    }
    outcome.found = match product {
        Some(product) if !outcome.offline => {
            found_in(product, &skus, currency.as_deref(), &mut outcome.warnings)
        }
        _ => Vec::new(),
    };
    // The catalog's costs are read only when this read moved one: most
    // reads find the supplier asking what it asked before.
    if skus != link.skus {
        cost_linked(catalog, actor, &state, &skus, tolerance_bps).await?;
    }
    outcome.skus = skus;
    if outcome.offline && state.is_published() {
        catalog.unpublish_product(actor, product_id).await?;
        outcome.unpublished = true;
    }
    Ok(())
}

/// Whether `price` is within `tolerance_bps` of `current`, in hundredths of a
/// percent of `current`: the price as it stands, so moves that add up are not
/// each let through on their own.
fn within(current: u64, price: u64, tolerance_bps: u32) -> bool {
    u128::from(current.abs_diff(price)) * 10_000 <= u128::from(current) * u128::from(tolerance_bps)
}

/// What the shop's rule makes of each combination of `link` as `product`
/// was read for another country than the shop's own: the price the shop
/// would ask were that country's cost its own, in `currency` (what
/// AliExpress was asked for). `own` is what the product says of its own
/// costs; where the border stands is the pricer's, for that country.
///
/// Nothing for an item no longer sold, or a shop that prices by hand: no
/// rule, nothing to start from. A combination AliExpress does not quote
/// for that country, or quotes in another currency, is left out: the
/// thing has no price there.
pub fn cost_amounts(
    link: &LinkState,
    product: &AeProduct,
    currency: &str,
    pricer: Pricer<'_>,
    own: &timada_catalog::ProductCosts,
) -> Vec<timada_catalog::CountryAmount> {
    if pricer.pricing.is_none() || !product.on_sale() {
        return Vec::new();
    }
    link.skus
        .iter()
        .filter_map(|linked| {
            let sku = product.sku(&linked.sku_id)?;
            if quoted_elsewhere(sku, Some(currency)).is_some() {
                return None;
            }
            let costs = timada_catalog::UnitCosts {
                border_free: pricer.at_border == AtBorder::Free,
                inside: matches!(pricer.at_border, AtBorder::Inside(_)),
                ..own.unit_costs(linked.variant_id.as_deref())
            };
            Some(timada_catalog::CountryAmount {
                variant_id: linked.variant_id.clone(),
                amount_cents: pricer.price(sku.cost_cents?, &costs),
                compare_at_cents: None,
            })
        })
        .collect()
}

/// What the supplier asks for each combination of `link` as `product` was
/// read for another country than the shop's own, delivery and what it
/// charges of the border included, in `currency` (what AliExpress was
/// asked for), with what the goods meet at that country's border: what the
/// margins of that country are read with (#970).
///
/// A combination AliExpress does not quote for that country, or quotes in
/// another currency, is left out: its cost there is not known. Nothing at
/// all for an item no longer sold.
pub fn supplier_costs(
    link: &LinkState,
    product: &AeProduct,
    currency: &str,
    at_border: AtBorder<'_>,
) -> timada_catalog::SupplierCosts {
    let costs = if product.on_sale() {
        link.skus
            .iter()
            .filter_map(|linked| {
                let sku = product.sku(&linked.sku_id)?;
                if quoted_elsewhere(sku, Some(currency)).is_some() {
                    return None;
                }
                Some(timada_catalog::CountryUnitCost {
                    variant_id: linked.variant_id.clone(),
                    cost_cents: sku.cost_cents?,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    timada_catalog::SupplierCosts {
        currency: currency.to_ascii_uppercase(),
        costs,
        border_free: at_border == AtBorder::Free,
        shipped_inside: matches!(at_border, AtBorder::Inside(_)),
    }
}

/// The currency `sku` quotes its price in when that is not `currency`.
fn quoted_elsewhere(sku: &AeSku, currency: Option<&str>) -> Option<String> {
    let currency = currency?;
    let quoted = sku.currency.as_deref()?.to_ascii_uppercase();
    (!quoted.eq_ignore_ascii_case(currency)).then_some(quoted)
}

/// The priced combinations of `product` that none of `linked` is, quoted
/// in `currency`; one quoted in another is told in `warnings` instead.
fn found_in(
    product: &AeProduct,
    linked: &[SkuLink],
    currency: Option<&str>,
    warnings: &mut Vec<String>,
) -> Vec<NewSku> {
    product
        .skus
        .iter()
        .filter(|sku| !linked.iter().any(|link| link.sku_id == sku.id))
        .filter_map(|sku| {
            if let Some(quoted) = quoted_elsewhere(sku, currency) {
                warnings.push(format!(
                    "new combination {} is quoted in {quoted}, not {}",
                    sku.id,
                    currency.unwrap_or_default()
                ));
                return None;
            }
            Some(NewSku {
                sku_id: sku.id.clone(),
                selections: selections_of(sku),
                cost_cents: sku.cost_cents?,
                available: sku.available,
                image: sku
                    .properties
                    .iter()
                    .find_map(|property| property.image.as_deref())
                    .map(picture_url),
            })
        })
        .take(MAX_VARIANTS)
        .collect()
}

/// Whether a combination found can become a variant of the product as it
/// now is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fit {
    /// It can: these are its selections, once each value of `new_values`
    /// is added to its option (by id).
    Fits {
        selections: Vec<OptionSelection>,
        new_values: Vec<(String, String)>,
    },
    /// A variant of the product is that combination already.
    Exists(String),
    /// The product does not vary.
    NoVariants,
    /// It varies in a way the product does not.
    NewOption(String),
    /// It names no value for one of the product's options.
    MissingOption(String),
    /// One of its options has all the values it can take.
    TooManyValues(String),
    /// The product has all the variants it can sell.
    TooManyVariants,
    /// The merchant hid this option at another value, so it would not be on
    /// sale.
    OffSale { option: String, value: String },
}

impl Fit {
    pub fn fits(&self) -> bool {
        matches!(self, Self::Fits { .. } | Self::Exists(_))
    }

    /// Why it cannot be added, for the merchant; `None` when it can.
    pub fn reason(&self) -> Option<String> {
        Some(match self {
            Self::Fits { .. } | Self::Exists(_) => return None,
            Self::NoVariants => {
                "The product does not vary: import it again to sell its combinations.".into()
            }
            Self::NewOption(name) => {
                format!("It varies by {name}, which the product does not: import it again.")
            }
            Self::MissingOption(name) => format!("It names no {name}."),
            Self::TooManyValues(name) => format!("{name} has all the values it can take."),
            Self::TooManyVariants => "The product has all the variants it can sell.".into(),
            Self::OffSale { option, value } => {
                format!("{option} is hidden from shoppers at {value}: it would not be on sale.")
            }
        })
    }
}

/// Whether `found` can become a variant of `product`: its options matched
/// by name, its values by spelling (case aside), as an import made them.
pub fn fit(product: &ProductState, found: &NewSku) -> Fit {
    if product.options.is_empty() || product.variants.is_empty() {
        return Fit::NoVariants;
    }
    if let Some((name, _)) = found.selections.iter().find(|(name, _)| {
        !product
            .options
            .iter()
            .any(|option| option.name.eq_ignore_ascii_case(name.trim()))
    }) {
        return Fit::NewOption(name.clone());
    }
    let mut selections = Vec::with_capacity(product.options.len());
    let mut new_values = Vec::new();
    for option in &product.options {
        let Some((_, value)) = found
            .selections
            .iter()
            .find(|(name, _)| option.name.eq_ignore_ascii_case(name.trim()))
        else {
            return Fit::MissingOption(option.name.clone());
        };
        let value = value.trim();
        let value = match option
            .values
            .iter()
            .find(|known| known.eq_ignore_ascii_case(value))
        {
            Some(known) => known.clone(),
            None => {
                if option.values.len() >= MAX_OPTION_VALUES || value.is_empty() {
                    return Fit::TooManyValues(option.name.clone());
                }
                new_values.push((option.id.clone(), value.to_owned()));
                value.to_owned()
            }
        };
        selections.push(OptionSelection {
            option_id: option.id.clone(),
            value,
        });
    }
    if let Some(variant) = product.variant_for(&selections) {
        return Fit::Exists(variant.id.clone());
    }
    if let Some((option, fixed)) =
        product
            .options
            .iter()
            .zip(&selections)
            .find_map(|(option, selection)| {
                let fixed = option.fixed_value.as_ref()?;
                (*fixed != selection.value).then_some((option, fixed))
            })
    {
        return Fit::OffSale {
            option: option.name.clone(),
            value: fixed.clone(),
        };
    }
    if product.variants.len() >= MAX_VARIANTS {
        return Fit::TooManyVariants;
    }
    Fit::Fits {
        selections,
        new_values,
    }
}

/// What [`add_combinations`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddOutcome {
    /// The combinations now variants, for the link to record.
    pub skus: Vec<SkuLink>,
    /// What could not be added, for the merchant to read.
    pub warnings: Vec<String>,
}

/// Adds combinations the link found (`sku_ids`; empty: every one offered)
/// as variants of its product: the values their options lack, their
/// picture (through `images`), a price by `pricer` (the cost without a
/// rule) and their stock. One a variant is already (an add that was not recorded)
/// is linked to it.
pub async fn add_combinations<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    link: &LinkState,
    sku_ids: &[String],
    pricer: impl Into<Pricer<'_>>,
    images: &dyn Images,
) -> Result<AddOutcome, CatalogError> {
    let pricer = pricer.into();
    let mut outcome = AddOutcome::default();
    let Some(product_id) = link.product_id.as_deref() else {
        return Ok(outcome);
    };
    // The product's own border, as its last read left it.
    let own = match pricer.at_border {
        AtBorder::Charged(_) | AtBorder::Inside(_) => catalog
            .load_product_costs(product_id)
            .await?
            .unit_costs(None),
        AtBorder::InCost | AtBorder::Free => timada_catalog::UnitCosts::default(),
    };
    let wanted: Vec<&NewSku> = link
        .offered()
        .filter(|sku| sku_ids.is_empty() || sku_ids.contains(&sku.sku_id))
        .collect();
    // A picture two combinations share is added once.
    let mut pictures: HashMap<String, String> = HashMap::new();
    for found in wanted {
        let Some(product) = catalog.load_product(product_id).await? else {
            outcome
                .warnings
                .push("the product is gone from the catalog".into());
            break;
        };
        if product.is_archived() {
            outcome.warnings.push("the product is archived".into());
            break;
        }
        let variant_id = match fit(&product, found) {
            Fit::Exists(variant_id) => variant_id,
            Fit::Fits {
                selections,
                new_values,
            } => match define(
                catalog,
                actor,
                &product,
                found,
                selections,
                new_values,
                pricer.price(found.cost_cents, &own),
                images,
                &mut pictures,
            )
            .await
            {
                Ok(variant_id) => variant_id,
                Err(err) if err.is_user_facing() => {
                    outcome
                        .warnings
                        .push(format!("combination {}: {err}", found.sku_id));
                    continue;
                }
                Err(err) => return Err(err),
            },
            other => {
                outcome.warnings.push(format!(
                    "combination {}: {}",
                    found.sku_id,
                    other.reason().unwrap_or_default()
                ));
                continue;
            }
        };
        catalog
            .set_stock(
                actor,
                product_id,
                Some(&variant_id),
                shelf_count(found.available),
            )
            .await?;
        outcome.skus.push(SkuLink {
            sku_id: found.sku_id.clone(),
            variant_id: Some(variant_id),
            cost_cents: found.cost_cents,
        });
    }
    cost_loaded(catalog, actor, product_id, &outcome.skus).await?;
    Ok(outcome)
}

/// Defines one combination that fits: its option values, its picture, the
/// variant itself (without its code when another product has it).
#[allow(clippy::too_many_arguments)]
async fn define<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    product: &ProductState,
    found: &NewSku,
    selections: Vec<OptionSelection>,
    new_values: Vec<(String, String)>,
    amount_cents: u64,
    images: &dyn Images,
    pictures: &mut HashMap<String, String>,
) -> Result<String, CatalogError> {
    let currency = product
        .currency()
        .ok_or(CatalogError::InvalidCurrency)?
        .to_owned();
    for (option_id, value) in new_values {
        let Some(option) = product.option(&option_id) else {
            return Err(CatalogError::OptionNotFound);
        };
        let mut values = option.values.clone();
        values.push(value);
        catalog
            .change_option_values(actor, &product.id, &option_id, values)
            .await?;
    }
    let image_id = match &found.image {
        Some(url) => picture(catalog, actor, &product.id, url, images, pictures).await,
        None => None,
    };
    let mut cmd = DefineVariant {
        selections,
        sku: fit_sku(&found.sku_id),
        amount_cents,
        currency,
        image_id,
    };
    match catalog
        .define_variant(actor, &product.id, cmd.clone())
        .await
    {
        Err(CatalogError::SkuTaken) => {
            cmd.sku = None;
            catalog.define_variant(actor, &product.id, cmd).await
        }
        other => other,
    }
}

/// The picture at `url` added to the product, if it could be; one added in
/// the same run is reused.
async fn picture<E: Executor>(
    catalog: &timada_catalog::Command<E>,
    actor: &str,
    product_id: &str,
    url: &str,
    images: &dyn Images,
    pictures: &mut HashMap<String, String>,
) -> Option<String> {
    if let Some(image_id) = pictures.get(url) {
        return Some(image_id.clone());
    }
    let stored = match images.fetch(url).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return None,
        Err(err) => {
            tracing::warn!(url, %err, "picture not fetched");
            return None;
        }
    };
    let added = catalog
        .add_image(
            actor,
            product_id,
            AddImage {
                image_id: stored.image_id.clone(),
                picture: stored.picture,
                alt: String::new(),
            },
        )
        .await;
    match added {
        Ok(()) => {
            pictures.insert(url.to_owned(), stored.image_id.clone());
            Some(stored.image_id)
        }
        Err(err) => {
            tracing::warn!(url, %err, "picture not added");
            images.discard(&stored).await;
            None
        }
    }
}
