//! Selling: the shopper's cart and the order it becomes.
//!
//! Unlike the catalog, none of this is read from the local copy, nor from
//! the store: a storefront's key may read neither the carts nor the orders
//! of its shop (every shopper's, with their addresses), so every call here
//! goes to the dashboard's `/store/carts/*` and `/store/orders/*` endpoints
//! ([`StoreConfig::api_url`](crate::StoreConfig::api_url)), which answer
//! for the one cart or order whose id the storefront holds and write what
//! the shopper does to it. A page still shows a change to the cart at once;
//! its lines are priced there from the catalog's read model, a moment
//! behind the store, a line it cannot sell being read again from the store
//! ([`timada_orders::Command::quote_from`]), and a payment
//! is priced again from the products' own streams, so a price that moved in
//! between is refused as `price_changed` rather than charged unseen. The
//! local copy only adds what a page needs to link and illustrate a line (its
//! slug and picture).
//!
//! Paying goes through the dashboard, which holds the merchant's payment
//! provider account: [`start_payment`] asks to pay and waits for the
//! dashboard to open a payment (or refuse), the shopper's browser confirms
//! it with the provider's card form, and the order exists once the provider
//! tells the dashboard it went through ([`order_of_cart`]). A storefront
//! never creates an order itself.
//!
//! Selling needs the dashboard's address and a key holding `store:checkout`;
//! with a read-only key, or without the address, every call here fails.
//!
//! Each call returns two layers: the outer `Result` is a failure of the store
//! (a topcoat error, so `?` turns it into a 500), the inner one a refusal to
//! show the shopper ([`OrderError::code`] names it). The same calls exist
//! as [`Store`] methods for code that runs outside a request.
//!
//! A cart takes one discount code ([`apply_discount`]). The cart page shows
//! what it takes off, or why it takes nothing ([`CartView::discount_refused`]);
//! a code that stopped working by the time the shopper pays is refused with
//! its reason rather than dropped, and so is one a capped code has no use
//! left for or the shopper's e-mail already used.
//!
//! A shop may charge for shipping: [`CartView::shipping_options`] lists the
//! methods the merchant set up, priced for the cart (free once the goods,
//! less any discount, reach a method's threshold). The shopper picks one
//! that ships to their country ([`Checkout::shipping_method`]); a shop
//! without methods ships for free and none is picked.
//!
//! A merchant may make checkout offers: one unit of a product at a lower
//! price while the cart meets the offer's conditions (holds another product,
//! is worth a minimum). [`CartView::offers`] lists the ones the shopper may
//! add; once the item is in the cart, [`CartLineView::offer`] says which
//! unit the offer prices, and the order bills it at that price. An offer
//! that ends, or whose conditions stop holding, prices nothing any more:
//! the payment is then refused as `price_changed` rather than charged
//! unseen.
//!
//! The library keeps no notion of whose cart is whose: the host remembers
//! the cart id, typically in a cookie.

use std::net::IpAddr;

use anyhow::Context as _;
use topcoat_core::context::Cx;
use topcoat_core::error::{Error, Result};
use topcoat_router::request::client_ip;

use timada_catalog::DeliveryDays;
use timada_invoicing::tax;
use timada_orders::wire::{CartAnswer, CartTax, DiscountCode, Refusal, RequestAnswer, Started};
pub use timada_orders::wire::{
    ParcelAnswer, ReplacementPick, ReplacementReply, StepAnswer, TrackingAnswer,
};
use timada_orders::{CartItem, CartLine, Command, PAYMENT_EXPIRED, PaymentAnswer};
pub use timada_orders::{
    Checkout, OrderDiscount, OrderError, OrderLine, OrderShipping, OrderState, OrderStatus,
    PAYMENTS_UNAVAILABLE, ParcelStatus, PaymentSetup, ReturnedPayment, ShippingAddress, cart_mark,
    order_mark,
};

use crate::context::{money, store};
use crate::error::{gateway_down, into_error, reach, reach_body, store_away};
use crate::money::MoneyFormat;
use crate::query::{Product, published_products_by_ids};
use crate::store::Store;

/// A payment open with the merchant's provider: what the card form needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentSession {
    /// The request it answers; [`payment_session`] reads it back by it.
    pub request_id: String,
    /// `stripe`.
    pub provider: String,
    pub payment_id: String,
    /// What the browser confirms the payment with.
    pub client_secret: String,
    /// The merchant's public key the card form loads with.
    pub publishable_key: String,
    /// What the order will hold, priced.
    pub lines: Vec<OrderLine>,
    pub currency: String,
    /// What is charged: the lines, less the discount, plus shipping.
    pub total_cents: u64,
    /// The discount code the payment is priced with, if any.
    pub discount: Option<OrderDiscount>,
    /// The shipping the payment is priced with; `None` when it is included.
    pub shipping: Option<OrderShipping>,
    /// How the store writes an amount ([`Store::money`]).
    pub money: MoneyFormat,
}

impl PaymentSession {
    /// The same session, its amounts written with `money`.
    pub fn written_with(mut self, money: &MoneyFormat) -> Self {
        self.money = money.clone();
        self
    }

    /// The total as a person reads it (`24.00 €`, or as the host writes
    /// prices).
    pub fn total(&self) -> String {
        self.money.format(self.total_cents, &self.currency)
    }

    /// What the discount takes off, as a person reads it (`-2.50 €`).
    pub fn discount_amount(&self) -> Option<String> {
        let discount = self.discount.as_ref()?;
        Some(format!(
            "-{}",
            self.money.format(discount.amount_cents, &self.currency)
        ))
    }
}

/// A refusal to show the shopper, or the outcome.
pub type Refusable<T> = std::result::Result<T, OrderError>;

/// One line of a cart, ready for a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CartLineView {
    pub product_id: String,
    pub variant_id: Option<String>,
    /// The product's name; empty for a product the store no longer has.
    pub name: String,
    /// The variant's values (`Beige / Large`).
    pub variant_label: Option<String>,
    pub sku: Option<String>,
    /// The product's handle, when it is still on sale here.
    pub slug: Option<String>,
    /// The categories it is filed under, its main one first
    /// ([`Product::categories`](crate::Product::categories)): what
    /// [`Paths::filed`](crate::Paths::filed) makes its address of.
    pub categories: Vec<String>,
    /// The variant's picture, else the product's first one.
    pub image_url: Option<String>,
    pub quantity: u32,
    /// What kind of goods it is for VAT (`standard`, `books`, …).
    pub tax_category: String,
    /// How long delivery takes; `None` when the shop does not say.
    pub delivery_days: Option<DeliveryDays>,
    /// The price of one without any offer; `None` on a line that cannot be
    /// sold any more.
    pub unit_amount_cents: Option<u64>,
    /// What the whole line costs, the unit an offer prices included.
    pub amount_cents: Option<u64>,
    /// The offer one unit of the line is priced at, if any.
    pub offer: Option<LineOfferView>,
    /// Why the cart cannot sell the line; `None` on one it prices.
    pub unsold: Option<Unsold>,
}

/// Why a cart cannot sell one of its lines: what a page tells the shopper
/// of it, and whether the nearest products still on sale are worth a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsold {
    /// None is left of it: the product is on sale, its shelf is empty.
    SoldOut,
    /// Fewer are left than the line holds.
    ShortOfStock,
    /// The product is no longer on sale.
    OffSale,
    /// The product is on sale, not as the line holds it: its option is
    /// gone, or it has no price in the shopper's country.
    NotThisWay,
}

