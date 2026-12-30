//! What a sale leaves: the price a shopper pays, less its VAT, what the
//! shop pays for the goods, for sending them, at the border, to its payment
//! provider and for its fixed costs. Pure arithmetic: the catalog knows the
//! costs, whoever asks gives the VAT rate (the catalog knows no tax law).

use std::collections::BTreeMap;
use std::fmt;

/// What the shop pays for one of a thing it sells, in the thing's currency.
/// Nothing a shopper is ever shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnitCosts {
    /// What its supplier charges for one; `None` when the shop has not
    /// said, and nothing is worked out from it then.
    pub cost_cents: Option<u64>,
    /// What sending it costs, when it is not the shop's usual.
    pub shipping_cents: Option<u64>,
    /// What the border charges for it whatever it is worth, when it is not
    /// the shop's usual.
    pub import_cents: Option<u64>,
    /// And as a share of what it is worth, in basis points. A thing that
    /// says either says both: the one left out is nothing.
    pub import_bps: Option<u32>,
    /// Nothing at the border, whatever the shop and the thing say: its
    /// supplier ships it from inside the country, or duty paid.
    pub border_free: bool,
    /// Its supplier ships it from inside the country it goes to, where no
    /// border is crossed but the supplier adds the country's tax on what it
    /// sells ([`ShopCosts::supplier_tax_bps`]): that tax stands in for the
    /// border, whatever else the thing says (#887).
    pub inside: bool,
}

impl UnitCosts {
    /// What the border charges for the thing: the supplier's tax for one
    /// shipped from inside the country, nothing for one that passes free,
    /// its own when it has one, else the shop's usual.
    pub fn border(&self, shop: Option<&ShopCosts>) -> Border {
        if self.inside {
            return Border {
                bps: shop.map_or(0, |shop| shop.supplier_tax_bps),
                cents: 0,
            };
        }
        if self.border_free {
            return Border::default();
        }
        if self.import_cents.is_some() || self.import_bps.is_some() {
            return Border {
                bps: self.import_bps.unwrap_or(0),
                cents: self.import_cents.unwrap_or(0),
            };
        }
        shop.map(ShopCosts::border).unwrap_or_default()
    }
}

/// What the border charges for one kind of goods in a parcel: a share of
/// what the goods are worth (a duty by value, as the United States charge
/// on every parcel) and an amount whatever they are worth (a flat duty, a
/// fee per parcel).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Border {
    /// In basis points of the goods' value (`2500` is 25 %).
    pub bps: u32,
    pub cents: u64,
}

impl Border {
    /// The share alone of goods worth `goods_cents`, to the nearest cent.
    pub fn share_of(&self, goods_cents: u64) -> u64 {
        let share = (u128::from(goods_cents) * u128::from(self.bps) + 5_000) / 10_000;
        u64::try_from(share).unwrap_or(u64::MAX)
    }

    /// Everything it charges for one kind of goods worth `goods_cents`.
    pub fn on(&self, goods_cents: u64) -> u64 {
        self.share_of(goods_cents).saturating_add(self.cents)
    }

    /// Whether it charges nothing.
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

/// What the shop pays for the things one product sells, in the product's
/// currency: what its cost stream says
/// ([`ProductCost`](crate::aggregator::ProductCost)).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProductCosts {
    /// For one of a product sold as is.
    pub cost_cents: Option<u64>,
    /// For one of each combination the shop said the cost of, by variant
    /// id. One that is no longer a variant may linger: nothing asks for it.
    pub variants: BTreeMap<String, u64>,
    /// What sending one costs, when it is not the shop's usual.
    pub own_shipping_cents: Option<u64>,
    /// What the border charges for one whatever it is worth, when it is not
    /// the shop's usual.
    pub own_import_cents: Option<u64>,
    /// And as a share of what one is worth, in basis points.
    #[serde(default)]
    pub own_import_bps: Option<u32>,
    /// Nothing at the border for it: a supplier's read found it shipped
    /// from inside the country, or charged duty paid.
    #[serde(default)]
    pub border_free: bool,
    /// A supplier's read found it shipped from inside the country it goes
    /// to, outside the EU: the supplier's tax in place of the border.
    #[serde(default)]
    pub shipped_inside: bool,
    /// The merchant said the shop sends it itself from outside the EU.
    /// Counts for a product no supplier's item stands behind
    /// ([`Self::leaves_from_outside`]).
    #[serde(default)]
    pub sent_from_outside: bool,
}

