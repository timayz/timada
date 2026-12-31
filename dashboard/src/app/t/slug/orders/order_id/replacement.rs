//! `POST /t/{slug}/orders/{order_id}/replacement`, and the card of the order
//! page it answers: goods the supplier no longer has, what the shop could
//! send in their place, the offer made to the shopper and their answer
//! (#973).

use std::sync::Arc;

use serde::Deserialize;
use timada_catalog::{ReplacementCandidate, format_money};
use timada_orders::{
    Declined, OrderError, OrderMailRow, OrderState, OrderStatus, ReplacementChoice, parcel_of_mail,
};
use timada_tenancy::{PERMISSION_ORDERS_MANAGE, ShopMailKind};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, route,
    },
    view::{View, attributes, component, view},
};

use super::{order_id, order_url};
use crate::app::t::slug::orders::orders;
use crate::app::t::slug::{require_tenant, slug};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::field::{field, field_label};
use crate::components::select::select;
use crate::db::Db;
use crate::payments::Payments;
use crate::payments::settle::{CancelOutcome, settle_cancellation};
use crate::replacements::{Missing, Pick, candidates, offer, proposed};
use crate::ui::{format_time, section_card};

#[derive(Deserialize)]
pub struct ReplacementForm {
    /// `mark`, `offer`, `withdraw`, `accept`, `refund` or `drop`.
    r#do: String,
    /// The goods the supplier no longer has: `product` or
    /// `product:variant`.
    goods: String,
    #[serde(default)]
    choice_1: String,
    #[serde(default)]
    choice_2: String,
    #[serde(default)]
    choice_3: String,
    /// The choice the shopper took, for `accept`.
    #[serde(default)]
    choice: String,
}

/// What a member does about goods the supplier no longer has: says so
/// (`mark`), offers the shopper other products of the shop (`offer`), takes
/// the offer back (`withdraw`), or records the answer the shopper gave them
/// (`accept`, `refund`), or takes goods nothing is offered for out of the
/// order (`drop`). An offer is checked first where the products are sold
/// and where they are bought; an answer moves the order on as the shopper's
/// own would, and so do goods taken out.
#[route(POST)]
pub async fn replacement(cx: &Cx, Form(form): Form<ReplacementForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ORDERS_MANAGE)
        .await?;
    let order_id = order_id(cx).to_owned();
    let slug = access.tenant.slug.clone();
    let back = |error: Option<&str>, message: Option<&str>| {
        see_other(order_url(cx, &slug, &order_id, error, message))
    };
    let refused = |err: OrderError| match err.code() {
        Some(code) if !err.is_store_fault() => Ok(back(Some(code), None)),
        _ => Err(topcoat::Error::from_anyhow(err.into())),
    };
    let Some(goods) = Pick::parse(&form.goods) else {
        return Ok(back(Some("line_not_found"), None));
    };
    let variant_id = goods.variant_id.as_deref();
    let gateway = orders(&access)?;
    let actor = access.user_id.as_str();
    let now = crate::auth::now();
    match form.r#do.as_str() {
        "mark" => {
            match gateway
                .record_unfilled_line(actor, &order_id, &goods.product_id, variant_id, "", "")
                .await
            {
                Ok(()) => Ok(back(None, None)),
                Err(err) => refused(err),
            }
        }
        "offer" => {
            let picks: Vec<Pick> = [&form.choice_1, &form.choice_2, &form.choice_3]
                .into_iter()
                .filter_map(|key| Pick::parse(key))
                .collect();
            let offered = offer(
                context::<Arc<crate::aliexpress::Aliexpress>>(cx),
                access.executor()?,
                access.tenant_id(),
                actor,
                &order_id,
                &goods.product_id,
                variant_id,
                &picks,
                now,
            )
            .await
            .map_err(topcoat::Error::from_anyhow)?;
            match offered {
                Ok(_) => Ok(back(None, Some("Offered to the shopper."))),
                Err(crate::replacements::Refused::Order(err)) => refused(err),
                Err(other) => Ok(back(other.code(), None)),
            }
        }
        "withdraw" => {
            match gateway
                .withdraw_replacement(actor, &order_id, &goods.product_id, variant_id)
                .await
            {
                Ok(()) => Ok(back(None, Some("The offer is taken back."))),
                Err(err) => refused(err),
            }
        }
        "accept" => {
            let Some(choice) = Pick::parse(&form.choice) else {
                return Ok(back(Some("no_replacement_offered"), None));
            };
            match crate::replacements::take(
                access.executor()?,
                access.tenant_id(),
                actor,
                &order_id,
                &goods.product_id,
                variant_id,
                &choice,
                now,
            )
            .await
            {
                Ok(()) => Ok(back(
                    None,
                    Some("Replaced: the order now holds what the shopper chose."),
                )),
                Err(err) => refused(err),
            }
        }
        "refund" | "drop" => {
            let settled = if form.r#do == "drop" {
                gateway
                    .refund_missing(actor, &order_id, &goods.product_id, variant_id)
                    .await
            } else {
                gateway
                    .decline_replacement(actor, &order_id, &goods.product_id, variant_id, now)
                    .await
            };
            let declined = match settled {
                Ok(declined) => declined,
                Err(err) => return refused(err),
            };
            let path = match declined {
                Declined::Dropped => {
                    return Ok(back(
                        None,
                        Some(
                            "Taken out of the order: nothing of it is taken, or, the money being taken already, what it was charged is refunded.",
                        ),
                    ));
                }
                Declined::Cancelling(path) => path,
            };
            // All the order held: cancelled, its hold given back now, or
            // its money refunded when it was taken already.
            let payments = context::<Arc<Payments>>(cx);
            let Some(account) = payments
                .account_of(&access.tenant)
                .map_err(topcoat::Error::from_anyhow)?
            else {
                return Ok(back(Some("payments_unavailable"), None));
            };
            let settled = settle_cancellation(payments, &account, &gateway, &order_id)
                .await
                .map_err(topcoat::Error::from_anyhow)?;
            Ok(match settled {
                CancelOutcome::Cancelled | CancelOutcome::Nothing => {
                    back(None, Some(super::cancel::cancelled_notice(&path)))
                }
                CancelOutcome::Unanswered(reason) => {
                    tracing::warn!(tenant = %slug, %order_id, %reason, "an order's cancellation is not settled with Stripe yet");
                    back(Some("refund_failed"), None)
                }
            })
        }
        _ => Ok(back(Some("invalid_replacement"), None)),
    }
}

