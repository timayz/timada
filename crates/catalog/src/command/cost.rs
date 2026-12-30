//! What the shop pays: for one of each thing it sells, and for a sale
//! whatever it sells. Nothing here is ever shown to a shopper; a margin is
//! worked out from it ([`Margin`](crate::Margin)).

use evento::{Executor, Projection, ProjectionAggregate, metadata::Event};

use std::collections::BTreeMap;

use crate::aggregator::{
    BorderFreeSet, CostSet, CountryCostsForgotten, CountryCostsSet, ImportShareSet, MarginTiersSet,
    OwnCostsSet, OwnImportShareSet, SaleCostsSet, SentFromOutsideSet, ShippedInsideSet,
    SupplierTaxSet, VariantCostsSet,
};
use crate::command::normalize_country;
use crate::error::CatalogError;
use crate::margin::{
    CountryCosts, MAX_COST_COUNTRIES, MAX_FEE_BPS, MAX_IMPORT_BPS, MarginTiers, ProductCosts,
    ShopCosts,
};
use crate::value_object::{
    FEED_LABELS, MAX_AMOUNT_CENTS, VariantCost, normalize_currency, product_cost_id, sale_costs_id,
};

#[evento::projection(id = id, name = "timada-catalog/ProductCostState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ProductCostState {
    pub id: String,
    pub product_id: String,
    pub costs: ProductCosts,
}

pub fn product_cost_projection<E: Executor>() -> Projection<E, ProductCostState> {
    Projection::new::<crate::aggregator::ProductCost>()
        .handler(on_cost_set())
        .handler(on_variant_costs_set())
        .handler(on_own_costs_set())
        .handler(on_own_import_share_set())
        .handler(on_border_free_set())
        .handler(on_shipped_inside_set())
        .handler(on_sent_from_outside_set())
        .strict()
}

#[evento::handler]
async fn on_cost_set(event: Event<CostSet>, state: &mut ProductCostState) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.costs.cost_cents = event.data.amount_cents;
    Ok(())
}

#[evento::handler]
async fn on_variant_costs_set(
    event: Event<VariantCostsSet>,
    state: &mut ProductCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    for cost in event.data.costs.iter() {
        match cost.amount_cents {
            Some(amount_cents) => {
                state
                    .costs
                    .variants
                    .insert(cost.variant_id.to_owned(), amount_cents);
            }
            None => {
                state.costs.variants.remove(&cost.variant_id);
            }
        }
    }
    Ok(())
}

#[evento::handler]
async fn on_own_costs_set(
    event: Event<OwnCostsSet>,
    state: &mut ProductCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.costs.own_shipping_cents = event.data.shipping_cents;
    state.costs.own_import_cents = event.data.import_cents;
    Ok(())
}

#[evento::handler]
async fn on_own_import_share_set(
    event: Event<OwnImportShareSet>,
    state: &mut ProductCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.costs.own_import_bps = event.data.import_bps;
    Ok(())
}

#[evento::handler]
async fn on_border_free_set(
    event: Event<BorderFreeSet>,
    state: &mut ProductCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.costs.border_free = event.data.free;
    Ok(())
}

#[evento::handler]
async fn on_shipped_inside_set(
    event: Event<ShippedInsideSet>,
    state: &mut ProductCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.costs.shipped_inside = event.data.inside;
    Ok(())
}

#[evento::handler]
async fn on_sent_from_outside_set(
    event: Event<SentFromOutsideSet>,
    state: &mut ProductCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.costs.sent_from_outside = event.data.outside;
    Ok(())
}

/// What the shop pays for the things a product sells, as the store has
/// it; `tenant` is the one the stream is in. Nothing said is the default.
pub async fn load_product_costs<E: Executor>(
    executor: &E,
    tenant: &str,
    product_id: &str,
) -> anyhow::Result<ProductCosts> {
    Ok(product_cost_projection()
        .load(product_cost_id(product_id))
        .tenant(tenant)
        .execute(executor)
        .await?
        .map(|state| state.costs)
        .unwrap_or_default())
}

