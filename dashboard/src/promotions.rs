//! What a proposal about a checkout offer or a discount means on this
//! host: what it would create or stop, read from the shop's discounts, and
//! made through the commands the offers and discounts pages use once a
//! member approved.
//!
//! An offer to create is about the product one unit of which it prices; a
//! discount to create is about its code. Each is created under an id made
//! of the proposal's, so an approval seen by two nodes, or by one that
//! stopped half-way, makes one. An offer or a discount that exists is
//! stopped (`state` becomes `inactive`): it is never archived from here.
//!
//! Days are kept as a person types them (`2026-12-24`), the last one
//! included, as on the pages. An offer always says its last day: a price
//! below the usual one that never ends is no offer.

use std::collections::BTreeMap;

use timada_catalog::parse_amount;
use timada_core::civil::{format_date, parse_date};
use timada_core::money::format_amount;
use timada_discounts::{
    CreateDiscount, CreateOffer, DiscountError, DiscountState, DiscountStatus, DiscountValue,
    MAX_OFFER_TITLE_LEN, MAX_USES, Offer, format_percent, normalize_code, normalize_currency,
    parse_percent,
};
use timada_proposals::aggregator::Change;
use timada_proposals::{
    KIND_DISCOUNT, KIND_NEW_DISCOUNT, KIND_NEW_OFFER, KIND_OFFER, ProposalState,
    proposed_discount_id, proposed_offer_id,
};

use crate::campaigns::{Made, refused};
use crate::cluster::Executor;
use crate::proposals::{Catalog, Refusal, Subject};

/// The discounts and offers of one shop.
pub type Discounts = timada_discounts::Command<Executor>;

/// The variant an offer prices, for a product that sells variants.
pub const OFFER_VARIANT: &str = "variant";
/// What the one unit costs, as `9.90`, in the product's currency.
pub const OFFER_PRICE: &str = "price";
/// What the checkout says above it; empty for the product's name.
pub const OFFER_TITLE: &str = "title";
/// The product the cart must hold too; empty for none.
pub const OFFER_REQUIRES: &str = "requires_product";
/// What the rest of the cart must be worth at least; empty for nothing.
pub const OFFER_MIN: &str = "min_subtotal";
/// The first day, as `2026-12-01`; empty for at once.
pub const STARTS: &str = "starts";
/// The last day, included; empty for a discount with no end.
pub const ENDS: &str = "ends";
/// A discount's percentage off, as `10`; empty for an amount.
pub const DISCOUNT_PERCENT: &str = "percent";
/// A discount's amount off, as `5.00`; empty for a percentage.
pub const DISCOUNT_AMOUNT: &str = "amount";
/// The currency of an amount off.
pub const DISCOUNT_CURRENCY: &str = "currency";
/// How many orders a code serves at most; empty for no limit.
pub const DISCOUNT_MAX_USES: &str = "max_uses";
/// [`YES`] for one order a shopper's e-mail; empty otherwise.
pub const DISCOUNT_ONCE: &str = "once_per_email";
/// Whether an offer or a discount that exists is [`ACTIVE`] or
/// [`INACTIVE`].
pub const STATE: &str = "state";

pub const ACTIVE: &str = "active";
pub const INACTIVE: &str = "inactive";
pub const YES: &str = "yes";

/// What an offer to create says, in the order a page shows it.
pub const OFFER_FIELDS: [&str; 7] = [
    OFFER_VARIANT,
    OFFER_PRICE,
    OFFER_TITLE,
    OFFER_REQUIRES,
    OFFER_MIN,
    STARTS,
    ENDS,
];
/// What a discount to create says.
pub const DISCOUNT_FIELDS: [&str; 7] = [
    DISCOUNT_PERCENT,
    DISCOUNT_AMOUNT,
    DISCOUNT_CURRENCY,
    STARTS,
    ENDS,
    DISCOUNT_MAX_USES,
    DISCOUNT_ONCE,
];

const DAY_SECS: u64 = 86_400;

/// Whether `kind` is one this module reads and applies.
pub fn is_kind(kind: &str) -> bool {
    matches!(
        kind,
        KIND_NEW_OFFER | KIND_NEW_DISCOUNT | KIND_OFFER | KIND_DISCOUNT
    )
}

/// A field of these proposals, for a person.
pub fn field_label(field: &str) -> Option<&'static str> {
    Some(match field {
        OFFER_VARIANT => "Variant",
        OFFER_TITLE => "Title at the checkout",
        OFFER_REQUIRES => "Only with the product",
        OFFER_MIN => "Only when the rest of the cart is worth",
        STARTS => "First day",
        ENDS => "Last day",
        DISCOUNT_PERCENT => "Percentage off",
        DISCOUNT_AMOUNT => "Amount off",
        DISCOUNT_CURRENCY => "Currency",
        DISCOUNT_MAX_USES => "Orders at most",
        DISCOUNT_ONCE => "One order a shopper",
        STATE => "State",
        _ => return None,
    })
}