impl ProductCosts {
    /// Whether the goods reach a buyer in the EU from outside it. A
    /// supplier's item (`supplied`) is told by the last read of its
    /// supplier: it does unless that read found it shipped from inside the
    /// EU, or charged duty paid (`border_free`; give the costs of the
    /// country it goes to, [`Self::in_country`], where a read said). Goods
    /// the shop holds itself are told by the merchant's word, and leave
    /// from inside the EU until it says otherwise.
    pub fn leaves_from_outside(&self, supplied: bool) -> bool {
        if supplied {
            !self.border_free
        } else {
            self.sent_from_outside
        }
    }

    /// What the shop pays for one of the product (`variant_id` `None`) or
    /// of one of its variants, when it said.
    pub fn cost_of(&self, variant_id: Option<&str>) -> Option<u64> {
        match variant_id {
            Some(variant_id) => self.variants.get(variant_id).copied(),
            None => self.cost_cents,
        }
    }

    /// Everything one of the product (`variant_id` `None`) or of one of its
    /// variants costs the shop.
    pub fn unit_costs(&self, variant_id: Option<&str>) -> UnitCosts {
        UnitCosts {
            cost_cents: self.cost_of(variant_id),
            shipping_cents: self.own_shipping_cents,
            import_cents: self.own_import_cents,
            import_bps: self.own_import_bps,
            border_free: self.border_free,
            inside: self.shipped_inside,
        }
    }

    /// Whether the shop said nothing of it.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The product's costs for a sale to the country a supplier's read
    /// found `there`: what the supplier asks for each thing delivered
    /// there in place of its cost, a thing it does not quote left without
    /// one, and what the goods meet at that country's border. What the
    /// merchant said of sending and importing it stays.
    pub fn in_country(&self, there: &SupplierCosts) -> ProductCosts {
        ProductCosts {
            cost_cents: there.cost_of(None),
            variants: there
                .costs
                .iter()
                .filter_map(|cost| Some((cost.variant_id.clone()?, cost.cost_cents)))
                .collect(),
            border_free: there.border_free,
            shipped_inside: there.shipped_inside,
            ..self.clone()
        }
    }
}

/// What a supplier asks for one of a thing delivered to a country: the
/// product itself when it is sold as is (`variant_id` `None`), or one of
/// its variants.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct CountryUnitCost {
    pub variant_id: Option<String>,
    pub cost_cents: u64,
}

/// What a read of the supplier found for a product delivered to one
/// country ([`CountryCost`](crate::aggregator::country_cost::CountryCost)).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SupplierCosts {
    /// The currency of `costs`: the product's own.
    pub currency: String,
    pub costs: Vec<CountryUnitCost>,
    /// Nothing at the border there.
    pub border_free: bool,
    /// Shipped from inside the country: the supplier's tax in place of
    /// the border.
    pub shipped_inside: bool,
}

impl SupplierCosts {
    /// What the supplier asks for one of the product (`variant_id` `None`)
    /// or of one of its variants, delivered there.
    pub fn cost_of(&self, variant_id: Option<&str>) -> Option<u64> {
        self.costs
            .iter()
            .find(|cost| cost.variant_id.as_deref() == variant_id)
            .map(|cost| cost.cost_cents)
    }

    /// Whether what is kept stands for what `read` found: the same
    /// currency, the same things, the same border, and no cost further
    /// than `tolerance_bps` (hundredths of a percent) from the one kept.
    pub fn stands_for(&self, read: &SupplierCosts, tolerance_bps: u32) -> bool {
        self.currency == read.currency
            && self.border_free == read.border_free
            && self.shipped_inside == read.shipped_inside
            && self.costs.len() == read.costs.len()
            && read.costs.iter().all(|cost| {
                self.cost_of(cost.variant_id.as_deref())
                    .is_some_and(|kept| {
                        u128::from(kept.abs_diff(cost.cost_cents)) * 10_000
                            <= u128::from(kept) * u128::from(tolerance_bps)
                    })
            })
    }
}

