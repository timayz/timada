//! The countries a shop prices apart, and what its products cost there.

use evento::{Executor, Projection, ProjectionAggregate, metadata::Event};

use crate::aggregator::market::{
    CountryPrice, MarketClosed, MarketCostBasisSet, MarketOpened, Markets, SetByHand,
    WorkedFromCost, WorkedOut,
};
use crate::error::CatalogError;
use crate::market::{
    CountryAmount, CountryPrices, HandPrice, MAX_MARKET_MULTIPLIER_BPS, MAX_MARKETS,
    MIN_MARKET_MULTIPLIER_BPS, Market, PriceBasis, PriceEnding, WorkedPrices, country_price_id,
    markets_id,
};
use crate::value_object::{MAX_AMOUNT_CENTS, PriceTrail, normalize_currency};

use super::Command;

/// The shop's markets, in the order they were opened.
#[evento::projection(id = id, name = "timada-catalog/MarketsState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct MarketsState {
    pub id: String,
    pub markets: Vec<Market>,
    /// The markets whose rule starts from the supplier's cost for the
    /// country, for the products linked to one of its items.
    pub cost_based: Vec<String>,
}

impl MarketsState {
    /// Whether the market of `country` starts from the supplier's cost.
    pub fn is_cost_based(&self, country: &str) -> bool {
        self.cost_based.iter().any(|based| based == country)
    }

    /// The market of `country`, when the shop prices it apart.
    pub fn market(&self, country: &str) -> Option<&Market> {
        self.markets.iter().find(|market| market.country == country)
    }
}

pub fn markets_projection<E: Executor>() -> Projection<E, MarketsState> {
    markets_reading().strict()
}

/// [`markets_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn markets_reading<E: Executor>() -> Projection<E, MarketsState> {
    Projection::new::<Markets>()
        .handler(on_market_opened())
        .handler(on_market_closed())
        .handler(on_market_cost_basis_set())
}

