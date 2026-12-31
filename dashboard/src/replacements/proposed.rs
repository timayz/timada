//! Replacements for an order's goods, proposed: what a proposal of the
//! kind `order_replacement` is about, what it may say, and the offer it
//! makes once a member approved.
//!
//! Its subject is the order and the goods its supplier cannot fill; its
//! fields are the up to three products offered in their place, in the
//! order the shopper reads them, each as a form carries a pick
//! ([`Pick::key`]). What they hold is the offer standing for those goods,
//! nothing while none stands. Approved, the offer is made through
//! [`offer`](super::offer), as the order's page makes it: each pick is
//! checked where it is sold and where it is bought, and only then is the
//! shopper mailed. Nothing reaches them while the proposal waits.

use std::collections::BTreeMap;

use timada_catalog::format_money;
use timada_orders::{OrderError, OrderState, ReplacementChoice};
use timada_proposals::aggregator::Change;
use timada_proposals::{KIND_ORDER_REPLACEMENT, ProposalState};

use super::{Missing, Pick, Refused, offer, sold_there};
use crate::aliexpress::Aliexpress;
use crate::campaigns::{Made, refused};
use crate::cluster::Executor;
use crate::proposals::{Catalog, Refusal, Subject};

/// The choices an offer holds, in the order the shopper reads them: each
/// field holds a pick, empty for none at that place.
pub const CHOICES: [&str; 3] = ["choice_1", "choice_2", "choice_3"];

/// Whether `kind` is the one this module reads and applies.
pub fn is_kind(kind: &str) -> bool {
    kind == KIND_ORDER_REPLACEMENT
}

/// A field of these proposals, for a person.
pub fn field_label(field: &str) -> Option<&'static str> {
    Some(match field {
        "choice_1" => "First choice",
        "choice_2" => "Second choice",
        "choice_3" => "Third choice",
        _ => return None,
    })
}

/// The place of a choice, from 1, in a sentence.
fn nth(place: usize) -> &'static str {
    match place {
        1 => "first",
        2 => "second",
        _ => "third",
    }
}

/// What a proposal about those goods of that order is about.
pub fn subject_id(order_id: &str, product_id: &str, variant_id: Option<&str>) -> String {
    format!("{order_id}:{}", Pick::key(product_id, variant_id))
}

/// The order and the goods a proposal's subject names.
pub fn goods_of(subject_id: &str) -> Option<(&str, Pick)> {
    let (order_id, goods) = subject_id.split_once(':')?;
    let goods = Pick::parse(goods)?;
    (!order_id.is_empty() && !goods.product_id.is_empty()).then_some((order_id, goods))
}

/// `value` as a proposal keeps a pick; empty for none.
pub fn normalized(value: &str) -> String {
    Pick::parse(value)
        .map(|pick| Pick::key(&pick.product_id, pick.variant_id.as_deref()))
        .unwrap_or_default()
}

/// A product, with its combination when it was sold as one.
fn named(name: &str, variant_label: Option<&str>) -> String {
    match variant_label {
        Some(label) => format!("{name} ({label})"),
        None => name.to_owned(),
    }
}

/// The order of `subject_id` and those of its goods, while it holds them.
async fn held_goods(
    store: &Executor,
    tenant_id: &str,
    subject_id: &str,
) -> anyhow::Result<Option<(OrderState, Missing)>> {
    let Some((order_id, goods)) = goods_of(subject_id) else {
        return Ok(None);
    };
    let Some(order) = timada_orders::Command::new(store.clone(), tenant_id)
        .load_order(order_id)
        .await?
    else {
        return Ok(None);
    };
    let missing = Missing::of(&order, &goods.product_id, goods.variant_id.as_deref());
    Ok(missing.map(|missing| (order, missing)))
}