#[evento::projection(id = id, name = "timada-catalog/SaleCostsState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct SaleCostsState {
    pub id: String,
    /// What a sale costs the shop beyond the goods; `None` while it said
    /// nothing.
    pub costs: Option<ShopCosts>,
    /// How its margins are graded; `None` is [`MarginTiers::default`].
    pub tiers: Option<MarginTiers>,
    /// What a sale costs in the countries that are not the shop's usual,
    /// by country.
    pub countries: BTreeMap<String, CountryCosts>,
}

impl SaleCostsState {
    /// The countries that would have an amount forgotten were the shop's
    /// costs told in `currency`: those that said one in the currency the
    /// costs are in today ([`CountryCosts::in_another_currency`]).
    pub fn countries_told_in_another(&self, currency: &str) -> Vec<&str> {
        if self
            .costs
            .as_ref()
            .is_none_or(|costs| costs.currency.eq_ignore_ascii_case(currency.trim()))
        {
            return Vec::new();
        }
        self.countries
            .iter()
            .filter(|(_, costs)| costs.in_another_currency() != **costs)
            .map(|(country, _)| country.as_str())
            .collect()
    }

    /// What a sale to `country` costs the shop beyond the goods: what the
    /// country said where it said, the shop's usual for the rest and for a
    /// country that said nothing. `None` while the shop said nothing.
    pub fn costs_in(&self, country: &str) -> Option<ShopCosts> {
        let costs = self.costs.as_ref()?;
        Some(
            match self.countries.get(country.to_ascii_uppercase().as_str()) {
                Some(there) => costs.in_country(there),
                None => costs.clone(),
            },
        )
    }

    /// [`Self::costs_in`] for a sale whose country may not be known: the
    /// shop's usual then.
    pub fn costs_for(&self, country: Option<&str>) -> Option<ShopCosts> {
        match country {
            Some(country) => self.costs_in(country),
            None => self.costs.clone(),
        }
    }

    /// How the shop grades its margins, as it set them or as a shop that
    /// set nothing does.
    pub fn tiers(&self) -> MarginTiers {
        self.tiers.unwrap_or_default()
    }
}

pub fn sale_costs_projection<E: Executor>() -> Projection<E, SaleCostsState> {
    Projection::new::<crate::aggregator::SaleCosts>()
        .handler(on_sale_costs_set())
        .handler(on_import_share_set())
        .handler(on_supplier_tax_set())
        .handler(on_country_costs_set())
        .handler(on_country_costs_forgotten())
        .handler(on_margin_tiers_set())
        .strict()
}

#[evento::handler]
async fn on_sale_costs_set(
    event: Event<SaleCostsSet>,
    state: &mut SaleCostsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    // Costs told in another currency: what each country said as an amount
    // was in the one left, and is forgotten.
    if state
        .costs
        .as_ref()
        .is_some_and(|costs| costs.currency != event.data.currency)
    {
        state.countries = std::mem::take(&mut state.countries)
            .into_iter()
            .map(|(country, costs)| (country, costs.in_another_currency()))
            .filter(|(_, costs)| !costs.is_empty())
            .collect();
    }
    state.costs = Some(ShopCosts {
        currency: event.data.currency.to_owned(),
        shipping_cents: event.data.shipping_cents,
        import_cents: event.data.import_cents,
        // The share and the supplier's tax have their own events, and stay
        // through this one.
        import_bps: state.costs.as_ref().map_or(0, |costs| costs.import_bps),
        supplier_tax_bps: state
            .costs
            .as_ref()
            .map_or(0, |costs| costs.supplier_tax_bps),
        fixed_cents: event.data.fixed_cents,
        payment_fee_bps: event.data.payment_fee_bps,
        payment_fee_cents: event.data.payment_fee_cents,
        conversion_bps: 0,
    });
    Ok(())
}

#[evento::handler]
async fn on_country_costs_set(
    event: Event<CountryCostsSet>,
    state: &mut SaleCostsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state
        .countries
        .insert(event.data.country.to_owned(), event.data.costs);
    Ok(())
}