#[evento::handler]
async fn on_market_cost_basis_set(
    event: Event<MarketCostBasisSet>,
    state: &mut MarketsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state
        .cost_based
        .retain(|country| *country != event.data.country);
    if event.data.from_cost {
        state.cost_based.push(event.data.country.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_market_opened(
    event: Event<MarketOpened>,
    state: &mut MarketsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    let market = Market {
        country: event.data.country.to_owned(),
        currency: event.data.currency.to_owned(),
        multiplier_bps: event.data.multiplier_bps,
        ending: PriceEnding::parse(&event.data.ending).unwrap_or_default(),
    };
    match state
        .markets
        .iter_mut()
        .find(|known| known.country == market.country)
    {
        Some(known) => *known = market,
        None => state.markets.push(market),
    }
    Ok(())
}

#[evento::handler]
async fn on_market_closed(
    event: Event<MarketClosed>,
    state: &mut MarketsState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state
        .markets
        .retain(|market| market.country != event.data.country);
    // A country priced apart again later starts from the shop's price.
    state
        .cost_based
        .retain(|country| *country != event.data.country);
    Ok(())
}

/// What a product costs in one country.
#[evento::projection(id = id, name = "timada-catalog/CountryPriceState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CountryPriceState {
    pub id: String,
    pub product_id: String,
    pub country: String,
    /// The currency of every amount here.
    pub currency: String,
    /// What the market's rule gave for each thing.
    pub worked: Vec<CountryAmount>,
    /// What a person typed, which stands before `worked`.
    pub by_hand: Vec<CountryAmount>,
    /// What `worked` was worked out from.
    pub basis: Option<PriceBasis>,
    /// Whether the prices worked out came from the supplier's cost for the
    /// country (`WorkedFromCost`), not from the shop's own prices.
    pub from_cost: bool,
    /// What each thing cost in the country, change after change: what a
    /// reduction there is measured from
    /// ([`compare_at_ceiling`](Self::compare_at_ceiling)).
    pub trails: Vec<(Option<String>, PriceTrail)>,
}

impl CountryPriceState {
    /// What the product (`variant_id` `None`) or one of its variants costs
    /// in the country: the price typed for it, else the one worked out.
    pub fn amount_of(&self, variant_id: Option<&str>) -> Option<&CountryAmount> {
        let of = |amounts: &'_ [CountryAmount]| {
            amounts
                .iter()
                .position(|amount| amount.variant_id.as_deref() == variant_id)
        };
        match of(&self.by_hand) {
            Some(at) => self.by_hand.get(at),
            None => of(&self.worked).and_then(|at| self.worked.get(at)),
        }
    }

    /// What every thing costs in the country, a typed price before the one
    /// worked out, in the order they were worked out.
    pub fn amounts(&self) -> Vec<CountryAmount> {
        let mut amounts: Vec<CountryAmount> = self
            .worked
            .iter()
            .filter_map(|worked| self.amount_of(worked.variant_id.as_deref()).cloned())
            .collect();
        for typed in &self.by_hand {
            if !amounts
                .iter()
                .any(|known| known.variant_id == typed.variant_id)
            {
                amounts.push(typed.clone());
            }
        }
        amounts
    }

    /// The most a reduction on the thing may be measured from in the
    /// country, once it costs `amount_cents` there from `at` (unix seconds)
    /// on. While a reduction is on there, the price it is measured from;
    /// else the lowest the country was shown over the thirty days before
    /// that price began, as the shop's own price is held to
    /// ([`PriceTrail`]). The price it has already is no new one, so a
    /// reduction may be announced after the price was lowered.
    ///
    /// Only what shoppers could pay counts: nothing before `on_sale_since`,
    /// when the product was first on sale
    /// ([`ProductState::on_sale_since`](super::ProductState::on_sale_since);
    /// `None` for one that never was), though a draft has its prices in
    /// each country from the day it is priced. `amount_cents` itself when
    /// the country was shown nothing else: there is no reduction to
    /// announce. `None` for a thing the country holds no price for.
    pub fn compare_at_ceiling(
        &self,
        variant_id: Option<&str>,
        amount_cents: u64,
        at: u64,
        on_sale_since: Option<u64>,
    ) -> Option<u64> {
        if let Some(measured_from) = self.amount_of(variant_id)?.compare_at_cents {
            return Some(measured_from);
        }
        let lowest = self
            .trails
            .iter()
            .find(|(thing, _)| thing.as_deref() == variant_id)
            .zip(on_sale_since)
            .and_then(|((_, trail), since)| trail.since(since).lowest_before(amount_cents, at));
        Some(lowest.unwrap_or(amount_cents))
    }

    /// Whether a person typed the thing's price.
    pub fn is_by_hand(&self, variant_id: Option<&str>) -> bool {
        self.by_hand
            .iter()
            .any(|amount| amount.variant_id.as_deref() == variant_id)
    }

    /// Starts over when an event names another currency than the amounts
    /// held: they are no price of the country any more.
    fn turn_to(&mut self, currency: &str) {
        if self.currency != currency {
            self.worked.clear();
            self.by_hand.clear();
            self.basis = None;
            self.from_cost = false;
            self.trails.clear();
            self.currency = currency.to_owned();
        }
    }

    /// Notes what each thing costs in the country from `at` on.
    fn note(&mut self, at: u64) {
        let amounts = self.amounts();
        for (thing, trail) in &mut self.trails {
            let amount = amounts.iter().find(|amount| amount.variant_id == *thing);
            trail.record(at, amount.map(|amount| amount.amount_cents));
        }
        for amount in amounts {
            if !self
                .trails
                .iter()
                .any(|(thing, _)| *thing == amount.variant_id)
            {
                let mut trail = PriceTrail::default();
                trail.record(at, Some(amount.amount_cents));
                self.trails.push((amount.variant_id, trail));
            }
        }
    }
}

pub fn country_price_projection<E: Executor>() -> Projection<E, CountryPriceState> {
    country_price_reading().strict()
}

/// [`country_price_projection`] without its check that every event of the stream is
/// known: what a storefront copies from, passing over an event a later
/// dashboard wrote and its library has no handler for.
pub fn country_price_reading<E: Executor>() -> Projection<E, CountryPriceState> {
    Projection::new::<CountryPrice>()
        .handler(on_worked_out())
        .handler(on_set_by_hand())
        .handler(on_worked_from_cost())
}

#[evento::handler]
async fn on_worked_from_cost(
    event: Event<WorkedFromCost>,
    state: &mut CountryPriceState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.country = event.data.country.to_owned();
    state.turn_to(&event.data.currency);
    state.worked = event.data.amounts.to_vec();
    state.basis = Some(event.data.basis.clone());
    state.from_cost = true;
    state.note(event.timestamp);
    Ok(())
}

#[evento::handler]
async fn on_worked_out(
    event: Event<WorkedOut>,
    state: &mut CountryPriceState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.country = event.data.country.to_owned();
    state.turn_to(&event.data.currency);
    state.worked = event.data.amounts.to_vec();
    state.basis = Some(event.data.basis.clone());
    state.from_cost = false;
    state.note(event.timestamp);
    Ok(())
}

#[evento::handler]
async fn on_set_by_hand(
    event: Event<SetByHand>,
    state: &mut CountryPriceState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.product_id = event.data.product_id.to_owned();
    state.country = event.data.country.to_owned();
    state.turn_to(&event.data.currency);
    state.by_hand = typed(&state.by_hand, &event.data.prices);
    state.note(event.timestamp);
    Ok(())
}

/// `held` once `prices` were typed over it: a thing with an amount is set,
/// one without is left to the rule again.
fn typed(held: &[CountryAmount], prices: &[HandPrice]) -> Vec<CountryAmount> {
    let mut held = held.to_vec();
    for price in prices {
        held.retain(|amount| amount.variant_id != price.variant_id);
        if let Some(amount_cents) = price.amount_cents {
            held.push(CountryAmount {
                variant_id: price.variant_id.clone(),
                amount_cents,
                compare_at_cents: price.compare_at_cents,
            });
        }
    }
    held
}

/// Two letters, upper case.
pub fn normalize_country(country: &str) -> Result<String, CatalogError> {
    let country = country.trim().to_ascii_uppercase();
    if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(CatalogError::InvalidCountry);
    }
    Ok(country)
}