impl Unsold {
    /// A word for it, for a page's markup: `sold_out`, `short_of_stock`,
    /// `off_sale`, `not_this_way`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SoldOut => "sold_out",
            Self::ShortOfStock => "short_of_stock",
            Self::OffSale => "off_sale",
            Self::NotThisWay => "not_this_way",
        }
    }

    /// Whether the nearest products still on sale stand in for it: for a
    /// product that went off sale or whose shelf is empty. One there are
    /// too few of, or that is sold another way, has its own page to go to.
    pub fn has_nearest(self) -> bool {
        matches!(self, Self::SoldOut | Self::OffSale)
    }
}

/// The offer one unit of a cart line is priced at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineOfferView {
    pub offer_id: String,
    /// What that one unit costs.
    pub unit_amount_cents: u64,
}

/// An offer the merchant makes on the cart: one unit of a product at a
/// price below its own, while the cart meets the offer's conditions. Adding
/// the item is all it takes ([`add_to_cart`]); the cart then prices that
/// unit at the offer ([`CartLineView::offer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferView {
    pub offer_id: String,
    pub product_id: String,
    /// The variant to add, when the product sells variants.
    pub variant_id: Option<String>,
    /// The product's name.
    pub name: String,
    /// The variant's values (`Beige / Large`).
    pub variant_label: Option<String>,
    /// What the merchant titled it, if anything.
    pub title: Option<String>,
    /// The product's handle, when it is on sale here.
    pub slug: Option<String>,
    /// The categories it is filed under, its main one first.
    pub categories: Vec<String>,
    /// The variant's picture, else the product's first one.
    pub image_url: Option<String>,
    /// What one costs without the offer.
    pub unit_amount_cents: u64,
    /// What the one unit costs with it.
    pub offer_amount_cents: u64,
    pub currency: String,
    /// How the store writes an amount ([`Store::money`]).
    pub money: MoneyFormat,
}

impl OfferView {
    /// What the checkout says above it: the merchant's title, else the
    /// product's name.
    pub fn heading(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.name)
    }

    /// The full price as a person reads it (`30.00 €`, or as the host
    /// writes prices).
    pub fn price(&self) -> String {
        self.money.format(self.unit_amount_cents, &self.currency)
    }

    /// The offer's price as a person reads it (`12.00 €`).
    pub fn offer_price(&self) -> String {
        self.money.format(self.offer_amount_cents, &self.currency)
    }

    /// How much is off, in whole percent, rounded down (`60`).
    pub fn percent_off(&self) -> u64 {
        match self.unit_amount_cents {
            0 => 0,
            full => (full - self.offer_amount_cents.min(full)) * 100 / full,
        }
    }
}

/// A cart priced from the store as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CartView {
    pub id: String,
    /// The cart's lines that can be sold, priced. A line one unit of which
    /// an offer prices stays one line here ([`CartLineView::offer`]); the
    /// order holds that unit as a line of its own.
    pub lines: Vec<CartLineView>,
    /// The offers the shopper may add, from the merchant's checkout offers.
    pub offers: Vec<OfferView>,
    /// The lines whose product or variant is off sale: the shopper removes
    /// them before checking out.
    pub unavailable: Vec<CartLineView>,
    /// `None` while the cart holds nothing that can be sold.
    pub currency: Option<String>,
    /// What the lines add up to.
    pub subtotal_cents: u64,
    /// The discount code the shopper entered, whether or not it takes
    /// anything off.
    pub discount_code: Option<String>,
    /// What the code takes off, when it does.
    pub discount: Option<OrderDiscount>,
    /// Why the code takes nothing off (`discount_inactive`,
    /// `discount_currency`, …), to word on the page.
    pub discount_refused: Option<&'static str>,
    /// What the goods cost: the subtotal, less the discount. Shipping, when
    /// the shop charges for it, comes on top ([`CartView::total_with`]).
    pub total_cents: u64,
    /// The ways the shop ships these goods, priced for them, in the order
    /// the merchant added them. Empty while shipping is included.
    pub shipping_options: Vec<ShippingOption>,
    /// Whether the shopper must pick one of `shipping_options`: the shop has
    /// shipping methods (even when none is in the cart's currency).
    pub shipping_required: bool,
    /// The country the cart is priced for, when the shop prices it apart;
    /// `None` is the shop's own prices.
    pub priced_for: Option<String>,
    /// The countries the shop prices apart.
    pub markets: Vec<String>,
    /// The countries the shop delivers these goods to at other prices than
    /// the cart shows: a checkout offers them too, and prices the cart
    /// again when one is picked ([`CartView::priced_apart_in`]).
    pub elsewhere: Vec<String>,
    /// Items on the lines that can be sold.
    pub item_count: u32,
    /// When the goods would arrive, counted from the order
    /// ([`DeliveryDays::window`]).
    pub delivery_window: Option<DeliveryDays>,
    /// The order it became, once checked out.
    pub order_id: Option<String>,
    /// How the store writes an amount ([`Store::money`]): what every total
    /// here, and the shipping options and VAT estimate built from it, are
    /// written with.
    pub money: MoneyFormat,
    /// What the dashboard said of the seller's VAT standing and of where
    /// the goods leave from, for [`CartView::vat_estimate`] alone.
    pub(crate) tax: Option<CartTax>,
}

impl CartView {
    /// The same cart, every amount of it written with `money`: its
    /// totals, its offers, its shipping options and the VAT estimate made
    /// from it.
    pub fn written_with(mut self, money: &MoneyFormat) -> Self {
        for offer in &mut self.offers {
            offer.money = money.clone();
        }
        for option in &mut self.shipping_options {
            option.money = money.clone();
        }
        self.money = money.clone();
        self
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.unavailable.is_empty()
    }

    /// The total as a person reads it (`24.00 €`, or as the host writes
    /// prices).
    pub fn total(&self) -> Option<String> {
        let currency = self.currency.as_deref()?;
        Some(self.money.format(self.total_cents, currency))
    }

    /// The subtotal as a person reads it.
    pub fn subtotal(&self) -> Option<String> {
        let currency = self.currency.as_deref()?;
        Some(self.money.format(self.subtotal_cents, currency))
    }

    /// What the discount takes off, as a person reads it (`-2.50 €`).
    pub fn discount_amount(&self) -> Option<String> {
        let currency = self.currency.as_deref()?;
        let discount = self.discount.as_ref()?;
        Some(format!(
            "-{}",
            self.money.format(discount.amount_cents, currency)
        ))
    }

    /// The cart's total with `shipping` on top, as a person reads it: what
    /// a checkout writes for each shipping method the shopper may pick.
    pub fn total_with_label(&self, shipping: Option<&ShippingOption>) -> Option<String> {
        let currency = self.currency.as_deref()?;
        Some(self.money.format(self.total_with(shipping), currency))
    }