/// An amount as a proposal keeps it, or nothing.
fn amount(value: &str, err: DiscountError) -> Result<String, DiscountError> {
    match value {
        "" => Ok(String::new()),
        typed => parse_amount(typed)
            .ok()
            .filter(|cents| *cents > 0)
            .map(format_amount)
            .ok_or(err),
    }
}

/// `value` as a proposal of these kinds keeps it in `field`.
pub fn normalized(field: &str, value: &str) -> Result<String, DiscountError> {
    let value = value.trim();
    match field {
        OFFER_PRICE => amount(value, DiscountError::InvalidOfferPrice),
        OFFER_MIN => amount(value, DiscountError::InvalidMinSubtotal),
        DISCOUNT_AMOUNT => amount(value, DiscountError::InvalidAmount),
        DISCOUNT_PERCENT if value.is_empty() => Ok(String::new()),
        DISCOUNT_PERCENT => parse_percent(value.trim_end_matches('%').trim()).map(format_percent),
        DISCOUNT_CURRENCY if value.is_empty() => Ok(String::new()),
        DISCOUNT_CURRENCY => normalize_currency(value),
        STARTS | ENDS if value.is_empty() => Ok(String::new()),
        STARTS | ENDS => parse_date(value)
            .map(format_date)
            .ok_or(DiscountError::InvalidWindow),
        DISCOUNT_MAX_USES if value.is_empty() => Ok(String::new()),
        DISCOUNT_MAX_USES => value
            .parse::<u32>()
            .ok()
            .filter(|max| (1..=MAX_USES).contains(max))
            .map(|max| max.to_string())
            .ok_or(DiscountError::InvalidMaxUses),
        DISCOUNT_ONCE => match value {
            YES | "true" => Ok(YES.to_owned()),
            "" | "no" | "false" => Ok(String::new()),
            _ => Err(DiscountError::InvalidValue),
        },
        OFFER_TITLE
            if value.chars().count() > MAX_OFFER_TITLE_LEN
                || value.chars().any(char::is_control) =>
        {
            Err(DiscountError::InvalidOfferTitle)
        }
        OFFER_TITLE | OFFER_VARIANT | OFFER_REQUIRES => Ok(value.to_owned()),
        STATE if value == ACTIVE || value == INACTIVE => Ok(value.to_owned()),
        _ => Err(DiscountError::InvalidValue),
    }
}

/// A day an offer or a discount starts on, as a proposal keeps it.
fn day(at: Option<u64>) -> String {
    at.map(format_date).unwrap_or_default()
}

/// The last day of a window that ends (excluded) at `ends_at`.
fn last_day(ends_at: Option<u64>) -> String {
    day(ends_at.map(|end| end.saturating_sub(DAY_SECS)))
}

fn state_of(active: bool) -> &'static str {
    if active { ACTIVE } else { INACTIVE }
}

/// What an offer says, field by field.
fn offer_values(offer: &Offer) -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            OFFER_VARIANT.to_owned(),
            offer.variant_id.clone().unwrap_or_default(),
        ),
        (OFFER_PRICE.to_owned(), format_amount(offer.price_cents)),
        (
            OFFER_TITLE.to_owned(),
            offer.title.clone().unwrap_or_default(),
        ),
        (
            OFFER_REQUIRES.to_owned(),
            offer.requires_product_id.clone().unwrap_or_default(),
        ),
        (
            OFFER_MIN.to_owned(),
            offer
                .min_subtotal_cents
                .map(format_amount)
                .unwrap_or_default(),
        ),
        (STARTS.to_owned(), day(offer.starts_at)),
        (ENDS.to_owned(), last_day(offer.ends_at)),
    ])
}

/// What a discount says, field by field.
fn discount_values(discount: &DiscountState) -> BTreeMap<String, String> {
    let (percent, amount, currency) = match &discount.value {
        DiscountValue::Percent(bps) => (format_percent(*bps), String::new(), String::new()),
        DiscountValue::Amount { cents, currency } => {
            (String::new(), format_amount(*cents), currency.clone())
        }
    };
    BTreeMap::from([
        (DISCOUNT_PERCENT.to_owned(), percent),
        (DISCOUNT_AMOUNT.to_owned(), amount),
        (DISCOUNT_CURRENCY.to_owned(), currency),
        (STARTS.to_owned(), day(discount.starts_at)),
        (ENDS.to_owned(), last_day(discount.ends_at)),
        (
            DISCOUNT_MAX_USES.to_owned(),
            discount
                .max_uses
                .map(|max| max.to_string())
                .unwrap_or_default(),
        ),
        (
            DISCOUNT_ONCE.to_owned(),
            if discount.once_per_email { YES } else { "" }.to_owned(),
        ),
    ])
}

