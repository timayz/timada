//! The countries a shop prices apart from the others: each a market, with
//! the currency its shoppers pay in and the way the shop's price becomes
//! theirs. A country's price is set, not converted on the way: it is worked
//! out once from the shop's price and kept, so it does not move with the
//! day's rate, or typed by a person. A country that is no market pays the
//! shop's own price.

use crate::command::{Price, ProductState};
use crate::query::{Sellable, SellableVariant};
use crate::value_object::MAX_AMOUNT_CENTS;

/// The most countries a shop prices apart.
pub const MAX_MARKETS: usize = 40;
/// The least and the most a market multiplies the shop's price by, in basis
/// points: a half and five times.
pub const MIN_MARKET_MULTIPLIER_BPS: u32 = 5_000;
pub const MAX_MARKET_MULTIPLIER_BPS: u32 = 50_000;
/// A multiplier that changes nothing.
pub const SAME_PRICE_BPS: u32 = 10_000;

/// What an address carries to say which country its page is priced for:
/// `?country=GB`, on the links of a feed and from the storefront's country
/// chooser.
pub const COUNTRY_PARAM: &str = "country";
/// What [`COUNTRY_PARAM`] says to ask for the shop's own prices, whatever
/// country the browser kept: `?country=none`, on the links of the shop's
/// own feed.
pub const OWN_PRICES: &str = "none";

/// The stream of the shop's markets: one per tenant store.
pub fn markets_id() -> String {
    evento::hash_ids(vec!["markets"])
}

/// The stream of what a product costs in a country.
pub fn country_price_id(product_id: &str, country: &str) -> String {
    evento::hash_ids(vec!["country-price", product_id, country])
}

/// What a market's prices end in: a price worked out is moved up to the
/// next one that does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PriceEnding {
    /// Any cent.
    #[default]
    Cent,
    /// `.90` (`43.27` → `43.90`).
    Ninety,
    /// `.99` (`43.27` → `43.99`).
    NinetyNine,
    /// A whole unit (`43.27` → `44.00`).
    Whole,
    /// A whole unit ending in 9 (`543.27` → `549.00`), as the kronor are
    /// priced.
    Nine,
}

impl PriceEnding {
    pub const ALL: [PriceEnding; 5] = [
        PriceEnding::Cent,
        PriceEnding::Ninety,
        PriceEnding::NinetyNine,
        PriceEnding::Whole,
        PriceEnding::Nine,
    ];

    /// How an event and a form name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cent => "cent",
            Self::Ninety => "90",
            Self::NinetyNine => "99",
            Self::Whole => "whole",
            Self::Nine => "9",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|ending| ending.as_str() == value)
    }

    /// The first price ending this way at or above `cents`.
    pub fn round(self, cents: u64) -> u64 {
        match self {
            Self::Cent => cents,
            Self::Ninety => cents.saturating_add(9) / 100 * 100 + 90,
            Self::NinetyNine => cents / 100 * 100 + 99,
            Self::Whole => cents.div_ceil(100).saturating_mul(100),
            Self::Nine => (cents.div_ceil(100) / 10 * 10 + 9).saturating_mul(100),
        }
    }
}

/// A country the shop prices apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Market {
    /// Two letters, upper case.
    pub country: String,
    /// What its shoppers pay in.
    pub currency: String,
    /// What the shop's price, once in `currency`, is multiplied by, in
    /// basis points (`11000` is 10 % more).
    pub multiplier_bps: u32,
    pub ending: PriceEnding,
}

impl Market {
    /// The country's price for an amount of the shop's already turned into
    /// the country's currency: multiplied, then moved up to the ending.
    pub fn price(&self, converted_cents: u64) -> u64 {
        let marked =
            (u128::from(converted_cents) * u128::from(self.multiplier_bps)).div_ceil(10_000);
        self.ending
            .round(u64::try_from(marked).unwrap_or(u64::MAX))
            .min(MAX_AMOUNT_CENTS)
    }

    /// The country's prices for the shop's `amounts`, each turned into the
    /// country's currency by `convert`; `None` when one cannot be. A price
    /// a reduction is announced against is worked out the same way, and
    /// kept while it stays above the price.
    pub fn work_out(
        &self,
        amounts: &[CountryAmount],
        convert: impl Fn(u64) -> Option<u64>,
    ) -> Option<Vec<CountryAmount>> {
        self.work_out_after(amounts, |_, _| None, convert)
    }