    /// The shipping options that ship to `country` (ISO 3166-1 alpha-2).
    pub fn shipping_options_to<'a>(
        &'a self,
        country: &'a str,
    ) -> impl Iterator<Item = &'a ShippingOption> + 'a {
        self.shipping_options
            .iter()
            .filter(move |option| option.ships_to(country))
    }

    /// Whether the shop delivers these goods to `country` (ISO 3166-1
    /// alpha-2), so a form may offer it: everywhere while shipping is
    /// included. A cart is delivered where it was priced for: one at a
    /// market's prices in that country alone, one at the shop's own in any
    /// country the shop does not price apart.
    pub fn ships_to(&self, country: &str) -> bool {
        self.sells_to(country)
            && (!self.shipping_required || self.shipping_options_to(country).next().is_some())
    }

    /// Whether `country` pays the prices this cart shows.
    pub fn sells_to(&self, country: &str) -> bool {
        pays_as_priced(self.priced_for.as_deref(), &self.markets, country)
    }

    /// Whether the shop delivers these goods to `country` at other prices
    /// than the cart shows: the cart is to be priced for it first.
    pub fn priced_apart_in(&self, country: &str) -> bool {
        self.elsewhere.iter().any(|code| code == country)
    }

    /// The countries a checkout's form can name for these goods, in the
    /// order a form lists them: those the cart is delivered to as priced
    /// ([`CartView::ships_to`]), and those it is delivered to once priced
    /// for them ([`CartView::priced_apart_in`]).
    pub fn delivery_countries(&self) -> impl Iterator<Item = &'static str> + '_ {
        let as_priced: Vec<&'static str> = crate::countries_for(&self.shipping_options).collect();
        crate::COUNTRIES
            .iter()
            .chain(crate::OTHER_COUNTRIES)
            .copied()
            .filter(move |code| {
                (as_priced.contains(code) && self.ships_to(code)) || self.priced_apart_in(code)
            })
    }

    /// The shipping option of that id, if the shop has it.
    pub fn shipping_option(&self, id: &str) -> Option<&ShippingOption> {
        self.shipping_options.iter().find(|option| option.id == id)
    }

    /// What paying charges with `shipping` picked: the goods, plus it.
    pub fn total_with(&self, shipping: Option<&ShippingOption>) -> u64 {
        self.total_cents + shipping.map_or(0, |option| option.amount_cents)
    }

    /// The VAT the total includes when the goods go to `country` (ISO
    /// 3166-1 alpha-2), at the rates the seller's invoice would take for
    /// what each line is: the dashboard says how the company stands with
    /// VAT (exempt, in the One-Stop Shop, registered in the United
    /// Kingdom, with the Import One-Stop Shop) and which goods leave from
    /// outside the EU, which a company with the Import One-Stop Shop taxes
    /// apart: the VAT of the buyer's country on them, or none in a parcel
    /// of them worth more than 150 €, taxed when it is imported. An
    /// estimate for a page to show: the invoice decides, from the year's
    /// sales abroad, the postal code and the buyer's VAT number too.
    /// `None` when no VAT would apply (outside the EU, a seller exempt of
    /// VAT, goods all taxed at import) or the cart has nothing priced. A
    /// cart the dashboard said nothing of (a shop that sells as no
    /// company) is estimated as a seller's who charges VAT at home.
    pub fn vat_estimate(&self, country: &str) -> Option<VatEstimate> {
        self.vat_estimate_with(country, None)
    }

    /// What the cart's total is expected to carry in VAT for `country`
    /// with `shipping` on top, taxed as its invoice will be. `None` for a
    /// cart with no currency yet.
    fn expected_vat(
        &self,
        country: &str,
        shipping: Option<&ShippingOption>,
    ) -> Option<(tax::ExpectedVat, &str)> {
        let currency = self.currency.as_deref()?;
        let country = country.to_ascii_uppercase();
        let lines: Vec<(&str, u64)> = self
            .lines
            .iter()
            .map(|line| {
                (
                    line.tax_category.as_str(),
                    line.amount_cents.unwrap_or_default(),
                )
            })
            .collect();
        let profile = self.tax.as_ref().map_or(
            tax::TaxProfile {
                vat_registered: true,
                ..Default::default()
            },
            |tax| tax::TaxProfile {
                vat_registered: tax.vat_registered,
                oss_registered: tax.oss_registered,
                uk_vat_registered: tax.uk_vat_registered,
                ioss_registered: tax.ioss_registered,
            },
        );
        let destination = tax::Destination {
            country: country.clone(),
            ..Default::default()
        };
        // Which goods leave from outside the EU: one parcel taxed apart.
        let outside: Vec<bool> = self
            .lines
            .iter()
            .map(|line| {
                self.tax
                    .as_ref()
                    .is_some_and(|tax| tax.sent_from_outside(&line.product_id, &country))
            })
            .collect();
        // Taxed as the invoice will be: the discount off every line in
        // proportion and shipping on top of them the same way, then each
        // parcel held against its limit (135 £ to Great Britain, 150 € of
        // goods from outside the EU) for what it is really sold for, in
        // the cart's own currency. A storefront has no rate of the day:
        // a parcel priced in a currency its limit is not in is taken to be
        // under it, as most are, and the sale under the threshold of EU
        // distance sales; the invoice has the rates, and decides.
        let sold: u64 = lines.iter().map(|(_, amount)| amount).sum();
        let expected = tax::expected_vat(
            profile,
            &destination,
            &tax::Charged {
                lines: &lines,
                outside: &outside,
                currency,
                discount_cents: sold.saturating_sub(self.total_cents),
                shipping_cents: shipping.map_or(0, |option| option.amount_cents),
                euro_rate: None,
                pound_rate: None,
            },
        );
        Some((expected, currency))
    }

    /// Whether a shopper in `country` is asked for VAT and customs duty
    /// when the parcel arrives, on goods this total holds none for: a
    /// parcel taxed when it is imported, from a seller who charges the VAT
    /// of the cheaper ones at the sale (#1094). `shipping` as in
    /// [`CartView::vat_estimate_with`]. A storefront says so before the
    /// shopper pays, and nothing of where the goods leave from.
    pub fn taxed_at_delivery(&self, country: &str, shipping: Option<&ShippingOption>) -> bool {
        self.expected_vat(country, shipping)
            .is_some_and(|(expected, _)| expected.at_delivery)
    }

    /// [`CartView::vat_estimate`] with `shipping` on top: shipping is taxed
    /// at the rates of the goods it carries, in proportion.
    pub fn vat_estimate_with(
        &self,
        country: &str,
        shipping: Option<&ShippingOption>,
    ) -> Option<VatEstimate> {
        let (expected, currency) = self.expected_vat(country, shipping)?;
        if expected.vat.is_empty() {
            return None;
        }
        let countries = expected.countries;
        let subtotals = expected.vat;
        // A rate goods of both kinds carry is one rate to read.
        let mut rates: Vec<u32> = subtotals.iter().map(|subtotal| subtotal.rate_bps).collect();
        rates.sort_unstable();
        rates.dedup();
        let rate_bps = match rates.as_slice() {
            [only] => Some(*only),
            _ => None,
        };
        Some(VatEstimate {
            country: countries.join(" + "),
            rate_bps,
            vat_cents: subtotals.iter().map(|subtotal| subtotal.vat_cents).sum(),
            currency: currency.to_owned(),
            money: self.money.clone(),
        })
    }

    /// Whether [`start_payment`] can go ahead: something to sell, nothing off
    /// sale left in it, not ordered already.
    pub fn can_check_out(&self) -> bool {
        !self.lines.is_empty() && self.unavailable.is_empty() && self.order_id.is_none()
    }
}

/// One way the shop ships a cart, priced for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShippingOption {
    /// What [`Checkout::shipping_method`] names it by.
    pub id: String,
    pub name: String,
    /// What it costs for these goods: 0 once they reach its threshold.
    pub amount_cents: u64,
    pub currency: String,
    /// Two-letter codes; empty means every country.
    pub countries: Vec<String>,
    /// How the store writes an amount ([`Store::money`]).
    pub money: MoneyFormat,
}

impl ShippingOption {
    pub fn ships_to(&self, country: &str) -> bool {
        self.countries.is_empty() || self.countries.iter().any(|c| c == country)
    }

    /// The price as a person reads it: `4.90 €` (or as the host writes
    /// prices), or the host's word for free shipping (`Free`,
    /// [`MoneyFormat::free`]).
    pub fn price(&self) -> String {
        match self.amount_cents {
            0 => self.money.free_word().to_owned(),
            cents => self.money.format(cents, &self.currency),
        }
    }
}

