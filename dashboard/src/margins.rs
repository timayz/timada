//! What the dashboard adds to the catalog's margins: the VAT in a price.
//! The catalog knows what things cost and the invoicing what the law
//! taxes; a margin needs both, before any sale says where it goes, so it
//! is worked out with the rate of where the shop sells: none for a shop
//! that ships outside the EU VAT area only, the rate of a sale at home for
//! every other (#867).

use std::collections::BTreeMap;

use timada_catalog::{FeedMargin, SaleCostsState, TAX_CATEGORIES};
use timada_invoicing::tax::{TaxProfile, home_rate_bps, is_export};
use timada_orders::ShippingMethod;
use timada_tenancy::TenantState;

use crate::cluster::Executor;

/// The tenant as far as VAT goes: exempt until the company it sells as has
/// a VAT number.
pub async fn tax_profile(store: &Executor, tenant: &TenantState) -> anyhow::Result<TaxProfile> {
    let legal = timada_tenancy::Command(store.clone())
        .load_company_of(tenant)
        .await?
        .and_then(|company| company.identity);
    Ok(legal.map_or_else(TaxProfile::default, |legal| TaxProfile {
        vat_registered: legal.is_vat_registered(),
        oss_registered: legal.oss_registered,
    }))
}

/// Where a shop sells, as far as the VAT in its prices goes. Its shipping
/// methods say, as they do for its feeds and its campaigns: the countries
/// they name are the ones a checkout takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sells {
    /// Inside the EU VAT area only.
    Inside,
    /// Outside it only: every sale is an export.
    Outside,
    /// On both sides: its methods name countries of each, or one of them
    /// names none and so ships everywhere, or it has no method at all.
    Both,
}

impl Sells {
    pub fn of(methods: &[ShippingMethod]) -> Self {
        if methods.is_empty() || methods.iter().any(|method| method.countries.is_empty()) {
            return Self::Both;
        }
        let mut countries = methods.iter().flat_map(|method| &method.countries);
        let outside = countries.clone().any(|country| is_export(country));
        let inside = countries.any(|country| !is_export(country));
        match (inside, outside) {
            (true, false) => Self::Inside,
            (false, true) => Self::Outside,
            _ => Self::Both,
        }
    }
}

/// The VAT in a shop's prices, for a margin: the one rule every reader of
/// a margin goes by (the feed's labels, the launch path, the product's
/// page, the proposals, the MCP tools).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceVat {
    pub profile: TaxProfile,
    pub sells: Sells,
}

impl PriceVat {
    pub async fn of(store: &Executor, tenant: &TenantState) -> anyhow::Result<Self> {
        let methods = timada_orders::Command::new(store.clone(), &tenant.id)
            .shipping_methods()
            .await?;
        Ok(Self {
            profile: tax_profile(store, tenant).await?,
            sells: Sells::of(&methods),
        })
    }

    /// The VAT in the price of a kind of goods, in basis points: none where
    /// every sale is an export, the rate of a sale at home otherwise.
    pub fn rate_bps(&self, category: &str) -> u32 {
        match self.sells {
            Sells::Outside => 0,
            Sells::Inside | Sells::Both => home_rate_bps(self.profile, category),
        }
    }

    /// The same for each kind of goods.
    pub fn by_category(&self) -> BTreeMap<String, u32> {
        TAX_CATEGORIES
            .iter()
            .map(|(category, _)| ((*category).to_owned(), self.rate_bps(category)))
            .collect()
    }

    /// Whether the margins are read for a sale at home although the shop
    /// also sells where no VAT is due: a sale there leaves more than the
    /// figure says, and whoever reads it is told.
    pub fn home_among_exports(&self) -> bool {
        self.sells == Sells::Both && self.profile.vat_registered
    }

    /// Whether every sale is an export of a company that charges VAT at
    /// home: why its prices hold none.
    pub fn exports_only(&self) -> bool {
        self.sells == Sells::Outside && self.profile.vat_registered
    }
}

/// How the tenant's feed grades its items' margins, when the shop gave one
/// of the feed's labels to them.
pub async fn feed_margin(
    store: &Executor,
    tenant: &TenantState,
    costs: &SaleCostsState,
) -> anyhow::Result<Option<FeedMargin>> {
    let tiers = costs.tiers();
    let Some(label) = tiers.feed_label else {
        return Ok(None);
    };
    Ok(Some(FeedMargin {
        label: usize::from(label),
        tiers,
        costs: costs.costs.clone(),
        vat_bps: PriceVat::of(store, tenant).await?.by_category(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTERED: TaxProfile = TaxProfile {
        vat_registered: true,
        oss_registered: false,
    };

    fn to(countries: &[&str]) -> ShippingMethod {
        ShippingMethod {
            countries: countries.iter().map(|c| (*c).to_owned()).collect(),
            ..ShippingMethod::default()
        }
    }

    fn vat(sells: Sells) -> PriceVat {
        PriceVat {
            profile: REGISTERED,
            sells,
        }
    }

    #[test]
    fn the_shipping_methods_say_where_a_shop_sells() {
        assert_eq!(Sells::of(&[to(&["FR", "BE"])]), Sells::Inside);
        assert_eq!(Sells::of(&[to(&["US"]), to(&["US", "CA"])]), Sells::Outside);
        assert_eq!(Sells::of(&[to(&["FR"]), to(&["US"])]), Sells::Both);
        assert_eq!(Sells::of(&[to(&["FR", "US"])]), Sells::Both);
    }

    #[test]
    fn a_method_for_every_country_sells_on_both_sides() {
        assert_eq!(Sells::of(&[]), Sells::Both);
        assert_eq!(Sells::of(&[to(&["US"]), to(&[])]), Sells::Both);
    }

    #[test]
    fn a_shop_that_only_exports_has_no_vat_in_its_prices() {
        let exports = vat(Sells::Outside);
        assert_eq!(exports.rate_bps("standard"), 0);
        assert!(exports.by_category().values().all(|bps| *bps == 0));
        assert!(exports.exports_only());
        assert!(!exports.home_among_exports());
    }

    #[test]
    fn every_other_shop_keeps_the_rate_of_a_sale_at_home() {
        assert_eq!(vat(Sells::Inside).rate_bps("standard"), 2_000);
        assert!(!vat(Sells::Inside).home_among_exports());
        let both = vat(Sells::Both);
        assert_eq!(both.rate_bps("standard"), 2_000);
        assert_eq!(both.by_category()["standard"], 2_000);
        assert!(both.home_among_exports());
    }

    #[test]
    fn a_company_exempt_of_vat_has_nothing_to_be_told() {
        let exempt = PriceVat {
            profile: TaxProfile::default(),
            sells: Sells::Both,
        };
        assert_eq!(exempt.rate_bps("standard"), 0);
        assert!(!exempt.home_among_exports());
        let exempt = PriceVat {
            sells: Sells::Outside,
            ..exempt
        };
        assert!(!exempt.exports_only());
    }
}