    /// [`Self::work_out`] in a country that was shown prices before:
    /// `shown` answers, for a thing and what it is to cost there, the most
    /// that price may be said to come down from
    /// ([`CountryPriceState::compare_at_ceiling`]), and nothing for a thing
    /// the country was never shown.
    ///
    /// The price and the one it is reduced from are both worked out at
    /// today's rate and by today's rule. When either moved since the
    /// country's prices were last worked out, the second is a price
    /// nobody there was ever asked: at 11.00 kr a euro a product is sold
    /// 548.90 kr, and reduced on a day at 11.50 it would show 573.90 kr
    /// crossed out. So what is crossed out is never above what the
    /// country was shown before (#1106).
    pub fn work_out_after(
        &self,
        amounts: &[CountryAmount],
        shown: impl Fn(Option<&str>, u64) -> Option<u64>,
        convert: impl Fn(u64) -> Option<u64>,
    ) -> Option<Vec<CountryAmount>> {
        amounts
            .iter()
            .map(|amount| {
                let amount_cents = self.price(convert(amount.amount_cents)?);
                let compare_at_cents = match amount.compare_at_cents {
                    Some(compare_at) => {
                        let worked = self.price(convert(compare_at)?);
                        let most =
                            shown(amount.variant_id.as_deref(), amount_cents).unwrap_or(worked);
                        Some(worked.min(most)).filter(|from| *from > amount_cents)
                    }
                    None => None,
                };
                Some(CountryAmount {
                    variant_id: amount.variant_id.clone(),
                    amount_cents,
                    compare_at_cents,
                })
            })
            .collect()
    }
}

/// What one thing a product sells costs: the product itself when it is
/// sold as is (`variant_id` `None`), or one of its variants.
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
pub struct CountryAmount {
    pub variant_id: Option<String>,
    pub amount_cents: u64,
    /// The price a reduction is announced against.
    pub compare_at_cents: Option<u64>,
}

/// A price a person types for one thing in a country; no amount leaves the
/// thing to the market's rule again.
#[derive(Debug, Clone, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct HandPrice {
    pub variant_id: Option<String>,
    pub amount_cents: Option<u64>,
    pub compare_at_cents: Option<u64>,
}

/// What a country's prices were worked out from: the shop's amounts, the
/// market's rule and the rate of the day. While the first two stand, the
/// prices stand, whatever the rate does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct PriceBasis {
    /// The shop's currency, the one of `amounts`.
    pub currency: String,
    pub amounts: Vec<CountryAmount>,
    pub multiplier_bps: u32,
    /// [`PriceEnding::as_str`].
    pub ending: String,
    /// How much of the country's currency one of the shop's was worth, in
    /// millionths; `1000000` between two prices of one currency.
    pub rate_micros: u64,
    /// The day of that rate (`2026-12-24`); empty when none was needed.
    pub rate_day: String,
}

/// What the market's rule gave for everything a product sells in a country,
/// to keep ([`Command::keep_worked_prices`](crate::Command::keep_worked_prices)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkedPrices {
    pub country: String,
    /// The currency the amounts were worked out in: the market's then.
    pub currency: String,
    pub amounts: Vec<CountryAmount>,
    pub basis: PriceBasis,
}

impl PriceBasis {
    /// Whether `other` starts from the same amounts and the same rule: the
    /// prices worked out from one stand for the other.
    pub fn same_source(&self, other: &PriceBasis) -> bool {
        self.currency == other.currency
            && self.amounts == other.amounts
            && self.multiplier_bps == other.multiplier_bps
            && self.ending == other.ending
    }
}

impl PriceBasis {
    /// Whether the prices worked out from this stand for `read`, what a
    /// later read of the supplier gives to start from: the same rule, the
    /// same things with the same reductions, and no amount further than
    /// `tolerance_bps` (hundredths of a percent) from the one these prices
    /// came from. The amount kept is the one compared with, so moves that
    /// add up are not each let through on their own. With no tolerance
    /// this is [`Self::same_source`].
    pub fn stands_for(&self, read: &PriceBasis, tolerance_bps: u32) -> bool {
        let near = |kept: u64, read: u64| {
            u128::from(kept.abs_diff(read)) * 10_000 <= u128::from(kept) * u128::from(tolerance_bps)
        };
        self.currency == read.currency
            && self.multiplier_bps == read.multiplier_bps
            && self.ending == read.ending
            && self.amounts.len() == read.amounts.len()
            && self.amounts.iter().zip(&read.amounts).all(|(kept, read)| {
                kept.variant_id == read.variant_id
                    && kept.compare_at_cents == read.compare_at_cents
                    && near(kept.amount_cents, read.amount_cents)
            })
    }
}