/// The VAT a cart's total includes, as [`CartView::vat_estimate`] works it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VatEstimate {
    /// The country whose VAT applies (`FR`, `XI` for Northern Ireland). A
    /// cart whose goods are taxed in two places names both (`FR + DE`):
    /// the seller's own goods at home and, from a seller with the Import
    /// One-Stop Shop, those sent from outside the EU where they go.
    pub country: String,
    /// In basis points; `None` when the lines are taxed at several rates.
    pub rate_bps: Option<u32>,
    pub vat_cents: u64,
    pub currency: String,
    /// How the store writes an amount ([`Store::money`]).
    pub money: MoneyFormat,
}

impl VatEstimate {
    /// The VAT as a person reads it (`9.97 €`, or as the host writes
    /// prices).
    pub fn amount(&self) -> String {
        self.money.format(self.vat_cents, &self.currency)
    }

    /// `VAT FR 20%`, or `VAT FR` over several rates: the English wording.
    /// A host that speaks another language words the label itself, from
    /// [`country`](Self::country) and [`rate_bps`](Self::rate_bps).
    pub fn label(&self) -> String {
        match self.rate_bps {
            Some(rate) if rate % 100 == 0 => format!("VAT {} {}%", self.country, rate / 100),
            Some(rate) => format!(
                "VAT {} {}%",
                self.country,
                format!("{:.2}", f64::from(rate) / 100.0).trim_end_matches('0')
            ),
            None => format!("VAT {}", self.country),
        }
    }
}

/// Splits an outcome into a store failure and a refusal.
fn refusable<T>(outcome: std::result::Result<T, OrderError>) -> anyhow::Result<Refusable<T>> {
    match outcome {
        Err(err) if !err.is_user_facing() => Err(err.into()),
        outcome => Ok(outcome),
    }
}

/// What the dashboard answered about a cart or an order.
pub(crate) enum Fetched {
    /// 200 or 201, with the body.
    Found(bytes::Bytes),
    /// 404: the shop has no cart, order or request under that id.
    NotFound,
    /// 422 or 503: a refusal to show the shopper.
    Refused(OrderError),
}

impl Fetched {
    /// The body as the type the call answers; a refusal or a miss as it is.
    pub(crate) fn parsed<T: serde::de::DeserializeOwned>(
        self,
    ) -> anyhow::Result<Option<Refusable<T>>> {
        match self {
            Fetched::Found(body) => {
                let value: T =
                    serde_json::from_slice(&body).context("the dashboard's answer is not one")?;
                Ok(Some(Ok(value)))
            }
            Fetched::NotFound => Ok(None),
            Fetched::Refused(err) => Ok(Some(Err(err))),
        }
    }

    /// A write's outcome: 404 is the cart not found.
    fn written(self) -> anyhow::Result<Refusable<()>> {
        match self {
            Fetched::Found(_) => Ok(Ok(())),
            Fetched::NotFound => Ok(Err(OrderError::CartNotFound)),
            Fetched::Refused(err) => refusable(Err(err)),
        }
    }
}

/// Nothing to send.
pub(crate) const NO_BODY: Option<&()> = None;

/// The header the visitor's address travels in to the dashboard.
const SHOPPER_IP: &str = "x-shopper-ip";

impl Store {
    fn orders(&self) -> anyhow::Result<Command<evento::Evento>> {
        Ok(Command::unscoped(self.executor()?.clone()))
    }

