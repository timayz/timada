//! Checkout offers: one unit of a product at a price below its own, while
//! the cart meets the offer's conditions. The tenant keeps them all in one
//! stream ([`offers_id`]), which a checkout reads whole each time it prices
//! a cart.

use evento::{Executor, Projection, ProjectionAggregate, metadata::Event};
use timada_catalog::{MAX_AMOUNT_CENTS, product_projection};
use ulid::Ulid;

use crate::aggregator::{
    OfferArchived, OfferCreated, OfferDeactivated, OfferReactivated, OfferSetByHand,
    OfferWorkedOut,
};
use crate::error::DiscountError;
use crate::value_object::{
    MAX_OFFER_TITLE_LEN, MAX_OFFERS, OfferCountry, OfferCountryPrice, normalize_currency,
    offers_id,
};

/// What a merchant gives to create an offer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateOffer {
    pub product_id: String,
    /// Required when the product sells variants, absent otherwise.
    pub variant_id: Option<String>,
    /// What the one unit costs: more than 0, below the product's price.
    pub price_cents: u64,
    /// The product's currency.
    pub currency: String,
    /// What the checkout says above it; blank is the product's name.
    pub title: Option<String>,
    /// Only while the cart holds this product too.
    pub requires_product_id: Option<String>,
    /// Only while the rest of the cart is worth this much at least.
    pub min_subtotal_cents: Option<u64>,
    /// Unix seconds; `None` is from now on.
    pub starts_at: Option<u64>,
    /// Unix seconds, excluded; `None` is no end.
    pub ends_at: Option<u64>,
}

/// One offer of the tenant.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    pub product_id: String,
    pub variant_id: Option<String>,
    pub price_cents: u64,
    pub currency: String,
    pub title: Option<String>,
    pub requires_product_id: Option<String>,
    pub min_subtotal_cents: Option<u64>,
    /// Unix seconds; `None` is from the start.
    pub starts_at: Option<u64>,
    /// Unix seconds, excluded; `None` is no end.
    pub ends_at: Option<u64>,
    /// Deactivated offers are kept, but shown to no shopper.
    pub active: bool,
    pub created_by: String,
    /// Unix seconds of `OfferCreated`.
    pub created_at: u64,
    /// What it costs in the countries the shop prices apart, in the order
    /// they were first priced.
    pub countries: Vec<OfferCountry>,
}

/// One line of a cart, as an offer looks at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfferItem<'a> {
    pub product_id: &'a str,
    pub variant_id: Option<&'a str>,
    pub quantity: u32,
    /// The full price of one, in the cart's currency.
    pub unit_amount_cents: u64,
}

impl Offer {
    /// What is held of the offer for `country`.
    pub fn country(&self, country: &str) -> Option<&OfferCountry> {
        self.countries.iter().find(|held| held.country == country)
    }

    fn country_mut(&mut self, country: &str) -> &mut OfferCountry {
        let at = match self
            .countries
            .iter()
            .position(|held| held.country == country)
        {
            Some(at) => at,
            None => {
                self.countries.push(OfferCountry {
                    country: country.to_owned(),
                    ..OfferCountry::default()
                });
                self.countries.len() - 1
            }
        };
        &mut self.countries[at]
    }

    /// The offer as shoppers of `country` get it, a country the shop
    /// prices apart and whose shoppers pay in `currency`: at the price
    /// typed or worked out for it there, its minimum in that currency.
    /// `None` while it has no price there, or no minimum where it needs
    /// one: like a product, an offer without a price in a market is not
    /// made there, rather than at the shop's own price.
    pub fn sold_in(&self, country: &str, currency: &str) -> Option<Offer> {
        let held = self.country(country)?;
        let price_cents = held.price_in(currency)?;
        let min_subtotal_cents = match self.min_subtotal_cents {
            Some(_) => Some(held.worked_in(currency)?.min_subtotal_cents?),
            None => None,
        };
        Some(Offer {
            price_cents,
            currency: currency.to_owned(),
            min_subtotal_cents,
            ..self.clone()
        })
    }