#[evento::handler]
async fn on_country_costs_forgotten(
    event: Event<CountryCostsForgotten>,
    state: &mut SaleCostsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.countries.remove(&event.data.country);
    Ok(())
}

#[evento::handler]
async fn on_import_share_set(
    event: Event<ImportShareSet>,
    state: &mut SaleCostsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if let Some(costs) = &mut state.costs {
        costs.import_bps = event.data.import_bps;
    }
    Ok(())
}

#[evento::handler]
async fn on_supplier_tax_set(
    event: Event<SupplierTaxSet>,
    state: &mut SaleCostsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if let Some(costs) = &mut state.costs {
        costs.supplier_tax_bps = event.data.tax_bps;
    }
    Ok(())
}

#[evento::handler]
async fn on_margin_tiers_set(
    event: Event<MarginTiersSet>,
    state: &mut SaleCostsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.tiers = Some(MarginTiers {
        medium_from_bps: event.data.medium_from_bps,
        high_from_bps: event.data.high_from_bps,
        feed_label: event.data.feed_label,
    });
    Ok(())
}

/// The shop's sale costs as the store has them; `tenant` is the one the
/// stream is in. A shop that said nothing has the default state.
pub async fn load_sale_costs<E: Executor>(
    executor: &E,
    tenant: &str,
) -> anyhow::Result<SaleCostsState> {
    Ok(sale_costs_projection()
        .load(sale_costs_id())
        .tenant(tenant)
        .execute(executor)
        .await?
        .unwrap_or_default())
}

fn require_amount(amount_cents: u64) -> Result<(), CatalogError> {
    if amount_cents > MAX_AMOUNT_CENTS {
        return Err(CatalogError::InvalidAmount);
    }
    Ok(())
}

fn require_import_share(import_bps: u32) -> Result<(), CatalogError> {
    if import_bps > MAX_IMPORT_BPS {
        return Err(CatalogError::InvalidImportShare);
    }
    Ok(())
}

/// What a product costs the shop its own way, where that is not the shop's
/// usual; `None` is the shop's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnCosts {
    pub shipping_cents: Option<u64>,
    /// What the border charges for one whatever it is worth.
    pub import_cents: Option<u64>,
    /// And as a share of what one is worth, in basis points.
    pub import_bps: Option<u32>,
}

