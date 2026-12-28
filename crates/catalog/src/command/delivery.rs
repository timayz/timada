//! How long delivery takes: per product, else the shop's default; and to a
//! country that is not the shop's usual, per product and country, else the
//! shop's for that country (#970).

use std::collections::BTreeMap;

use evento::{Executor, Projection, ProjectionAggregate, metadata::Event};

use crate::aggregator::country_delivery::{
    CountryDaysSet, CountryDefaultDaysSet, CountryDelivery, CountryDeliveryDefaults,
};
use crate::aggregator::{DefaultDeliveryDaysSet, DeliveryDaysSet};
use crate::command::normalize_country;
use crate::error::CatalogError;
use crate::value_object::{
    DeliveryDays, country_delivery_defaults_id, country_delivery_id, delivery_default_id,
};

/// The most countries a shop gives a delivery time of its own.
pub const MAX_DELIVERY_COUNTRIES: usize = 60;

#[evento::projection(id = id, name = "timada-catalog/CountryDeliveryState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CountryDeliveryState {
    pub id: String,
    pub product_id: String,
    pub country: String,
    pub days: Option<DeliveryDays>,
}

pub fn country_delivery_projection<E: Executor>() -> Projection<E, CountryDeliveryState> {
    country_delivery_reading().strict()
}

/// [`country_delivery_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn country_delivery_reading<E: Executor>() -> Projection<E, CountryDeliveryState> {
    Projection::new::<CountryDelivery>().handler(on_country_days_set())
}

#[evento::handler]
async fn on_country_days_set(
    event: Event<CountryDaysSet>,
    state: &mut CountryDeliveryState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.country = event.data.country.to_owned();
    state.days = event.data.days;
    Ok(())
}

#[evento::projection(id = id, name = "timada-catalog/CountryDeliveryDefaultsState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CountryDeliveryDefaultsState {
    pub id: String,
    /// The shop's delivery time to each country that has one of its own.
    pub countries: BTreeMap<String, DeliveryDays>,
}

pub fn country_delivery_defaults_projection<E: Executor>()
-> Projection<E, CountryDeliveryDefaultsState> {
    country_delivery_defaults_reading().strict()
}

/// [`country_delivery_defaults_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn country_delivery_defaults_reading<E: Executor>()
-> Projection<E, CountryDeliveryDefaultsState> {
    Projection::new::<CountryDeliveryDefaults>().handler(on_country_default_days_set())
}

#[evento::handler]
async fn on_country_default_days_set(
    event: Event<CountryDefaultDaysSet>,
    state: &mut CountryDeliveryDefaultsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    match event.data.days {
        Some(days) => {
            state.countries.insert(event.data.country.to_owned(), days);
        }
        None => {
            state.countries.remove(&event.data.country);
        }
    }
    Ok(())
}

/// How long delivery of a product takes to `country`, as the store has it,
/// when something was said of the product for that country.
pub async fn load_country_delivery_days<E: Executor>(
    executor: &E,
    tenant: &str,
    product_id: &str,
    country: &str,
) -> anyhow::Result<Option<DeliveryDays>> {
    Ok(country_delivery_projection()
        .load(country_delivery_id(
            product_id,
            &country.to_ascii_uppercase(),
        ))
        .tenant(tenant)
        .execute(executor)
        .await?
        .and_then(|state| state.days))
}

/// The shop's delivery time to each country that has one of its own, as
/// the store has them.
pub async fn load_country_delivery_defaults<E: Executor>(
    executor: &E,
    tenant: &str,
) -> anyhow::Result<BTreeMap<String, DeliveryDays>> {
    Ok(country_delivery_defaults_projection()
        .load(country_delivery_defaults_id())
        .tenant(tenant)
        .execute(executor)
        .await?
        .map(|state| state.countries)
        .unwrap_or_default())
}

#[evento::projection(id = id, name = "timada-catalog/DeliveryDefaultState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct DeliveryDefaultState {
    pub id: String,
    pub days: Option<DeliveryDays>,
}

pub fn delivery_default_projection<E: Executor>() -> Projection<E, DeliveryDefaultState> {
    delivery_default_reading().strict()
}

/// [`delivery_default_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn delivery_default_reading<E: Executor>() -> Projection<E, DeliveryDefaultState> {
    Projection::new::<crate::aggregator::DeliveryDefault>().handler(on_default_delivery_days_set())
}