/// One of the order's goods the supplier no longer has, ready to render.
pub struct MissingRow {
    key: String,
    title: String,
    reason: String,
    /// The offer standing, when one does.
    offer: Option<OfferRow>,
    /// What could be offered: each candidate's key and wording.
    candidates: Vec<(String, String)>,
    /// The keys picked first, one per select.
    picked: [String; 3],
}

struct OfferRow {
    offered_at: u64,
    answer_before: u64,
    /// Where the mail that tells the shopper of it stands: when it went,
    /// or why it has not.
    mailed_at: Option<i64>,
    mail: String,
    /// Each choice's key and wording.
    choices: Vec<(String, String)>,
}

/// How goods the supplier no longer had were settled.
struct AnswerRow {
    /// Something is sent in their place.
    accepted: bool,
    said: String,
    answered_at: u64,
    /// For goods that left an order going on without the shopper taking
    /// them out themselves on the shop, where the mail that tells them
    /// stands: when it went, and otherwise why it has not.
    told: Option<(Option<i64>, String)>,
}

/// What the card shows of an order.
pub struct ReplacementCard {
    missing: Vec<MissingRow>,
    /// The answers given so far.
    answers: Vec<AnswerRow>,
    /// The order's other goods, which a member may say are missing: key
    /// and wording.
    others: Vec<(String, String)>,
    /// Goods may still be replaced.
    open: bool,
    /// The order's money was taken: what the shopper is owed back is
    /// refunded, and an offer nobody answers refunds the goods alone.
    paid: bool,
    /// What was asked of AliExpress for the replacements taken since the
    /// order was placed there, one wording each.
    purchases: Vec<String>,
    /// A replacement taken waits to be placed on AliExpress.
    to_place: bool,
    can_manage: bool,
    /// The member may place an order on AliExpress (`aliexpress:manage`,
    /// which the form that places asks).
    can_place: bool,
}