    /// Whether shoppers are offered it at `now` (unix seconds): active, and
    /// inside its window.
    pub fn is_live_at(&self, now: u64) -> bool {
        self.active
            && self.starts_at.is_none_or(|start| start <= now)
            && self.ends_at.is_none_or(|end| now < end)
    }

    /// Whether it is for that product and variant.
    pub fn is_for(&self, product_id: &str, variant_id: Option<&str>) -> bool {
        self.product_id == product_id && self.variant_id.as_deref() == variant_id
    }

    /// Whether a cart of `items` (without the unit the offer prices) meets
    /// its conditions at `now`: something else is in it, the product it
    /// requires is, and it is worth the minimum.
    pub fn holds(&self, items: &[OfferItem<'_>], now: u64) -> bool {
        let held = || items.iter().filter(|item| item.quantity > 0);
        self.is_live_at(now)
            && held().next().is_some()
            && self
                .requires_product_id
                .as_deref()
                .is_none_or(|required| held().any(|item| item.product_id == required))
            && self.min_subtotal_cents.is_none_or(|min| {
                held()
                    .map(|item| u64::from(item.quantity) * item.unit_amount_cents)
                    .sum::<u64>()
                    >= min
            })
    }
}

#[evento::projection(id = id, name = "timada-discounts/OffersState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct OffersState {
    pub id: String,
    /// The offers not archived, in the order they were created.
    pub offers: Vec<Offer>,
}

impl OffersState {
    pub fn offer(&self, offer_id: &str) -> Option<&Offer> {
        self.offers.iter().find(|offer| offer.id == offer_id)
    }

    /// The offers as shoppers of `country` get them, a country the shop
    /// prices apart and whose shoppers pay in `currency`
    /// ([`Offer::sold_in`]): those without a price there are left out.
    pub fn sold_in(&self, country: &str, currency: &str) -> OffersState {
        OffersState {
            id: self.id.clone(),
            offers: self
                .offers
                .iter()
                .filter_map(|offer| offer.sold_in(country, currency))
                .collect(),
            ..Default::default()
        }
    }

    /// For each of `items`, the offer one of its units is priced at at
    /// `now`, if any: one for that item, in `currency`, cheaper than its
    /// full price, whose conditions the cart meets without that unit. The
    /// cheapest wins when several do.
    ///
    /// The rest of the cart counts the units other offers price at what
    /// they are charged: two offers never hold each other's minimum up with
    /// a full price nobody pays. Each line is checked against the others'
    /// offers of a first pass, which only ever grants more of them than the
    /// final say, so every offer granted holds with the prices charged.
    pub fn applied(
        &self,
        items: &[OfferItem<'_>],
        currency: &str,
        now: u64,
    ) -> Vec<Option<&Offer>> {
        let first = self.applied_with(items, &vec![None; items.len()], currency, now);
        self.applied_with(items, &first, currency, now)
    }

    /// [`applied`](Self::applied), the units of the other lines `others`
    /// prices counted at the offer's price.
    fn applied_with(
        &self,
        items: &[OfferItem<'_>],
        others: &[Option<&Offer>],
        currency: &str,
        now: u64,
    ) -> Vec<Option<&Offer>> {
        items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let mut rest = Vec::with_capacity(items.len() + 1);
                for (other_index, (other, offer)) in items.iter().zip(others).enumerate() {
                    if other_index == index {
                        rest.push(OfferItem {
                            quantity: other.quantity.saturating_sub(1),
                            ..*other
                        });
                    } else {
                        push_charged(&mut rest, other, *offer);
                    }
                }
                self.offers
                    .iter()
                    .filter(|offer| {
                        item.quantity > 0
                            && offer.is_for(item.product_id, item.variant_id)
                            && offer.currency.eq_ignore_ascii_case(currency)
                            && offer.price_cents < item.unit_amount_cents
                            && offer.holds(&rest, now)
                    })
                    .min_by_key(|offer| offer.price_cents)
            })
            .collect()
    }