/// What a sale costs the shop beyond the goods, in `currency`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShopCosts {
    pub currency: String,
    /// What sending a parcel costs the shop.
    pub shipping_cents: u64,
    /// What the border charges for one kind of item in a parcel, whatever
    /// it is worth.
    pub import_cents: u64,
    /// And as a share of what the goods are worth, in basis points.
    pub import_bps: u32,
    /// What the supplier adds as tax on goods it ships from inside the
    /// country they go to, as a share of what they cost, in basis points:
    /// the sales tax of the United States, which a price read there does
    /// not hold. A usual rate, the real one following where the buyer is.
    pub supplier_tax_bps: u32,
    /// The share of the shop's fixed costs a sale carries.
    pub fixed_cents: u64,
    /// What the payment provider keeps of the amount paid, in basis points.
    pub payment_fee_bps: u32,
    /// And for each payment whatever its amount.
    pub payment_fee_cents: u64,
    /// What turning the amount paid into this currency costs, in basis
    /// points of it: nothing for the shop as a whole, whose usual sale is
    /// paid in its own currency; what a country paid in another says
    /// ([`CountryCosts::conversion_bps`]).
    pub conversion_bps: u32,
}

impl ShopCosts {
    /// What the payment provider keeps of a payment of `amount_cents`,
    /// rounded to the nearest cent.
    pub fn payment_fee(&self, amount_cents: u64) -> u64 {
        let share = (u128::from(amount_cents) * u128::from(self.payment_fee_bps) + 5_000) / 10_000;
        share as u64 + self.payment_fee_cents
    }

    /// What turning a payment of `amount_cents` into the shop's currency
    /// costs, rounded to the nearest cent.
    pub fn conversion(&self, amount_cents: u64) -> u64 {
        let share = (u128::from(amount_cents) * u128::from(self.conversion_bps) + 5_000) / 10_000;
        share as u64
    }

    /// What a sale to a country that said `there` costs: what the country
    /// said, and the shop's usual for the rest.
    pub fn in_country(&self, there: &CountryCosts) -> ShopCosts {
        let border = match (there.import_cents, there.import_bps) {
            (None, None) => self.border(),
            (cents, bps) => Border {
                bps: bps.unwrap_or(0),
                cents: cents.unwrap_or(0),
            },
        };
        ShopCosts {
            currency: self.currency.clone(),
            shipping_cents: there.shipping_cents.unwrap_or(self.shipping_cents),
            import_cents: border.cents,
            import_bps: border.bps,
            supplier_tax_bps: self.supplier_tax_bps,
            fixed_cents: self.fixed_cents,
            payment_fee_bps: there.payment_fee_bps.unwrap_or(self.payment_fee_bps),
            payment_fee_cents: there.payment_fee_cents.unwrap_or(self.payment_fee_cents),
            conversion_bps: there.conversion_bps,
        }
    }

    /// What the border charges for the shop's goods, as a rule.
    pub fn border(&self) -> Border {
        Border {
            bps: self.import_bps,
            cents: self.import_cents,
        }
    }
}

/// What a sale to one country costs the shop where that is not its usual,
/// in the currency of the shop's costs: a card from abroad costs more to
/// take, a parcel costs more or less to send there, the border there
/// charges its own way, and money paid in another currency costs something
/// to turn into the shop's (#970). `None` is the shop's usual.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct CountryCosts {
    /// What sending a parcel there costs the shop.
    pub shipping_cents: Option<u64>,
    /// What the border there charges for one kind of item in a parcel,
    /// whatever it is worth. A country that says this or the share says the
    /// whole of its border: the one left out is nothing.
    pub import_cents: Option<u64>,
    /// And as a share of what the goods are worth, in basis points.
    pub import_bps: Option<u32>,
    /// What the payment provider keeps of an amount paid from there, in
    /// basis points.
    pub payment_fee_bps: Option<u32>,
    /// And for each payment whatever its amount.
    pub payment_fee_cents: Option<u64>,
    /// What turning the amount paid there into the shop's currency costs,
    /// in basis points of it; nothing where the country pays in the shop's
    /// currency.
    pub conversion_bps: u32,
}