/// What the forward that buys a replacement came to on AliExpress, for the
/// merchant: placed there and still to pay, as the order's own card says it
/// (#1124), bought once AliExpress has its money, or why it was not placed.
pub(super) fn purchase_words(forward: &timada_aliexpress::ForwardState) -> String {
    use timada_aliexpress::ForwardStatus;
    let numbers = forward
        .ae_orders
        .iter()
        .map(|ae_order| ae_order.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    match forward.status {
        ForwardStatus::Placed | ForwardStatus::Done => match super::pay_note(forward) {
            Some(pay) => format!("Replacement placed on AliExpress: order {numbers}. {pay}"),
            None => format!("Replacement bought on AliExpress: order {numbers}."),
        },
        ForwardStatus::Failed => format!(
            "Replacement not placed on AliExpress: {}",
            forward.last_error.as_deref().unwrap_or("it failed.")
        ),
        ForwardStatus::Requested | ForwardStatus::Started => {
            "Replacement being placed on AliExpress.".to_owned()
        }
    }
}

/// `Name · Label`.
fn named(name: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{name} · {label}"),
        None => name.to_owned(),
    }
}

/// A product that could be sent, with what it means for the shopper's
/// money: `Cup · Blue, 10.00 € (2.50 € less each)`.
fn priced(
    name: &str,
    label: Option<&str>,
    amount_cents: u64,
    paid_cents: u64,
    currency: &str,
) -> String {
    let money = |cents: u64| format_money(cents, currency);
    let against = match amount_cents.cmp(&paid_cents) {
        std::cmp::Ordering::Less => format!("{} less each", money(paid_cents - amount_cents)),
        std::cmp::Ordering::Equal => "the same price".to_owned(),
        std::cmp::Ordering::Greater => format!(
            "sent at the {} paid, {} each is the shop's",
            money(paid_cents),
            money(amount_cents - paid_cents)
        ),
    };
    format!(
        "{}, {} ({against})",
        named(name, label),
        money(amount_cents)
    )
}