/// Every field of `fields`, empty: what a thing not created yet holds.
fn blank(fields: &[&str]) -> BTreeMap<String, String> {
    fields
        .iter()
        .map(|field| ((*field).to_owned(), String::new()))
        .collect()
}

/// What a proposal of `kind` about `subject_id` is about, as the shop
/// holds it now; `None` when it is not there. For an offer or a discount
/// to create, the fields are those of the one `proposal_id` made: empty
/// before.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    proposal_id: Option<&str>,
) -> anyhow::Result<Option<Subject>> {
    let discounts = Discounts::new(store.clone(), tenant_id);
    Ok(match kind {
        KIND_NEW_OFFER => {
            let product = Catalog::new(store.clone(), tenant_id)
                .load_product(subject_id)
                .await?
                .filter(|product| !product.is_archived());
            let Some(product) = product else {
                return Ok(None);
            };
            let created = match proposal_id {
                Some(proposal_id) => {
                    let offer_id = proposed_offer_id(proposal_id);
                    discounts
                        .offers()
                        .await?
                        .into_iter()
                        .find(|offer| offer.id == offer_id)
                }
                None => None,
            };
            Some(Subject {
                name: product.name.clone(),
                values: created
                    .as_ref()
                    .map_or_else(|| blank(&OFFER_FIELDS), offer_values),
                currency: product.currency().map(str::to_owned),
            })
        }
        KIND_NEW_DISCOUNT => {
            if normalize_code(subject_id).ok().as_deref() != Some(subject_id) {
                return Ok(None);
            }
            let created = match proposal_id {
                Some(proposal_id) => {
                    discounts
                        .load_discount(&proposed_discount_id(proposal_id))
                        .await?
                }
                None => None,
            };
            Some(Subject {
                name: subject_id.to_owned(),
                values: created
                    .as_ref()
                    .map_or_else(|| blank(&DISCOUNT_FIELDS), discount_values),
                currency: None,
            })
        }
        KIND_OFFER => {
            let offer = discounts
                .offers()
                .await?
                .into_iter()
                .find(|offer| offer.id == subject_id);
            let Some(offer) = offer else {
                return Ok(None);
            };
            let name = match &offer.title {
                Some(title) => title.clone(),
                None => Catalog::new(store.clone(), tenant_id)
                    .load_product(&offer.product_id)
                    .await?
                    .map(|product| format!("Offer on {}", product.name))
                    .unwrap_or_else(|| "Offer".to_owned()),
            };
            Some(Subject {
                name,
                values: BTreeMap::from([(STATE.to_owned(), state_of(offer.active).to_owned())]),
                currency: None,
            })
        }
        KIND_DISCOUNT => discounts
            .load_discount(subject_id)
            .await?
            .filter(|discount| !discount.is_archived())
            .map(|discount| Subject {
                name: discount.code.clone(),
                values: BTreeMap::from([(
                    STATE.to_owned(),
                    state_of(discount.status == DiscountStatus::Active).to_owned(),
                )]),
                currency: None,
            }),
        _ => None,
    })
}

/// The value `changes` give `field`; empty for one they leave alone.
fn given<'a>(changes: &'a [Change], field: &str) -> &'a str {
    changes
        .iter()
        .find(|change| change.field == field)
        .map_or("", |change| change.after.as_str())
}

/// A window from the days `changes` give: the last one is included.
fn window(changes: &[Change]) -> Result<(Option<u64>, Option<u64>), DiscountError> {
    let read = |field: &str| match given(changes, field) {
        "" => Ok(None),
        typed => parse_date(typed)
            .map(Some)
            .ok_or(DiscountError::InvalidWindow),
    };
    let starts_at = read(STARTS)?;
    let ends_at = read(ENDS)?.map(|last| last + DAY_SECS);
    if let (Some(start), Some(end)) = (starts_at, ends_at)
        && end <= start
    {
        return Err(DiscountError::InvalidWindow);
    }
    Ok((starts_at, ends_at))
}

/// The offer `changes` describe for the product `product_id`, priced in
/// `currency`.
fn offer_of(product_id: &str, currency: &str, changes: &[Change]) -> Result<CreateOffer, Refusal> {
    let (starts_at, ends_at) = window(changes)?;
    if ends_at.is_none() {
        return Err(Refusal::OfferWithoutEnd);
    }
    let text =
        |field: &str| Some(given(changes, field).to_owned()).filter(|value| !value.is_empty());
    let cents = |field: &str, err: DiscountError| match given(changes, field) {
        "" => Ok(None),
        typed => parse_amount(typed).map(Some).map_err(|_| err),
    };
    Ok(CreateOffer {
        product_id: product_id.to_owned(),
        variant_id: text(OFFER_VARIANT),
        price_cents: cents(OFFER_PRICE, DiscountError::InvalidOfferPrice)?
            .ok_or(DiscountError::InvalidOfferPrice)?,
        currency: currency.to_owned(),
        title: text(OFFER_TITLE),
        requires_product_id: text(OFFER_REQUIRES),
        min_subtotal_cents: cents(OFFER_MIN, DiscountError::InvalidMinSubtotal)?,
        starts_at,
        ends_at,
    })
}