/// What a product costs in a country the shop prices apart, as a cart, a
/// page or a feed reads it: the market's currency, and the amount of each
/// thing that has one there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountryPrices {
    pub currency: String,
    pub amounts: Vec<CountryAmount>,
}

impl CountryPrices {
    /// What the product (`variant_id` `None`) or one of its variants costs
    /// there.
    pub fn amount_of(&self, variant_id: Option<&str>) -> Option<&CountryAmount> {
        self.amounts
            .iter()
            .find(|amount| amount.variant_id.as_deref() == variant_id)
    }
}

impl Sellable {
    /// The product as a shopper of a market buys it: every price the
    /// market's. A thing with no price there is not on sale there: a
    /// combination goes, a product sold as is has no price left, so a cart
    /// never mixes the market's currency with the shop's.
    pub fn priced_in(mut self, prices: &CountryPrices) -> Self {
        let price = |variant_id: Option<&str>| {
            prices.amount_of(variant_id).map(|amount| Price {
                amount_cents: amount.amount_cents,
                currency: prices.currency.clone(),
            })
        };
        self.price = self.price.and_then(|_| price(None));
        self.variants = self
            .variants
            .into_iter()
            .filter_map(|variant| {
                let price = price(Some(&variant.id))?;
                Some(SellableVariant { price, ..variant })
            })
            .collect();
        self
    }
}

