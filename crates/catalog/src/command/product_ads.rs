//! The countries a product is kept out of the ads of, one at a time (#1218):
//! a product whose clicks cost more than it sells for in Germany may sell
//! in France, so the mark that keeps it out of every country's ads
//! ([`Product::AdsExcluded`](crate::aggregator::Product)) would take it
//! out of France's on Germany's word. One stream per product, apart from
//! the product's own, which a storefront reads: which campaigns show a
//! product is no storefront's business. The feed of a country says the
//! mark on its label for campaigns ([`FeedAds`](crate::FeedAds)); the
//! other countries' feeds do not.

use std::collections::BTreeSet;

use evento::{Executor, Projection, ProjectionAggregate, metadata::Event};

use crate::aggregator::product_ads::{AllowedIn, ExcludedIn, ProductAds};
use crate::command::normalize_country;
use crate::error::CatalogError;
use crate::value_object::product_ads_id;

#[evento::projection(id = id, name = "timada-catalog/ProductAdsState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ProductAdsState {
    pub id: String,
    pub product_id: String,
    /// The countries whose campaigns leave the product out, two letters,
    /// upper case.
    pub countries: BTreeSet<String>,
}

pub fn product_ads_projection<E: Executor>() -> Projection<E, ProductAdsState> {
    Projection::new::<ProductAds>()
        .handler(on_excluded_in())
        .handler(on_allowed_in())
        .strict()
}

#[evento::handler]
async fn on_excluded_in(
    event: Event<ExcludedIn>,
    state: &mut ProductAdsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.countries.insert(event.data.country.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_allowed_in(event: Event<AllowedIn>, state: &mut ProductAdsState) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.countries.remove(event.data.country.as_str());
    Ok(())
}

/// The countries whose campaigns leave a product out, as the store has
/// them, in their order; none for a product nothing was said of.
pub async fn load_ads_countries<E: Executor>(
    executor: &E,
    tenant: &str,
    product_id: &str,
) -> anyhow::Result<Vec<String>> {
    Ok(product_ads_projection()
        .load(product_ads_id(product_id))
        .tenant(tenant)
        .execute(executor)
        .await?
        .map(|state| state.countries.into_iter().collect())
        .unwrap_or_default())
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Lets the campaigns of `country` advertise the product, or keeps it
    /// out of them, whatever its category and whatever the other countries
    /// do; asking for what it already is is a no-op. It stays in the shop,
    /// and in the country's feed, either way. Apart from
    /// [`set_product_in_ads`](Self::set_product_in_ads), which is about
    /// every country at once and stands over this.
    pub async fn set_product_in_ads_in(
        &self,
        actor: &str,
        product_id: &str,
        country: &str,
        in_ads: bool,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let country = normalize_country(country)?;
        // The product is one of the shop's, and not retired.
        self.require_editable(product_id).await?;
        let state = product_ads_projection()
            .load(product_ads_id(product_id))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?;
        let out = state
            .as_ref()
            .is_some_and(|state| state.countries.contains(&country));
        if out != in_ads {
            return Ok(());
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(product_ads_id(product_id));
                write.original_version(0);
                write
            }
        };
        let write = write.routing_key_opt(routing_key);
        if in_ads {
            write.event(&AllowedIn {
                product_id: product_id.to_owned(),
                country,
                allowed_by: actor.to_owned(),
            });
        } else {
            write.event(&ExcludedIn {
                product_id: product_id.to_owned(),
                country,
                excluded_by: actor.to_owned(),
            });
        }
        write.tenant(&self.tenant).commit(&self.executor).await?;
        Ok(())
    }
}

impl<E: Executor> super::Command<E> {
    /// [`load_ads_countries`] for this shop.
    pub async fn load_ads_countries(&self, product_id: &str) -> anyhow::Result<Vec<String>> {
        load_ads_countries(&self.executor, &self.tenant, product_id).await
    }
}
