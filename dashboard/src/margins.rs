//! What the dashboard adds to the catalog's margins: the VAT in a price.
//! The catalog knows what things cost and the invoicing what the law
//! taxes; a margin needs both, before any sale says where it goes, so it
//! is worked out with the rate of where the shop sells: none for a shop
//! that ships outside the EU VAT area only, the rate of a sale at home for
//! every other (#867). One place outside has its VAT held: a shop that
//! ships to Great Britain only, of a company registered for the United
//! Kingdom's VAT, is read with that VAT in its prices (#969). And one kind
//! of goods is read apart: those a company registered with the Import
//! One-Stop Shop sends into the EU from outside it carry the VAT of where
//! they go, or none once one is worth more than 150 € without it, as its
//! invoices will say (#1073).

use std::collections::BTreeMap;

use timada_catalog::{
    FeedMargin, FeedProduct, FeedRate, Margin, Market, OutsideVat, SaleCostsState, ShopCosts,
    TAX_CATEGORIES, UnitCosts, VatInPrices, converted,
};
use timada_invoicing::rates::EURO;
use timada_invoicing::tax::{
    Destination, IOSS_CONSIGNMENT_LIMIT_EUR_CENTS, SELLER_COUNTRY, Sale, TaxProfile,
    decide_imported, home_rate_bps, in_eu, is_export, rate_bps, takes_imports, uk_rate_bps,
};
use timada_orders::ShippingMethod;
use timada_tenancy::TenantState;

use crate::cluster::Executor;
use crate::db::Db;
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

    /// The VAT in `price_cents` (VAT included, in `currency`) of one of a
    /// kind of goods the shop sends from outside the EU
    /// ([`timada_catalog::ProductCosts::leaves_from_outside`]), sold alone
    /// to `country`, in basis points. From a company registered with the
    /// Import One-Stop Shop to a country of the EU's VAT area, France
    /// among them: that country's rate, or none when the thing is worth
    /// more than 150 € without it (taxed when it is imported); a price in
    /// another currency than the euro is taken to be under the limit, as
    /// most are. Everywhere else and from every other company, what
    /// [`Self::rate_in`] says of any goods.
    pub fn rate_outside_in(
        &self,
        country: &str,
        category: &str,
        price_cents: u64,
        currency: &str,
    ) -> u32 {
        let destination = Destination {
            country: country.to_ascii_uppercase(),
            ..Destination::default()
        };
        let sale = Sale {
            lines: &[(category, price_cents)],
            currency,
            ..Sale::default()
        };
        match decide_imported(self.profile, &destination, &sale, &[true]) {
            Some(imported) => imported.rates.first().copied().flatten().unwrap_or(0),
            None => self.rate_in(country, category),
        }
    }

    /// The same where no country is asked about: a sale at home, for a
    /// shop that sells inside the EU; what [`Self::rate_bps`] says of any
    /// goods for one that only sells outside it.
    pub fn rate_outside(&self, category: &str, price_cents: u64, currency: &str) -> u32 {
        match self.sells {
            Sells::Inside | Sells::Both => {
                self.rate_outside_in(SELLER_COUNTRY, category, price_cents, currency)
            }
            Sells::Outside | Sells::Britain => self.rate_bps(category),
        }
    }

    /// The VAT in the price of one of a kind of goods, by where it leaves
    /// from: [`Self::rate_outside`] for goods sent from outside the EU,
    /// [`Self::rate_bps`] for the others.
    pub fn rate_of(&self, category: &str, outside: bool, price_cents: u64, currency: &str) -> u32 {
        if outside {
            self.rate_outside(category, price_cents, currency)
        } else {
            self.rate_bps(category)
        }
    }

    /// [`Self::rate_of`] for a sale to `country`.
    pub fn rate_of_in(
        &self,
        country: &str,
        category: &str,
        outside: bool,
        price_cents: u64,
        currency: &str,
    ) -> u32 {
        if outside {
            self.rate_outside_in(country, category, price_cents, currency)
        } else {
            self.rate_in(country, category)
        }
    }

    /// Whether goods sent from outside the EU are read apart from the
    /// others: for a sale to `country`, or where the shop sells when none
    /// is asked about.
    pub fn imports_apart(&self, country: Option<&str>) -> bool {
        let country = match country {
            Some(country) => country.to_ascii_uppercase(),
            None if matches!(self.sells, Sells::Inside | Sells::Both) => SELLER_COUNTRY.to_owned(),
            None => return false,
        };
        takes_imports(
            self.profile,
            &Destination {
                country,
                ..Destination::default()
            },
        )
    }

    /// What goods sent from outside the EU carry where they are read
    /// apart, as the catalog takes it.
    fn outside(&self, country: Option<&str>) -> Option<OutsideVat> {
        let to = country.unwrap_or(SELLER_COUNTRY);
        self.imports_apart(country).then(|| OutsideVat {
            rates: TAX_CATEGORIES
                .iter()
                .map(|(category, _)| {
                    (
                        (*category).to_owned(),
                        self.rate_outside_in(to, category, 0, EURO),
                    )
                })
                .collect(),
            none_above: Some((IOSS_CONSIGNMENT_LIMIT_EUR_CENTS, EURO.to_owned())),
        })
    }

    /// The VAT in the shop's prices for a sale to `country`, for what
    /// reads many products at once (a market's feed): [`Self::rate_in`] by
    /// kind of goods, and what those sent from outside the EU carry
    /// instead ([`Self::rate_outside_in`]).
    pub fn in_prices_in(&self, country: &str) -> VatInPrices {
        VatInPrices {
            rates: self.by_category_in(country),
            outside: self.outside(Some(country)),
        }
    }

    /// The same where the shop sells: [`Self::rate_bps`] by kind of goods,
    /// and what those sent from outside the EU carry instead
    /// ([`Self::rate_outside`]).
    pub fn in_prices(&self) -> VatInPrices {
        VatInPrices {
            rates: self.by_category(),
            outside: self.outside(None),
        }
    }

    /// [`Self::rate_in`] for each kind of goods.
    pub fn by_category_in(&self, country: &str) -> BTreeMap<String, u32> {
        TAX_CATEGORIES
            .iter()
            .map(|(category, _)| ((*category).to_owned(), self.rate_in(country, category)))
            .collect()
    }

    /// What whoever reads a margin in `country` is told of the United
    /// Kingdom's VAT, when the country is in its area (#1114): a company
    /// registered there is read for a parcel worth 135 £ or less, the
    /// only one it charges that VAT on; one that is not charges none,
    /// and its buyers are asked for it when the parcel arrives, which a
    /// margin with no VAT in it does not say by itself.
    pub fn britain_note(&self, country: &str) -> Option<&'static str> {
        if !in_britain(&country.to_ascii_uppercase()) {
            return None;
        }
        Some(if self.profile.uk_vat_registered {
            " Read for a parcel worth 135 £ or less: a dearer one carries no VAT at the sale, and is taxed when it is imported."
        } else {
            " The company is not registered for the United Kingdom's VAT: it charges none there, and the buyer is asked for the VAT, and the duty, when the parcel arrives."
        })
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
        vat: PriceVat::of(store, tenant).await?.in_prices(),
        rate: None,
        country: None,
    }))
}

