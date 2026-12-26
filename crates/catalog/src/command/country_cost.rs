//! What the shop pays for the things a product sells when they go to one
//! country: what its supplier asks for them delivered there, which is not
//! what it asks for the country the shop buys for (#970). One stream per
//! product and country, apart from the product's own costs
//! ([`ProductCost`](crate::aggregator::ProductCost)) and, like them, no
//! storefront's business.

use evento::{Executor, Projection, ProjectionAggregate, metadata::Event};

use crate::aggregator::country_cost::{CostForgotten, CountryCost, SupplierRead};
use crate::command::normalize_country;
use crate::error::CatalogError;
use crate::margin::{CountryUnitCost, ProductCosts, SupplierCosts};
use crate::value_object::{MAX_AMOUNT_CENTS, country_cost_id, normalize_currency};

#[evento::projection(id = id, name = "timada-catalog/CountryCostState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CountryCostState {
    pub id: String,
    pub product_id: String,
    pub country: String,
    /// What the supplier's last read found; `None` once forgotten.
    pub costs: Option<SupplierCosts>,
}

pub fn country_cost_projection<E: Executor>() -> Projection<E, CountryCostState> {
    Projection::new::<CountryCost>()
        .handler(on_supplier_read())
        .handler(on_cost_forgotten())
        .strict()
}

#[evento::handler]
async fn on_supplier_read(
    event: Event<SupplierRead>,
    state: &mut CountryCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.country = event.data.country.to_owned();
    state.costs = Some(SupplierCosts {
        currency: event.data.currency.to_owned(),
        costs: event.data.costs.to_vec(),
        border_free: event.data.border_free,
        shipped_inside: event.data.shipped_inside,
    });
    Ok(())
}

#[evento::handler]
async fn on_cost_forgotten(
    event: Event<CostForgotten>,
    state: &mut CountryCostState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.country = event.data.country.to_owned();
    state.costs = None;
    Ok(())
}

/// What the supplier asks for a product delivered to `country`, as the
/// store has it; `None` while no read said, or once forgotten.
pub async fn load_supplier_costs<E: Executor>(
    executor: &E,
    tenant: &str,
    product_id: &str,
    country: &str,
) -> anyhow::Result<Option<SupplierCosts>> {
    Ok(country_cost_projection()
        .load(country_cost_id(product_id, &country.to_ascii_uppercase()))
        .tenant(tenant)
        .execute(executor)
        .await?
        .and_then(|state| state.costs))
}

/// What the shop pays for the things a product sells when they go to
/// `country`: what its supplier asks for them delivered there where a read
/// said, the product's own costs otherwise. Two reads.
pub async fn load_product_costs_in<E: Executor>(
    executor: &E,
    tenant: &str,
    product_id: &str,
    country: &str,
) -> anyhow::Result<ProductCosts> {
    let costs = super::load_product_costs(executor, tenant, product_id).await?;
    Ok(
        match load_supplier_costs(executor, tenant, product_id, country).await? {
            Some(there) => costs.in_country(&there),
            None => costs,
        },
    )
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Keeps what the supplier asks for a product delivered to `country`,
    /// as a read found it, whole. A read that moves no cost by more than
    /// `tolerance_bps` of what is kept (in hundredths of a percent), adds
    /// or drops none and finds the same border writes nothing; whether it
    /// wrote.
    pub async fn record_supplier_costs(
        &self,
        actor: &str,
        product_id: &str,
        country: &str,
        read: SupplierCosts,
        tolerance_bps: u32,
        routing_key: Option<String>,
    ) -> Result<bool, CatalogError> {
        let country = normalize_country(country)?;
        let currency = normalize_currency(&read.currency)?;
        if read
            .costs
            .iter()
            .any(|cost| cost.cost_cents > MAX_AMOUNT_CENTS)
        {
            return Err(CatalogError::InvalidAmount);
        }
        let read = SupplierCosts { currency, ..read };
        let state = self.load_country_cost_state(product_id, &country).await?;
        let known = state.as_ref().and_then(|state| state.costs.as_ref());
        if known.is_some_and(|known| known.stands_for(&read, tolerance_bps)) {
            return Ok(false);
        }
        write_country_cost(state.as_ref(), product_id, &country)?
            .routing_key_opt(routing_key)
            .event(&SupplierRead {
                product_id: product_id.to_owned(),
                country,
                currency: read.currency,
                costs: read.costs,
                border_free: read.border_free,
                shipped_inside: read.shipped_inside,
                read_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(true)
    }

    /// Forgets what the supplier asked for a product delivered to
    /// `country`: it no longer delivers there, or the product is no longer
    /// its item. The product's own costs count there again. A country
    /// nothing is kept for is a no-op.
    pub async fn forget_supplier_costs(
        &self,
        actor: &str,
        product_id: &str,
        country: &str,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let country = normalize_country(country)?;
        let Some(state) = self.load_country_cost_state(product_id, &country).await? else {
            return Ok(());
        };
        if state.costs.is_none() {
            return Ok(());
        }
        state
            .write()?
            .routing_key_opt(routing_key)
            .event(&CostForgotten {
                product_id: product_id.to_owned(),
                country,
                forgotten_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }
}

/// A write to a product's costs in a country at the version `state` was
/// read at: the stream's first when no read said anything of it yet.
fn write_country_cost(
    state: Option<&CountryCostState>,
    product_id: &str,
    country: &str,
) -> Result<evento::WriteBuilder, CatalogError> {
    match state {
        Some(state) => Ok(state.write()?),
        None => {
            let mut write = evento::append(country_cost_id(product_id, country));
            write.original_version(0);
            Ok(write)
        }
    }
}

impl<E: Executor> super::Command<E> {
    /// What the supplier asks for a product delivered to `country`; `None`
    /// while no read said.
    pub async fn load_supplier_costs(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<Option<SupplierCosts>> {
        load_supplier_costs(&self.executor, &self.tenant, product_id, country).await
    }

    /// [`load_product_costs_in`] for this shop.
    pub async fn load_product_costs_in(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<ProductCosts> {
        load_product_costs_in(&self.executor, &self.tenant, product_id, country).await
    }

    async fn load_country_cost_state(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<Option<CountryCostState>> {
        country_cost_projection()
            .load(country_cost_id(product_id, country))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }
}

/// One thing's cost, for those who build a read.
pub fn unit_cost(variant_id: Option<&str>, cost_cents: u64) -> CountryUnitCost {
    CountryUnitCost {
        variant_id: variant_id.map(str::to_owned),
        cost_cents,
    }
}