/// The shop's markets as the store has them; `tenant` is the one the
/// stream is in. A shop that opened none has none.
pub async fn load_markets<E: Executor>(executor: &E, tenant: &str) -> anyhow::Result<Vec<Market>> {
    Ok(markets_projection()
        .load(markets_id())
        .tenant(tenant)
        .execute(executor)
        .await?
        .map(|state| state.markets)
        .unwrap_or_default())
}

/// What a product costs in a country, as the store has it; `None` while
/// nothing was worked out or typed for it there.
pub async fn load_country_price<E: Executor>(
    executor: &E,
    tenant: &str,
    product_id: &str,
    country: &str,
) -> anyhow::Result<Option<CountryPriceState>> {
    country_price_projection()
        .load(country_price_id(product_id, country))
        .tenant(tenant)
        .execute(executor)
        .await
}

/// What a product costs in `country` as the store has it now: `None` for a
/// country the shop does not price apart, which pays the shop's own price.
/// A market the product has no price in yet answers no amount.
pub async fn load_country_prices<E: Executor>(
    executor: &E,
    tenant: &str,
    product_id: &str,
    country: &str,
) -> anyhow::Result<Option<CountryPrices>> {
    let markets = load_markets(executor, tenant).await?;
    let Some(market) = markets.iter().find(|market| market.country == country) else {
        return Ok(None);
    };
    let amounts = load_country_price(executor, tenant, product_id, country)
        .await?
        .filter(|held| held.currency == market.currency)
        .map(|held| held.amounts())
        .unwrap_or_default();
    Ok(Some(CountryPrices {
        currency: market.currency.clone(),
        amounts,
    }))
}