    /// The offers a cart of `items` in `currency` could take at `now`: those
    /// whose item is not in it yet and whose conditions it meets (the units
    /// offers already price counted at their price), the cheapest one for
    /// each item.
    pub fn applicable(&self, items: &[OfferItem<'_>], currency: &str, now: u64) -> Vec<&Offer> {
        let mut charged = Vec::with_capacity(items.len());
        for (item, offer) in items.iter().zip(self.applied(items, currency, now)) {
            push_charged(&mut charged, item, offer);
        }
        let mut found: Vec<&Offer> = Vec::new();
        for offer in &self.offers {
            let in_cart = items
                .iter()
                .any(|item| item.quantity > 0 && offer.is_for(item.product_id, item.variant_id));
            if in_cart
                || !offer.currency.eq_ignore_ascii_case(currency)
                || !offer.holds(&charged, now)
            {
                continue;
            }
            match found
                .iter_mut()
                .find(|other| other.is_for(&offer.product_id, offer.variant_id.as_deref()))
            {
                Some(other) if other.price_cents > offer.price_cents => *other = offer,
                Some(_) => {}
                None => found.push(offer),
            }
        }
        found
    }
}

/// Pushes `item` as it is charged: its one unit `offer` prices at the
/// offer's price, the others at full price.
fn push_charged<'a>(rest: &mut Vec<OfferItem<'a>>, item: &OfferItem<'a>, offer: Option<&Offer>) {
    match offer {
        Some(offer) if item.quantity > 0 => {
            rest.push(OfferItem {
                quantity: 1,
                unit_amount_cents: offer.price_cents,
                ..*item
            });
            rest.push(OfferItem {
                quantity: item.quantity - 1,
                ..*item
            });
        }
        _ => rest.push(*item),
    }
}

pub fn offers_projection<E: Executor>() -> Projection<E, OffersState> {
    Projection::new::<crate::aggregator::Offers>()
        .handler(on_offer_created())
        .handler(on_offer_deactivated())
        .handler(on_offer_reactivated())
        .handler(on_offer_archived())
        .handler(on_offer_worked_out())
        .handler(on_offer_set_by_hand())
        .strict()
}

#[evento::handler]
async fn on_offer_worked_out(
    event: Event<OfferWorkedOut>,
    state: &mut OffersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if let Some(offer) = state
        .offers
        .iter_mut()
        .find(|offer| offer.id == event.data.offer_id)
    {
        for price in &event.data.prices {
            offer.country_mut(&price.country).worked = Some(price.clone());
        }
    }
    Ok(())
}

#[evento::handler]
async fn on_offer_set_by_hand(
    event: Event<OfferSetByHand>,
    state: &mut OffersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if let Some(offer) = state
        .offers
        .iter_mut()
        .find(|offer| offer.id == event.data.offer_id)
    {
        let held = offer.country_mut(&event.data.country);
        held.by_hand = event.data.price_cents;
        held.by_hand_currency = event.data.currency.to_owned();
    }
    Ok(())
}

#[evento::handler]
async fn on_offer_created(
    event: Event<OfferCreated>,
    state: &mut OffersState,
) -> anyhow::Result<()> {
    let data = &event.data;
    state.id = event.aggregate_id.to_owned();
    state.offers.push(Offer {
        id: data.offer_id.clone(),
        product_id: data.product_id.clone(),
        variant_id: data.variant_id.clone(),
        price_cents: data.price_cents,
        currency: data.currency.clone(),
        title: data.title.clone(),
        requires_product_id: data.requires_product_id.clone(),
        min_subtotal_cents: data.min_subtotal_cents,
        starts_at: data.starts_at,
        ends_at: data.ends_at,
        active: true,
        created_by: data.created_by.clone(),
        created_at: event.timestamp,
        countries: Vec::new(),
    });
    Ok(())
}

#[evento::handler]
async fn on_offer_deactivated(
    event: Event<OfferDeactivated>,
    state: &mut OffersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if let Some(offer) = state
        .offers
        .iter_mut()
        .find(|offer| offer.id == event.data.offer_id)
    {
        offer.active = false;
    }
    Ok(())
}

