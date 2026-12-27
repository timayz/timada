//! What the dashboard adds to the catalog's margins: the VAT in a price.
//! The catalog knows what things cost and the invoicing what the law
//! taxes; a margin needs both, before any sale says where it goes, so it
//! is worked out with the rate of where the shop sells: none for a shop
//! that ships outside the EU VAT area only, the rate of a sale at home for
//! every other (#867). One place outside has its VAT held: a shop that
//! ships to Great Britain only, of a company registered for the United
//! Kingdom's VAT, is read with that VAT in its prices (#969).

use std::collections::BTreeMap;

use timada_catalog::{
    FeedMargin, FeedRate, Margin, Market, SaleCostsState, ShopCosts, TAX_CATEGORIES, UnitCosts,
    converted,
};
use timada_invoicing::tax::{
    SELLER_COUNTRY, TaxProfile, home_rate_bps, in_eu, is_export, rate_bps, uk_rate_bps,
};
use timada_orders::ShippingMethod;
use timada_tenancy::TenantState;

use crate::cluster::Executor;
use crate::ecb::EuroRates;

/// The tenant as far as VAT goes: exempt until the company it sells as has
/// a VAT number.
pub async fn tax_profile(store: &Executor, tenant: &TenantState) -> anyhow::Result<TaxProfile> {
    let company = timada_tenancy::Command(store.clone())
        .load_company_of(tenant)
        .await?;
    Ok(company
        .as_ref()
        .map_or_else(TaxProfile::default, crate::invoicing::tax_profile_of))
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
    /// To Great Britain only (the United Kingdom's VAT area but Northern
    /// Ireland, which a country alone does not tell apart): every sale is
    /// an export, on which the United Kingdom's VAT is due when the parcel
    /// is worth 135 £ or less.
    Britain,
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
        let britain = countries.clone().all(|country| in_britain(country));
        let inside = countries.any(|country| !is_export(country));
        match (inside, outside) {
            (true, false) => Self::Inside,
            (false, true) if britain => Self::Britain,
            (false, true) => Self::Outside,
            _ => Self::Both,
        }
    }
}

/// Whether `country` is in the United Kingdom's VAT area: the one place
/// outside the EU's whose VAT a registered seller charges.
fn in_britain(country: &str) -> bool {
    uk_rate_bps(
        TaxProfile {
            uk_vat_registered: true,
            ..TaxProfile::default()
        },
        country,
        "",
    )
    .is_some()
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
    /// every sale is an export, the United Kingdom's where every sale goes
    /// to Great Britain from a company registered there (a parcel worth
    /// 135 £ or less, as most are), the rate of a sale at home otherwise.
    pub fn rate_bps(&self, category: &str) -> u32 {
        match self.sells {
            Sells::Outside => 0,
            Sells::Britain => uk_rate_bps(self.profile, "GB", category).unwrap_or(0),
            Sells::Inside | Sells::Both => home_rate_bps(self.profile, category),
        }
    }

    /// The VAT in the price of a kind of goods sold in `country`, in basis
    /// points, for what is read country by country (a market's feed): the
    /// United Kingdom's in Great Britain for a company registered there,
    /// none in any other country outside the EU VAT area; inside it, the
    /// country's own rate for a company in the One-Stop Shop, the rate of
    /// a sale at home for every other.
    pub fn rate_in(&self, country: &str, category: &str) -> u32 {
        let country = country.to_ascii_uppercase();
        match uk_rate_bps(self.profile, &country, category) {
            Some(rate) => rate,
            None if is_export(&country) => 0,
            // A seller in the One-Stop Shop charges the VAT of where the
            // goods go: each country of the EU its own rate (#970).
            None if self.profile.vat_registered
                && self.profile.oss_registered
                && country != SELLER_COUNTRY
                && in_eu(&country) =>
            {
                rate_bps(&country, category)
            }
            None => home_rate_bps(self.profile, category),
        }
    }

    /// [`Self::rate_in`] for each kind of goods.
    pub fn by_category_in(&self, country: &str) -> BTreeMap<String, u32> {
        TAX_CATEGORIES
            .iter()
            .map(|(category, _)| ((*category).to_owned(), self.rate_in(country, category)))
            .collect()
    }

    /// Whether the margins are read for a sale to Great Britain under the
    /// United Kingdom's VAT, the only place the shop sells.
    pub fn uk_only(&self) -> bool {
        self.sells == Sells::Britain && self.profile.uk_vat_registered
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
        (self.sells == Sells::Outside
            || (self.sells == Sells::Britain && !self.profile.uk_vat_registered))
            && self.profile.vat_registered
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
        rate: None,
        country: None,
    }))
}

