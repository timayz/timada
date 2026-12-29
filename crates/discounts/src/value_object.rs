use std::fmt;

use timada_catalog::format_money;

use crate::error::DiscountError;

pub const MIN_CODE_LEN: usize = 3;
pub const MAX_CODE_LEN: usize = 32;
/// The most orders a capped code serves.
pub const MAX_USES: u32 = 10_000;
/// 100 %, in basis points.
pub const MAX_PERCENT_BPS: u32 = 10_000;
/// What a discounted order still costs at least: an amount a card payment
/// takes in the order's currency, whatever currency the shop is paid out
/// in. An order nothing is paid for needs a checkout without payment, which
/// there is not.
pub use timada_core::min_charge_cents;
/// How long a checkout holds a use while the shopper pays.
pub const RESERVATION_SECS: u64 = 30 * 60;
/// The most live offers a shop has: a checkout reads them all each time it
/// prices a cart.
pub const MAX_OFFERS: usize = 20;
/// The longest title an offer shows above its item.
pub const MAX_OFFER_TITLE_LEN: usize = 80;

/// What a discount takes off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscountValue {
    /// Basis points of the items subtotal (`1000` is 10 %).
    Percent(u32),
    /// Minor units of a currency.
    Amount { cents: u64, currency: String },
}

/// What a fixed amount is worth in a currency that is not its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AmountIn {
    pub currency: String,
    /// Worked out once from the discount's amount, and kept.
    pub worked: Option<WorkedAmount>,
    /// Typed by a person: it stands before the one worked out.
    pub by_hand: Option<u64>,
}

impl AmountIn {
    /// The amount shoppers who pay in the currency get off.
    pub fn cents(&self) -> Option<u64> {
        self.by_hand
            .or(self.worked.as_ref().map(|worked| worked.amount_cents))
    }
}

/// A fixed amount in another currency, with the rate it came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkedAmount {
    pub currency: String,
    pub amount_cents: u64,
    /// Units of the currency for one of the discount's own, in millionths.
    pub rate_micros: u64,
    /// The day the rate was published.
    pub rate_day: String,
}

/// A converted amount as a discount gives it: the nearest whole unit of the
/// currency, halves up, and one unit at least. A code is said in round
/// numbers ("£4 off"), and a person who wants another types it.
pub fn round_amount(converted_cents: u64) -> u64 {
    (converted_cents.saturating_add(50) / 100).max(1) * 100
}

/// What an offer costs in a country the shop prices apart, as worked out
/// from the offer's price by the country's rule, with what it came from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct OfferCountryPrice {
    /// ISO 3166-1 alpha-2, upper case.
    pub country: String,
    /// The currency the country's shoppers pay in.
    pub currency: String,
    pub price_cents: u64,
    /// The offer's minimum for the rest of the cart, in `currency`; `None`
    /// for an offer without one.
    pub min_subtotal_cents: Option<u64>,
    /// The market's rule it came from.
    pub multiplier_bps: u32,
    pub ending: String,
    /// Units of `currency` for one of the offer's own, in millionths.
    pub rate_micros: u64,
    /// The day the rate was published; empty between a currency and itself.
    pub rate_day: String,
}

impl OfferCountryPrice {
    /// Whether it came from the rule `market` has now: worked out from
    /// the same, a price does not follow the rate.
    pub fn by_rule_of(&self, market: &timada_catalog::Market) -> bool {
        self.currency == market.currency
            && self.multiplier_bps == market.multiplier_bps
            && self.ending == market.ending.as_str()
    }
}

/// What an offer costs in one country the shop prices apart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfferCountry {
    pub country: String,
    /// Worked out by the country's rule, and kept.
    pub worked: Option<OfferCountryPrice>,
    /// Typed by a person, in `by_hand_currency`: it stands before the one
    /// worked out while the country still pays in that currency.
    pub by_hand: Option<u64>,
    pub by_hand_currency: String,
}

impl OfferCountry {
    /// The price worked out, while the country pays in `currency`.
    pub fn worked_in(&self, currency: &str) -> Option<&OfferCountryPrice> {
        self.worked
            .as_ref()
            .filter(|worked| worked.currency == currency)
    }

    /// The price typed, while the country pays in `currency`.
    pub fn by_hand_in(&self, currency: &str) -> Option<u64> {
        self.by_hand.filter(|_| self.by_hand_currency == currency)
    }

    /// What the one unit costs shoppers of the country who pay in
    /// `currency`.
    pub fn price_in(&self, currency: &str) -> Option<u64> {
        self.by_hand_in(currency)
            .or(self.worked_in(currency).map(|worked| worked.price_cents))
    }
}

impl Default for DiscountValue {
    fn default() -> Self {
        Self::Percent(0)
    }
}

impl DiscountValue {
    /// What it takes off `subtotal_cents`, before any cap: a percentage
    /// rounds half up. `None` for an amount in another currency.
    pub fn off(&self, subtotal_cents: u64, currency: &str) -> Option<u64> {
        match self {
            Self::Percent(bps) => {
                let off = (u128::from(subtotal_cents) * u128::from(*bps) + 5_000) / 10_000;
                Some(off as u64)
            }
            Self::Amount {
                cents,
                currency: of,
            } => of.eq_ignore_ascii_case(currency).then_some(*cents),
        }
    }
}

impl fmt::Display for DiscountValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Percent(bps) => write!(f, "{} %", format_percent(*bps)),
            Self::Amount { cents, currency } => f.write_str(&format_money(*cents, currency)),
        }
    }
}