impl CountryCosts {
    /// Whether the country says nothing of its own: the shop's usual
    /// counts for all of it.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// What the country still says once the shop's costs are told in
    /// another currency: its shares, and the amounts that are nothing.
    /// Any other amount was in the currency left, and 4.00 € is not
    /// 4.00 $: it is forgotten, and the shop's usual counts for it until
    /// it is said again (#1106).
    pub fn in_another_currency(self) -> Self {
        let nothing = |cents: Option<u64>| cents.filter(|cents| *cents == 0);
        Self {
            shipping_cents: nothing(self.shipping_cents),
            import_cents: nothing(self.import_cents),
            payment_fee_cents: nothing(self.payment_fee_cents),
            ..self
        }
    }
}

/// The most countries a shop says the costs of apart.
pub const MAX_COST_COUNTRIES: usize = 60;

/// An amount of `cents` in one currency turned into another at `micros`
/// millionths of the second for one of the first, to the nearest minor
/// unit, halves up: how a price paid in a country's currency is read
/// against costs in the shop's.
pub fn converted(cents: u64, micros: u64) -> u64 {
    let exact = u128::from(cents) * u128::from(micros) + 500_000;
    u64::try_from(exact / 1_000_000).unwrap_or(u64::MAX)
}

/// The largest share of the goods' value the border may be said to charge:
/// ten times what they are worth.
pub const MAX_IMPORT_BPS: u32 = 100_000;

/// The largest share a payment provider may be said to keep: all of it.
pub const MAX_FEE_BPS: u32 = 10_000;

/// The VAT in a price that includes it at `vat_bps`: what is left once the
/// price without VAT is rounded to the nearest cent, halves up (as an
/// invoice works it out).
pub fn vat_in(price_cents: u64, vat_bps: u32) -> u64 {
    let divisor = 10_000 + u128::from(vat_bps);
    let excl = (u128::from(price_cents) * 10_000 + divisor / 2) / divisor;
    price_cents - excl as u64
}

/// The VAT in a shop's prices, by kind of goods, as whoever knows the tax
/// law tells the catalog, which knows none: the rate of each kind, and what
/// goods that reach their buyer from outside the EU carry instead where
/// they are taxed apart
/// ([`ProductCosts::leaves_from_outside`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VatInPrices {
    /// In basis points; a kind it does not list carries none.
    pub rates: BTreeMap<String, u32>,
    /// `None` where goods sent from outside the EU are taxed like the
    /// others.
    pub outside: Option<OutsideVat>,
}

/// The VAT in the price of goods sent from outside the EU, where they are
/// taxed apart ([`VatInPrices::outside`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutsideVat {
    /// In basis points, by kind of goods; a kind it does not list carries
    /// none.
    pub rates: BTreeMap<String, u32>,
    /// What one may be worth without its VAT and still carry it, and the
    /// currency that is in: a dearer one carries none, taxed when it is
    /// imported. A price in another currency is taken to be under it.
    pub none_above: Option<(u64, String)>,
}

impl VatInPrices {
    /// The same rates for every product, wherever it leaves from.
    pub fn flat(rates: BTreeMap<String, u32>) -> Self {
        Self {
            rates,
            outside: None,
        }
    }

    /// The VAT in `price_cents`, VAT included and in `currency`, of one of
    /// a kind of goods, in basis points; `outside` says whether it reaches
    /// its buyer from outside the EU.
    pub fn rate(&self, category: &str, outside: bool, price_cents: u64, currency: &str) -> u32 {
        let Some(apart) = self.outside.as_ref().filter(|_| outside) else {
            return self.rates.get(category).copied().unwrap_or(0);
        };
        let rate = apart.rates.get(category).copied().unwrap_or(0);
        match &apart.none_above {
            Some((limit, theirs))
                if theirs.eq_ignore_ascii_case(currency)
                    && price_cents - vat_in(price_cents, rate) > *limit =>
            {
                0
            }
            _ => rate,
        }
    }
}