/// What a price paid in a country is worth in the currency of what the
/// shop pays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turned {
    /// The country pays in that currency.
    Same,
    /// One unit of the country's currency is worth `micros` millionths of
    /// it, at the reference rates published on `day`.
    At { micros: u64, day: String },
    /// No rate could be read: nothing is told of a sale there.
    NoRate,
}

/// A country whose sales are read apart from the shop's usual: one it
/// prices apart, or one that said what a sale there costs (#970).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountrySale {
    /// Two letters, upper case.
    pub country: String,
    /// What a shopper there pays in: the market's currency, or the shop's.
    pub currency: String,
    /// Whether the shop prices the country apart.
    pub priced_apart: bool,
    /// What a sale there costs beyond the goods; `None` while the shop
    /// said nothing.
    pub costs: Option<ShopCosts>,
    pub turned: Turned,
}

impl CountrySale {
    /// What one of a thing sold there at `price_cents`, in the country's
    /// currency and VAT included at `vat_bps`, leaves in `own_currency`,
    /// the one of what the shop pays for it. `None` when its cost is not
    /// known, when no rate turns the price, or when the shop's costs are
    /// in another currency than its goods.
    pub fn margin(
        &self,
        price_cents: u64,
        own_currency: &str,
        vat_bps: u32,
        unit: UnitCosts,
    ) -> Option<Margin> {
        let price_cents = match &self.turned {
            Turned::Same => price_cents,
            Turned::At { micros, .. } => converted(price_cents, *micros),
            Turned::NoRate => return None,
        };
        Margin::of(
            price_cents,
            own_currency,
            vat_bps,
            unit,
            self.costs.as_ref(),
        )
    }

    /// How a feed of the country reads its prices against the shop's
    /// costs; `None` where it pays in the shop's currency.
    pub fn feed_rate(&self, own_currency: &str) -> Option<FeedRate> {
        let micros = match &self.turned {
            Turned::Same => return None,
            Turned::At { micros, .. } => Some(*micros),
            Turned::NoRate => None,
        };
        Some(FeedRate {
            from: self.currency.clone(),
            into: own_currency.to_owned(),
            micros,
        })
    }
}

/// A sale to `country` as a margin reads it: priced as its market says
/// when the shop prices it apart, in the shop's `own_currency` otherwise,
/// with what a sale there costs, and the reference rate of `day`
/// (`2026-12-26`) between the two currencies.
pub async fn sale_in(
    rates: &dyn EuroRates,
    costs: &SaleCostsState,
    markets: &[Market],
    country: &str,
    own_currency: &str,
    day: &str,
) -> CountrySale {
    let country = country.to_ascii_uppercase();
    let market = markets.iter().find(|market| market.country == country);
    let currency = market.map_or(own_currency, |market| market.currency.as_str());
    let turned = if currency.eq_ignore_ascii_case(own_currency) {
        Turned::Same
    } else {
        match crate::ecb::cross(rates, currency, own_currency, day).await {
            Ok(cross) => Turned::At {
                micros: cross.micros,
                day: cross.day,
            },
            Err(_) => Turned::NoRate,
        }
    };
    CountrySale {
        costs: costs.costs_in(&country),
        currency: currency.to_owned(),
        priced_apart: market.is_some(),
        turned,
        country,
    }
}