impl ProductState {
    /// What everything the product sells costs in the shop's own currency,
    /// with the price a reduction is shown against: the product itself when
    /// it has no variant, else each variant. Empty while nothing is priced.
    pub fn shop_amounts(&self) -> Vec<CountryAmount> {
        if self.variants.is_empty() {
            return self
                .price
                .as_ref()
                .map(|price| CountryAmount {
                    variant_id: None,
                    amount_cents: price.amount_cents,
                    compare_at_cents: self.compare_at(None),
                })
                .into_iter()
                .collect();
        }
        self.variants
            .iter()
            .map(|variant| CountryAmount {
                variant_id: Some(variant.id.clone()),
                amount_cents: variant.price.amount_cents,
                compare_at_cents: self.compare_at(Some(&variant.id)),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn market(multiplier_bps: u32, ending: PriceEnding) -> Market {
        Market {
            country: "GB".into(),
            currency: "GBP".into(),
            multiplier_bps,
            ending,
        }
    }

    #[test]
    fn an_ending_moves_a_price_up_to_the_next_one() {
        assert_eq!(PriceEnding::Cent.round(4327), 4327);
        assert_eq!(PriceEnding::Ninety.round(4327), 4390);
        assert_eq!(PriceEnding::Ninety.round(4390), 4390);
        assert_eq!(PriceEnding::Ninety.round(4391), 4490);
        assert_eq!(PriceEnding::NinetyNine.round(4327), 4399);
        assert_eq!(PriceEnding::NinetyNine.round(4400), 4499);
        assert_eq!(PriceEnding::Whole.round(4327), 4400);
        assert_eq!(PriceEnding::Whole.round(4400), 4400);
        assert_eq!(PriceEnding::Nine.round(54_327), 54_900);
        assert_eq!(PriceEnding::Nine.round(54_900), 54_900);
        assert_eq!(PriceEnding::Nine.round(54_901), 55_900);
        assert_eq!(PriceEnding::Nine.round(300), 900);
        assert_eq!(PriceEnding::Nine.round(0), 900);
        for ending in PriceEnding::ALL {
            assert_eq!(PriceEnding::parse(ending.as_str()), Some(ending));
        }
        assert_eq!(PriceEnding::parse("95"), None);
    }

    #[test]
    fn a_market_prices_what_was_converted_by_its_rule() {
        // 49.90 € at 0.8671 is 43.27 £: sold 43.90 £, not 43.27.
        assert_eq!(
            market(SAME_PRICE_BPS, PriceEnding::Ninety).price(4327),
            4390
        );
        // 10 % dearer first: 47.60 → 47.90.
        assert_eq!(market(11_000, PriceEnding::Ninety).price(4327), 4790);
        assert_eq!(market(SAME_PRICE_BPS, PriceEnding::Cent).price(4327), 4327);
    }

    #[test]
    fn prices_stand_for_a_read_within_the_tolerance_of_what_they_came_from() {
        let basis = |cents: u64| PriceBasis {
            currency: "EUR".into(),
            amounts: vec![CountryAmount {
                variant_id: Some("a".into()),
                amount_cents: cents,
                compare_at_cents: None,
            }],
            multiplier_bps: SAME_PRICE_BPS,
            ending: "90".into(),
            rate_micros: 867_100,
            rate_day: "2026-06-15".into(),
        };
        let kept = basis(1000);
        // Within two percent, whatever the day's rate; not beyond.
        assert!(kept.stands_for(&basis(1020), 200));
        assert!(kept.stands_for(&basis(980), 200));
        assert!(!kept.stands_for(&basis(1021), 200));
        // No tolerance: the very same amounts.
        assert!(kept.stands_for(&basis(1000), 0));
        assert!(!kept.stands_for(&basis(1001), 0));
        // Another rule, or another thing, never stands.
        let dearer = PriceBasis {
            multiplier_bps: 11_000,
            ..basis(1000)
        };
        assert!(!kept.stands_for(&dearer, 200));
        let mut other = basis(1000);
        other.amounts[0].variant_id = Some("b".into());
        assert!(!kept.stands_for(&other, 200));
        let mut more = basis(1000);
        more.amounts.push(more.amounts[0].clone());
        assert!(!kept.stands_for(&more, 200));
    }

    /// #1106, Sweden: sold 548.90 kr at 11.00 kr a euro, then reduced at
    /// home from 49.90 € to 39.90 € on a day at 11.50.
    #[test]
    fn what_is_crossed_out_is_never_above_what_the_country_was_shown() {
        let sweden = Market {
            country: "SE".into(),
            currency: "SEK".into(),
            multiplier_bps: SAME_PRICE_BPS,
            ending: PriceEnding::Ninety,
        };
        let at = |rate: u64| move |cents: u64| Some(cents * rate / 100);
        let before = sweden
            .work_out(
                &[CountryAmount {
                    variant_id: None,
                    amount_cents: 4990,
                    compare_at_cents: None,
                }],
                at(1100),
            )
            .unwrap();
        assert_eq!(before[0].amount_cents, 54_890);

        let reduced = [CountryAmount {
            variant_id: None,
            amount_cents: 3990,
            compare_at_cents: Some(4990),
        }];
        // Worked out alone, the day's rate crosses out 573.90 kr.
        let alone = sweden.work_out(&reduced, at(1150)).unwrap();
        assert_eq!(
            (alone[0].amount_cents, alone[0].compare_at_cents),
            (45_890, Some(57_390))
        );
        // After what Sweden was shown: 548.90 kr, the price it paid.
        let after = sweden
            .work_out_after(&reduced, |_, _| Some(54_890), at(1150))
            .unwrap();
        assert_eq!(
            (after[0].amount_cents, after[0].compare_at_cents),
            (45_890, Some(54_890))
        );
        // A krona that rose instead: the lower of the two still.
        let after = sweden
            .work_out_after(&reduced, |_, _| Some(54_890), at(1050))
            .unwrap();
        assert_eq!(after[0].compare_at_cents, Some(52_490));
        // Shown a price at or under the new one: nothing to cross out.
        let after = sweden
            .work_out_after(&reduced, |_, _| Some(45_890), at(1150))
            .unwrap();
        assert_eq!(after[0].compare_at_cents, None);
    }

    #[test]
    fn a_reduction_is_worked_out_with_the_price_and_kept_while_above_it() {
        let pounds = market(SAME_PRICE_BPS, PriceEnding::Whole);
        let shop = [
            CountryAmount {
                variant_id: Some("a".into()),
                amount_cents: 4990,
                compare_at_cents: Some(5990),
            },
            CountryAmount {
                variant_id: Some("b".into()),
                amount_cents: 4990,
                compare_at_cents: Some(5000),
            },
        ];
        let worked = pounds
            .work_out(&shop, |cents| Some(cents * 8671 / 10_000))
            .unwrap();
        assert_eq!(worked[0].amount_cents, 4400);
        assert_eq!(worked[0].compare_at_cents, Some(5200));
        // 50.00 € comes to 44.00 £ as well: no reduction left to show.
        assert_eq!(worked[1].compare_at_cents, None);
        assert_eq!(pounds.work_out(&shop, |_| None), None);
    }
}