impl ReplacementCard {
    /// The card of `order`, or `None` when it has nothing to show: no goods
    /// said missing, no answer given, and nothing left to replace.
    /// `on_aliexpress`: the order itself was placed there.
    pub async fn of(
        db: &Db,
        tenant_id: &str,
        order: &OrderState,
        on_aliexpress: bool,
        (can_manage, can_place): (bool, bool),
        sent: &[OrderMailRow],
    ) -> anyhow::Result<Option<Self>> {
        let open = order.may_replace();
        if order.unfilled.is_empty() && order.replacements.is_empty() && !open {
            return Ok(None);
        }
        let currency = order.currency.as_str();
        let mut missing = Vec::new();
        for goods in Missing::all(order) {
            let variant_id = goods.variant_id.as_deref();
            let offer = order
                .replacement_offer(&goods.product_id, variant_id)
                .map(|offer| {
                    // The offer's mail is named by the moment it was made.
                    let made_at = offer.offered_at.to_string();
                    let mail = sent.iter().find(|mail| {
                        parcel_of_mail(&mail.mail)
                            == (ShopMailKind::OrderReplacement.key(), Some(made_at.as_str()))
                    });
                    (offer, mail)
                })
                .map(|(offer, mail)| OfferRow {
                    offered_at: offer.offered_at,
                    answer_before: offer.answer_before,
                    mailed_at: mail.and_then(|mail| mail.sent_at),
                    mail: super::order_mail_words(mail),
                    choices: offer
                        .choices
                        .iter()
                        .map(|choice: &ReplacementChoice| {
                            (
                                Pick::key(&choice.product_id, choice.variant_id.as_deref()),
                                priced(
                                    &choice.name,
                                    choice.variant_label.as_deref(),
                                    choice.unit_amount_cents,
                                    goods.unit_cents,
                                    currency,
                                ),
                            )
                        })
                        .collect(),
                });
            // Looked for only while one can still be offered.
            let found: Vec<ReplacementCandidate> = if open && offer.is_none() {
                candidates(db, tenant_id, order, &goods).await?
            } else {
                Vec::new()
            };
            let mut picked: [String; 3] = Default::default();
            for (slot, candidate) in picked.iter_mut().zip(proposed(&found)) {
                *slot = Pick::key(&candidate.product_id, candidate.variant_id.as_deref());
            }
            missing.push(MissingRow {
                key: Pick::key(&goods.product_id, variant_id),
                title: format!(
                    "{} × {}",
                    named(&goods.name, goods.variant_label.as_deref()),
                    goods.quantity
                ),
                reason: if goods.reason.is_empty() {
                    "Said missing by a member.".to_owned()
                } else {
                    goods.reason.clone()
                },
                offer,
                candidates: found
                    .iter()
                    .map(|candidate| {
                        (
                            Pick::key(&candidate.product_id, candidate.variant_id.as_deref()),
                            priced(
                                &candidate.name,
                                candidate.variant_label.as_deref(),
                                candidate.amount_cents,
                                goods.unit_cents,
                                currency,
                            ),
                        )
                    })
                    .collect(),
                picked,
            });
        }
        let answers = order
            .replacements
            .iter()
            .map(|answer| {
                let goods = format!(
                    "{} × {}",
                    named(&answer.name, answer.variant_label.as_deref()),
                    answer.quantity
                );
                let who = if answer.by_shopper {
                    "the shopper"
                } else {
                    "a member, for the shopper"
                };
                let worth = |cents: u64| {
                    if answer.paid {
                        format!("{} refunded", format_money(cents, currency))
                    } else {
                        format!("the order is worth {} less", format_money(cents, currency))
                    }
                };
                // Settled by the dashboard once the time to answer was over.
                let unanswered = answer.accepted.is_none()
                    && answer.answered_by == crate::payments::DASHBOARD_ACTOR;
                // Taken out by a member with nothing ever offered for them.
                let never_offered = answer.accepted.is_none()
                    && !answer.by_shopper
                    && !unanswered
                    && !order.offered.iter().any(|offered| {
                        offered.product_id == answer.product_id
                            && offered.variant_id == answer.variant_id
                    });
                let said = match &answer.accepted {
                    Some(taken) => {
                        let mut said = format!(
                            "{goods}: replaced by {}, chosen by {who}",
                            named(&taken.name, taken.variant_label.as_deref())
                        );
                        if answer.back_cents > 0 {
                            said.push_str(&format!("; {}", worth(answer.back_cents)));
                        }
                        said
                    }
                    None if unanswered && answer.back_cents > 0 => format!(
                        "{goods}: nobody answered in time; {}",
                        worth(answer.back_cents)
                    ),
                    None if unanswered => {
                        format!("{goods}: nobody answered in time, and the order was cancelled")
                    }
                    None if never_offered && answer.back_cents > 0 => format!(
                        "{goods}: taken out of the order by a member, nothing being offered in their place; {}",
                        worth(answer.back_cents)
                    ),
                    None if never_offered => format!(
                        "{goods}: taken out by a member, nothing being offered in their place, and the order was cancelled"
                    ),
                    None if answer.back_cents > 0 => format!(
                        "{goods}: {who} took the money back; {}",
                        worth(answer.back_cents)
                    ),
                    None => {
                        format!("{goods}: {who} took the money back, and the order was cancelled")
                    }
                };
                // The mail that tells the shopper of goods they did not take
                // out themselves is named by the version they left at; an
                // order cancelled whole has its cancellation's mail instead.
                let told = (answer.accepted.is_none()
                    && !answer.by_shopper
                    && order.pending_cancellation.is_none()
                    && order.status != OrderStatus::Cancelled)
                    .then(|| {
                        let version = answer.version.to_string();
                        let mail = sent.iter().find(|mail| {
                            parcel_of_mail(&mail.mail)
                                == (
                                    ShopMailKind::OrderGoodsRemoved.key(),
                                    Some(version.as_str()),
                                )
                        });
                        (
                            mail.and_then(|mail| mail.sent_at),
                            super::order_mail_words(mail),
                        )
                    });
                AnswerRow {
                    accepted: answer.accepted.is_some(),
                    said,
                    answered_at: answer.answered_at,
                    told,
                }
            })
            .collect();
        // The goods nobody said were missing, once each.
        let mut others: Vec<(String, String)> = Vec::new();
        if open {
            for line in &order.lines {
                let key = Pick::key(&line.product_id, line.variant_id.as_deref());
                let known = order.unfilled.iter().any(|missing| {
                    missing.product_id == line.product_id && missing.variant_id == line.variant_id
                });
                if !known && !others.iter().any(|(other, _)| *other == key) {
                    others.push((key, named(&line.name, line.variant_label.as_deref())));
                }
            }
        }
        if missing.is_empty() && order.replacements.is_empty() && !can_manage {
            return Ok(None);
        }
        // What the replacements taken once the order was placed came to on
        // AliExpress, each bought by a forward of its own.
        let bought =
            timada_aliexpress::replacement_forwards_of_order(db, tenant_id, &order.id).await?;
        let purchases: Vec<String> = bought.iter().map(purchase_words).collect();
        // Those alone: what the shopper took before the order was placed
        // was bought with it.
        let taken = order
            .replacements
            .iter()
            .filter(|answer| order.answered_since_ordered(answer) && answer.accepted.is_some())
            .count();
        let placed = bought
            .iter()
            .filter(|forward| forward.status != timada_aliexpress::ForwardStatus::Failed)
            .count();
        Ok(Some(Self {
            missing,
            answers,
            others,
            open,
            paid: order.is_paid(),
            purchases,
            to_place: on_aliexpress
                && order.replaces_paid()
                && order.replacement_offers.is_empty()
                && taken > placed,
            can_manage,
            can_place,
        }))
    }
}