    /// One call about a cart or an order to the dashboard's `/store/{path}`,
    /// with the key: the store API lets the key read neither carts nor
    /// orders (nor invoices), so the dashboard answers for the one the path
    /// names.
    pub(crate) async fn cart_call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&impl serde::Serialize>,
    ) -> anyhow::Result<Fetched> {
        self.cart_call_from(method, path, body, None).await
    }

    /// [`cart_call`](Self::cart_call) on behalf of the visitor at `ip`,
    /// which the dashboard counts the carts started by.
    async fn cart_call_from(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&impl serde::Serialize>,
        ip: Option<IpAddr>,
    ) -> anyhow::Result<Fetched> {
        let api = self
            .api()
            .context("no dashboard address: set StoreConfig::api_url to sell")?;
        let mut request = api
            .client
            .request(method, format!("{}/store/{path}", api.url))
            .bearer_auth(&api.token);
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(ip) = ip {
            request = request.header(SHOPPER_IP, ip.to_string());
        }
        let response = reach(request.send().await)?;
        let status = response.status();
        let body = reach_body(response).await?;
        // A proxy answering for a dashboard that is not there.
        if let Some(away) = gateway_down(status, &body) {
            return Err(away.into());
        }
        match status.as_u16() {
            200 | 201 => Ok(Fetched::Found(body)),
            404 => Ok(Fetched::NotFound),
            // 422: refused; 429: as many carts started as the dashboard lets
            // this visitor or this storefront (`too_many_carts`); 503: the
            // shop is not taking writes for the moment (`writes_paused`), or
            // did not take this one (`write_not_taken`). All carry what to
            // show the shopper.
            422 | 429 | 503 => {
                let refusal: Refusal =
                    serde_json::from_slice(&body).context("the dashboard's answer is not one")?;
                Ok(Fetched::Refused(refusal.into_error()))
            }
            401 => anyhow::bail!(
                "the dashboard does not know this key (401): revoked, or not this shop's"
            ),
            403 => anyhow::bail!(
                "the dashboard refused the key (403): selling needs the store:checkout scope"
            ),
            _ => anyhow::bail!("the dashboard did not answer as expected: {status}"),
        }
    }

    /// See [`cart`]. `country` is where the shopper is, two letters: the
    /// cart says how long delivery takes there, and a country the shop
    /// prices apart is quoted its own prices.
    pub async fn cart(
        &self,
        cart_id: &str,
        country: Option<&str>,
    ) -> anyhow::Result<Option<CartView>> {
        let path = match country.filter(|country| is_country_code(country)) {
            Some(country) => format!("carts/{cart_id}?country={country}"),
            None => format!("carts/{cart_id}"),
        };
        let answer = self
            .cart_call(reqwest::Method::GET, &path, NO_BODY)
            .await?
            .parsed::<CartAnswer>()?;
        let CartAnswer {
            cart: state,
            quote,
            shipping_methods: methods,
            priced_for,
            markets,
            tax,
        } = match answer {
            Some(Ok(answer)) => answer,
            Some(Err(err)) => return Err(err.into()),
            None => return Ok(None),
        };
        let shipping_options = methods
            .iter()
            .filter_map(|method| {
                Some(ShippingOption {
                    id: method.id.clone(),
                    name: method.name.clone(),
                    amount_cents: quote.shipping_for(method)?,
                    currency: method.currency.clone(),
                    countries: method.countries.clone(),
                    money: self.money().clone(),
                })
            })
            .collect();
        let ids: Vec<&str> = state
            .lines
            .iter()
            .map(|l| l.product_id.as_str())
            .chain(quote.offers.iter().map(|offer| offer.product_id.as_str()))
            .collect();
        let mut products = published_products_by_ids(self.db(), &ids).await?;
        for product in &mut products {
            product.fill_urls(self.media_url());
        }
        let product = |id: &str| products.iter().find(|p| p.id == id);

        // The quote splits a line an offer prices in two (its one unit, then
        // the others): joined back here, the page shows the cart's line.
        let mut lines: Vec<CartLineView> = Vec::new();
        let mut join_next = false;
        for (line, line_offer) in quote.lines.iter().zip(&quote.line_offers) {
            let tax_category = line.tax_category();
            if let Some(last) = lines.last_mut().filter(|last| {
                join_next
                    && line_offer.is_none()
                    && last.product_id == line.product_id
                    && last.variant_id == line.variant_id
            }) {
                last.quantity += line.quantity;
                last.amount_cents = last.amount_cents.map(|cents| cents + line.amount_cents());
                join_next = false;
                continue;
            }
            join_next = line_offer.is_some();
            let local = product(&line.product_id);
            lines.push(CartLineView {
                product_id: line.product_id.clone(),
                variant_id: line.variant_id.clone(),
                name: line.name.clone(),
                variant_label: line.variant_label.clone(),
                sku: line.sku.clone(),
                slug: local.map(|p| p.slug.clone()),
                categories: local.map(|p| p.categories.clone()).unwrap_or_default(),
                image_url: local.and_then(|p| picture(p, line.variant_id.as_deref())),
                quantity: line.quantity,
                tax_category: tax_category.to_owned(),
                delivery_days: line.delivery_days,
                unit_amount_cents: Some(
                    line_offer
                        .as_ref()
                        .map_or(line.unit_amount_cents, |offer| offer.full_unit_amount_cents),
                ),
                amount_cents: Some(line.amount_cents()),
                offer: line_offer.as_ref().map(|offer| LineOfferView {
                    offer_id: offer.offer_id.clone(),
                    unit_amount_cents: line.unit_amount_cents,
                }),
                unsold: None,
            });
        }
        // Where else these goods go, at other prices: what the shop's own
        // prices are in is what its products say.
        let own_currency = match &priced_for {
            None => quote.currency.clone(),
            Some(_) => state
                .lines
                .iter()
                .find_map(|line| product(&line.product_id)?.currency.clone()),
        };
        let elsewhere = delivered_elsewhere(
            priced_for.as_deref(),
            &markets,
            &crate::published_markets(self.db()).await?,
            own_currency.as_deref(),
            &methods,
        );
        let currency = quote.currency.clone().unwrap_or_default();
        let offers = quote
            .offers
            .iter()
            .map(|offer| {
                let local = product(&offer.product_id);
                OfferView {
                    offer_id: offer.offer_id.clone(),
                    product_id: offer.product_id.clone(),
                    variant_id: offer.variant_id.clone(),
                    name: offer.name.clone(),
                    variant_label: offer.variant_label.clone(),
                    title: offer.title.clone(),
                    slug: local.map(|p| p.slug.clone()),
                    categories: local.map(|p| p.categories.clone()).unwrap_or_default(),
                    image_url: local.and_then(|p| picture(p, offer.variant_id.as_deref())),
                    unit_amount_cents: offer.unit_amount_cents,
                    offer_amount_cents: offer.offer_amount_cents,
                    currency: currency.clone(),
                    money: self.money().clone(),
                }
            })
            .collect();
        let unavailable = quote
            .unavailable
            .iter()
            .map(|line: &CartLine| {
                let local = product(&line.product_id);
                // The quote says which lines the shelf is short for; the
                // copy, whether the product is still on sale and whether
                // its shelf is empty.
                let short = quote.out_of_stock.iter().any(|short| {
                    short.product_id == line.product_id && short.variant_id == line.variant_id
                });
                let unsold = match local {
                    Some(product) if short && product.is_sold_out(line.variant_id.as_deref()) => {
                        Unsold::SoldOut
                    }
                    _ if short => Unsold::ShortOfStock,
                    Some(_) => Unsold::NotThisWay,
                    None => Unsold::OffSale,
                };
                CartLineView {
                    product_id: line.product_id.clone(),
                    variant_id: line.variant_id.clone(),
                    name: local.map(|p| p.name.clone()).unwrap_or_default(),
                    variant_label: None,
                    sku: None,
                    slug: local.map(|p| p.slug.clone()),
                    categories: local.map(|p| p.categories.clone()).unwrap_or_default(),
                    image_url: local.and_then(|p| picture(p, None)),
                    quantity: line.quantity,
                    tax_category: timada_catalog::TAX_CATEGORY_STANDARD.to_owned(),
                    delivery_days: None,
                    unit_amount_cents: None,
                    amount_cents: None,
                    offer: None,
                    unsold: Some(unsold),
                }
            })
            .collect();
        Ok(Some(CartView {
            id: state.id.clone(),
            item_count: quote.item_count(),
            delivery_window: quote.delivery_window(),
            lines,
            offers,
            unavailable,
            currency: quote.currency,
            subtotal_cents: quote.subtotal_cents,
            discount_code: state.discount_code,
            discount: quote.discount,
            discount_refused: quote.discount_refused,
            total_cents: quote.total_cents,
            shipping_options,
            shipping_required: !methods.is_empty(),
            priced_for,
            markets,
            elsewhere,
            order_id: state.order_id,
            money: self.money().clone(),
            tax,
        }))
    }

    /// See [`apply_discount`].
    pub async fn apply_discount(&self, cart_id: &str, code: &str) -> anyhow::Result<Refusable<()>> {
        self.cart_call(
            reqwest::Method::POST,
            &format!("carts/{cart_id}/discount"),
            Some(&DiscountCode {
                code: code.to_owned(),
            }),
        )
        .await?
        .written()
    }

    /// See [`remove_discount`].
    pub async fn remove_discount(&self, cart_id: &str) -> anyhow::Result<Refusable<()>> {
        self.cart_call(
            reqwest::Method::POST,
            &format!("carts/{cart_id}/discount/remove"),
            NO_BODY,
        )
        .await?
        .written()
    }

    /// See [`add_to_cart`]. `ip` is the visitor's address, which the
    /// dashboard counts the carts started by.
    pub async fn add_to_cart(
        &self,
        cart_id: Option<&str>,
        product_id: &str,
        variant_id: Option<&str>,
        quantity: u32,
        ip: Option<IpAddr>,
    ) -> anyhow::Result<Refusable<String>> {
        let item = CartItem {
            product_id: product_id.to_owned(),
            variant_id: variant_id.map(str::to_owned),
            quantity,
        };
        if let Some(cart_id) = cart_id {
            match self
                .cart_call(
                    reqwest::Method::POST,
                    &format!("carts/{cart_id}/items"),
                    Some(&item),
                )
                .await?
                .written()?
            {
                Ok(()) => return Ok(Ok(cart_id.to_owned())),
                Err(OrderError::CartNotFound | OrderError::CheckedOut) => {}
                Err(err) => return Ok(Err(err)),
            }
        }
        match self
            .cart_call_from(reqwest::Method::POST, "carts", Some(&item), ip)
            .await?
            .parsed::<Started>()?
        {
            Some(Ok(started)) => Ok(Ok(started.id)),
            Some(Err(err)) => refusable(Err(err)),
            None => anyhow::bail!("the dashboard did not start the cart"),
        }
    }

    /// See [`set_cart_quantity`].
    pub async fn set_cart_quantity(
        &self,
        cart_id: &str,
        product_id: &str,
        variant_id: Option<&str>,
        quantity: u32,
    ) -> anyhow::Result<Refusable<()>> {
        let item = CartItem {
            product_id: product_id.to_owned(),
            variant_id: variant_id.map(str::to_owned),
            quantity,
        };
        self.cart_call(
            reqwest::Method::POST,
            &format!("carts/{cart_id}/quantity"),
            Some(&item),
        )
        .await?
        .written()
    }

    /// See [`start_payment`].
    pub async fn start_payment(
        &self,
        cart_id: &str,
        checkout: Checkout,
    ) -> anyhow::Result<Refusable<PaymentSession>> {
        let answer = self
            .cart_call(
                reqwest::Method::POST,
                &format!("carts/{cart_id}/checkout"),
                Some(&checkout),
            )
            .await?
            .parsed::<RequestAnswer>()?;
        let request = match answer {
            Some(Ok(request)) => request,
            Some(Err(err)) => return refusable(Err(err)),
            None => return Ok(Err(OrderError::CartNotFound)),
        };
        match self.session_of(&request) {
            Some(answer) => Ok(answer),
            None => {
                tracing::warn!(
                    cart_id,
                    request_id = request.request_id,
                    "no answer to a request to pay"
                );
                Ok(Err(OrderError::PaymentRefused {
                    code: PAYMENTS_UNAVAILABLE.to_owned(),
                }))
            }
        }
    }

    /// See [`payment_setup`].
    pub async fn payment_setup(&self) -> anyhow::Result<Option<PaymentSetup>> {
        self.orders()?.payment_setup().await.map_err(store_away)
    }

    /// See [`accepts_business_buyers`].
    pub async fn accepts_business_buyers(&self) -> anyhow::Result<bool> {
        self.orders()?
            .accepts_business_buyers()
            .await
            .map_err(store_away)
    }

    /// See [`payment_session`].
    pub async fn payment_session(
        &self,
        cart_id: &str,
        request_id: &str,
    ) -> anyhow::Result<Option<PaymentSession>> {
        Ok(self
            .payment_request(cart_id, request_id)
            .await?
            .and_then(|request| self.session_of(&request))
            .and_then(Result::ok))
    }

    /// A request to pay as the dashboard has it, `None` for a cart or
    /// request the shop has not.
    async fn payment_request(
        &self,
        cart_id: &str,
        request_id: &str,
    ) -> anyhow::Result<Option<RequestAnswer>> {
        match self
            .cart_call(
                reqwest::Method::GET,
                &format!("carts/{cart_id}/requests/{request_id}"),
                NO_BODY,
            )
            .await?
            .parsed::<RequestAnswer>()?
        {
            Some(Ok(request)) => Ok(Some(request)),
            Some(Err(err)) => Err(err.into()),
            None => Ok(None),
        }
    }

    /// The answer to a request to pay, once there is one.
    fn session_of(&self, request: &RequestAnswer) -> Option<Refusable<PaymentSession>> {
        match request.answer.as_ref()? {
            PaymentAnswer::Refused(code) => {
                Some(Err(OrderError::PaymentRefused { code: code.clone() }))
            }
            // Confirmed too late and given back: nothing to confirm any
            // more. Its hold went back, nothing charged, or the money a
            // method that cannot hold it took is being refunded.
            PaymentAnswer::Returned(returned) => Some(Err(OrderError::PaymentRefused {
                code: given_back_code(returned),
            })),
            // Cancelled once what the checkout held had lapsed: the shopper
            // asks to pay again.
            PaymentAnswer::Cancelled(_) => Some(Err(OrderError::PaymentRefused {
                code: PAYMENT_EXPIRED.to_owned(),
            })),
            PaymentAnswer::Requested(payment) => Some(Ok(PaymentSession {
                request_id: request.request_id.clone(),
                provider: payment.provider.clone(),
                payment_id: payment.payment_id.clone(),
                client_secret: payment.client_secret.clone(),
                publishable_key: payment.publishable_key.clone(),
                lines: payment.lines.clone(),
                currency: payment.currency.clone(),
                total_cents: payment.total_cents,
                discount: payment.discount.clone(),
                shipping: payment.shipping.clone(),
                money: self.money().clone(),
            })),
        }
    }

    /// See [`order_of_cart`].
    pub async fn order_of_cart(&self, cart_id: &str) -> anyhow::Result<Option<OrderState>> {
        self.fetch_order(&format!("carts/{cart_id}/order")).await
    }

    /// See [`payment_returned`].
    pub async fn payment_returned(
        &self,
        cart_id: &str,
        request_id: &str,
    ) -> anyhow::Result<Option<ReturnedPayment>> {
        Ok(self
            .payment_request(cart_id, request_id)
            .await?
            .and_then(|request| match request.answer {
                Some(PaymentAnswer::Returned(returned)) => Some(*returned),
                _ => None,
            }))
    }

    /// See [`order`].
    pub async fn order(&self, order_id: &str) -> anyhow::Result<Option<OrderState>> {
        self.fetch_order(&format!("orders/{order_id}")).await
    }

    /// See [`parcels`].
    pub async fn parcels(&self, order_id: &str) -> anyhow::Result<Vec<ParcelAnswer>> {
        match self
            .cart_call(
                reqwest::Method::GET,
                &format!("orders/{order_id}/parcels"),
                NO_BODY,
            )
            .await?
            .parsed::<Vec<ParcelAnswer>>()?
        {
            Some(Ok(parcels)) => Ok(parcels),
            Some(Err(err)) => Err(err.into()),
            // An order the shop has not has no parcels.
            None => Ok(Vec::new()),
        }
    }

    /// See [`tracking`].
    pub async fn tracking(
        &self,
        order_id: &str,
        key: &str,
    ) -> anyhow::Result<Option<TrackingAnswer>> {
        // A key is URL-safe base64: anything else is none, and is not sent.
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if key.is_empty() || key.len() > 64 || !key.chars().all(plain) {
            return Ok(None);
        }
        match self
            .cart_call(
                reqwest::Method::GET,
                &format!("orders/{order_id}/tracking?key={key}"),
                NO_BODY,
            )
            .await?
            .parsed::<TrackingAnswer>()?
        {
            Some(Ok(answer)) => Ok(Some(answer)),
            Some(Err(err)) => Err(err.into()),
            None => Ok(None),
        }
    }

    /// See [`cancel_order`].
    pub async fn cancel_order(&self, order_id: &str) -> anyhow::Result<Refusable<OrderState>> {
        match self
            .cart_call(
                reqwest::Method::POST,
                &format!("orders/{order_id}/cancel"),
                NO_BODY,
            )
            .await?
            .parsed::<OrderState>()?
        {
            Some(answer) => refusable(answer),
            None => Ok(Err(OrderError::OrderNotFound)),
        }
    }

    /// See [`answer_replacement`].
    pub async fn answer_replacement(
        &self,
        order_id: &str,
        reply: &ReplacementReply,
    ) -> anyhow::Result<Refusable<OrderState>> {
        match self
            .cart_call(
                reqwest::Method::POST,
                &format!("orders/{order_id}/replacement"),
                Some(reply),
            )
            .await?
            .parsed::<OrderState>()?
        {
            Some(answer) => refusable(answer),
            None => Ok(Err(OrderError::OrderNotFound)),
        }
    }

    async fn fetch_order(&self, path: &str) -> anyhow::Result<Option<OrderState>> {
        match self
            .cart_call(reqwest::Method::GET, path, NO_BODY)
            .await?
            .parsed::<OrderState>()?
        {
            Some(Ok(order)) => Ok(Some(order)),
            Some(Err(err)) => Err(err.into()),
            None => Ok(None),
        }
    }
}