#[evento::handler]
async fn on_default_delivery_days_set(
    event: Event<DefaultDeliveryDaysSet>,
    state: &mut DeliveryDefaultState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.days = event.data.days;
    Ok(())
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Sets how long delivery of the product takes; `None` falls back to the
    /// shop's default. The same days are a no-op.
    pub async fn set_product_delivery_days(
        &self,
        actor: &str,
        product_id: &str,
        days: Option<DeliveryDays>,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        if let Some(days) = days {
            DeliveryDays::new(days.min, days.max)?;
        }
        let product = self.require_editable(product_id).await?;
        if product.delivery_days == days {
            return Ok(());
        }
        product
            .write()?
            .routing_key_opt(routing_key)
            .event(&DeliveryDaysSet {
                days,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Says how long delivery of the product takes to `country`; `None`
    /// says nothing of that country any more, and the product's own time
    /// counts there again. What a supplier's read for that country finds.
    /// The same days are a no-op.
    pub async fn set_country_delivery_days(
        &self,
        actor: &str,
        product_id: &str,
        country: &str,
        days: Option<DeliveryDays>,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        if let Some(days) = days {
            DeliveryDays::new(days.min, days.max)?;
        }
        let country = normalize_country(country)?;
        let state = country_delivery_projection()
            .load(country_delivery_id(product_id, &country))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?;
        if state.as_ref().and_then(|state| state.days) == days {
            return Ok(());
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(country_delivery_id(product_id, &country));
                write.original_version(0);
                write
            }
        };
        write
            .routing_key_opt(routing_key)
            .event(&CountryDaysSet {
                product_id: product_id.to_owned(),
                country,
                days,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Sets the delivery time to `country` of every product that gives
    /// none there; `None` goes back to the shop's usual. The same days are
    /// a no-op.
    pub async fn set_country_default_delivery_days(
        &self,
        actor: &str,
        country: &str,
        days: Option<DeliveryDays>,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        if let Some(days) = days {
            DeliveryDays::new(days.min, days.max)?;
        }
        let country = normalize_country(country)?;
        let state = country_delivery_defaults_projection()
            .load(country_delivery_defaults_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?;
        let known = state
            .as_ref()
            .and_then(|state| state.countries.get(&country))
            .copied();
        if known == days {
            return Ok(());
        }
        if known.is_none()
            && state
                .as_ref()
                .is_some_and(|state| state.countries.len() >= MAX_DELIVERY_COUNTRIES)
        {
            return Err(CatalogError::TooManyDeliveryCountries);
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(country_delivery_defaults_id());
                write.original_version(0);
                write
            }
        };
        write
            .routing_key_opt(routing_key)
            .event(&CountryDefaultDaysSet {
                country,
                days,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Sets the delivery time of every product that gives none; `None`
    /// announces none. The same days are a no-op.
    pub async fn set_default_delivery_days(
        &self,
        actor: &str,
        days: Option<DeliveryDays>,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        if let Some(days) = days {
            DeliveryDays::new(days.min, days.max)?;
        }
        let state = self.load_delivery_default_state().await?;
        if state.as_ref().and_then(|state| state.days) == days {
            return Ok(());
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(delivery_default_id());
                write.original_version(0);
                write
            }
        };
        write
            .routing_key_opt(routing_key)
            .event(&DefaultDeliveryDaysSet {
                days,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }
}

impl<E: Executor> super::Command<E> {
    /// The shop's default delivery time, if it gives one.
    pub async fn load_default_delivery_days(&self) -> anyhow::Result<Option<DeliveryDays>> {
        Ok(self
            .load_delivery_default_state()
            .await?
            .and_then(|state| state.days))
    }

    /// How long delivery of a product takes to `country`, when something
    /// was said of the product for that country.
    pub async fn load_country_delivery_days(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<Option<DeliveryDays>> {
        load_country_delivery_days(&self.executor, &self.tenant, product_id, country).await
    }

    /// The shop's delivery time to each country that has one of its own.
    pub async fn load_country_delivery_defaults(
        &self,
    ) -> anyhow::Result<BTreeMap<String, DeliveryDays>> {
        load_country_delivery_defaults(&self.executor, &self.tenant).await
    }

    async fn load_delivery_default_state(&self) -> anyhow::Result<Option<DeliveryDefaultState>> {
        delivery_default_projection()
            .load(delivery_default_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }
}