/// `1250` → `12.5`, `1000` → `10`.
pub fn format_percent(bps: u32) -> String {
    let whole = bps / 100;
    match bps % 100 {
        0 => whole.to_string(),
        frac if frac % 10 == 0 => format!("{whole}.{}", frac / 10),
        frac => format!("{whole}.{frac:02}"),
    }
}

/// Reads a percentage as a merchant types it (`10`, `12.5`, `7,25`) into
/// basis points: more than 0, at most 100, at most two decimals.
pub fn parse_percent(value: &str) -> Result<u32, DiscountError> {
    let value = value.trim().replace(',', ".");
    let (whole, frac) = value.split_once('.').unwrap_or((&value, ""));
    let digits = |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || frac.len() > 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DiscountError::InvalidPercent);
    }
    let whole: u32 = whole.parse().map_err(|_| DiscountError::InvalidPercent)?;
    let frac: u32 = format!("{frac:0<2}")
        .parse()
        .map_err(|_| DiscountError::InvalidPercent)?;
    let bps = whole * 100 + frac;
    if bps == 0 || bps > MAX_PERCENT_BPS {
        return Err(DiscountError::InvalidPercent);
    }
    Ok(bps)
}

/// Uppercases and validates a code: `[A-Z0-9_-]`, 3 to 32 characters.
pub fn normalize_code(code: &str) -> Result<String, DiscountError> {
    let code = code.trim().to_ascii_uppercase();
    let valid = (MIN_CODE_LEN..=MAX_CODE_LEN).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if valid {
        Ok(code)
    } else {
        Err(DiscountError::InvalidCode)
    }
}

/// Checks a currency is one the shop prices in.
pub fn normalize_currency(currency: &str) -> Result<String, DiscountError> {
    timada_core::normalize_currency(currency).ok_or(DiscountError::InvalidCurrency)
}

/// The index stream of a code.
pub fn discount_code_id(code: &str) -> String {
    evento::hash_ids(vec!["discount-code", code])
}

/// The usage stream of generation `generation` of a capped discount.
pub fn discount_usage_id(discount_id: &str, generation: u32) -> String {
    let generation = generation.to_string();
    evento::hash_ids(vec!["discount-usage", discount_id, generation.as_str()])
}

/// The stream naming the current usage generation of a capped discount.
pub fn discount_usage_pointer_id(discount_id: &str) -> String {
    evento::hash_ids(vec!["discount-usage-pointer", discount_id])
}

/// How many events a usage generation holds before the next one is opened:
/// well inside a stream's 65 535 versions, and short enough that loading a
/// code's uses stays cheap.
pub const USAGE_CHUNK: u16 = 1000;

/// How many of the last orders a usage generation remembers, so an order
/// delivered again is told apart from a new one.
pub const RECENT_USES: usize = 256;

/// A reservation carried into a new usage generation: the checkout of
/// `cart_id` holds a use until `expires_at` (unix seconds, excluded).
#[derive(Debug, Clone, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct CarriedReservation {
    pub cart_id: String,
    pub expires_at: u64,
}

/// A spent use a usage generation remembers: the order made from `cart_id`,
/// and whether it was given back since.
#[derive(Debug, Clone, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct CarriedUse {
    pub cart_id: String,
    pub order_id: String,
    pub returned: bool,
}

/// The stream of one shopper's use of a discount good once per e-mail. The
/// e-mail is the normalized one the checkout carries.
pub fn discount_buyer_id(discount_id: &str, email: &str) -> String {
    evento::hash_ids(vec!["discount-buyer", discount_id, email])
}

/// The stream of what one order spent of a code.
pub fn discount_spend_id(order_id: &str) -> String {
    evento::hash_ids(vec!["discount-spend", order_id])
}

/// The stream of the tenant's checkout offers: one per tenant store.
pub fn offers_id() -> String {
    evento::hash_ids(vec!["offers"])
}

pub use timada_core::unix_now;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_read_and_print_back() {
        assert_eq!(parse_percent("10").unwrap(), 1000);
        assert_eq!(parse_percent(" 12.5 ").unwrap(), 1250);
        assert_eq!(parse_percent("7,25").unwrap(), 725);
        assert_eq!(parse_percent("100").unwrap(), 10_000);
        for bad in ["0", "100.01", "", "abc", "1.234", "-5", "1000"] {
            assert!(parse_percent(bad).is_err(), "{bad}");
        }
        assert_eq!(format_percent(1000), "10");
        assert_eq!(format_percent(1250), "12.5");
        assert_eq!(format_percent(725), "7.25");
    }

    #[test]
    fn a_converted_amount_is_a_whole_number_of_units() {
        assert_eq!(round_amount(434), 400);
        assert_eq!(round_amount(450), 500);
        assert_eq!(round_amount(5_612), 5_600);
        assert_eq!(round_amount(30), 100);
        assert_eq!(round_amount(0), 100);
    }

    #[test]
    fn codes_are_uppercased_and_checked() {
        assert_eq!(normalize_code(" summer-24 ").unwrap(), "SUMMER-24");
        assert_eq!(normalize_code("a_b").unwrap(), "A_B");
        for bad in ["ab", "with space", "été", &"X".repeat(33)] {
            assert!(normalize_code(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_percentage_rounds_half_up_and_an_amount_keeps_its_currency() {
        assert_eq!(DiscountValue::Percent(1000).off(1995, "EUR"), Some(200));
        assert_eq!(DiscountValue::Percent(1000).off(1994, "EUR"), Some(199));
        let five = DiscountValue::Amount {
            cents: 500,
            currency: "EUR".to_owned(),
        };
        assert_eq!(five.off(1000, "EUR"), Some(500));
        assert_eq!(five.off(1000, "USD"), None);
    }
}