/// Says which of `products`, a page read in the order of their ids, are a
/// supplier's items, as the read model has the shop's imports: where their
/// goods leave from hangs on it
/// ([`timada_catalog::ProductCosts::leaves_from_outside`]). Asked only
/// when `apart` says goods sent from outside the EU are read apart
/// ([`PriceVat::imports_apart`], [`VatInPrices::outside`]): it changes no
/// other margin.
pub async fn mark_supplied(
    db: &Db,
    tenant_id: &str,
    apart: bool,
    products: &mut [FeedProduct],
) -> anyhow::Result<()> {
    let (Some(first), Some(last)) = (
        products.iter().map(|product| product.id.as_str()).min(),
        products.iter().map(|product| product.id.as_str()).max(),
    ) else {
        return Ok(());
    };
    if !apart {
        return Ok(());
    }
    let linked = timada_aliexpress::linked_between(db, tenant_id, first, last).await?;
    for product in products {
        product.supplied = linked.binary_search(&product.id).is_ok();
    }
    Ok(())
}

/// Whether a supplier's item fills the product `product_id`, as the read
/// model has the shop's imports; not asked, and `false`, unless `apart`
/// ([`mark_supplied`]).
pub async fn is_supplied(
    db: &Db,
    tenant_id: &str,
    apart: bool,
    product_id: &str,
) -> anyhow::Result<bool> {
    if !apart {
        return Ok(false);
    }
    Ok(
        timada_aliexpress::link_of_product(db, tenant_id, product_id)
            .await?
            .is_some(),
    )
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

/// How the margins of a sale in `country` are read (#970, #1114): the VAT
/// a price there carries, what a sale there costs beyond the goods, and,
/// where the country pays in another currency than what the shop pays
/// for its goods, the day's rate between the two. The one rule of
/// whatever speaks of a country: its feed's labels, its step of the
/// launch path. `priced` is the country's market when the shop prices it
/// apart.
pub async fn grading_in(
    store: &Executor,
    tenant: &TenantState,
    priced: Option<&timada_catalog::FeedMarket>,
    country: &str,
    rates: &dyn EuroRates,
) -> anyhow::Result<FeedMargin> {
    let costs = timada_catalog::load_sale_costs(store, &tenant.id).await?;
    let own_currency = costs
        .costs
        .as_ref()
        .map_or(timada_catalog::CURRENCIES[0], |costs| {
            costs.currency.as_str()
        })
        .to_owned();
    let markets: Vec<Market> = priced
        .iter()
        .map(|priced| Market {
            country: priced.country.clone(),
            currency: priced.currency.clone(),
            multiplier_bps: timada_catalog::SAME_PRICE_BPS,
            ending: timada_catalog::PriceEnding::default(),
        })
        .collect();
    let day = timada_core::civil::format_date(crate::auth::now());
    let sale = sale_in(rates, &costs, &markets, country, &own_currency, &day).await;
    Ok(FeedMargin {
        label: 0,
        tiers: costs.tiers(),
        vat: PriceVat::of(store, tenant).await?.in_prices_in(country),
        rate: sale.feed_rate(&own_currency),
        costs: sale.costs,
        country: Some(sale.country),
    })
}

/// What the things on sale in a country leave there ([`on_sale_in`]).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OnSale {
    /// How many things are sold there: a product sold as is, or each of
    /// its variants.
    pub on_sale: usize,
    /// The products with a thing whose margin cannot be told: its cost is
    /// not known.
    pub unknown: Vec<String>,
    /// The products with a thing sold at a loss there.
    pub losing: Vec<String>,
    /// No rate could be read between what the country pays in and what
    /// the shop pays for its goods: nothing is told of a sale there.
    pub no_rate: bool,
}