/// The countries whose sales are read apart, by their letters: those the
/// shop prices apart and those that said what a sale there costs.
pub async fn sales_by_country(
    rates: &dyn EuroRates,
    costs: &SaleCostsState,
    markets: &[Market],
    own_currency: &str,
    day: &str,
) -> Vec<CountrySale> {
    let countries: std::collections::BTreeSet<&str> = markets
        .iter()
        .map(|market| market.country.as_str())
        .chain(costs.countries.keys().map(String::as_str))
        .collect();
    let mut sales = Vec::with_capacity(countries.len());
    for country in countries {
        sales.push(sale_in(rates, costs, markets, country, own_currency, day).await);
    }
    sales
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTERED: TaxProfile = TaxProfile {
        vat_registered: true,
        oss_registered: false,
        uk_vat_registered: false,
        ioss_registered: false,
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

    /// A shop that ships to Great Britain only: an export with no VAT in
    /// its prices until the company is registered there, the United
    /// Kingdom's VAT from then on, by kind of goods.
    #[test]
    fn a_shop_that_sells_to_great_britain_only_has_uk_vat_once_registered() {
        assert_eq!(Sells::of(&[to(&["GB"])]), Sells::Britain);
        assert_eq!(Sells::of(&[to(&["GB", "IM"])]), Sells::Britain);
        assert_eq!(Sells::of(&[to(&["GB", "US"])]), Sells::Outside);
        assert_eq!(Sells::of(&[to(&["GB"]), to(&["FR"])]), Sells::Both);
        let unregistered = vat(Sells::Britain);
        assert_eq!(unregistered.rate_bps("standard"), 0);
        assert!(unregistered.exports_only());
        assert!(!unregistered.uk_only());
        let registered = PriceVat {
            profile: TaxProfile {
                uk_vat_registered: true,
                ..REGISTERED
            },
            sells: Sells::Britain,
        };
        assert_eq!(registered.rate_bps("standard"), 2_000);
        assert_eq!(registered.rate_bps("books"), 0);
        assert!(registered.uk_only());
        assert!(!registered.exports_only());
        assert!(!registered.home_among_exports());
        // Registered there under the French exemption: the same.
        let exempt_at_home = PriceVat {
            profile: TaxProfile {
                uk_vat_registered: true,
                ..TaxProfile::default()
            },
            sells: Sells::Britain,
        };
        assert_eq!(exempt_at_home.rate_bps("standard"), 2_000);
        assert!(exempt_at_home.uk_only());
    }

    /// Country by country, as a market's feed reads its margins.
    #[test]
    fn a_country_s_own_margin_takes_the_vat_of_a_sale_there() {
        let registered = PriceVat {
            profile: TaxProfile {
                uk_vat_registered: true,
                ..REGISTERED
            },
            sells: Sells::Both,
        };
        assert_eq!(registered.rate_in("GB", "standard"), 2_000);
        assert_eq!(registered.rate_in("GB", "books"), 0);
        assert_eq!(registered.rate_in("US", "standard"), 0);
        assert_eq!(registered.rate_in("FR", "books"), 550);
        assert_eq!(registered.rate_in("DE", "standard"), 2_000);
        // In the One-Stop Shop, the VAT of where the goods go.
        let one_stop = PriceVat {
            profile: TaxProfile {
                oss_registered: true,
                ..REGISTERED
            },
            sells: Sells::Both,
        };
        assert_eq!(one_stop.rate_in("DE", "standard"), 1_900);
        assert_eq!(one_stop.rate_in("de", "standard"), 1_900);
        assert_eq!(one_stop.rate_in("FR", "standard"), 2_000);
        assert_eq!(one_stop.rate_in("US", "standard"), 0);
        assert_eq!(registered.by_category_in("GB")["standard"], 2_000);
        // Not registered there: an export like any other.
        assert_eq!(vat(Sells::Both).rate_in("GB", "standard"), 0);
        assert_eq!(vat(Sells::Both).rate_in("FR", "standard"), 2_000);
    }

    /// A country priced apart in another currency is read at the day's
    /// rate, with what a sale there costs; one that only said its costs is
    /// read at the shop's price.
    #[tokio::test]
    async fn a_country_s_sale_is_read_with_its_costs_and_its_rate() {
        let rates = timada_invoicing::rates::RateTable::from_ecb_xml(
            "<Envelope><Cube><Cube time='2026-12-24'><Cube currency='GBP' rate='0.8'/></Cube></Cube></Envelope>",
        )
        .unwrap();
        let shop = ShopCosts {
            currency: "EUR".into(),
            shipping_cents: 100,
            payment_fee_bps: 150,
            payment_fee_cents: 25,
            ..ShopCosts::default()
        };
        let costs = SaleCostsState {
            costs: Some(shop.clone()),
            countries: BTreeMap::from([
                (
                    "GB".to_owned(),
                    timada_catalog::CountryCosts {
                        payment_fee_bps: Some(325),
                        conversion_bps: 200,
                        ..Default::default()
                    },
                ),
                (
                    "DE".to_owned(),
                    timada_catalog::CountryCosts {
                        shipping_cents: Some(250),
                        ..Default::default()
                    },
                ),
            ]),
            ..SaleCostsState::default()
        };
        let markets = [Market {
            country: "GB".into(),
            currency: "GBP".into(),
            multiplier_bps: 10_000,
            ending: timada_catalog::PriceEnding::Cent,
        }];
        let sales = sales_by_country(&rates, &costs, &markets, "EUR", "2026-12-26").await;
        assert_eq!(
            sales
                .iter()
                .map(|sale| sale.country.as_str())
                .collect::<Vec<_>>(),
            ["DE", "GB"]
        );
        let unit = UnitCosts {
            cost_cents: Some(400),
            ..UnitCosts::default()
        };
        // Germany at the shop's price, a dearer parcel: 12.50 less 4.00,
        // 2.50 and 0.44.
        let germany = &sales[0];
        assert!(!germany.priced_apart);
        assert_eq!(germany.turned, Turned::Same);
        assert_eq!(germany.feed_rate("EUR"), None);
        let margin = germany.margin(1_250, "EUR", 0, unit).unwrap();
        assert_eq!(margin.margin_cents(), 1_250 - 400 - 250 - 44);
        // Great Britain: 10.00 £ is 12.50 €; 3.25 % and 0.25 to be paid
        // (0.66), 2 % to turn it (0.25), the shop's parcel.
        let britain = &sales[1];
        assert!(britain.priced_apart);
        assert_eq!(britain.currency, "GBP");
        assert_eq!(
            britain.turned,
            Turned::At {
                micros: 1_250_000,
                day: "2026-12-24".into()
            }
        );
        let margin = britain.margin(1_000, "EUR", 0, unit).unwrap();
        assert_eq!(margin.price_cents, 1_250);
        assert_eq!(margin.payment_fee_cents, 66);
        assert_eq!(margin.conversion_cents, 25);
        assert_eq!(margin.margin_cents(), 1_250 - 400 - 100 - 66 - 25);
        assert_eq!(
            britain.feed_rate("EUR"),
            Some(FeedRate {
                from: "GBP".into(),
                into: "EUR".into(),
                micros: Some(1_250_000)
            })
        );
        // No rate for the day: nothing is told.
        let none = timada_invoicing::rates::RateTable::default();
        let blind = sale_in(&none, &costs, &markets, "gb", "EUR", "2026-12-26").await;
        assert_eq!(blind.turned, Turned::NoRate);
        assert_eq!(blind.margin(1_000, "EUR", 0, unit), None);
        assert_eq!(blind.feed_rate("EUR").unwrap().micros, None);
        // A country nothing was said of is the shop's usual.
        let spain = sale_in(&rates, &costs, &markets, "ES", "EUR", "2026-12-26").await;
        assert_eq!(spain.costs, Some(shop));
        assert_eq!(spain.turned, Turned::Same);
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