impl<E: Executor> Command<E> {
    /// What a product costs in `country`: see [`load_country_prices`].
    pub async fn load_country_prices(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<Option<CountryPrices>> {
        load_country_prices(&self.executor, &self.tenant, product_id, country).await
    }

    /// The countries the shop prices apart, in the order it opened them.
    pub async fn load_markets(&self) -> anyhow::Result<Vec<Market>> {
        load_markets(&self.executor, &self.tenant).await
    }

    /// The markets whose rule starts from the supplier's cost for the
    /// country, by their two letters.
    pub async fn load_cost_based_markets(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.load_markets_state().await?.cost_based)
    }

    async fn load_markets_state(&self) -> anyhow::Result<MarketsState> {
        Ok(markets_projection()
            .load(markets_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?
            .unwrap_or_default())
    }

    /// What a product costs in a country; `None` while nothing was worked
    /// out or typed for it there. A country that is no market any more, or
    /// one that pays in another currency since, still answers what it held:
    /// compare [`CountryPriceState::currency`] with the market's.
    pub async fn load_country_price(
        &self,
        product_id: &str,
        country: &str,
    ) -> anyhow::Result<Option<CountryPriceState>> {
        load_country_price(&self.executor, &self.tenant, product_id, country).await
    }

    /// What a product costs in `market`, when its prices there are in the
    /// market's currency.
    pub async fn load_market_price(
        &self,
        product_id: &str,
        market: &Market,
    ) -> anyhow::Result<Option<CountryPriceState>> {
        Ok(self
            .load_country_price(product_id, &market.country)
            .await?
            .filter(|held| held.currency == market.currency))
    }

    /// A write to the markets at the version `state` was read at: the
    /// stream's first when the shop opened none yet.
    fn write_markets(&self, state: &MarketsState) -> Result<evento::WriteBuilder, CatalogError> {
        if state.id.is_empty() {
            let mut write = evento::append(markets_id());
            write.original_version(0);
            Ok(write)
        } else {
            Ok(state.write()?)
        }
    }

    /// Writes what changes of a market, its rule and what the rule starts
    /// from (`None` leaves that as it is), in one commit.
    async fn write_market(
        &self,
        actor: &str,
        market: Market,
        from_cost: Option<bool>,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let market = Market {
            country: normalize_country(&market.country)?,
            currency: normalize_currency(&market.currency)?,
            ..market
        };
        if !(MIN_MARKET_MULTIPLIER_BPS..=MAX_MARKET_MULTIPLIER_BPS).contains(&market.multiplier_bps)
        {
            return Err(CatalogError::InvalidMarketMultiplier);
        }
        let state = self.load_markets_state().await?;
        let known = state.market(&market.country);
        if known.is_none() && state.markets.len() >= MAX_MARKETS {
            return Err(CatalogError::TooManyMarkets);
        }
        let opened = known != Some(&market);
        let basis = from_cost.filter(|from| *from != state.is_cost_based(&market.country));
        if !opened && basis.is_none() {
            return Ok(());
        }
        let country = market.country.clone();
        let mut write = self.write_markets(&state)?;
        write.routing_key_opt(routing_key);
        if opened {
            write.event(&MarketOpened {
                country: market.country,
                currency: market.currency,
                multiplier_bps: market.multiplier_bps,
                ending: market.ending.as_str().to_owned(),
                opened_by: actor.to_owned(),
            });
        }
        if let Some(from_cost) = basis {
            write.event(&MarketCostBasisSet {
                country,
                from_cost,
                set_by: actor.to_owned(),
            });
        }
        write.tenant(&self.tenant).commit(&self.executor).await?;
        Ok(())
    }
}

/// A write to a product's prices in a country at the version `state` was
/// read at: the stream's first when it has none there yet.
fn write_country_price(
    state: Option<&CountryPriceState>,
    product_id: &str,
    country: &str,
) -> Result<evento::WriteBuilder, CatalogError> {
    match state {
        Some(state) => Ok(state.write()?),
        None => {
            let mut write = evento::append(country_price_id(product_id, country));
            write.original_version(0);
            Ok(write)
        }
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Prices a country apart, or changes how: its shoppers pay in the
    /// market's currency, and a price nobody typed is worked out from the
    /// shop's by the market's multiplier and ending. The same is a no-op.
    pub async fn open_market(
        &self,
        actor: &str,
        market: Market,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        self.write_market(actor, market, None, routing_key).await
    }

    /// [`open_market`](Self::open_market) and
    /// [`set_market_cost_basis`](Self::set_market_cost_basis) in one write:
    /// the country is priced apart and its rule starts from the supplier's
    /// cost (or the shop's price), or neither is so.
    pub async fn open_market_from(
        &self,
        actor: &str,
        market: Market,
        from_cost: bool,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        self.write_market(actor, market, Some(from_cost), routing_key)
            .await
    }

    /// The country pays the shop's own price again. One that is no market
    /// is a no-op.
    pub async fn close_market(
        &self,
        actor: &str,
        country: &str,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let country = normalize_country(country)?;
        let state = self.load_markets_state().await?;
        if state.market(&country).is_none() {
            return Ok(());
        }
        self.write_markets(&state)?
            .routing_key_opt(routing_key)
            .event(&MarketClosed {
                country,
                closed_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Types what things of a product cost in a country the shop prices
    /// apart, in the market's currency, or leaves them to the market's rule
    /// again (no amount). A thing is the product itself while it has no
    /// variant, else one of its variants. A price a reduction is shown
    /// against has to be above the price. What changes nothing is a no-op.
    pub async fn set_country_prices(
        &self,
        actor: &str,
        product_id: &str,
        country: &str,
        prices: &[HandPrice],
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let country = normalize_country(country)?;
        let market = self
            .load_markets_state()
            .await?
            .market(&country)
            .cloned()
            .ok_or(CatalogError::MarketNotFound)?;
        let product = self.require_editable(product_id).await?;
        for price in prices {
            match price.variant_id.as_deref() {
                Some(variant_id) if product.variant(variant_id).is_none() => {
                    return Err(CatalogError::VariantNotFound);
                }
                None if !product.variants.is_empty() => return Err(CatalogError::VariantNotFound),
                _ => {}
            }
            let amounts = [price.amount_cents, price.compare_at_cents];
            if amounts
                .iter()
                .flatten()
                .any(|cents| *cents > MAX_AMOUNT_CENTS)
            {
                return Err(CatalogError::InvalidAmount);
            }
            let above = match (price.amount_cents, price.compare_at_cents) {
                (Some(amount), Some(compare_at)) => compare_at > amount,
                (None, Some(_)) => false,
                _ => true,
            };
            if !above {
                return Err(CatalogError::InvalidCountryCompareAt);
            }
        }
        let state = self.load_country_price(product_id, &country).await?;
        let held: &[CountryAmount] = match &state {
            Some(state) if state.currency == market.currency => &state.by_hand,
            _ => &[],
        };
        if typed(held, prices) == held {
            return Ok(());
        }
        write_country_price(state.as_ref(), product_id, &country)?
            .routing_key_opt(routing_key)
            .event(&SetByHand {
                product_id: product_id.to_owned(),
                country,
                currency: market.currency,
                prices: prices.to_vec(),
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Keeps what the market's rule gave for everything a product sells in
    /// a country, with what it was worked out from. Nothing is written, and
    /// `false` answered, while the prices held came from the same amounts
    /// of the shop and the same rule: a country's prices do not follow the
    /// rate. A market that pays in another currency since, or goes by
    /// another rule, is left for the next working.
    pub async fn keep_worked_prices(
        &self,
        actor: &str,
        product_id: &str,
        worked: WorkedPrices,
        routing_key: Option<String>,
    ) -> Result<bool, CatalogError> {
        let WorkedPrices {
            country,
            currency,
            amounts,
            basis,
        } = worked;
        let country = normalize_country(&country)?;
        let currency = normalize_currency(&currency)?;
        let Some(market) = self.load_markets_state().await?.market(&country).cloned() else {
            return Ok(false);
        };
        if market.currency != currency
            || market.multiplier_bps != basis.multiplier_bps
            || market.ending.as_str() != basis.ending
        {
            return Ok(false);
        }
        if amounts
            .iter()
            .any(|amount| amount.amount_cents > MAX_AMOUNT_CENTS)
        {
            return Err(CatalogError::InvalidAmount);
        }
        let state = self.load_country_price(product_id, &country).await?;
        if state.as_ref().is_some_and(|state| {
            state.currency == currency
                && !state.from_cost
                && state
                    .basis
                    .as_ref()
                    .is_some_and(|held| held.same_source(&basis))
        }) {
            return Ok(false);
        }
        write_country_price(state.as_ref(), product_id, &country)?
            .routing_key_opt(routing_key)
            .event(&WorkedOut {
                product_id: product_id.to_owned(),
                country,
                currency,
                amounts,
                basis,
                worked_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(true)
    }

    /// Says what the market of `country` starts from for the products
    /// linked to an item of the supplier's: what the supplier asks for the
    /// item delivered there (`from_cost`), or the shop's price like every
    /// other product. The same is a no-op.
    pub async fn set_market_cost_basis(
        &self,
        actor: &str,
        country: &str,
        from_cost: bool,
        routing_key: Option<String>,
    ) -> Result<(), CatalogError> {
        let country = normalize_country(country)?;
        let state = self.load_markets_state().await?;
        if state.market(&country).is_none() {
            return Err(CatalogError::MarketNotFound);
        }
        if state.is_cost_based(&country) == from_cost {
            return Ok(());
        }
        self.write_markets(&state)?
            .routing_key_opt(routing_key)
            .event(&MarketCostBasisSet {
                country,
                from_cost,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// [`keep_worked_prices`](Self::keep_worked_prices) for a product
    /// linked to an item of the supplier's, in a market that starts from
    /// its cost: the amounts of the basis are what the shop's price rule
    /// makes of the item delivered to the country. Nothing is written, and
    /// `false` answered, for a market that starts from the shop's price,
    /// and while the prices held came from the same amounts and the same
    /// rule.
    pub async fn keep_cost_prices(
        &self,
        actor: &str,
        product_id: &str,
        worked: WorkedPrices,
        routing_key: Option<String>,
    ) -> Result<bool, CatalogError> {
        let WorkedPrices {
            country,
            currency,
            amounts,
            basis,
        } = worked;
        let country = normalize_country(&country)?;
        let currency = normalize_currency(&currency)?;
        let markets = self.load_markets_state().await?;
        let Some(market) = markets.market(&country) else {
            return Ok(false);
        };
        if !markets.is_cost_based(&country)
            || market.currency != currency
            || market.multiplier_bps != basis.multiplier_bps
            || market.ending.as_str() != basis.ending
        {
            return Ok(false);
        }
        if amounts
            .iter()
            .any(|amount| amount.amount_cents > MAX_AMOUNT_CENTS)
        {
            return Err(CatalogError::InvalidAmount);
        }
        let state = self.load_country_price(product_id, &country).await?;
        if state.as_ref().is_some_and(|state| {
            state.currency == currency
                && state.from_cost
                && state
                    .basis
                    .as_ref()
                    .is_some_and(|held| held.same_source(&basis))
        }) {
            return Ok(false);
        }
        write_country_price(state.as_ref(), product_id, &country)?
            .routing_key_opt(routing_key)
            .event(&WorkedFromCost {
                product_id: product_id.to_owned(),
                country,
                currency,
                amounts,
                basis,
                worked_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(true)
    }
}