impl OwnCosts {
    /// What `costs` say of them.
    pub fn of(costs: &ProductCosts) -> Self {
        Self {
            shipping_cents: costs.own_shipping_cents,
            import_cents: costs.own_import_cents,
            import_bps: costs.own_import_bps,
        }
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Says what the shop pays for one of a product sold as is, in the
    /// product's currency; `None` forgets it. Refused on a product sold
    /// through its combinations, each of which has its own. The same is a
    /// no-op.
    pub async fn set_cost(
        &self,
        actor: &str,
        product_id: &str,
        amount_cents: Option<u64>,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        amount_cents.map(require_amount).transpose()?;
        let product = self.require_editable(product_id).await?;
        if !product.variants.is_empty() {
            return Err(CatalogError::CostOnVariants);
        }
        let state = self.load_product_cost_state(product_id).await?;
        if state.as_ref().and_then(|state| state.costs.cost_cents) == amount_cents {
            return Ok(());
        }
        write_product_cost(state.as_ref(), product_id)?
            .routing_key_opt(routing_key)
            .event(&CostSet {
                product_id: product_id.to_owned(),
                amount_cents,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says what the shop pays for one of several combinations at once, in
    /// one event; `None` forgets a cost. Those already at their cost are
    /// left out, and none left is a no-op; whether any was set. Every one
    /// must be a combination of the product, at a valid amount, or nothing
    /// is set.
    pub async fn set_variant_costs(
        &self,
        actor: &str,
        product_id: &str,
        costs: &[VariantCost],
        routing_key: Option<String>,
    ) -> Result<bool, CatalogError> {
        for cost in costs {
            cost.amount_cents.map(require_amount).transpose()?;
        }
        let product = self.require_editable(product_id).await?;
        let state = self.load_product_cost_state(product_id).await?;
        let known = |variant_id: &str| {
            state
                .as_ref()
                .and_then(|state| state.costs.cost_of(Some(variant_id)))
        };
        let mut changed: Vec<VariantCost> = Vec::with_capacity(costs.len());
        for cost in costs {
            if product.variant(&cost.variant_id).is_none() {
                return Err(CatalogError::VariantNotFound);
            }
            if known(&cost.variant_id) != cost.amount_cents
                && !changed
                    .iter()
                    .any(|known| known.variant_id == cost.variant_id)
            {
                changed.push(cost.clone());
            }
        }
        if changed.is_empty() {
            return Ok(false);
        }
        write_product_cost(state.as_ref(), product_id)?
            .routing_key_opt(routing_key)
            .event(&VariantCostsSet {
                product_id: product_id.to_owned(),
                costs: changed,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(true)
    }

    /// Says what the shop pays for one of everything the product sells:
    /// the product itself when it is sold as is, each of its combinations
    /// otherwise. What costing many products at once does to each.
    pub async fn set_every_cost(
        &self,
        actor: &str,
        product_id: &str,
        amount_cents: Option<u64>,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let product = self.require_editable(product_id).await?;
        if product.variants.is_empty() {
            return self
                .set_cost_opt(actor, product_id, amount_cents, routing_key)
                .await;
        }
        let costs: Vec<VariantCost> = product
            .variants
            .iter()
            .map(|variant| VariantCost {
                variant_id: variant.id.clone(),
                amount_cents,
            })
            .collect();
        self.set_variant_costs_opt(actor, product_id, &costs, routing_key)
            .await?;
        Ok(())
    }

    /// Says what sending one and importing one cost the shop for this
    /// product, where they are not the shop's usual; `None` goes back to
    /// the shop's. The border is an amount and a share of what one is
    /// worth: a product that says either says both, the one left out being
    /// nothing. The same is a no-op.
    pub async fn set_own_costs(
        &self,
        actor: &str,
        product_id: &str,
        own: OwnCosts,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        own.shipping_cents.map(require_amount).transpose()?;
        own.import_cents.map(require_amount).transpose()?;
        own.import_bps.map(require_import_share).transpose()?;
        self.require_editable(product_id).await?;
        let state = self.load_product_cost_state(product_id).await?;
        let known = state
            .as_ref()
            .map(|state| OwnCosts::of(&state.costs))
            .unwrap_or_default();
        if known == own {
            return Ok(());
        }
        let mut write = write_product_cost(state.as_ref(), product_id)?;
        if (known.shipping_cents, known.import_cents) != (own.shipping_cents, own.import_cents) {
            write.event(&OwnCostsSet {
                product_id: product_id.to_owned(),
                shipping_cents: own.shipping_cents,
                import_cents: own.import_cents,
                set_by: actor.to_owned(),
            });
        }
        if known.import_bps != own.import_bps {
            write.event(&OwnImportShareSet {
                product_id: product_id.to_owned(),
                import_bps: own.import_bps,
                set_by: actor.to_owned(),
            });
        }
        write
            .routing_key_opt(routing_key)
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says whether the product pays nothing at the border, as a supplier's
    /// read found: shipped from inside the country it goes to, or charged
    /// duty paid. The same is a no-op, and so is a product without costs
    /// said not to be free.
    pub async fn set_border_free(
        &self,
        actor: &str,
        product_id: &str,
        free: bool,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        self.require_editable(product_id).await?;
        let state = self.load_product_cost_state(product_id).await?;
        if state.as_ref().is_some_and(|state| state.costs.border_free) == free {
            return Ok(());
        }
        write_product_cost(state.as_ref(), product_id)?
            .routing_key_opt(routing_key)
            .event(&BorderFreeSet {
                product_id: product_id.to_owned(),
                free,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says whether the shop sends the product itself from outside the EU:
    /// the merchant's word, which counts while no supplier's item stands
    /// behind the product. The same is a no-op, and so is a product without
    /// costs said not to be.
    pub async fn set_sent_from_outside(
        &self,
        actor: &str,
        product_id: &str,
        outside: bool,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        self.require_editable(product_id).await?;
        let state = self.load_product_cost_state(product_id).await?;
        if state
            .as_ref()
            .is_some_and(|state| state.costs.sent_from_outside)
            == outside
        {
            return Ok(());
        }
        write_product_cost(state.as_ref(), product_id)?
            .routing_key_opt(routing_key)
            .event(&SentFromOutsideSet {
                product_id: product_id.to_owned(),
                outside,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says whether a supplier's read found the product shipped from inside
    /// the country it goes to, where the supplier's tax stands in for the
    /// border. The same is a no-op, and so is a product without costs said
    /// not to be.
    pub async fn set_shipped_inside(
        &self,
        actor: &str,
        product_id: &str,
        inside: bool,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        self.require_editable(product_id).await?;
        let state = self.load_product_cost_state(product_id).await?;
        if state
            .as_ref()
            .is_some_and(|state| state.costs.shipped_inside)
            == inside
        {
            return Ok(());
        }
        write_product_cost(state.as_ref(), product_id)?
            .routing_key_opt(routing_key)
            .event(&ShippedInsideSet {
                product_id: product_id.to_owned(),
                inside,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says what a sale costs the shop beyond the goods. The same is a
    /// no-op.
    pub async fn set_sale_costs(
        &self,
        actor: &str,
        costs: ShopCosts,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let currency = normalize_currency(&costs.currency)?;
        for amount in [
            costs.shipping_cents,
            costs.import_cents,
            costs.fixed_cents,
            costs.payment_fee_cents,
        ] {
            require_amount(amount)?;
        }
        if costs.payment_fee_bps > MAX_FEE_BPS {
            return Err(CatalogError::InvalidFee);
        }
        require_import_share(costs.import_bps)?;
        if costs.supplier_tax_bps > MAX_FEE_BPS {
            return Err(CatalogError::InvalidSupplierTax);
        }
        // The shop's usual sale is paid in its own currency: only a country
        // says what turning a payment costs.
        let costs = ShopCosts {
            currency,
            conversion_bps: 0,
            ..costs
        };
        let state = self.load_sale_costs().await?;
        if state.costs.as_ref() == Some(&costs) {
            return Ok(());
        }
        let known_share = state.costs.as_ref().map_or(0, |known| known.import_bps);
        let known_tax = state
            .costs
            .as_ref()
            .map_or(0, |known| known.supplier_tax_bps);
        let mut write = self.write_sale_costs(&state)?;
        // The share and the supplier's tax aside, which have their own
        // events.
        let rest = ShopCosts {
            import_bps: known_share,
            supplier_tax_bps: known_tax,
            ..costs.clone()
        };
        if state.costs.as_ref() != Some(&rest) {
            write.event(&SaleCostsSet {
                currency: costs.currency,
                shipping_cents: costs.shipping_cents,
                import_cents: costs.import_cents,
                fixed_cents: costs.fixed_cents,
                payment_fee_bps: costs.payment_fee_bps,
                payment_fee_cents: costs.payment_fee_cents,
                set_by: actor.to_owned(),
            });
        }
        if known_share != costs.import_bps {
            write.event(&ImportShareSet {
                import_bps: costs.import_bps,
                set_by: actor.to_owned(),
            });
        }
        if known_tax != costs.supplier_tax_bps {
            write.event(&SupplierTaxSet {
                tax_bps: costs.supplier_tax_bps,
                set_by: actor.to_owned(),
            });
        }
        write
            .routing_key_opt(routing_key)
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says what a sale to `country` costs where that is not the shop's
    /// usual, in the currency of the shop's costs, which are said first;
    /// what the country said before is replaced. Costs that say nothing
    /// forget the country: it counts the shop's usual again. The same is a
    /// no-op.
    pub async fn set_country_costs(
        &self,
        actor: &str,
        country: &str,
        costs: CountryCosts,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let country = normalize_country(country)?;
        for amount in [
            costs.shipping_cents,
            costs.import_cents,
            costs.payment_fee_cents,
        ]
        .into_iter()
        .flatten()
        {
            require_amount(amount)?;
        }
        if costs.payment_fee_bps.is_some_and(|bps| bps > MAX_FEE_BPS) {
            return Err(CatalogError::InvalidFee);
        }
        costs.import_bps.map(require_import_share).transpose()?;
        if costs.conversion_bps > MAX_FEE_BPS {
            return Err(CatalogError::InvalidConversion);
        }
        let state = self.load_sale_costs().await?;
        let known = state.countries.get(&country).copied();
        if known.unwrap_or_default() == costs {
            return Ok(());
        }
        let mut write = self.write_sale_costs(&state)?;
        if costs.is_empty() {
            write.event(&CountryCostsForgotten {
                country,
                forgotten_by: actor.to_owned(),
            });
        } else {
            if state.costs.is_none() {
                return Err(CatalogError::SaleCostsMissing);
            }
            if known.is_none() && state.countries.len() >= MAX_COST_COUNTRIES {
                return Err(CatalogError::TooManyCostCountries);
            }
            write.event(&CountryCostsSet {
                country,
                costs,
                set_by: actor.to_owned(),
            });
        }
        write
            .routing_key_opt(routing_key)
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says from which share of the price a margin is medium and high, and
    /// which label of the feed carries the tier. A high margin starts above
    /// a medium one, both under the whole price. The same is a no-op.
    pub async fn set_margin_tiers(
        &self,
        actor: &str,
        tiers: MarginTiers,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        if tiers.medium_from_bps == 0
            || tiers.medium_from_bps >= tiers.high_from_bps
            || tiers.high_from_bps >= 10_000
            || tiers
                .feed_label
                .is_some_and(|label| usize::from(label) >= FEED_LABELS)
        {
            return Err(CatalogError::InvalidMarginTiers);
        }
        let state = self.load_sale_costs().await?;
        if state.tiers() == tiers {
            return Ok(());
        }
        // One label says one thing: not the tier and "out of ads" at once.
        if tiers.feed_label.is_some() && tiers.feed_label == self.load_feed_ads_label().await? {
            return Err(CatalogError::FeedLabelTaken);
        }
        self.write_sale_costs(&state)?
            .routing_key_opt(routing_key)
            .event(&MarginTiersSet {
                medium_from_bps: tiers.medium_from_bps,
                high_from_bps: tiers.high_from_bps,
                feed_label: tiers.feed_label,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }
}

/// A write to a product's costs at the version `state` was read at: the
/// stream's first when the shop said nothing of the product yet.
fn write_product_cost(
    state: Option<&ProductCostState>,
    product_id: &str,
) -> Result<evento::WriteBuilder, CatalogError> {
    match state {
        Some(state) => Ok(state.write()?),
        None => {
            let mut write = evento::append(product_cost_id(product_id));
            write.original_version(0);
            Ok(write)
        }
    }
}

impl<E: Executor> super::Command<E> {
    /// What the shop pays for the things a product sells; nothing said is
    /// the default.
    pub async fn load_product_costs(&self, product_id: &str) -> anyhow::Result<ProductCosts> {
        load_product_costs(&self.executor, &self.tenant, product_id).await
    }

    async fn load_product_cost_state(
        &self,
        product_id: &str,
    ) -> anyhow::Result<Option<ProductCostState>> {
        product_cost_projection()
            .load(product_cost_id(product_id))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// What a sale costs the shop and how it grades its margins; the
    /// default state for a shop that said nothing.
    pub async fn load_sale_costs(&self) -> anyhow::Result<SaleCostsState> {
        load_sale_costs(&self.executor, &self.tenant).await
    }

    /// A write to the shop's sale costs at the version `state` was read at:
    /// the stream's first when it said nothing yet.
    fn write_sale_costs(
        &self,
        state: &SaleCostsState,
    ) -> Result<evento::WriteBuilder, CatalogError> {
        if state.id.is_empty() {
            let mut write = evento::append(sale_costs_id());
            write.original_version(0);
            Ok(write)
        } else {
            Ok(state.write()?)
        }
    }
}