/// The discount `changes` describe under `code`.
fn discount_of(code: &str, changes: &[Change]) -> Result<CreateDiscount, DiscountError> {
    let (starts_at, ends_at) = window(changes)?;
    let value = match (
        given(changes, DISCOUNT_PERCENT),
        given(changes, DISCOUNT_AMOUNT),
    ) {
        (percent, "") if !percent.is_empty() => DiscountValue::Percent(parse_percent(percent)?),
        ("", amount) if !amount.is_empty() => DiscountValue::Amount {
            cents: parse_amount(amount).map_err(|_| DiscountError::InvalidAmount)?,
            currency: normalize_currency(given(changes, DISCOUNT_CURRENCY))?,
        },
        _ => return Err(DiscountError::InvalidValue),
    };
    let max_uses = match given(changes, DISCOUNT_MAX_USES) {
        "" => None,
        typed => Some(typed.parse().map_err(|_| DiscountError::InvalidMaxUses)?),
    };
    Ok(CreateDiscount {
        code: code.to_owned(),
        value,
        starts_at,
        ends_at,
        max_uses,
        once_per_email: given(changes, DISCOUNT_ONCE) == YES,
    })
}

/// What the values of a proposal of these kinds must say together, over
/// what each says alone: whether the shop would take the offer or the
/// discount now. Checked when it is prepared and again when it is
/// approved, with what the member changed.
pub async fn check(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    held: &Subject,
    changes: &[Change],
) -> Result<(), Refusal> {
    let discounts = Discounts::new(store.clone(), tenant_id);
    match kind {
        KIND_NEW_OFFER => {
            let currency = held.currency.as_deref().unwrap_or_default();
            let offer = offer_of(subject_id, currency, changes)?;
            discounts.check_offer(offer).await?;
        }
        KIND_NEW_DISCOUNT => {
            discount_of(subject_id, changes)?;
            if discounts.load_discount_by_code(subject_id).await?.is_some() {
                return Err(DiscountError::CodeTaken.into());
            }
        }
        // Stopped from here, and set going again on its own page.
        KIND_OFFER | KIND_DISCOUNT if given(changes, STATE) != INACTIVE => {
            return Err(DiscountError::InvalidValue.into());
        }
        _ => {}
    }
    Ok(())
}

/// Makes what the approved `proposal` describes, as the member who
/// approved. `held` is its subject as just read. `Err` only when the store
/// failed.
pub async fn apply(
    store: &Executor,
    tenant_id: &str,
    proposal: &ProposalState,
    held: &Subject,
) -> anyhow::Result<Made> {
    let discounts = Discounts::new(store.clone(), tenant_id);
    let actor = proposal.answered_by.as_str();
    let subject_id = proposal.subject_id.as_str();
    let changes = proposal.changes.as_slice();
    // Nothing the subject does not hold already: made by this approval,
    // seen a second time.
    if changes
        .iter()
        .all(|change| held.value(&change.field) == Some(change.after.as_str()))
    {
        return Ok(Made::Done);
    }
    let made = match proposal.kind.as_str() {
        KIND_NEW_OFFER => {
            let currency = held.currency.as_deref().unwrap_or_default();
            match offer_of(subject_id, currency, changes) {
                Ok(offer) => discounts
                    .create_offer_with_id(actor, &proposed_offer_id(&proposal.id), offer)
                    .await
                    .map(|_| ()),
                Err(refusal) => return refused(format!("The shop refused it: {refusal}.")),
            }
        }
        KIND_NEW_DISCOUNT => match discount_of(subject_id, changes) {
            Ok(discount) => discounts
                .create_discount_with_id(actor, &proposed_discount_id(&proposal.id), discount)
                .await
                .map(|_| ()),
            Err(err) => Err(err),
        },
        KIND_OFFER if given(changes, STATE) == INACTIVE => {
            discounts.deactivate_offer(actor, subject_id).await
        }
        KIND_DISCOUNT if given(changes, STATE) == INACTIVE => {
            discounts.deactivate_discount(actor, subject_id).await
        }
        _ => return refused("Nothing applies this change."),
    };
    match made {
        Ok(()) => Ok(Made::Done),
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => refused(format!("The shop refused it: {err}.")),
    }
}

#[cfg(test)]
mod tests;