#[evento::handler]
async fn on_offer_reactivated(
    event: Event<OfferReactivated>,
    state: &mut OffersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    if let Some(offer) = state
        .offers
        .iter_mut()
        .find(|offer| offer.id == event.data.offer_id)
    {
        offer.active = true;
    }
    Ok(())
}

#[evento::handler]
async fn on_offer_archived(
    event: Event<OfferArchived>,
    state: &mut OffersState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    state.offers.retain(|offer| offer.id != event.data.offer_id);
    Ok(())
}

impl<E: Executor> super::Command<E> {
    /// The offers stream (`None` before the first offer).
    pub async fn load_offers(&self) -> anyhow::Result<Option<OffersState>> {
        offers_projection()
            .load(offers_id())
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The tenant's offers not archived, in the order they were created.
    pub async fn offers(&self) -> anyhow::Result<Vec<Offer>> {
        Ok(self
            .load_offers()
            .await?
            .map(|state| state.offers)
            .unwrap_or_default())
    }

    /// What creating the offer `offer_id` for `cmd` would record, once
    /// what it prices was checked: the product exists, the variant is one
    /// it sells exactly when it sells variants, the price is below what
    /// that costs now, in its currency.
    async fn offer_created(
        &self,
        actor: &str,
        offer_id: &str,
        cmd: CreateOffer,
    ) -> Result<OfferCreated, DiscountError> {
        let product = product_projection()
            .load(&cmd.product_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await?
            .filter(|product| !product.is_archived())
            .ok_or(DiscountError::OfferProductNotFound)?;
        let variant_id = cmd
            .variant_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        let price = match (&variant_id, product.variants.is_empty()) {
            (None, true) => product.price.as_ref(),
            (Some(id), false) => product.sold_variant(id).map(|variant| &variant.price),
            _ => None,
        }
        .ok_or(DiscountError::OfferVariant)?;
        let currency = normalize_currency(&cmd.currency)?;
        if currency != price.currency {
            return Err(DiscountError::OfferCurrency);
        }
        if cmd.price_cents == 0 || cmd.price_cents >= price.amount_cents {
            return Err(DiscountError::InvalidOfferPrice);
        }
        let title = cmd
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        if title.as_deref().is_some_and(|title| {
            title.chars().count() > MAX_OFFER_TITLE_LEN || title.chars().any(char::is_control)
        }) {
            return Err(DiscountError::InvalidOfferTitle);
        }
        let requires_product_id = cmd
            .requires_product_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        if let Some(required) = &requires_product_id
            && product_projection()
                .load(required)
                .tenant(&self.tenant)
                .execute(&self.executor)
                .await?
                .filter(|product| !product.is_archived())
                .is_none()
        {
            return Err(DiscountError::OfferProductNotFound);
        }
        if cmd
            .min_subtotal_cents
            .is_some_and(|min| min == 0 || min > MAX_AMOUNT_CENTS)
        {
            return Err(DiscountError::InvalidMinSubtotal);
        }
        if let (Some(start), Some(end)) = (cmd.starts_at, cmd.ends_at)
            && end <= start
        {
            return Err(DiscountError::InvalidWindow);
        }

        Ok(OfferCreated {
            offer_id: offer_id.to_owned(),
            product_id: product.id.clone(),
            variant_id,
            price_cents: cmd.price_cents,
            currency,
            title,
            requires_product_id,
            min_subtotal_cents: cmd.min_subtotal_cents,
            starts_at: cmd.starts_at,
            ends_at: cmd.ends_at,
            created_by: actor.to_owned(),
        })
    }

    /// Whether the shop would take the offer `cmd` describes, were it
    /// created now: what [`create_offer`](Self::create_offer) checks,
    /// without writing anything. A shop that holds its twenty offers
    /// already is refused too.
    pub async fn check_offer(&self, cmd: CreateOffer) -> Result<(), DiscountError> {
        self.offer_created("", "", cmd).await?;
        if self
            .load_offers()
            .await?
            .is_some_and(|state| state.offers.len() >= MAX_OFFERS)
        {
            return Err(DiscountError::TooManyOffers);
        }
        Ok(())
    }

    /// Creates the offer `offer_id` once what it prices was checked.
    async fn create_offer_as(
        &self,
        actor: &str,
        offer_id: String,
        cmd: CreateOffer,
        routing_key: Option<String>,
    ) -> Result<String, DiscountError> {
        let created = self.offer_created(actor, &offer_id, cmd).await?;
        let state = self.load_offers().await?;
        if state
            .as_ref()
            .is_some_and(|state| state.offers.len() >= MAX_OFFERS)
        {
            return Err(DiscountError::TooManyOffers);
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(offers_id());
                write.original_version(0);
                write
            }
        };
        write.routing_key_opt(routing_key).event(&created);
        write.tenant(&self.tenant).commit(&self.executor).await?;
        Ok(offer_id)
    }

    /// The offers stream holding `offer_id`, or `OfferNotFound`.
    async fn require_offer(&self, offer_id: &str) -> Result<(OffersState, Offer), DiscountError> {
        let state = self
            .load_offers()
            .await?
            .ok_or(DiscountError::OfferNotFound)?;
        let offer = state
            .offer(offer_id)
            .cloned()
            .ok_or(DiscountError::OfferNotFound)?;
        Ok((state, offer))
    }
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Creates an active offer and returns its id. The product must exist
    /// (published or not), the variant be one it sells exactly when it sells
    /// variants, and the price be below what that costs now, in its
    /// currency.
    pub async fn create_offer(
        &self,
        actor: &str,
        cmd: CreateOffer,
        routing_key: Option<String>,
    ) -> Result<String, DiscountError> {
        self.create_offer_as(actor, Ulid::generate().to_string(), cmd, routing_key)
            .await
    }

    /// Creates an offer under an id of the caller's (one derived from what
    /// it is for), so asking again gives the same offer: created already,
    /// its id is returned and nothing is written.
    pub async fn create_offer_with_id(
        &self,
        actor: &str,
        offer_id: &str,
        cmd: CreateOffer,
        routing_key: Option<String>,
    ) -> Result<String, DiscountError> {
        if self
            .load_offers()
            .await?
            .is_some_and(|state| state.offer(offer_id).is_some())
        {
            return Ok(offer_id.to_owned());
        }
        self.create_offer_as(actor, offer_id.to_owned(), cmd, routing_key)
            .await
    }

    /// Stops offering it; already inactive is a no-op. A checkout already
    /// being paid keeps the price it was shown.
    pub async fn deactivate_offer(
        &self,
        actor: &str,
        offer_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let (state, offer) = self.require_offer(offer_id).await?;
        if !offer.active {
            return Ok(());
        }
        state
            .write()?
            .routing_key_opt(routing_key)
            .event(&OfferDeactivated {
                offer_id: offer_id.to_owned(),
                deactivated_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Offers it again; already active is a no-op.
    pub async fn reactivate_offer(
        &self,
        actor: &str,
        offer_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let (state, offer) = self.require_offer(offer_id).await?;
        if offer.active {
            return Ok(());
        }
        state
            .write()?
            .routing_key_opt(routing_key)
            .event(&OfferReactivated {
                offer_id: offer_id.to_owned(),
                reactivated_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Retires the offer for good.
    pub async fn archive_offer(
        &self,
        actor: &str,
        offer_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let (state, _) = self.require_offer(offer_id).await?;
        state
            .write()?
            .routing_key_opt(routing_key)
            .event(&OfferArchived {
                offer_id: offer_id.to_owned(),
                archived_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Keeps what the offer costs in countries the shop prices apart, as
    /// worked out by each country's rule. A country whose price held came
    /// from the same rule keeps it: a price does not follow the rate.
    /// `false` when nothing was written: no such offer, or nothing new.
    pub async fn keep_worked_offer_prices(
        &self,
        actor: &str,
        offer_id: &str,
        prices: Vec<OfferCountryPrice>,
        routing_key: Option<String>,
    ) -> Result<bool, DiscountError> {
        let Some(state) = self.load_offers().await? else {
            return Ok(false);
        };
        let Some(offer) = state.offer(offer_id) else {
            return Ok(false);
        };
        let prices: Vec<OfferCountryPrice> = prices
            .into_iter()
            .filter(|price| {
                offer
                    .country(&price.country)
                    .and_then(|held| held.worked.as_ref())
                    .is_none_or(|held| {
                        held.currency != price.currency
                            || held.multiplier_bps != price.multiplier_bps
                            || held.ending != price.ending
                    })
            })
            .collect();
        if prices.is_empty() {
            return Ok(false);
        }
        if prices.iter().any(|price| {
            price.price_cents == 0
                || price.price_cents > MAX_AMOUNT_CENTS
                || price
                    .min_subtotal_cents
                    .is_some_and(|min| min == 0 || min > MAX_AMOUNT_CENTS)
        }) {
            return Err(DiscountError::InvalidOfferPrice);
        }
        state
            .write()?
            .routing_key_opt(routing_key)
            .event(&OfferWorkedOut {
                offer_id: offer_id.to_owned(),
                prices,
                worked_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(true)
    }

    /// Sets what the offer costs in a country the shop prices apart, in
    /// the currency its shoppers pay in, which stands before the price
    /// worked out; `None` goes back to that one. The price is more than 0
    /// and below what the item costs there, where that is known.
    pub async fn set_offer_country_price(
        &self,
        actor: &str,
        offer_id: &str,
        country: &str,
        price_cents: Option<u64>,
        routing_key: Option<String>,
    ) -> Result<(), DiscountError> {
        let (state, offer) = self.require_offer(offer_id).await?;
        let country = country.trim().to_ascii_uppercase();
        let markets = timada_catalog::load_markets(&self.executor, &self.tenant).await?;
        let market = markets
            .iter()
            .find(|market| market.country == country)
            .ok_or(DiscountError::OfferCountry)?;
        if let Some(price_cents) = price_cents {
            if price_cents == 0 || price_cents > MAX_AMOUNT_CENTS {
                return Err(DiscountError::InvalidOfferPrice);
            }
            let there = timada_catalog::load_country_prices(
                &self.executor,
                &self.tenant,
                &offer.product_id,
                &country,
            )
            .await?
            .and_then(|prices| {
                prices
                    .amount_of(offer.variant_id.as_deref())
                    .map(|amount| amount.amount_cents)
            });
            if there.is_some_and(|there| price_cents >= there) {
                return Err(DiscountError::InvalidOfferPrice);
            }
        }
        let held = offer
            .country(&country)
            .and_then(|held| held.by_hand_in(&market.currency));
        if held == price_cents {
            return Ok(());
        }
        state
            .write()?
            .routing_key_opt(routing_key)
            .event(&OfferSetByHand {
                offer_id: offer_id.to_owned(),
                country,
                currency: market.currency.clone(),
                price_cents,
                set_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(id: &str, product_id: &str, price_cents: u64) -> Offer {
        Offer {
            id: id.to_owned(),
            product_id: product_id.to_owned(),
            price_cents,
            currency: "EUR".to_owned(),
            active: true,
            ..Default::default()
        }
    }

    fn item(product_id: &str, quantity: u32, unit_amount_cents: u64) -> OfferItem<'_> {
        OfferItem {
            product_id,
            variant_id: None,
            quantity,
            unit_amount_cents,
        }
    }

    fn state(offers: Vec<Offer>) -> OffersState {
        OffersState {
            id: offers_id(),
            offers,
            ..Default::default()
        }
    }

    fn worked(country: &str, currency: &str, price_cents: u64, min: Option<u64>) -> OfferCountry {
        OfferCountry {
            country: country.to_owned(),
            worked: Some(OfferCountryPrice {
                country: country.to_owned(),
                currency: currency.to_owned(),
                price_cents,
                min_subtotal_cents: min,
                multiplier_bps: 10_000,
                ending: "99".to_owned(),
                rate_micros: 867_100,
                rate_day: "2026-06-15".to_owned(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_country_priced_apart_gets_the_offer_at_its_own_price() {
        let tracker = Offer {
            countries: vec![worked("GB", "GBP", 1099, None)],
            ..offer("o1", "tracker", 1200)
        };
        let there = tracker.sold_in("GB", "GBP").unwrap();
        assert_eq!((there.price_cents, there.currency.as_str()), (1099, "GBP"));
        // No price in the country, or one in a currency it no longer pays
        // in: the offer is not made there.
        assert_eq!(tracker.sold_in("SE", "SEK"), None);
        assert_eq!(tracker.sold_in("GB", "EUR"), None);

        // A typed price stands before the one worked out, in its currency.
        let mut typed = tracker.clone();
        typed.countries[0].by_hand = Some(999);
        typed.countries[0].by_hand_currency = "GBP".to_owned();
        assert_eq!(typed.sold_in("GB", "GBP").unwrap().price_cents, 999);
        typed.countries[0].by_hand_currency = "EUR".to_owned();
        assert_eq!(typed.sold_in("GB", "GBP").unwrap().price_cents, 1099);

        // A minimum is the one worked out in the country's currency, and
        // an offer that needs one has none without it.
        let with_min = Offer {
            min_subtotal_cents: Some(5000),
            countries: vec![worked("GB", "GBP", 1099, Some(4400))],
            ..offer("o2", "tracker", 1200)
        };
        assert_eq!(
            with_min
                .sold_in("GB", "GBP")
                .unwrap()
                .min_subtotal_cents,
            Some(4400)
        );
        let without = Offer {
            min_subtotal_cents: Some(5000),
            countries: vec![OfferCountry {
                country: "GB".to_owned(),
                by_hand: Some(999),
                by_hand_currency: "GBP".to_owned(),
                ..Default::default()
            }],
            ..offer("o3", "tracker", 1200)
        };
        assert_eq!(without.sold_in("GB", "GBP"), None);

        let offers = state(vec![tracker, with_min, without]).sold_in("GB", "GBP");
        let ids: Vec<&str> = offers.offers.iter().map(|offer| offer.id.as_str()).collect();
        assert_eq!(ids, ["o1", "o2"]);
        let cart = [item("bowl", 1, 1800), item("tracker", 1, 2599)];
        let applied = offers.applied(&cart, "GBP", 0);
        assert_eq!(applied[1].map(|offer| offer.price_cents), Some(1099));
    }

    #[test]
    fn one_unit_takes_the_offer_while_the_rest_of_the_cart_meets_it() {
        let tracker = Offer {
            requires_product_id: Some("bowl".into()),
            ..offer("o1", "tracker", 1200)
        };
        let offers = state(vec![tracker]);
        let cart = [item("bowl", 1, 2000), item("tracker", 2, 3000)];
        let applied = offers.applied(&cart, "EUR", 0);
        assert_eq!(applied[0], None);
        assert_eq!(applied[1].map(|offer| offer.id.as_str()), Some("o1"));
        // Without the bowl, no offer.
        let alone = [item("tracker", 2, 3000)];
        assert_eq!(offers.applied(&alone, "EUR", 0), vec![None]);
        // Another currency, no offer.
        assert_eq!(offers.applied(&cart, "USD", 0), vec![None, None]);
    }

    #[test]
    fn the_minimum_counts_the_cart_without_the_offered_unit() {
        let offers = state(vec![Offer {
            min_subtotal_cents: Some(5000),
            ..offer("o1", "tracker", 1200)
        }]);
        // 40.00 of bowls and the tracker: 40.00 without it.
        let short = [item("bowl", 2, 2000), item("tracker", 1, 3000)];
        assert_eq!(offers.applied(&short, "EUR", 0), vec![None, None]);
        let enough = [item("bowl", 3, 2000), item("tracker", 1, 3000)];
        assert!(offers.applied(&enough, "EUR", 0)[1].is_some());
        // A second tracker counts towards the minimum of the first.
        let two = [item("bowl", 1, 2000), item("tracker", 2, 3000)];
        assert!(offers.applied(&two, "EUR", 0)[1].is_some());
    }

    #[test]
    fn another_offered_unit_counts_at_its_offer_price_towards_a_minimum() {
        let offers = state(vec![
            Offer {
                min_subtotal_cents: Some(5000),
                ..offer("o1", "tracker", 1200)
            },
            Offer {
                min_subtotal_cents: Some(5000),
                ..offer("o2", "collar", 500)
            },
        ]);
        // At full price each is 30.00 + 25.00 besides the other; charged,
        // the collar is 5.00 and the tracker 12.00: neither minimum holds.
        let cart = [
            item("bowl", 1, 3000),
            item("tracker", 1, 3000),
            item("collar", 1, 2500),
        ];
        assert_eq!(offers.applied(&cart, "EUR", 0), vec![None, None, None]);
        // With 50.00 of bowls, both do.
        let more = [
            item("bowl", 2, 2500),
            item("tracker", 1, 3000),
            item("collar", 1, 2500),
        ];
        let ids: Vec<Option<&str>> = offers
            .applied(&more, "EUR", 0)
            .iter()
            .map(|offer| offer.map(|offer| offer.id.as_str()))
            .collect();
        assert_eq!(ids, vec![None, Some("o1"), Some("o2")]);
        // A suggestion counts the tracker at its offer price too.
        let suggest = state(vec![
            offer("o1", "tracker", 1200),
            Offer {
                min_subtotal_cents: Some(4000),
                ..offer("o2", "collar", 500)
            },
        ]);
        let cart = [item("bowl", 1, 2000), item("tracker", 1, 3000)];
        assert!(suggest.applicable(&cart, "EUR", 0).is_empty());
    }

    #[test]
    fn an_offer_needs_something_else_in_the_cart() {
        let offers = state(vec![offer("o1", "tracker", 1200)]);
        assert_eq!(
            offers.applied(&[item("tracker", 1, 3000)], "EUR", 0),
            vec![None]
        );
        assert!(offers.applicable(&[], "EUR", 0).is_empty());
    }

    #[test]
    fn the_window_and_the_status_are_respected() {
        let offers = state(vec![Offer {
            starts_at: Some(100),
            ends_at: Some(200),
            ..offer("o1", "tracker", 1200)
        }]);
        let cart = [item("bowl", 1, 2000), item("tracker", 1, 3000)];
        assert!(offers.applied(&cart, "EUR", 99)[1].is_none());
        assert!(offers.applied(&cart, "EUR", 100)[1].is_some());
        assert!(offers.applied(&cart, "EUR", 200)[1].is_none());
        let mut off = offers.offers[0].clone();
        off.active = false;
        assert!(state(vec![off]).applied(&cart, "EUR", 150)[1].is_none());
    }

    #[test]
    fn an_offer_never_costs_more_than_the_price() {
        let offers = state(vec![offer("o1", "tracker", 3000)]);
        let cart = [item("bowl", 1, 2000), item("tracker", 1, 3000)];
        assert!(offers.applied(&cart, "EUR", 0)[1].is_none());
    }

    #[test]
    fn the_cheapest_offer_is_suggested_for_an_item_not_in_the_cart() {
        let offers = state(vec![
            offer("o1", "tracker", 1500),
            offer("o2", "tracker", 1200),
            Offer {
                requires_product_id: Some("lead".into()),
                ..offer("o3", "collar", 500)
            },
        ]);
        let cart = [item("bowl", 1, 2000)];
        let ids: Vec<&str> = offers
            .applicable(&cart, "EUR", 0)
            .iter()
            .map(|offer| offer.id.as_str())
            .collect();
        assert_eq!(ids, vec!["o2"]);
        let with_tracker = [item("bowl", 1, 2000), item("tracker", 1, 3000)];
        assert!(offers.applicable(&with_tracker, "EUR", 0).is_empty());
        assert_eq!(
            offers.applied(&with_tracker, "EUR", 0)[1].map(|offer| offer.id.as_str()),
            Some("o2")
        );
    }
}