/// The picture of a line: its variant's, else the product's first.
fn picture(product: &Product, variant_id: Option<&str>) -> Option<String> {
    let variant_image = variant_id
        .and_then(|id| product.variants.iter().find(|v| v.id == id))
        .and_then(|v| v.image_id.as_deref())
        .and_then(|id| product.images.iter().find(|image| image.id == id));
    variant_image
        .or_else(|| product.image())
        .map(|image| image.thumb_url.clone())
}

/// Whether `country` pays the prices of a cart priced for `priced_for` (a
/// country the shop prices apart, or `None` for the shop's own prices), in
/// a shop whose `markets` are the countries priced apart.
fn pays_as_priced(priced_for: Option<&str>, markets: &[String], country: &str) -> bool {
    match priced_for {
        Some(market) => market == country,
        None => !markets.iter().any(|market| market == country),
    }
}

/// The countries a shop delivers to at other prices than those of a cart
/// priced for `priced_for`: each country that pays other prices (see
/// [`pays_as_priced`]) and that one of the shop's `methods` ships to in the
/// currency it pays in, or any of them in a shop without methods, where
/// shipping is included. A country priced apart pays in its market's
/// currency (`currencies`, the markets as this storefront has them), any
/// other in the shop's own (`own_currency`). Among the countries a form can
/// name: the usual ones, the markets, and those a method names.
fn delivered_elsewhere(
    priced_for: Option<&str>,
    markets: &[String],
    currencies: &[crate::ShopMarket],
    own_currency: Option<&str>,
    methods: &[timada_orders::ShippingMethod],
) -> Vec<String> {
    if markets.is_empty() {
        return Vec::new();
    }
    let named = |code: &str| {
        markets.iter().any(|market| market == code)
            || methods
                .iter()
                .any(|method| method.countries.iter().any(|country| country == code))
    };
    crate::COUNTRIES
        .iter()
        .copied()
        .chain(
            crate::OTHER_COUNTRIES
                .iter()
                .copied()
                .filter(|code| named(code)),
        )
        .filter(|code| !pays_as_priced(priced_for, markets, code))
        .filter(|code| {
            let currency = if markets.iter().any(|market| market == code) {
                currencies
                    .iter()
                    .find(|market| market.country == *code)
                    .map(|market| market.currency.as_str())
            } else {
                own_currency
            };
            let Some(currency) = currency else {
                return false;
            };
            methods.is_empty()
                || methods
                    .iter()
                    .any(|method| method.covers(code) && method.currency == currency)
        })
        .map(str::to_owned)
        .collect()
}