/// What a member presses to take goods nothing is offered for out of the
/// order, with what it does to the shopper's money.
#[component]
async fn drop_form(cx: &Cx, action: &str, goods: &str, paid: bool) -> Result<impl View> {
    Ok(view! {
        <form method="post" action=(action) class="flex flex-col gap-2" data-replacement-drop="">
            <input type="hidden" name="do" value="drop">
            <input type="hidden" name="goods" value=(goods)>
            <p class="text-sm text-muted-foreground">
                if paid {
                    "Or offer nothing: these goods leave the order and what they were charged is refunded. When they are all it holds, the order is cancelled and refunded whole."
                } else {
                    "Or offer nothing: these goods leave the order and nothing is taken for them. When they are all it holds, the order is cancelled and the hold on the payment given back."
                }
            </p>
            <div>
                button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Take out of the order")
            </div>
        </form>
    })
}

/// The card: each of the goods the supplier no longer has with what is
/// offered in their place, or what could be, then the answers given.
#[component]
pub async fn replacement_card(
    cx: &Cx,
    card: &ReplacementCard,
    slug: &str,
    order_id: &str,
) -> Result<impl View> {
    let action =
        href!(replacement, slug: slug.to_owned(), order_id: order_id.to_owned()).resolve(cx);
    let describe = if card.missing.is_empty() && card.answers.is_empty() {
        "When a supplier no longer has one of the order's goods, the shopper is offered up to three other products of the shop in its place, or their money back for it."
    } else if card.paid {
        "Goods the supplier will not send: the shopper is offered up to three other products of the shop in their place, or their money back for them. The money is taken already: a cheaper product has its difference refunded, a dearer one is sent at the price they paid, and the documents issued say what was sent."
    } else {
        "Goods the supplier no longer has: the shopper is offered up to three other products of the shop in their place, or their money back for them. A cheaper product costs them that much less, a dearer one is sent at the price they paid."
    };
    let place =
        href!(super::aliexpress::forward, slug: slug.to_owned(), order_id: order_id.to_owned())
            .resolve(cx);
    Ok(view! {
        section_card(
            title: Some("Replacements"),
            description: Some(describe),
            attrs: attributes! { data-order-replacements="" },
            <div class="flex flex-col gap-6">
                for row in &card.missing {
                    <div class="flex flex-col gap-3" data-replacement-missing=(&row.title)>
                        <div>
                            <h3 class="text-sm font-medium">(&row.title)</h3>
                            <p class="text-sm text-muted-foreground" data-replacement-reason="">(&row.reason)</p>
                        </div>
                        if let Some(offer) = &row.offer {
                            <p class="text-sm" data-replacement-offered="">
                                "Offered to the shopper " <time datetime=(offer.offered_at)>(format_time(offer.offered_at))</time>
                                ", who answers before " <time datetime=(offer.answer_before)>(format_time(offer.answer_before))</time>
                                if card.paid {
                                    ": past that, these goods are refunded and the rest of the order goes on. Nothing is bought in their place meanwhile."
                                } else {
                                    ": past that, the order is cancelled and the hold on their payment given back, as nothing could be bought in time. Nothing is placed with the supplier and nothing taken meanwhile."
                                }
                            </p>
                            <p class="text-sm text-muted-foreground" data-replacement-mail=(if offer.mailed_at.is_some() { "sent" } else { "waiting" })>
                                "The mail that tells them: "
                                if let Some(at) = offer.mailed_at {
                                    "mailed " <time datetime=(at)>(format_time(at.max(0) as u64))</time> "."
                                } else {
                                    (&offer.mail)
                                }
                                " They choose on their order's page in the shop; record their answer here when they give it to you."
                            </p>
                            <ul class="flex flex-col gap-2 text-sm">
                                for (key, wording) in &offer.choices {
                                    <li class="flex flex-wrap items-center justify-between gap-3" data-replacement-choice=(key)>
                                        <span>(wording)</span>
                                        if card.can_manage {
                                            <form method="post" action=(action.clone())>
                                                <input type="hidden" name="do" value="accept">
                                                <input type="hidden" name="goods" value=(&row.key)>
                                                <input type="hidden" name="choice" value=(key)>
                                                button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "The shopper takes this one")
                                            </form>
                                        }
                                    </li>
                                }
                            </ul>
                            if card.can_manage {
                                <div class="flex flex-wrap gap-3">
                                    <form method="post" action=(action.clone())>
                                        <input type="hidden" name="do" value="refund">
                                        <input type="hidden" name="goods" value=(&row.key)>
                                        button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "The shopper takes their money back")
                                    </form>
                                    <form method="post" action=(action.clone())>
                                        <input type="hidden" name="do" value="withdraw">
                                        <input type="hidden" name="goods" value=(&row.key)>
                                        button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Take the offer back")
                                    </form>
                                </div>
                            }
                        } else if !card.open {
                            <p class="text-sm text-muted-foreground">"Nothing more is offered for it: the order left, is being cancelled, or the supplier may still hold it with the money only held."</p>
                        } else if row.candidates.is_empty() {
                            <p class="text-sm text-muted-foreground" data-replacement-none="">"Nothing else on sale in its categories is in stock and priced in the order's currency: nothing to offer in its place."</p>
                            if card.can_manage {
                                drop_form(action: &action, goods: &row.key, paid: card.paid)
                            }
                        } else if card.can_manage {
                            <form method="post" action=(action.clone()) class="flex flex-col gap-4" data-replacement-offer="">
                                <input type="hidden" name="do" value="offer">
                                <input type="hidden" name="goods" value=(&row.key)>
                                <div class="grid gap-4 md:grid-cols-3">
                                    for (n, picked) in row.picked.iter().enumerate() {
                                        field(
                                            field_label(attrs: attributes! { for=(format!("replacement-{}-{}", row.key, n + 1)) }, (match n { 0 => "First choice", 1 => "Second choice", _ => "Third choice" }))
                                            select(
                                                attrs: attributes! { id=(format!("replacement-{}-{}", row.key, n + 1)) name=(format!("choice_{}", n + 1)) },
                                                <option value="">"None"</option>
                                                for (key, wording) in &row.candidates {
                                                    if key == picked {
                                                        <option value=(key) selected="">(wording)</option>
                                                    } else {
                                                        <option value=(key)>(wording)</option>
                                                    }
                                                }
                                            )
                                        )
                                    }
                                </div>
                                <p class="text-sm text-muted-foreground">"From the same categories, the nearest in price first, with enough in stock as last counted. Each one is checked again before it is offered: on sale in the shop, and, when it is bought on AliExpress, still sold there with a delivery to the order's country."</p>
                                <div>
                                    button(attrs: attributes! { type="submit" }, "Offer to the shopper")
                                </div>
                            </form>
                            drop_form(action: &action, goods: &row.key, paid: card.paid)
                        } else {
                            <ul class="list-disc pl-5 text-sm">
                                for (_, wording) in row.candidates.iter().take(3) {
                                    <li>(wording)</li>
                                }
                            </ul>
                        }
                    </div>
                }
                if !card.answers.is_empty() {
                    <ul class="flex flex-col gap-1 text-sm" data-replacement-answers="">
                        for answer in &card.answers {
                            <li data-replacement-answer=(if answer.accepted { "accepted" } else { "refunded" })>
                                (&answer.said) " · " <time datetime=(answer.answered_at)>(format_time(answer.answered_at))</time>
                                if let Some((mailed_at, mail)) = &answer.told {
                                    <span class="text-muted-foreground" data-replacement-told=(if mailed_at.is_some() { "sent" } else { "waiting" })>
                                        " · The mail that tells the shopper: "
                                        if let Some(at) = mailed_at {
                                            "mailed " <time datetime=(*at)>(format_time((*at).max(0) as u64))</time> "."
                                        } else {
                                            (mail)
                                        }
                                    </span>
                                }
                            </li>
                        }
                    </ul>
                }
                if !card.purchases.is_empty() {
                    <ul class="flex flex-col gap-1 text-sm text-muted-foreground" data-replacement-purchases="">
                        for purchase in &card.purchases {
                            <li>(purchase)</li>
                        }
                    </ul>
                }
                if card.to_place && card.can_place {
                    <form method="post" action=(place.clone()) data-replacement-place="">
                        <input type="hidden" name="replacements" value="1">
                        button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Place the replacements on AliExpress")
                    </form>
                } else if card.to_place {
                    <p class="text-sm text-muted-foreground" data-replacement-place-waits="">
                        "A replacement taken waits to be placed on AliExpress: a member who manages the AliExpress connection places it from here."
                    </p>
                }
                if card.can_manage && !card.others.is_empty() {
                    <details class="text-sm" data-replacement-mark="">
                        <summary class="cursor-pointer text-muted-foreground">"The supplier no longer has another of these goods"</summary>
                        <form method="post" action=(action.clone()) class="mt-3 flex flex-wrap items-end gap-3">
                            <input type="hidden" name="do" value="mark">
                            field(
                                field_label(attrs: attributes! { for="replacement-goods" }, "Goods")
                                select(
                                    attrs: attributes! { id="replacement-goods" name="goods" },
                                    for (key, wording) in &card.others {
                                        <option value=(key)>(wording)</option>
                                    }
                                )
                            )
                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Find replacements")
                        </form>
                    </details>
                }
            </div>
        )
    })
}