/// What a proposal about `subject_id` is about, as the order holds it now:
/// the offer standing for those goods, a pick a place, every place empty
/// while none stands. `None` once the order does not hold the goods (never
/// did, or the shopper answered).
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    subject_id: &str,
) -> anyhow::Result<Option<Subject>> {
    let Some((order, missing)) = held_goods(store, tenant_id, subject_id).await? else {
        return Ok(None);
    };
    let offered = order
        .replacement_offer(&missing.product_id, missing.variant_id.as_deref())
        .map(|offer| offer.choices.as_slice())
        .unwrap_or_default();
    let values: BTreeMap<String, String> = CHOICES
        .iter()
        .enumerate()
        .map(|(place, field)| {
            let pick = offered
                .get(place)
                .map(|choice| Pick::key(&choice.product_id, choice.variant_id.as_deref()))
                .unwrap_or_default();
            ((*field).to_owned(), pick)
        })
        .collect();
    Ok(Some(Subject {
        name: format!(
            "{} of order {}",
            named(&missing.name, missing.variant_label.as_deref()),
            order.reference
        ),
        values,
        currency: Some(order.currency.clone()),
    }))
}

/// What each place ends at: the value `changes` give it, what the offer
/// standing holds otherwise.
fn ended(held: &Subject, changes: &[Change]) -> Vec<String> {
    CHOICES
        .iter()
        .map(|field| {
            changes
                .iter()
                .find(|change| change.field == *field)
                .map(|change| change.after.as_str())
                .or_else(|| held.value(field))
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

/// Whether the order would take the offer `changes` describe, as far as
/// the shop itself can tell: goods may still be replaced, the choices are
/// given from the first place on, none is the goods themselves or picked
/// twice, and each is a product on sale in the order's currency. Checked
/// when a proposal is prepared and again when it is approved, with what
/// the member changed. What is left to the offer itself is what only the
/// moment tells: what is on the shelf, and what AliExpress can send.
///
/// Answers with what the proposal says beside its changes: the goods the
/// offer is for, then each choice by its name and its price.
pub async fn check(
    store: &Executor,
    tenant_id: &str,
    subject_id: &str,
    held: &Subject,
    changes: &[Change],
) -> Result<Vec<(String, String)>, Refusal> {
    let Some((order, missing)) = held_goods(store, tenant_id, subject_id).await? else {
        return Err(Refusal::SubjectMissing);
    };
    if !order.may_replace() {
        return Err(Refusal::Setup(
            "the order can no longer take a replacement: it left, is being cancelled, or its supplier already has an order for it while its payment is only held"
                .to_owned(),
        ));
    }
    let keys = ended(held, changes);
    let picks: Vec<Pick> = keys.iter().map_while(|key| Pick::parse(key)).collect();
    // A place left empty before another is a gap: the offer would not hold
    // its choices where the proposal says them.
    if picks.is_empty() || picks.len() != given(&keys) {
        return Err(Refusal::Setup(
            "an offer holds one to three choices, given from the first place on".to_owned(),
        ));
    }
    let goods = Pick {
        product_id: missing.product_id.clone(),
        variant_id: missing.variant_id.clone(),
    };
    let catalog = Catalog::new(store.clone(), tenant_id);
    let mut facts = vec![(
        "In place of".to_owned(),
        format!(
            "{} × {} at {}",
            missing.quantity,
            named(&missing.name, missing.variant_label.as_deref()),
            format_money(missing.unit_cents, &order.currency)
        ),
    )];
    for (n, pick) in picks.iter().enumerate() {
        let place = nth(n + 1);
        if *pick == goods || picks[..n].contains(pick) {
            return Err(Refusal::Setup(format!(
                "the {place} choice is the goods themselves, or is picked twice"
            )));
        }
        // At the price the shopper is offered it: the order's country's,
        // where the shop prices that country apart.
        let sold = sold_there(&catalog, &pick.product_id, &order)
            .await?
            .map(|(sellable, _)| sellable)
            .filter(|sellable| sellable.currency() == Some(order.currency.as_str()))
            .and_then(|sellable| {
                ReplacementChoice::of(&sellable, pick.variant_id.as_deref(), None, None)
            });
        let Some(sold) = sold else {
            return Err(Refusal::Setup(format!(
                "the {place} choice is not a product on sale in the order's currency"
            )));
        };
        facts.push((
            field_label(CHOICES[n]).unwrap_or_default().to_owned(),
            format!(
                "{}: {}",
                named(&sold.name, sold.variant_label.as_deref()),
                format_money(sold.unit_amount_cents, &order.currency)
            ),
        ));
    }
    Ok(facts)
}

/// How many places hold a pick.
fn given(keys: &[String]) -> usize {
    keys.iter().filter(|key| !key.is_empty()).count()
}

/// Why an approved offer was not made, for the member who approved it.
fn sentence(why: &Refused) -> String {
    match why {
        Refused::NotSold(place) => format!(
            "The {} choice is no longer on sale in the shop, or not in the order's currency.",
            nth(*place)
        ),
        Refused::OutOfStock(place) => format!(
            "The shop has not enough of the {} choice left.",
            nth(*place)
        ),
        Refused::Supplier(place) => format!(
            "AliExpress cannot send the {} choice to this shopper now: no longer sold, not enough left, or no delivery to their country that can be followed.",
            nth(*place)
        ),
        Refused::Order(OrderError::NotReplaceable) => {
            "The order can no longer take a replacement: it left, is being cancelled, or its supplier already has an order for it while its payment is only held."
                .to_owned()
        }
        Refused::Order(OrderError::HoldExpiring) => {
            "The hold on the shopper's payment ends too soon for them to answer and the goods to be bought."
                .to_owned()
        }
        Refused::Order(OrderError::OrderNotFound | OrderError::LineNotFound) => {
            "The order no longer holds these goods.".to_owned()
        }
        Refused::Order(OrderError::InvalidReplacement) => {
            "An offer holds one to three other products of the shop, each once.".to_owned()
        }
        Refused::Order(err) => format!("The order refused it: {err}."),
    }
}

/// Makes the offer the approved `proposal` describes, as the member who
/// approved, at `now` (unix seconds): the shopper is mailed once it is
/// written. `held` is its subject as just read. `Err` only when the store
/// failed, or AliExpress could not be asked.
pub async fn apply(
    aliexpress: &Aliexpress,
    store: &Executor,
    tenant_id: &str,
    proposal: &ProposalState,
    held: &Subject,
    now: u64,
) -> anyhow::Result<Made> {
    let Some((order_id, goods)) = goods_of(&proposal.subject_id) else {
        return refused("The order no longer holds these goods.");
    };
    let picks: Vec<Pick> = ended(held, &proposal.changes)
        .iter()
        .filter_map(|key| Pick::parse(key))
        .collect();
    let offered = offer(
        aliexpress,
        store,
        tenant_id,
        &proposal.answered_by,
        order_id,
        &goods.product_id,
        goods.variant_id.as_deref(),
        &picks,
        now,
    )
    .await?;
    match offered {
        Ok(_) => Ok(Made::Done),
        Err(why) => refused(sentence(&why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_names_the_order_and_the_goods() {
        let plain = subject_id("o1", "p1", None);
        assert_eq!(plain, "o1:p1");
        let (order_id, goods) = goods_of(&plain).unwrap();
        assert_eq!((order_id, goods.variant_id.as_deref()), ("o1", None));
        let varied = subject_id("o1", "p1", Some("v2"));
        assert_eq!(varied, "o1:p1:v2");
        let (_, goods) = goods_of(&varied).unwrap();
        assert_eq!(
            (goods.product_id.as_str(), goods.variant_id.as_deref()),
            ("p1", Some("v2"))
        );
        assert_eq!(goods_of("o1"), None);
        assert_eq!(goods_of(":p1"), None);
        assert_eq!(goods_of("o1:"), None);
    }

    #[test]
    fn a_pick_is_kept_as_a_form_carries_it() {
        assert_eq!(normalized(" p1:v2 "), "p1:v2");
        assert_eq!(normalized("p1:"), "p1");
        assert_eq!(normalized("  "), "");
    }

    #[test]
    fn an_offer_refused_is_said_by_its_choice_and_why() {
        assert_eq!(
            sentence(&Refused::OutOfStock(2)),
            "The shop has not enough of the second choice left."
        );
        assert!(sentence(&Refused::NotSold(1)).starts_with("The first choice is no longer"));
        assert!(sentence(&Refused::Supplier(3)).starts_with("AliExpress cannot send the third"));
        assert!(sentence(&Refused::Order(OrderError::HoldExpiring)).starts_with("The hold on the"));
    }
}