/// What selling one of a thing on its own leaves, line by line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Margin {
    /// What the shopper pays, VAT included.
    pub price_cents: u64,
    pub vat_cents: u64,
    pub cost_cents: u64,
    pub shipping_cents: u64,
    pub import_cents: u64,
    pub fixed_cents: u64,
    pub payment_fee_cents: u64,
    /// What turning the price into the shop's currency costs, where it is
    /// paid in another.
    pub conversion_cents: u64,
}

impl Margin {
    /// The margin of one of a thing sold alone at `price_cents`, VAT
    /// included at `vat_bps`, in `currency`. `None` when its cost is not
    /// known, or when the shop's costs are in another currency: nothing
    /// true can be said then.
    pub fn of(
        price_cents: u64,
        currency: &str,
        vat_bps: u32,
        unit: UnitCosts,
        shop: Option<&ShopCosts>,
    ) -> Option<Self> {
        let cost_cents = unit.cost_cents?;
        if shop.is_some_and(|shop| shop.currency != currency) {
            return None;
        }
        Some(Self {
            price_cents,
            vat_cents: vat_in(price_cents, vat_bps),
            cost_cents,
            shipping_cents: unit
                .shipping_cents
                .unwrap_or(shop.map_or(0, |shop| shop.shipping_cents)),
            import_cents: unit.border(shop).on(cost_cents),
            fixed_cents: shop.map_or(0, |shop| shop.fixed_cents),
            payment_fee_cents: shop.map_or(0, |shop| shop.payment_fee(price_cents)),
            conversion_cents: shop.map_or(0, |shop| shop.conversion(price_cents)),
        })
    }

    /// What the sale costs beyond the goods and the VAT: sending, the
    /// border, the fixed costs, the payment and the conversion.
    pub fn sale_costs_cents(&self) -> u64 {
        self.shipping_cents
            + self.import_cents
            + self.fixed_cents
            + self.payment_fee_cents
            + self.conversion_cents
    }

    /// Everything the sale costs, VAT included.
    pub fn costs_cents(&self) -> u64 {
        self.vat_cents + self.cost_cents + self.sale_costs_cents()
    }

    /// What is left of the price; negative when the sale loses money.
    pub fn margin_cents(&self) -> i64 {
        self.price_cents as i64 - self.costs_cents() as i64
    }

    /// The margin as a share of the price, in basis points; `None` for a
    /// thing given away.
    pub fn rate_bps(&self) -> Option<i64> {
        (self.price_cents > 0).then(|| self.margin_cents() * 10_000 / self.price_cents as i64)
    }

    /// The return on ad spend at which an ad for it pays for itself and no
    /// more, in hundredths (`250` is 2.5: each euro of ads must bring 2.50
    /// of sales): the price over the margin. `None` when the sale leaves
    /// nothing, as no ad pays for itself then.
    pub fn break_even_roas(&self) -> Option<u64> {
        let margin = u64::try_from(self.margin_cents()).ok().filter(|m| *m > 0)?;
        Some((self.price_cents * 100).div_ceil(margin))
    }
}

/// How a margin is graded, for campaigns to group products by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarginTier {
    /// The sale leaves nothing, or loses money.
    Loss,
    Low,
    Medium,
    High,
}

impl MarginTier {
    /// What a feed's label says.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loss => "loss",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

impl fmt::Display for MarginTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// From which share of the price a margin is `medium` and `high`, and the
/// feed label that carries the tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarginTiers {
    pub medium_from_bps: u32,
    pub high_from_bps: u32,
    /// Which of the feed's labels carries the tier, from 0; `None` leaves
    /// the labels to the merchant.
    pub feed_label: Option<u8>,
}

impl Default for MarginTiers {
    /// A fifth of the price is a medium margin, two fifths a high one.
    fn default() -> Self {
        Self {
            medium_from_bps: 2_000,
            high_from_bps: 4_000,
            feed_label: None,
        }
    }
}