/// Whether `code` reads as a country's two letters, upper case.
pub(crate) fn is_country_code(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// The cart, priced, or `None` for an id the store does not know. It is
/// quoted for the country the visitor chose
/// ([`shopper_country`](crate::browser::shopper_country)): its delivery
/// time is that country's, and its prices too when the shop prices that
/// country apart. Its
/// amounts are written as the request writes them ([`money`]), and its
/// lines and offers named in the language the request is read in, where
/// the products have a translation.
pub async fn cart(cx: &Cx, cart_id: &str) -> Result<Option<CartView>> {
    let country = crate::browser::shopper_country(cx);
    let Some(cart) = store(cx)
        .cart(cart_id, country.as_deref())
        .await
        .map_err(into_error)?
    else {
        return Ok(None);
    };
    let mut cart = cart.written_with(money(cx));
    if let Some(language) = crate::read_in(cx) {
        crate::read_in::cart_in(store(cx).db(), language, &mut cart)
            .await
            .map_err(Error::from_anyhow)?;
    }
    Ok(Some(cart))
}

/// Adds `quantity` of a product (one variant of it, when it sells variants)
/// to the cart and returns the cart's id: `cart_id` itself, or a new cart
/// when there is none yet, or it was ordered, dropped after lying idle or is
/// unknown. The dashboard lets each visitor, and each storefront, start only
/// so many carts within a while (`too_many_carts` past it); the visitor is
/// the request's client, as the host's trusted proxies report it.
pub async fn add_to_cart(
    cx: &Cx,
    cart_id: Option<&str>,
    product_id: &str,
    variant_id: Option<&str>,
    quantity: u32,
) -> Result<Refusable<String>> {
    store(cx)
        .add_to_cart(cart_id, product_id, variant_id, quantity, client_ip(cx))
        .await
        .map_err(into_error)
}

/// Sets how many of a line the cart holds; zero removes it.
pub async fn set_cart_quantity(
    cx: &Cx,
    cart_id: &str,
    product_id: &str,
    variant_id: Option<&str>,
    quantity: u32,
) -> Result<Refusable<()>> {
    store(cx)
        .set_cart_quantity(cart_id, product_id, variant_id, quantity)
        .await
        .map_err(into_error)
}

/// Takes a line out of the cart.
pub async fn remove_from_cart(
    cx: &Cx,
    cart_id: &str,
    product_id: &str,
    variant_id: Option<&str>,
) -> Result<Refusable<()>> {
    set_cart_quantity(cx, cart_id, product_id, variant_id, 0).await
}

/// Puts a discount code on the cart, replacing the one it had. A code the
/// shop has not is refused (`discount_unknown`); one that takes nothing off
/// right now stays on, and [`CartView::discount_refused`] says why.
pub async fn apply_discount(cx: &Cx, cart_id: &str, code: &str) -> Result<Refusable<()>> {
    store(cx)
        .apply_discount(cart_id, code)
        .await
        .map_err(into_error)
}

/// Takes the discount code off the cart.
pub async fn remove_discount(cx: &Cx, cart_id: &str) -> Result<Refusable<()>> {
    store(cx).remove_discount(cart_id).await.map_err(into_error)
}

/// Asks to pay for the cart, shipping where `checkout` says, and waits (up
/// to fifteen seconds) for the dashboard to open a payment with the
/// merchant's provider: the session is what the page loads the card form
/// with. Pass the total the shopper was shown as
/// [`Checkout::expected_total_cents`]: a price that moved since is refused
/// (`price_changed`) rather than charged unseen. A refusal from the
/// dashboard is [`OrderError::PaymentRefused`], its code what to word
/// (`payments_unavailable` when the merchant takes no payments, the provider
/// failed or nobody answered).
pub async fn start_payment(
    cx: &Cx,
    cart_id: &str,
    checkout: Checkout,
) -> Result<Refusable<PaymentSession>> {
    let session = store(cx)
        .start_payment(cart_id, checkout)
        .await
        .map_err(into_error)?;
    Ok(session.map(|session| session.written_with(money(cx))))
}

/// The open payment of a request [`start_payment`] made, for a page shown
/// after it (the card form's page, typically); `None` once the request is
/// unknown or was refused.
pub async fn payment_session(
    cx: &Cx,
    cart_id: &str,
    request_id: &str,
) -> Result<Option<PaymentSession>> {
    let session = store(cx)
        .payment_session(cart_id, request_id)
        .await
        .map_err(into_error)?;
    Ok(session.map(|session| session.written_with(money(cx))))
}

/// The order the cart became, once the shopper confirmed its payment (the
/// money held on their card). The provider tells the dashboard, not the
/// shopper's browser, so a page coming back from the card form may have to
/// wait a moment for it.
pub async fn order_of_cart(cx: &Cx, cart_id: &str) -> Result<Option<OrderState>> {
    store(cx).order_of_cart(cart_id).await.map_err(into_error)
}

/// The payment of a request that was confirmed too late and given back:
/// what the checkout held (the goods, the discount's use) had lapsed and
/// gone to someone else, so there is no order. The hold went back to the
/// shopper's card, nothing charged; or the money was taken already (a
/// method that cannot hold it) and is refunded
/// ([`ReturnedPayment::refunded`]). A page waiting for the order checks
/// this too, and words [`given_back_code`] (`payment_returned_out_of_stock`,
/// `payment_refunded_out_of_stock`, ...) to the shopper.
pub async fn payment_returned(
    cx: &Cx,
    cart_id: &str,
    request_id: &str,
) -> Result<Option<ReturnedPayment>> {
    store(cx)
        .payment_returned(cart_id, request_id)
        .await
        .map_err(into_error)
}

/// The refusal code a page words for a payment given back: the reason the
/// store recorded (`out_of_stock`, `discount_exhausted`,
/// `discount_already_used`) under the `payment_returned_` prefix, so the
/// wording can say nothing was charged.
pub fn returned_code(code: &str) -> String {
    format!("payment_returned_{code}")
}

/// The same for a payment whose money had been taken and goes back by a
/// refund: the reason under the `payment_refunded_` prefix, so the wording
/// can say the money was taken and comes back, and how long that takes.
pub fn refunded_code(code: &str) -> String {
    format!("payment_refunded_{code}")
}

/// The refusal code a page words for `returned`: [`refunded_code`] when its
/// money had been taken, [`returned_code`] when a hold went back.
pub fn given_back_code(returned: &ReturnedPayment) -> String {
    if returned.refunded {
        refunded_code(&returned.code)
    } else {
        returned_code(&returned.code)
    }
}

/// The shopper cancels their order: possible while the shop has not bought
/// its goods from its supplier yet
/// ([`OrderState::cancellable_by_shopper`]); the hold goes back, nothing is
/// charged, or what a method that cannot hold money took at checkout is
/// refunded ([`OrderState::is_paid`]). The order as it then stands, or the
/// refusal
/// (`order_in_preparation` once it is too late). Like the order itself,
/// anyone holding the id may: the host decides who (the browser that placed
/// it, or the signed-in shopper it went to).
pub async fn cancel_order(cx: &Cx, order_id: &str) -> Result<Refusable<OrderState>> {
    store(cx).cancel_order(order_id).await.map_err(into_error)
}

/// The shopper answers the offer made for goods of their order the
/// supplier no longer has: one of the products offered in their place
/// (`reply.choice`), or their money back for them (no choice). The order as
/// it then stands (the goods replaced, or gone from it, or the order
/// cancelled when they were all it held), or the refusal
/// (`no_replacement_offered`, `replacement_expired` past the time to
/// answer, `not_replaceable`). Like the order itself, anyone holding the id
/// may: the host decides who.
pub async fn answer_replacement(
    cx: &Cx,
    order_id: &str,
    reply: &ReplacementReply,
) -> Result<Refusable<OrderState>> {
    store(cx)
        .answer_replacement(order_id, reply)
        .await
        .map_err(into_error)
}

/// An order, as the dashboard answers for its id. Anyone holding the id can
/// read it: the host decides who may (the browser that placed it,
/// typically).
pub async fn order(cx: &Cx, order_id: &str) -> Result<Option<OrderState>> {
    store(cx).order(order_id).await.map_err(into_error)
}

/// Where the order's parcels are, as their carrier last said: empty until
/// the dashboard has news of one (the parcels AliExpress ships are followed
/// a few times a day).
pub async fn parcels(cx: &Cx, order_id: &str) -> Result<Vec<ParcelAnswer>> {
    store(cx).parcels(order_id).await.map_err(into_error)
}

/// What the holder of the link a parcel's mail carries may see of the order:
/// where its parcels are and when they were promised. `None` when `key` is
/// not the order's, or the shop has no such order: the dashboard tells the
/// two apart to nobody.
pub async fn tracking(cx: &Cx, order_id: &str, key: &str) -> Result<Option<TrackingAnswer>> {
    store(cx).tracking(order_id, key).await.map_err(into_error)
}

/// How the shop's shoppers pay (the provider and the merchant's public key),
/// so a page can show the payment form before asking to pay; `None` while
/// the shop takes no payments.
pub async fn payment_setup(cx: &Cx) -> Result<Option<PaymentSetup>> {
    store(cx).payment_setup().await.map_err(into_error)
}

/// Whether the shop sells to businesses: a shopper may then give an EU VAT
/// number, for an invoice without VAT. A checkout form asks for one only
/// then; the store refuses one otherwise (`business_buyers_refused`).
pub async fn accepts_business_buyers(cx: &Cx) -> Result<bool> {
    store(cx)
        .accepts_business_buyers()
        .await
        .map_err(into_error)
}

#[cfg(test)]
mod given_back_tests {
    use super::*;

    /// A payment whose money was taken reads as refunded, never as
    /// « nothing was charged » (#1088); a store that does not say (an
    /// earlier release) reads as before.
    #[test]
    fn a_taken_payment_given_back_is_worded_as_a_refund() {
        let held: ReturnedPayment =
            serde_json::from_str(r#"{"payment_id":"pi_1","code":"out_of_stock"}"#).unwrap();
        assert!(!held.refunded);
        assert_eq!(given_back_code(&held), "payment_returned_out_of_stock");
        let taken = ReturnedPayment {
            refunded: true,
            ..held
        };
        assert_eq!(given_back_code(&taken), "payment_refunded_out_of_stock");
    }
}

#[cfg(test)]
mod market_tests {
    use super::*;

    #[test]
    fn a_cart_is_delivered_where_it_was_priced_for() {
        let markets = vec!["GB".to_owned(), "US".to_owned()];
        // At the shop's own prices: anywhere it does not price apart.
        assert!(pays_as_priced(None, &markets, "FR"));
        assert!(pays_as_priced(None, &markets, "DE"));
        assert!(!pays_as_priced(None, &markets, "GB"));
        // At a market's prices: there alone.
        assert!(pays_as_priced(Some("GB"), &markets, "GB"));
        assert!(!pays_as_priced(Some("GB"), &markets, "US"));
        assert!(!pays_as_priced(Some("GB"), &markets, "FR"));
        // A shop with no market sells everywhere at one price.
        assert!(pays_as_priced(None, &[], "GB"));
    }

    #[test]
    fn a_cart_is_delivered_elsewhere_once_priced_for_there() {
        let method = |currency: &str, countries: &[&str]| timada_orders::ShippingMethod {
            id: currency.to_owned(),
            name: "Parcel".to_owned(),
            price_cents: 490,
            currency: currency.to_owned(),
            countries: countries.iter().map(|code| (*code).to_owned()).collect(),
            free_above_cents: None,
        };
        let market = |country: &str, currency: &str| crate::ShopMarket {
            country: country.to_owned(),
            currency: currency.to_owned(),
        };
        let markets = vec!["GB".to_owned(), "DE".to_owned()];
        let currencies = [market("GB", "GBP"), market("DE", "EUR")];
        let methods = [method("EUR", &["FR", "DE"]), method("GBP", &["GB"])];
        // At the shop's own prices: the markets a method ships to in their
        // currency.
        assert_eq!(
            delivered_elsewhere(None, &markets, &currencies, Some("EUR"), &methods),
            ["DE", "GB"]
        );
        // At Germany's: the other market, and where the shop's own prices
        // are delivered.
        assert_eq!(
            delivered_elsewhere(Some("DE"), &markets, &currencies, Some("EUR"), &methods),
            ["FR", "GB"]
        );
        // No method in pounds ships there: Great Britain is not offered.
        assert_eq!(
            delivered_elsewhere(None, &markets, &currencies, Some("EUR"), &methods[..1]),
            ["DE"]
        );
        // Shipping included: every usual country that pays other prices.
        let included = delivered_elsewhere(Some("DE"), &markets, &currencies, Some("EUR"), &[]);
        assert!(included.iter().any(|code| code == "FR"));
        assert!(included.iter().any(|code| code == "GB"));
        assert!(!included.iter().any(|code| code == "DE"));
        // A market this storefront has not copied yet is not offered, and a
        // shop with no market has one price everywhere.
        assert_eq!(
            delivered_elsewhere(None, &markets, &currencies[1..], Some("EUR"), &methods),
            ["DE"]
        );
        assert!(delivered_elsewhere(None, &[], &[], Some("EUR"), &methods).is_empty());
    }

    #[test]
    fn a_country_is_two_capital_letters() {
        assert!(is_country_code("GB"));
        assert!(!is_country_code("gb"));
        assert!(!is_country_code("GBR"));
        assert!(!is_country_code("G1"));
        assert!(!is_country_code(""));
    }
}