/// How many products one read of a country's margins takes.
const ON_SALE_PAGE: i64 = 200;

/// What every thing on sale leaves when it is sold in `country` (two
/// letters, upper case): at the price the country pays, where the shop
/// prices it apart, with the VAT a sale there carries, what a sale there
/// costs and what its supplier asks for it delivered there, where a read
/// said. A product with no price in a country priced apart is not on sale
/// there, and is not counted.
pub async fn on_sale_in(
    store: &Executor,
    db: &Db,
    tenant: &TenantState,
    country: &str,
    rates: &dyn EuroRates,
) -> anyhow::Result<OnSale> {
    let tenant_id = tenant.id.as_str();
    let priced = timada_catalog::markets_of_tenant(db, tenant_id)
        .await?
        .into_iter()
        .find(|market| market.country == country)
        .map(|market| timada_catalog::FeedMarket {
            country: market.country,
            currency: market.currency,
        });
    let grading = grading_in(store, tenant, priced.as_ref(), country, rates).await?;
    let mut said = OnSale {
        no_rate: grading
            .rate
            .as_ref()
            .is_some_and(|rate| rate.micros.is_none()),
        ..OnSale::default()
    };
    if said.no_rate {
        return Ok(said);
    }
    let mut after: Option<String> = None;
    loop {
        let mut page =
            timada_catalog::feed_products(db, tenant_id, after.as_deref(), ON_SALE_PAGE).await?;
        let read = page.len() as i64;
        let last = page.last().map(|product| product.id.clone());
        mark_supplied(db, tenant_id, grading.vat.outside.is_some(), &mut page).await?;
        for product in page {
            let product =
                match timada_catalog::supplier_costs(db, tenant_id, &product.id, country).await? {
                    Some(there) => product.costed_in(&there),
                    None => product,
                };
            let product = match &priced {
                Some(market) => {
                    let prices = timada_catalog::market_prices(
                        db,
                        tenant_id,
                        &product.id,
                        &market.country,
                        &market.currency,
                    )
                    .await?;
                    match product.priced_in(&prices) {
                        Some(product) => product,
                        None => continue,
                    }
                }
                None => product,
            };
            let margins = grading.item_margins(&product);
            said.on_sale += margins.len();
            if margins.iter().any(Option::is_none) {
                said.unknown.push(product.name.clone());
            } else if margins
                .iter()
                .flatten()
                .any(|margin| margin.margin_cents() <= 0)
            {
                said.losing.push(product.name.clone());
            }
        }
        match last {
            Some(last) if read == ON_SALE_PAGE => after = Some(last),
            _ => break,
        }
    }
    Ok(said)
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
    fn a_margin_in_great_britain_says_how_the_company_stands_there() {
        let unregistered = vat(Sells::Both);
        assert!(
            unregistered
                .britain_note("gb")
                .is_some_and(|note| note.contains("not registered"))
        );
        let registered = PriceVat {
            profile: TaxProfile {
                uk_vat_registered: true,
                ..REGISTERED
            },
            sells: Sells::Both,
        };
        assert!(
            registered
                .britain_note("GB")
                .is_some_and(|note| note.contains("135 £"))
        );
        // Nothing to say of a country the United Kingdom's VAT is not for.
        assert_eq!(registered.britain_note("DE"), None);
        assert_eq!(unregistered.britain_note("US"), None);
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

    /// Goods a company with the Import One-Stop Shop sends from outside
    /// the EU carry the VAT of where they go, and none once one is worth
    /// more than 150 € without it; nothing else moves (#1073).
    #[test]
    fn goods_sent_from_outside_the_eu_carry_the_vat_of_where_they_go() {
        let ioss = PriceVat {
            profile: TaxProfile {
                ioss_registered: true,
                ..REGISTERED
            },
            sells: Sells::Both,
        };
        // The shop's own goods: as before.
        assert_eq!(ioss.rate_of("standard", false, 6_000, "EUR"), 2_000);
        assert_eq!(
            ioss.rate_of_in("DE", "standard", false, 6_000, "EUR"),
            2_000
        );
        // Sent from outside: the buyer's country's, France's at home.
        assert_eq!(ioss.rate_of_in("DE", "standard", true, 6_000, "EUR"), 1_900);
        assert_eq!(ioss.rate_of_in("de", "standard", true, 6_000, "EUR"), 1_900);
        assert_eq!(ioss.rate_of_in("FR", "books", true, 1_000, "EUR"), 550);
        assert_eq!(ioss.rate_of("standard", true, 6_000, "EUR"), 2_000);
        // 178.50 is 150.00 without Germany's 19 %: the limit itself.
        assert_eq!(
            ioss.rate_of_in("DE", "standard", true, 17_850, "EUR"),
            1_900
        );
        assert_eq!(ioss.rate_of_in("DE", "standard", true, 17_851, "EUR"), 0);
        assert_eq!(ioss.rate_of("standard", true, 24_000, "EUR"), 0);
        // In another currency it cannot be held against the limit.
        assert_eq!(
            ioss.rate_of_in("SE", "standard", true, 240_000, "SEK"),
            rate_bps("SE", "standard")
        );
        // Outside the EU's VAT area a sale is an export, wherever it
        // leaves from.
        assert_eq!(ioss.rate_of_in("US", "standard", true, 6_000, "USD"), 0);
        assert_eq!(ioss.rate_of_in("GB", "standard", true, 6_000, "GBP"), 0);
        assert!(ioss.imports_apart(None) && ioss.imports_apart(Some("de")));
        assert!(!ioss.imports_apart(Some("US")));

        // The scheme stands whatever the company is in France.
        let exempt = PriceVat {
            profile: TaxProfile {
                ioss_registered: true,
                ..TaxProfile::default()
            },
            sells: Sells::Both,
        };
        assert_eq!(exempt.rate_of("standard", false, 6_000, "EUR"), 0);
        assert_eq!(exempt.rate_of("standard", true, 6_000, "EUR"), 2_000);
        // Without it nothing is read apart.
        let without = vat(Sells::Both);
        assert_eq!(
            without.rate_of_in("DE", "standard", true, 24_000, "EUR"),
            2_000
        );
        assert!(!without.imports_apart(None));
        assert_eq!(without.in_prices().outside, None);
        assert_eq!(without.in_prices_in("DE").outside, None);
        // A shop that only sells outside the EU has no VAT in any price;
        // a country of the EU asked about on its own still has.
        let exports = PriceVat {
            sells: Sells::Outside,
            ..ioss
        };
        assert_eq!(exports.rate_of("standard", true, 6_000, "EUR"), 0);
        assert_eq!(exports.in_prices().outside, None);
        assert!(exports.imports_apart(Some("DE")));

        // What the catalog is handed for many products at once says the
        // same as the law, a cent at a time across the limit.
        let germany = ioss.in_prices_in("DE");
        let home = ioss.in_prices();
        for category in ["standard", "books"] {
            for price in 15_700..18_100 {
                assert_eq!(
                    germany.rate(category, true, price, "EUR"),
                    ioss.rate_outside_in("DE", category, price, "EUR"),
                    "{category} at {price} to Germany"
                );
                assert_eq!(
                    home.rate(category, true, price, "EUR"),
                    ioss.rate_outside(category, price, "EUR"),
                    "{category} at {price} at home"
                );
            }
            assert_eq!(
                germany.rate(category, false, 24_000, "EUR"),
                ioss.rate_in("DE", category)
            );
            assert_eq!(
                home.rate(category, true, 240_000, "SEK"),
                ioss.rate_outside(category, 240_000, "SEK")
            );
        }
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