impl MarginTiers {
    pub fn tier(&self, margin: &Margin) -> MarginTier {
        match margin.rate_bps() {
            Some(rate) if margin.margin_cents() > 0 => {
                if rate >= i64::from(self.high_from_bps) {
                    MarginTier::High
                } else if rate >= i64::from(self.medium_from_bps) {
                    MarginTier::Medium
                } else {
                    MarginTier::Low
                }
            }
            _ => MarginTier::Loss,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> ShopCosts {
        ShopCosts {
            currency: "EUR".into(),
            shipping_cents: 400,
            import_cents: 500,
            import_bps: 0,
            supplier_tax_bps: 0,
            fixed_cents: 100,
            payment_fee_bps: 150,
            payment_fee_cents: 25,
            conversion_bps: 0,
        }
    }

    fn cost(cost_cents: u64) -> UnitCosts {
        UnitCosts {
            cost_cents: Some(cost_cents),
            ..UnitCosts::default()
        }
    }

    /// Goods sent from outside the EU carry their own rate where they are
    /// taxed apart, and none once one is worth more than the limit without
    /// it, in the limit's currency.
    #[test]
    fn goods_sent_from_outside_carry_their_own_vat_up_to_a_limit() {
        let usual = BTreeMap::from([("standard".to_owned(), 2_000), ("books".to_owned(), 550)]);
        let flat = VatInPrices::flat(usual.clone());
        assert_eq!(flat.rate("standard", false, 1_250, "EUR"), 2_000);
        assert_eq!(flat.rate("standard", true, 30_000, "EUR"), 2_000);
        assert_eq!(flat.rate("toys", true, 1_250, "EUR"), 0);
        let apart = VatInPrices {
            rates: usual,
            outside: Some(OutsideVat {
                rates: BTreeMap::from([("standard".to_owned(), 1_900)]),
                none_above: Some((15_000, "EUR".to_owned())),
            }),
        };
        // The shop's own goods are taxed as before.
        assert_eq!(apart.rate("standard", false, 30_000, "EUR"), 2_000);
        assert_eq!(apart.rate("books", false, 1_000, "EUR"), 550);
        // 178.50 is 150.00 without 19 %: under the limit; a cent more is
        // above it.
        assert_eq!(apart.rate("standard", true, 6_000, "EUR"), 1_900);
        assert_eq!(apart.rate("standard", true, 17_850, "EUR"), 1_900);
        assert_eq!(apart.rate("standard", true, 17_851, "EUR"), 0);
        assert_eq!(apart.rate("standard", true, 24_000, "eur"), 0);
        // Another currency cannot be held against it.
        assert_eq!(apart.rate("standard", true, 24_000, "SEK"), 1_900);
        // A kind the rates apart do not list carries none.
        assert_eq!(apart.rate("books", true, 1_000, "EUR"), 0);
    }

    #[test]
    fn the_vat_in_a_price_is_what_an_invoice_takes_out_of_it() {
        assert_eq!(vat_in(1200, 2_000), 200);
        assert_eq!(vat_in(1000, 550), 52);
        assert_eq!(vat_in(999, 2_000), 166);
        assert_eq!(vat_in(1200, 0), 0);
    }

    #[test]
    fn a_margin_is_the_price_less_everything_the_sale_costs() {
        let margin = Margin::of(6_000, "EUR", 2_000, cost(1_500), Some(&shop())).unwrap();
        assert_eq!(margin.vat_cents, 1_000);
        // 1.5 % of 60.00 and 0.25.
        assert_eq!(margin.payment_fee_cents, 115);
        assert_eq!(margin.costs_cents(), 1_000 + 1_500 + 400 + 500 + 100 + 115);
        assert_eq!(margin.margin_cents(), 2_385);
        assert_eq!(margin.rate_bps(), Some(3_975));
        // 60.00 / 23.85, rounded up: an ad at 2.51 loses nothing.
        assert_eq!(margin.break_even_roas(), Some(252));
    }

    #[test]
    fn a_product_s_own_costs_stand_in_for_the_shop_s() {
        let unit = UnitCosts {
            cost_cents: Some(1_500),
            shipping_cents: Some(0),
            import_cents: Some(0),
            ..UnitCosts::default()
        };
        let margin = Margin::of(6_000, "EUR", 2_000, unit, Some(&shop())).unwrap();
        assert_eq!(margin.shipping_cents, 0);
        assert_eq!(margin.import_cents, 0);
        assert_eq!(margin.margin_cents(), 3_285);
    }

    #[test]
    fn the_border_takes_a_share_of_what_the_goods_are_worth_and_an_amount() {
        let shop = ShopCosts {
            import_bps: 2_550,
            import_cents: 277,
            ..shop()
        };
        // 25.5 % of 15.00 is 3.825: 3.83, and 2.77.
        let margin = Margin::of(6_000, "EUR", 0, cost(1_500), Some(&shop)).unwrap();
        assert_eq!(margin.import_cents, 383 + 277);

        // A product that says its own share says the whole of its border:
        // the amount it left out is nothing, not the shop's.
        let own = UnitCosts {
            import_bps: Some(1_250),
            ..cost(1_500)
        };
        let margin = Margin::of(6_000, "EUR", 0, own, Some(&shop)).unwrap();
        assert_eq!(margin.import_cents, 188);
        // And so does one that said an amount before shares were known.
        let own = UnitCosts {
            import_cents: Some(0),
            ..cost(1_500)
        };
        let margin = Margin::of(6_000, "EUR", 0, own, Some(&shop)).unwrap();
        assert_eq!(margin.import_cents, 0);

        // Shipped from inside the country, or duty paid: nothing, whatever
        // the product and the shop say.
        let free = UnitCosts {
            import_bps: Some(1_250),
            import_cents: Some(500),
            border_free: true,
            ..cost(1_500)
        };
        let margin = Margin::of(6_000, "EUR", 0, free, Some(&shop)).unwrap();
        assert_eq!(margin.import_cents, 0);
    }

    #[test]
    fn goods_shipped_from_inside_the_country_pay_the_suppliers_tax_and_no_border() {
        let shop = ShopCosts {
            import_bps: 2_550,
            import_cents: 277,
            supplier_tax_bps: 800,
            ..shop()
        };
        // 8 % of 34.33 is 2.7464: 2.75, and nothing of the border, the
        // shop's or its own.
        let inside = UnitCosts {
            import_bps: Some(1_250),
            import_cents: Some(500),
            inside: true,
            ..cost(3_433)
        };
        let margin = Margin::of(9_000, "EUR", 0, inside, Some(&shop)).unwrap();
        assert_eq!(margin.import_cents, 275);
        // A shop that said no tax counts none.
        let margin = Margin::of(9_000, "EUR", 0, inside, Some(&self::shop())).unwrap();
        assert_eq!(margin.import_cents, 0);
    }

    /// A country says what differs there; the rest is the shop's usual.
    #[test]
    fn a_country_s_costs_stand_over_the_shop_s_where_it_says() {
        let shop = ShopCosts {
            import_bps: 1_000,
            supplier_tax_bps: 800,
            ..shop()
        };
        assert_eq!(shop.in_country(&CountryCosts::default()), shop);
        // A card from abroad, a parcel that pays nothing at the border, and
        // pounds to turn into euros.
        let britain = CountryCosts {
            shipping_cents: Some(250),
            import_cents: Some(0),
            payment_fee_bps: Some(325),
            conversion_bps: 200,
            ..CountryCosts::default()
        };
        let there = shop.in_country(&britain);
        assert_eq!(there.shipping_cents, 250);
        // The amount alone says the whole border: no share left.
        assert_eq!(there.border(), Border::default());
        assert_eq!(there.payment_fee_bps, 325);
        assert_eq!(there.payment_fee_cents, 25);
        assert_eq!(there.fixed_cents, 100);
        assert_eq!(there.supplier_tax_bps, 800);
        assert_eq!(there.currency, "EUR");
        // 60.00: 3.25 % and 0.25 to the provider, 2 % to turn it.
        let margin = Margin::of(6_000, "EUR", 0, cost(1_500), Some(&there)).unwrap();
        assert_eq!(margin.payment_fee_cents, 220);
        assert_eq!(margin.conversion_cents, 120);
        assert_eq!(margin.import_cents, 0);
        assert_eq!(margin.sale_costs_cents(), 250 + 100 + 220 + 120);
        assert_eq!(margin.margin_cents(), 6_000 - 1_500 - 690);
        // A share alone leaves the amount at nothing.
        let states = CountryCosts {
            import_bps: Some(2_500),
            ..CountryCosts::default()
        };
        assert_eq!(
            shop.in_country(&states).border(),
            Border {
                bps: 2_500,
                cents: 0
            }
        );
    }

    /// What a supplier asks for a product delivered to a country stands in
    /// for its costs there.
    #[test]
    fn a_supplier_s_read_for_a_country_stands_in_for_the_product_s_costs() {
        let costs = ProductCosts {
            variants: BTreeMap::from([("beige".to_owned(), 400), ("blue".to_owned(), 420)]),
            own_shipping_cents: Some(0),
            border_free: true,
            ..ProductCosts::default()
        };
        let there = SupplierCosts {
            currency: "EUR".into(),
            costs: vec![CountryUnitCost {
                variant_id: Some("beige".into()),
                cost_cents: 310,
            }],
            border_free: false,
            shipped_inside: false,
        };
        let britain = costs.in_country(&there);
        assert_eq!(britain.cost_of(Some("beige")), Some(310));
        // Not quoted for that country: its cost there is not known.
        assert_eq!(britain.cost_of(Some("blue")), None);
        assert_eq!(britain.own_shipping_cents, Some(0));
        assert!(!britain.border_free);

        // A read within the tolerance of what is kept changes nothing.
        let moved = |cost_cents| SupplierCosts {
            costs: vec![CountryUnitCost {
                variant_id: Some("beige".into()),
                cost_cents,
            }],
            ..there.clone()
        };
        assert!(there.stands_for(&moved(310), 0));
        assert!(!there.stands_for(&moved(311), 0));
        assert!(there.stands_for(&moved(313), 100));
        assert!(!there.stands_for(&moved(314), 100));
        assert!(!there.stands_for(
            &SupplierCosts {
                border_free: true,
                ..there.clone()
            },
            10_000
        ));
        assert!(!there.stands_for(
            &SupplierCosts {
                costs: Vec::new(),
                ..there.clone()
            },
            10_000
        ));
    }

    #[test]
    fn a_price_in_another_currency_is_turned_at_the_rate() {
        // 43.90 £ at 1.1533 € a pound.
        assert_eq!(converted(4_390, 1_153_300), 5_063);
        assert_eq!(converted(4_390, 1_000_000), 4_390);
        assert_eq!(converted(1, 499_999), 0);
        assert_eq!(converted(1, 500_000), 1);
    }

    #[test]
    fn without_a_cost_or_in_another_currency_nothing_is_said() {
        assert_eq!(
            Margin::of(6_000, "EUR", 2_000, UnitCosts::default(), Some(&shop())),
            None
        );
        assert_eq!(
            Margin::of(6_000, "USD", 2_000, cost(1_500), Some(&shop())),
            None
        );
        // A shop that told no cost of its own counts none.
        let margin = Margin::of(6_000, "USD", 0, cost(1_500), None).unwrap();
        assert_eq!(margin.margin_cents(), 4_500);
    }

    #[test]
    fn a_sale_that_leaves_nothing_has_no_break_even() {
        let margin = Margin::of(1_000, "EUR", 2_000, cost(900), Some(&shop())).unwrap();
        assert!(margin.margin_cents() < 0);
        assert_eq!(margin.break_even_roas(), None);
        assert_eq!(MarginTiers::default().tier(&margin), MarginTier::Loss);
    }

    #[test]
    fn a_margin_is_graded_by_its_share_of_the_price() {
        let tiers = MarginTiers::default();
        let at = |cost_cents| {
            let margin = Margin::of(10_000, "EUR", 0, cost(cost_cents), None).unwrap();
            tiers.tier(&margin)
        };
        assert_eq!(at(10_000), MarginTier::Loss);
        assert_eq!(at(8_001), MarginTier::Low);
        assert_eq!(at(8_000), MarginTier::Medium);
        assert_eq!(at(6_001), MarginTier::Medium);
        assert_eq!(at(6_000), MarginTier::High);
    }
}