#[cfg(test)]
mod tests {
    use timada_aliexpress::{AeOrderState, ForwardState, ForwardStatus};

    use super::purchase_words;

    fn placed(ae_status: &str, pay_requested: bool) -> ForwardState {
        ForwardState {
            status: ForwardStatus::Placed,
            pay_requested,
            ae_orders: vec![AeOrderState {
                id: "8100000000000007".to_owned(),
                status: ae_status.to_owned(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// Placed is not bought: until AliExpress has its money, the line says
    /// what is left to do, as the order's own card does (#1124).
    #[test]
    fn a_replacement_placed_says_it_is_still_to_pay() {
        assert_eq!(
            purchase_words(&placed("", false)),
            "Replacement placed on AliExpress: order 8100000000000007. Pay it in AliExpress."
        );
        assert_eq!(
            purchase_words(&placed("PLACE_ORDER_SUCCESS", true)),
            "Replacement placed on AliExpress: order 8100000000000007. AliExpress was asked to pay it with the account's saved payment method; if it could not, pay it in AliExpress."
        );
        assert_eq!(
            purchase_words(&placed("WAIT_SELLER_SEND_GOODS", false)),
            "Replacement bought on AliExpress: order 8100000000000007."
        );
        let done = ForwardState {
            status: ForwardStatus::Done,
            ..placed("FINISH", false)
        };
        assert_eq!(
            purchase_words(&done),
            "Replacement bought on AliExpress: order 8100000000000007."
        );
    }

    #[test]
    fn a_replacement_not_placed_says_why() {
        let failed = ForwardState {
            status: ForwardStatus::Failed,
            last_error: Some(
                "AliExpress did not answer; it is placed again in a while.".to_owned(),
            ),
            ..Default::default()
        };
        assert_eq!(
            purchase_words(&failed),
            "Replacement not placed on AliExpress: AliExpress did not answer; it is placed again in a while."
        );
    }
}
