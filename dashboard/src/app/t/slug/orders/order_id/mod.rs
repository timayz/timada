//! `/t/{slug}/orders/{order_id}`: one order, with where its money stands and
//! what the merchant does next: take the payment, mark it fulfilled, cancel
//! it, or say the money came in outside timada once the hold lapsed, how
//! its AliExpress items were placed there, and what the shopper is offered
//! in place of goods the supplier no longer has.
//!
//! The page reads the order from its own stream ([`shown_order`]), as the
//! actions do and every command does. What is around it comes from the read
//! models (its cart's refused returns, its mails, its review request, its
//! AliExpress forward) and the parcels as this node last recorded them,
//! which trail an action by a moment; the page follows them and shows the
//! action once they have it.

pub mod aliexpress;
pub mod another_refund;
pub mod bought_by_hand;
pub mod cancel;
pub mod capture;
pub mod costs;
pub mod fulfil;
pub mod invoice;
pub mod not_bought_by_hand;
pub mod not_on_aliexpress;
pub mod paid_back;
pub mod parcels;
pub mod replacement;
pub mod settle_outside;

use std::sync::Arc;

use costs::order_costs;
use replacement::{ReplacementCard, replacement_card};
use timada_aliexpress::forward_of_order;
use timada_aliexpress::{ForwardState, ForwardStatus};
use timada_catalog::format_money;
use timada_core::MailStatus;
use timada_invoicing::documents_of_order;
use timada_orders::{
    MAX_NOTE_LEN, MAX_REASON_LEN, MAX_TRACKING_LEN, MAX_TRACKING_URL_LEN, OrderError, OrderMailRow,
    OrderState, OrderStatus, ParcelStatus, RefundStanding, SupplierOrder, Unsent,
    cart_failed_returns, cart_refused_returns, order_mails, order_state, parcel_of_mail,
};
use timada_reviews::review_request_mailed_at;
use timada_tenancy::{
    PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_ORDERS_MANAGE, PERMISSION_ORDERS_READ, ShopMailKind,
};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{
        error::{SeeOther, not_found, see_other},
        href, module_param, page, query_params,
    },
    view::{View, attributes, class, view},
};

use super::{order_tone, orders};
use crate::app::auth::Flash;
use crate::app::t::slug::{TenantAccess, TenantNav, require_tenant, slug};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button, button_variants};
use crate::components::card::{card, card_content, card_header};
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::table::{
    table, table_body, table_cell, table_footer, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::ui::{
    LINK, Shell, document, fact, facts, format_time, icons, notice, page_header, section_card,
    status_badge,
};

module_param!(pub order_id);

#[topcoat::router::query_params(error = bad_request)]
struct OrderQuery {
    error: Option<String>,
    message: Option<String>,
}

pub fn order_url(
    cx: &Cx,
    slug: &str,
    order_id: &str,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(index, slug: slug.to_owned(), order_id: order_id.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// The order named in the URL, as its own stream has it: what the page
/// shows, and what an action decides from ([`act`]).
///
/// Not as the read model has it, which trails the store by a second and
/// by a different moment on each node: a merchant who saw the order paid
/// in the list, answered by one node, would open it on another and be
/// shown the hold still, with the buttons of an order not paid (#855); and
/// an order placed a moment ago would not be found at all (#838). The row
/// is the stream's state whole, so the page is the same either way. A
/// suspended shop, which has no store, is shown the orders the read model
/// has.
async fn shown_order(cx: &Cx, access: &TenantAccess) -> Result<OrderState> {
    let id = order_id(cx);
    let shown = match orders(access) {
        Ok(orders) => orders.load_order(id).await,
        Err(_) => order_state(context::<Db>(cx), access.tenant_id(), id).await,
    };
    shown
        .map_err(topcoat::Error::from_anyhow)?
        .ok_or_else(|| not_found().into())
}

/// What every action on an order shares: the member may manage orders, and
/// the outcome goes back to the order page.
pub(crate) async fn act<F>(cx: &Cx, message: &'static str, run: F) -> Result<SeeOther>
where
    F: AsyncFnOnce(
        &timada_orders::Command<crate::cluster::Executor>,
        &str,
        &str,
    ) -> std::result::Result<(), OrderError>,
{
    act_with(cx, PERMISSION_ORDERS_MANAGE, message, run).await
}

/// [`act`] for an action that asks another permission than managing the
/// orders: what is said of the order at AliExpress is for who manages
/// AliExpress.
pub(crate) async fn act_with<F>(
    cx: &Cx,
    permission: &str,
    message: &'static str,
    run: F,
) -> Result<SeeOther>
where
    F: AsyncFnOnce(
        &timada_orders::Command<crate::cluster::Executor>,
        &str,
        &str,
    ) -> std::result::Result<(), OrderError>,
{
    let access = require_tenant(cx).await?;
    access.require_permission(cx, permission).await?;
    let order_id = order_id(cx).to_owned();
    let slug = access.tenant.slug.clone();
    let gateway = orders(&access)?;
    match run(&gateway, &access.user_id, &order_id).await {
        Ok(()) => Ok(see_other(order_url(
            cx,
            &slug,
            &order_id,
            None,
            Some(message),
        ))),
        Err(err) => match err.code() {
            Some(code) => Ok(see_other(order_url(cx, &slug, &order_id, Some(code), None))),
            None => Err(topcoat::Error::from_anyhow(err.into())),
        },
    }
}

/// A line of the order, ready to render.
struct LineRow {
    name: String,
    variant: Option<String>,
    sku: Option<String>,
    quantity: u32,
    unit: String,
    amount: String,
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ORDERS_READ)
        .await?;
    let can_manage = access.can(cx, PERMISSION_ORDERS_MANAGE).await?;
    let query = query_params::<OrderQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let db = context::<Db>(cx);
    let order = shown_order(cx, &access).await?;
    // Another payment of its cart that Stripe would not give back, for
    // good: the merchant settles it in Stripe.
    let not_given_back = cart_refused_returns(db, access.tenant_id(), &order.cart_id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // Another payment of its cart that was given back and never arrived,
    // its refund having failed at Stripe: owed to the shopper another way.
    let never_arrived: Vec<(String, String, String, Option<String>)> =
        cart_failed_returns(db, access.tenant_id(), &order.cart_id)
            .await
            .map_err(topcoat::Error::from_anyhow)?
            .into_iter()
            .map(|owed| {
                (
                    owed.payment_id,
                    owed.refund_id,
                    format_money(owed.amount_cents.max(0) as u64, &owed.currency),
                    owed.reason,
                )
            })
            .collect();
    // The invoicing read model: issued a moment after the payment (or the
    // refund), they show once the read model has them (a moment later).
    let documents = documents_of_order(db, access.tenant_id(), &order.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // What its invoice says of the United Kingdom's VAT, when the goods
    // went there: charged, or plainly why not.
    let uk_vat_note = match documents.iter().find(|doc| !doc.is_credit_note()) {
        Some(invoice) if matches!(invoice.regime.as_str(), "uk_vat" | "export") => {
            let registered = crate::margins::tax_profile(
                context::<crate::cluster::Executor>(cx),
                &access.tenant,
            )
            .await
            .map_err(topcoat::Error::from_anyhow)?
            .uk_vat_registered;
            crate::app::t::slug::invoices::uk_vat_note(
                &invoice.regime,
                &invoice.tax_country,
                registered,
            )
        }
        _ => None,
    };
    // What its invoice says of goods sent from outside the EU: under the
    // Import One-Stop Shop, or taxed at import.
    let imports_note = match documents.iter().find(|doc| !doc.is_credit_note()) {
        Some(invoice) => timada_invoicing::imported_part(db, access.tenant_id(), &invoice.id)
            .await
            .map_err(topcoat::Error::from_anyhow)?
            .and_then(|part| {
                crate::app::t::slug::invoices::imports_note(&part.regime, &part.country, part.alone)
            }),
        None => None,
    };
    // Where each mail to the shopper about it stands, by kind.
    let sent = order_mails(db, access.tenant_id(), &order.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let mut mails: Vec<(&str, &str, Option<OrderMailRow>)> = Vec::new();
    for (kind, term, shown) in [
        (ShopMailKind::OrderConfirmation, "Confirmation", true),
        (
            ShopMailKind::OrderPaid,
            "Payment mail",
            order.is_paid() && order.settled_outside.is_none(),
        ),
        (
            ShopMailKind::OrderShipped,
            "Shipping mail",
            order.status == OrderStatus::Fulfilled,
        ),
        (
            ShopMailKind::OrderCancelled,
            "Cancellation mail",
            order.status == OrderStatus::Cancelled,
        ),
    ] {
        if !shown {
            continue;
        }
        let mail = sent.iter().find(|mail| mail.mail == kind.key()).cloned();
        mails.push((kind.key(), term, mail));
    }
    // Where its parcels are, as the shopper's order page tells it: read from
    // this node's file, as the read models above are, news recorded a moment
    // ago on another node showing at the next look.
    let parcels = if order.status == OrderStatus::Fulfilled {
        let reads = context::<crate::cluster::LocalReads>(cx);
        timada_orders::Command::new(reads.0.clone(), access.tenant_id())
            .load_shipment(&order.id)
            .await
            .map_err(topcoat::Error::from_anyhow)?
            .map(|shipment| shipment.parcels)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // Each parcel with news, under its number: how far it is, who carries
    // it, when it should arrive and when the news came.
    let parcels: Vec<_> = parcels
        .into_iter()
        .filter(|parcel| !parcel.steps.is_empty())
        .map(|parcel| {
            let title = format!("Parcel {}", parcel.number);
            let mut told = format!("{}.", parcel_status(parcel.status()));
            if !parcel.carrier.is_empty() {
                told.push_str(&format!(" Carried by {}.", parcel.carrier));
            }
            if let Some(expected_at) = parcel.expected_at {
                told.push_str(&format!(
                    " Expected {}.",
                    timada_core::civil::format_date(expected_at)
                ));
            }
            told.push_str(&format!(
                " What its carrier said, latest first. The shopper's order page tells the same steps{}, without the carrier's name. Last news {}.",
                if parcel.language.is_empty() {
                    String::new()
                } else {
                    format!(" in the language they ordered in ({})", parcel.language)
                },
                format_time(parcel.updated_at)
            ));
            let steps: Vec<_> = parcel
                .steps
                .iter()
                .rev()
                .map(|step| {
                    let said = if step.description.is_empty() {
                        step.name.clone()
                    } else {
                        step.description.clone()
                    };
                    (step.at, ParcelStatus::of_step(step), said)
                })
                .collect();
            // The mails that told the shopper of it, as they went.
            let mailed: Vec<(ShopMailKind, OrderMailRow)> = sent
                .iter()
                .filter_map(|mail| {
                    let (key, number) = parcel_of_mail(&mail.mail);
                    (number == Some(parcel.number.as_str()))
                        .then(|| ShopMailKind::from_key(key))
                        .flatten()
                        .map(|kind| (kind, mail.clone()))
                })
                .collect();
            (parcel, title, told, steps, mailed)
        })
        .collect();
    let review_request = review_request_mailed_at(db, access.tenant_id(), &order.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .map(|at| at.max(0) as u64);
    let forward = forward_of_order(db, access.tenant_id(), &order.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let connected = context::<Arc<crate::aliexpress::Aliexpress>>(cx)
        .connected(context::<crate::cluster::Executor>(cx), &access.tenant)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // Whether any line is an AliExpress item, for a shop connected to it:
    // the same plan the forwarder makes, from the read model's rows (the
    // combinations each variant was imported from are in them). The forward
    // itself plans from the items' own streams.
    let supplied = !timada_aliexpress::forward_plan_shown(db, access.tenant_id(), &order.lines)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .items
        .is_empty();
    let manages_aliexpress = access.can(cx, PERMISSION_ALIEXPRESS_MANAGE).await?;
    let open = matches!(order.status, OrderStatus::Authorized | OrderStatus::Paid);
    let can_forward =
        connected && open && order.pending_cancellation.is_none() && manages_aliexpress;
    // Shown for an order AliExpress sells goods of, connected or not: a
    // member who bought them there by hand says so here (#1249).
    let mut ae = (supplied || forward.is_some() || order.bought_by_hand.is_some())
        .then(|| AliexpressCard::of(forward.as_ref(), &order, can_forward, crate::auth::now()));
    if let (Some(ae), Some(forward)) = (ae.as_mut(), forward.as_ref()) {
        ae.against = bill_against(forward, &order);
    }
    // Goods a member bought on AliExpress themselves: who said so, and
    // whether it may be said, or taken back, now.
    let by_hand = match &order.bought_by_hand {
        Some(said) => {
            let names = crate::auth::user_labels(cx, std::slice::from_ref(&said.by)).await?;
            Some((
                names.get(&said.by).cloned(),
                said.at,
                said.supplier_order_id.clone(),
                said.note.clone(),
            ))
        }
        None => None,
    };
    let placing = forward
        .as_ref()
        .is_some_and(|forward| !matches!(forward.status, ForwardStatus::Failed));
    let may_say_by_hand = manages_aliexpress
        && by_hand.is_none()
        && !placing
        && order.may_say_bought_by_hand().is_ok();
    let may_take_back_by_hand = manages_aliexpress && by_hand.is_some() && open;
    if let (Some(ae), true) = (ae.as_mut(), by_hand.is_some()) {
        // Nothing is placed from here over it: it would be bought twice.
        ae.status = "by_hand";
        ae.summary = "Bought on AliExpress by hand: it was not placed from here, and nothing here follows it. Mark the order as fulfilled once it left.";
        ae.error = None;
        ae.notes.clear();
        ae.action = None;
    }
    // An attempt never said how it went, and nothing is being placed: the
    // merchant who looked on AliExpress says it is not there, once its list
    // had time to show it.
    if let Some(ae) = ae.as_mut()
        && manages_aliexpress
        && order.supplier_uncertain
        && forward
            .as_ref()
            .is_some_and(|forward| forward.status == ForwardStatus::Failed)
    {
        ae.rule_out =
            match not_on_aliexpress::rule_out_refusal(&order, forward.as_ref(), crate::auth::now())
            {
                None => Some(true),
                Some("aliexpress_list_catching_up") => Some(false),
                Some(_) => None,
            };
    }
    // Cancelled here, still open there: no API cancels it for the merchant.
    let open_on_aliexpress = forward
        .as_ref()
        .is_some_and(|forward| !forward.ae_orders.is_empty() && !forward.all_closed());
    if order.status == OrderStatus::Cancelled
        && open_on_aliexpress
        && let Some(ae) = ae.as_mut()
    {
        ae.notes.push(
            "The shop's order is cancelled: cancel the AliExpress order there if you have not.",
        );
    }
    // Goods the supplier no longer has, what could go in their place, and
    // what the shopper answered.
    let placed = forward.as_ref().is_some_and(|forward| {
        matches!(forward.status, ForwardStatus::Placed | ForwardStatus::Done)
    });
    let replacements = ReplacementCard::of(
        db,
        access.tenant_id(),
        &order,
        placed,
        (can_manage, manages_aliexpress),
        &sent,
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let lines: Vec<LineRow> = order
        .lines
        .iter()
        .map(|line| LineRow {
            name: line.name.clone(),
            variant: line.variant_label.clone(),
            sku: line.sku.clone(),
            quantity: line.quantity,
            unit: format_money(line.unit_amount_cents, &order.currency),
            amount: format_money(line.amount_cents(), &order.currency),
        })
        .collect();
    let total = format_money(order.total_cents, &order.currency);
    // The code it was paid with and what it took off, as `-2.50 €`.
    let discount = order.discount.as_ref().map(|discount| {
        (
            discount.code.clone(),
            format!("-{}", format_money(discount.amount_cents, &order.currency)),
        )
    });
    let shipping = order.shipping_charge.as_ref().map(|shipping| {
        (
            shipping.name.clone(),
            match shipping.amount_cents {
                0 => "Free".to_owned(),
                cents => format_money(cents, &order.currency),
            },
        )
    });
    let status = order.status;
    let address = order.shipping.clone();
    let billing = order.billing.clone();
    let order_id = order.id.clone();

    let cancelling = order.pending_cancellation.clone();
    let can_fulfil = can_manage && status == OrderStatus::Paid && cancelling.is_none();
    // What waits about goods the supplier will not send: not marked as
    // fulfilled until it is settled.
    let fulfil_waits: Option<&'static str> = order
        .may_leave()
        .err()
        .and_then(|err| err.code())
        .map(crate::ui::describe_error);
    let amount = format_money(order.payment.amount_cents, &order.payment.currency);
    // Where the money stands: held on the card, being taken, taken, settled
    // outside timada, or given back.
    let payment = match (order.paid_at, order.released_at, &order.pending_capture) {
        (Some(at), _, _) if order.settled_outside.is_some() => format!(
            "{} settled outside timada {}",
            format_money(order.total_cents, &order.currency),
            format_time(at)
        ),
        (Some(at), _, _) => format!(
            "{} taken {}",
            format_money(order.paid_cents, &order.currency),
            format_time(at)
        ),
        (None, Some(at), _) => format!("{amount} held, given back {}", format_time(at)),
        (None, None, Some(pending)) => format!(
            "{amount} held, being taken since {}",
            format_time(pending.requested_at)
        ),
        (None, None, None) => match order.payment.capture_before {
            Some(before) => format!("{amount} held until {}", format_time(before)),
            None => format!("{amount} held"),
        },
    };
    let payment = format!("{payment} · {}", order.payment.payment_id);
    // What the shopper paid with, as buyers know it; a method without a
    // known name is shown as the provider names it.
    let paid_with_method = order.paid_with.clone();
    let paid_with = paid_with_method.as_deref().map(|method| match method {
        timada_invoicing::PAYMENT_METHOD_CARD => "Card".to_owned(),
        other => timada_invoicing::payment_method_name(other)
            .unwrap_or(other)
            .to_owned(),
    });
    let awaits_supplier = order.awaits_supplier() && order.pending_capture.is_none();
    // Still only held while AliExpress may have the order: the merchant is
    // to take it before the hold lapses, or rule AliExpress out.
    let hold_at_risk = order.hold_at_risk().then(|| order.hold_lapses_at());
    // Paid, and nothing of it, or of some of its goods, is on its way: when
    // it ends on its own, the shop doing nothing.
    let unsent = order.unsent().map(|(what, since)| {
        let days = u64::from(tenant.replacement_answer_days());
        (what, since.saturating_add(days * 24 * 60 * 60))
    });
    let refunded =
        (order.refunded_cents > 0).then(|| format_money(order.refunded_cents, &order.currency));
    // The refunds Stripe holds and has not made, and the ones it could not
    // make: what the order counts as refunded and the shopper has not got.
    let refunds_of = |standing| {
        order
            .refunds
            .iter()
            .filter(|refund| refund.standing == standing)
            .map(|refund| {
                (
                    refund.refund_id.clone(),
                    format_money(refund.amount_cents, &order.currency),
                    refund.failure.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let awaited_refunds = refunds_of(RefundStanding::Awaited);
    let failed_refunds = refunds_of(RefundStanding::Failed);
    // The ones that failed and whose money reached the shopper since: sent
    // another way, as a member said, or by a second refund made in Stripe.
    let paid_back_refunds: Vec<_> = order
        .refunds
        .iter()
        .filter(|refund| refund.standing == RefundStanding::PaidBack)
        .filter_map(|refund| {
            let paid = refund.paid_back.as_ref()?;
            Some((
                refund.refund_id.clone(),
                format_money(refund.amount_cents, &order.currency),
                paid.at,
                paid.note.clone(),
                paid.refund_id.clone(),
                paid.awaited,
            ))
        })
        .collect();
    let can_mark_paid_back = can_manage && !failed_refunds.is_empty();
    // The second refunds found in Stripe that were taken for a failed one
    // because of their amount, and may have been for something else: a
    // member who knows says so.
    let mut maybe_another: Vec<(String, String)> = Vec::new();
    for (.., second, _) in &paid_back_refunds {
        let Some(second) = second.as_ref().filter(|_| can_manage) else {
            continue;
        };
        if order.may_tell_apart(second) && !maybe_another.iter().any(|(known, _)| known == second) {
            let cents = order
                .refunds_made_good_by(second)
                .map(|refund| refund.amount_cents)
                .sum();
            maybe_another.push((second.clone(), format_money(cents, &order.currency)));
        }
    }
    let pending_refund = order
        .pending_refund
        .as_ref()
        .map(|pending| format_money(pending.amount_cents, &order.currency));
    // A refund on its way is not a cancellation asked for: since #1000 it
    // may be what a replacement left the shopper owed.
    let cancel_label = if cancelling.is_some() {
        "Retry the cancellation"
    } else if order.settled_outside.is_some() {
        "Cancel"
    } else if order.is_paid() {
        "Cancel and refund"
    } else {
        "Cancel and release the hold"
    };
    // Its hold lapsed while AliExpress may have it: the merchant settles it
    // with the shopper, and says so here, or cancels it.
    let can_settle_outside = can_manage && order.is_kept_open() && cancelling.is_none();
    let settled_outside = order.settled_outside.clone();
    let can_cancel = can_manage
        && matches!(status, OrderStatus::Authorized | OrderStatus::Paid)
        && order.pending_capture.is_none();
    // Nothing to take once the hold went back (an order kept open because
    // AliExpress may have it).
    let can_capture = can_manage
        && status == OrderStatus::Authorized
        && cancelling.is_none()
        && order.released_at.is_none();
    // Asked of the supplier: cancelling means cancelling there too.
    let supplier_ordered = order.supplier_order == SupplierOrder::Started;
    let capture_label = if order.capture_failure.is_some() {
        "Take the payment again"
    } else {
        "Take the payment"
    };
    let title = format!("Order {} · {}", order.reference, tenant.name);
    let heading = format!("Order {}", order.reference);
    let placed = format!("Placed {}", format_time(order.placed_at));

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "orders").follows("orders invoicing aliexpress reviews"),
            page_header(
                title: &heading,
                subtitle: Some(&placed),
                h1_attrs: attributes! { class="font-mono" },
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(href!(super::index, slug: slug.clone()))>"All orders"</a>
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())
            if let Some((what, ends_at)) = unsent {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="status" class="mb-4" data-order-unsent=(what.as_str()) },
                    icon(data: icons::WARNING)
                    if what == Unsent::Order && !supplied {
                        alert_description("The shopper paid, and AliExpress sells the shop nothing of this order any more: it is yours to send. Mark it as fulfilled once it left, or cancel it. Nothing ends it on its own, and the shopper is told nothing in the meantime.")
                    } else {
                        alert_description(
                            (match what {
                                Unsent::Goods => "The shopper paid, and AliExpress will not send some of the goods. Offer other products in their place under Replacements, or take them out of the order: if nothing is offered by ",
                                Unsent::Order if connected => "The shopper paid, and AliExpress has no order for it. Place it below, or say there that you bought its goods on AliExpress by hand: if it is still not placed on ",
                                Unsent::Order => "The shopper paid, and AliExpress has no order for it. The shop is not connected to AliExpress: connect it again, then place the order here, or say below that you bought its goods on AliExpress by hand. If it is still not placed on ",
                            })
                            <time datetime=(ends_at)>(format_time(ends_at))</time>
                            (match what {
                                Unsent::Goods => ", these goods are refunded, and the order cancelled when they were all it held. The shopper is told nothing in the meantime.",
                                Unsent::Order => ", the order is cancelled and the shopper refunded. The shopper is told nothing in the meantime.",
                            })
                        )
                    }
                )
            }
            if let Some(lapses_at) = hold_at_risk {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="status" class="mb-4" data-order-hold-at-risk="" },
                    icon(data: icons::WARNING)
                    alert_description(
                        "Check AliExpress and take the payment before "
                        <time datetime=(lapses_at)>(format_time(lapses_at))</time>
                        ", or the hold on the shopper's payment lapses: the shop would then have paid AliExpress for goods the shopper was never charged for. If the order is not on AliExpress, say so below."
                    )
                )
            }

            section_card(
                facts(
                    fact(
                        term: "Status",
                        attrs: attributes! { data-order-status=(status.as_str()) },
                        status_badge(tone: order_tone(status), (status.label()))
                    )
                    fact(term: "Placed", <time datetime=(order.placed_at)>(format_time(order.placed_at))</time>)
                    fact(term: "Payment", attrs: attributes! { data-order-payment=(order.payment_state()) }, (&payment))
                    if let Some(paid_with) = &paid_with {
                        fact(term: "Paid with", attrs: attributes! { data-order-paid-with=(paid_with_method.as_deref().unwrap_or_default()) }, (paid_with))
                    }
                    if awaits_supplier {
                        fact(term: "Taken", attrs: attributes! { data-order-awaits-supplier="" }, "once its goods are bought from the supplier (" (order.supplier.as_deref().unwrap_or_default()) ")")
                    }
                    if let Some(failure) = &order.capture_failure {
                        fact(term: "Payment not taken", attrs: attributes! { data-order-capture-failure="" }, (failure))
                    }
                    if let Some(settled) = &settled_outside {
                        fact(term: "Settled outside", attrs: attributes! { data-order-settled-outside="" }, "the money came in outside timada" if let Some(note) = &settled.note { ": " (note) })
                    }
                    if let Some(at) = order.hold_reminded_at {
                        fact(term: "Reminder", attrs: attributes! { data-order-hold-reminded="" }, "the members who manage orders were mailed " <time datetime=(at)>(format_time(at))</time> " that the hold lapses soon")
                    }
                    if let Some(asked) = &cancelling {
                        fact(term: "Cancelling", attrs: attributes! { data-order-cancelling="" }, "asked " <time datetime=(asked.requested_at)>(format_time(asked.requested_at))</time> ", not settled with Stripe yet")
                    }
                    if let Some(refunded) = &refunded {
                        fact(term: "Refunded", attrs: attributes! { data-order-refunded="" }, (refunded))
                    }
                    if let Some(pending) = &pending_refund {
                        fact(term: "Refund pending", attrs: attributes! { data-order-refund-pending="" }, (pending) " · asked for, not confirmed by Stripe yet")
                    }
                    for (refund_id, amount, _) in &awaited_refunds {
                        fact(term: "Refund on its way", attrs: attributes! { data-order-refund-awaited=(refund_id) }, (amount) " · " (refund_id) " · Stripe has it and has not made it yet: some payment methods take days")
                    }
                    for (refund_id, amount, reason) in &failed_refunds {
                        fact(term: "Refund failed", attrs: attributes! { data-order-refund-failed=(refund_id) }, (amount) " · " (refund_id) if let Some(reason) = reason { " · Stripe said " (reason) } " · the shopper has not received it and the money is back on the shop's Stripe balance: " (if can_manage { "send it to them another way, then say so below." } else { "a member who manages the orders is to send it to them another way, and to say so here." }) " The order still counts it and the credit note stands: nothing is refunded again from here.")
                    }
                    for (refund_id, amount, at, note, second, awaited) in &paid_back_refunds {
                        fact(term: "Refund failed, paid back", attrs: attributes! { data-order-refund-paid-back=(refund_id) }, (amount) " · " (refund_id) " · Stripe could not make it · "
                            if let Some(second) = second {
                                if *awaited {
                                    "refunded again in Stripe, " (second) ", " <time datetime=(at)>(format_time(*at))</time> ": Stripe has it and has not made it yet, as some payment methods take days. Counted once, under the same credit note"
                                } else {
                                    "made good " <time datetime=(at)>(format_time(*at))</time> " by a second refund made in Stripe, " (second) ": counted once, under the same credit note"
                                }
                            } else {
                                "paid back another way, said " <time datetime=(at)>(format_time(*at))</time> if let Some(note) = note { ": " (note) }
                            }
                        )
                    }
                    for (payment_id, reason) in &not_given_back {
                        fact(term: "Not given back", attrs: attributes! { data-order-not-given-back=(payment_id) }, "another payment of this cart, " (payment_id) ": Stripe said " (reason) " · settle it in Stripe")
                    }
                    for (payment_id, refund_id, amount, reason) in &never_arrived {
                        fact(term: "Given back, never arrived", attrs: attributes! { data-order-return-failed=(payment_id) }, "another payment of this cart, " (payment_id) ": " (amount) " · " (refund_id) if let Some(reason) = reason { " · Stripe said " (reason) } " · the shopper has not received it and the money is back on the shop's Stripe balance: send it to them another way.")
                    }
                    if let Some(at) = order.fulfilled_at {
                        fact(term: "Fulfilled", <time datetime=(at)>(format_time(at))</time>)
                    }
                    if let Some(tracking) = &order.tracking {
                        fact(term: "Tracking", attrs: attributes! { data-order-tracking="" },
                            if let Some(link) = &order.tracking_url {
                                <a class=(LINK) href=(link) rel="noopener" target="_blank">(tracking)</a>
                            } else {
                                (tracking)
                            }
                        )
                    }
                    if let Some(at) = order.cancelled_at {
                        fact(term: "Cancelled", <time datetime=(at)>(format_time(at))</time>)
                    }
                    if let Some(reason) = &order.cancel_reason {
                        fact(term: "Reason", attrs: attributes! { data-order-cancel-reason="" }, (reason))
                    }
                    fact(term: "E-mail", <a class=(LINK) href=(format!("mailto:{}", order.email))>(&order.email)</a>)
                    for (key, term, mail) in &mails {
                        fact(
                            term: term,
                            attrs: attributes! { data-order-mail=(key) data-mailed=(order_mail_data(mail.as_ref())) },
                            if let Some(at) = mail.as_ref().and_then(|mail| mail.sent_at) {
                                "Mailed " <time datetime=(at)>(format_time(at.max(0) as u64))</time>
                            } else {
                                (order_mail_words(mail.as_ref()))
                            }
                        )
                    }
                    fact(
                        term: "Review request",
                        attrs: attributes! { data-order-review-request=(if review_request.is_some() { "mailed" } else { "none" }) },
                        if let Some(mailed_at) = review_request {
                            "Mailed " <time datetime=(mailed_at)>(format_time(mailed_at))</time>
                        } else {
                            "Not mailed"
                        }
                    )
                )
            )

            for (parcel, title, told, steps, mailed) in &parcels {
                section_card(
                    title: Some(title),
                    description: Some(told),
                    attrs: attributes! { data-order-parcel=(&parcel.number) data-parcel-status=(parcel.status().key()) },
                    <ol class="space-y-1 text-sm">
                        for (at, status, said) in steps {
                            <li data-step-status=(status.key())>
                                if *at > 0 {
                                    <time class="tabular-nums text-muted-foreground" datetime=(*at)>(format_time(*at))</time>
                                    " · "
                                }
                                (said)
                                <span class="text-muted-foreground">" · " (parcel_status(*status))</span>
                            </li>
                        }
                    </ol>
                    if !mailed.is_empty() {
                        <ul class="mt-3 space-y-1 text-sm text-muted-foreground">
                            for (kind, mail) in mailed {
                                <li data-parcel-mail=(kind.key()) data-mailed=(order_mail_data(Some(mail)))>
                                    "Mail « " (kind.label()) " »: "
                                    if let Some(at) = mail.sent_at {
                                        "mailed " <time datetime=(at)>(format_time(at.max(0) as u64))</time>
                                    } else {
                                        (order_mail_words(Some(mail)))
                                    }
                                </li>
                            }
                        </ul>
                    }
                )
            }

            section_card(
                title: Some("Invoices"),
                attrs: attributes! { data-order-documents="" },
                if let Some(reason) = &order.invoicing_failure {
                    alert(
                        variant: AlertVariant::Destructive,
                        attrs: attributes! { role="alert" class="mb-4" data-order-invoicing-failure="" },
                        icon(data: icons::ERROR)
                        alert_description(
                            (if documents.is_empty() { "The invoice could not be issued: " } else { "A document of this order could not be issued: " })
                            (reason)
                            ". Fix what it names, then ask again."
                        )
                    )
                    if can_manage {
                        <form method="post" action=(href!(invoice::invoice, slug: slug.clone(), order_id: order_id.clone())) class="mb-4" data-order-invoice-again="">
                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Issue the documents again")
                        </form>
                    }
                } else if documents.is_empty() {
                    <p class="text-sm text-muted-foreground">(if order.is_paid() {
                        "The invoice is being issued: reload in a moment."
                    } else if order.released_at.is_some() {
                        "No invoice: nothing was taken."
                    } else {
                        "The invoice is issued once the payment is taken."
                    })</p>
                }
                if let Some(note) = uk_vat_note {
                    <p class="mb-3 text-sm text-muted-foreground" data-order-uk-vat="">(note)</p>
                }
                if let Some(note) = &imports_note {
                    <p class="mb-3 text-sm text-muted-foreground" data-imports-note="">(note)</p>
                }
                <ul class="space-y-1 text-sm">
                    for doc in &documents {
                        <li data-document=(&doc.label)>
                            <a class=(class!(LINK, "font-mono")) href=(crate::app::t::slug::invoices::pdf_href(cx, &slug, &doc.id))>(&doc.label)</a>
                            " · "
                            (if doc.is_credit_note() { "credit note" } else { "invoice" })
                            " · "
                            (doc.total_label())
                        </li>
                    }
                </ul>
            )

            if let Some(card) = &replacements {
                replacement_card(card: card, slug: &slug, order_id: &order_id)
            }

            section_card(
                title: Some("Items"),
                table(
                    table_header(
                        table_row(
                            table_head("Product")
                            table_head("Code")
                            table_head(attrs: attributes! { class="text-right" }, "Unit price")
                            table_head(attrs: attributes! { class="text-right" }, "Quantity")
                            table_head(attrs: attributes! { class="text-right" }, "Amount")
                        )
                    )
                    table_body(
                        for line in lines {
                            table_row(
                                attrs: attributes! { data-order-line=(&line.name) },
                                table_cell(
                                    <span class="font-medium">(&line.name)</span>
                                    if let Some(variant) = &line.variant {
                                        <span class="text-muted-foreground">" · " (variant)</span>
                                    }
                                )
                                table_cell(<code>(line.sku.as_deref().unwrap_or("—"))</code>)
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (&line.unit))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (line.quantity))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (&line.amount))
                            )
                        }
                    )
                    table_footer(
                        if let Some((code, amount)) = &discount {
                            table_row(
                                attrs: attributes! { data-order-discount=(code) },
                                table_cell(attrs: attributes! { colspan="4" }, "Discount " <code>(code)</code>)
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (amount))
                            )
                        }
                        if let Some((name, amount)) = &shipping {
                            table_row(
                                attrs: attributes! { data-order-shipping=(name) },
                                table_cell(attrs: attributes! { colspan="4" }, "Shipping: " (name))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (amount))
                            )
                        }
                        table_row(
                            table_cell(attrs: attributes! { colspan="4" }, "Total")
                            table_cell(attrs: attributes! { class="text-right tabular-nums" data-order-total="" }, (&total))
                        )
                    )
                )
            )

            <section class="mb-6 grid gap-4 md:grid-cols-2">
                card(
                    card_header(<h2 class="text-base font-semibold">"Ship to"</h2>)
                    card_content(
                        <address class="text-sm not-italic" data-order-address="">
                            (&address.name) <br>
                            (&address.line1) <br>
                            if let Some(line2) = &address.line2 { (line2) <br> }
                            (&address.postal_code) " " (&address.city) <br>
                            (&address.country)
                            if let Some(phone) = &address.phone { <br> (phone) }
                        </address>
                    )
                )
                if let Some(billing) = &billing {
                    card(
                        card_header(<h2 class="text-base font-semibold">"Bill to"</h2>)
                        card_content(
                            <address class="text-sm not-italic" data-order-billing="">
                                (&billing.name) <br>
                                (&billing.line1) <br>
                                if let Some(line2) = &billing.line2 { (line2) <br> }
                                (&billing.postal_code) " " (&billing.city) <br>
                                (&billing.country)
                            </address>
                        )
                    )
                }
                if let Some(language) = &order.language {
                    card(
                        card_header(<h2 class="text-base font-semibold">"Language"</h2>)
                        card_content(
                            <p class="text-sm" data-order-language=(language)>(timada_tenancy::language_name(language).unwrap_or(language))</p>
                        )
                    )
                }
                if let Some(source) = &order.source {
                    card(
                        attrs: attributes! { data-order-source=(source.channel()) },
                        card_header(
                            <h2 class="text-base font-semibold">"Where it came from"</h2>
                            <p class="text-sm text-muted-foreground">"What the shopper allowed the storefront to keep."</p>
                        )
                        card_content(
                            attrs: attributes! { class="flex flex-col gap-4" },
                            if source.first != source.last {
                                source_click(title: "Last visit before the order", click: &source.last, which: "last")
                                source_click(title: "First visit", click: &source.first, which: "first")
                            } else {
                                source_click(title: "The visit before the order", click: &source.last, which: "last")
                            }
                        )
                    )
                }
                order_costs(order: &order)
                if let Some(note) = &order.note {
                    card(
                        card_header(<h2 class="text-base font-semibold">"Note from the customer"</h2>)
                        card_content(
                            <p class="whitespace-pre-line text-sm" data-order-note="">(note)</p>
                        )
                    )
                }
            </section>

            if let Some(ae) = &ae {
                section_card(
                    title: Some("AliExpress"),
                    attrs: attributes! { data-order-aliexpress=(ae.status) },
                    <p class="mb-3 text-sm" data-order-aliexpress-summary="">(ae.summary)</p>
                    if let Some(error) = &ae.error {
                        <p class="mb-3 text-sm text-destructive" data-order-aliexpress-error="">(error)</p>
                    }
                    if !ae.orders.is_empty() {
                        <ul class="mb-3 space-y-1 text-sm">
                            for (id, status, tracking, bill) in &ae.orders {
                                <li data-order-aliexpress-order=(id)>
                                    <code>(id)</code>
                                    " · "
                                    <span data-order-aliexpress-order-status="">(status)</span>
                                    if let Some(tracking) = tracking {
                                        " · tracking "
                                        <span class="font-mono" data-order-aliexpress-tracking="">(tracking)</span>
                                    }
                                    if let Some(bill) = bill {
                                        " · "
                                        <span data-order-aliexpress-bill="">(bill)</span>
                                    }
                                </li>
                            }
                        </ul>
                    }
                    if let Some((sentence, over)) = &ae.against {
                        <p class="mb-3 text-sm" data-order-aliexpress-against=(*over)>(sentence)</p>
                    }
                    for note in &ae.notes {
                        <p class="mb-3 text-sm text-muted-foreground">(note)</p>
                    }
                    if !ae.also_placed.is_empty() {
                        <p class="mb-3 text-sm text-destructive" data-order-aliexpress-also-placed="">
                            "AliExpress took this order a second time, as " (ae.also_placed.join(", ")) ": cancel it there."
                        </p>
                    }
                    if manages_aliexpress && forward.is_some() {
                        <p class="mb-3 text-sm">
                            <a class=(LINK) data-order-aliexpress-parcels="" href=(href!(parcels::index, slug: slug.clone(), order_id: order_id.clone()))>"Ask AliExpress where the parcels are"</a>
                        </p>
                    }
                    if let Some((who, at, number, note)) = &by_hand {
                        <p class="mb-3 text-sm" data-order-aliexpress-by-hand=(number.as_deref().unwrap_or_default())>
                            "Said"
                            if let Some(who) = who {
                                " by " (who)
                            }
                            " on " <time datetime=(*at)>(format_time(*at))</time>
                            if let Some(number) = number {
                                ", as the AliExpress order " <code>(number)</code>
                            }
                            "."
                        </p>
                        if !note.is_empty() {
                            <p class="mb-3 whitespace-pre-line text-sm text-muted-foreground" data-order-aliexpress-by-hand-note="">(note)</p>
                        }
                    }
                    if may_take_back_by_hand {
                        <form method="post" data-order-aliexpress-not-by-hand="" action=(href!(not_bought_by_hand::not_bought_by_hand, slug: slug.clone(), order_id: order_id.clone()))>
                            <p class="mb-3 text-sm text-muted-foreground">"Said by mistake? Taken back, the order waits to be placed again, the shop's days counted from now, and it may be placed from here."</p>
                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Not bought by hand after all")
                        </form>
                    }
                    if let Some((label, again)) = ae.action {
                        <form method="post" action=(href!(aliexpress::forward, slug: slug.clone(), order_id: order_id.clone()))>
                            if again {
                                <input type="hidden" name="again" value="on">
                            }
                            button(size: ButtonSize::Sm, attrs: attributes! { type="submit" }, (label))
                        </form>
                    }
                    if may_say_by_hand {
                        <form method="post" class="mt-6 flex max-w-xl flex-col gap-4 border-t pt-4" data-order-aliexpress-say-by-hand="" action=(href!(bought_by_hand::bought_by_hand, slug: slug.clone(), order_id: order_id.clone()))>
                            <p class="text-sm text-muted-foreground" id="order-by-hand-hint">"Bought its AliExpress goods yourself, on AliExpress's own site? Say so once every one of them is bought: the order then waits for nothing, is not cancelled and refunded on its own, and is not placed from here, which would buy it twice."</p>
                            field(
                                field_label(attrs: attributes! { for="order-by-hand-number" }, "AliExpress order number (optional)")
                                input(attrs: attributes! { id="order-by-hand-number" name="supplier_order_id" type="text" inputmode="numeric" autocomplete="off" maxlength=(MAX_TRACKING_LEN) })
                            )
                            field(
                                field_label(attrs: attributes! { for="order-by-hand-note" }, "Note (optional)")
                                input(attrs: attributes! { id="order-by-hand-note" name="note" type="text" maxlength=(MAX_REASON_LEN) })
                            )
                            <div>
                                button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" aria-describedby="order-by-hand-hint" }, "Bought on AliExpress by hand")
                            </div>
                        </form>
                    }
                    if ae.rule_out == Some(false) {
                        <p class="mt-3 text-sm text-muted-foreground" data-order-aliexpress-rule-out-soon="">"An attempt never said how it went, so the shopper cannot cancel this order. AliExpress's list of orders may take a while to show it: in half an hour, look there and say so here if it is not there."</p>
                    }
                    if ae.rule_out == Some(true) {
                        <form method="post" class="mt-3" data-order-aliexpress-rule-out="" action=(href!(not_on_aliexpress::not_on_aliexpress, slug: slug.clone(), order_id: order_id.clone()))>
                            <p class="mb-3 text-sm text-muted-foreground">"An attempt never said how it went, so the shopper cannot cancel this order: look at the account's orders on AliExpress, and say so if it is not there."</p>
                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Not on AliExpress")
                        </form>
                    }
                )
            }

            if can_mark_paid_back {
                section_card(
                    title: Some("Refund that failed"),
                    description: Some("Stripe could not make the refund and does not send it again: the money is back on the shop's Stripe balance. Once you sent it to the shopper another way, say so here. Nothing moves through Stripe and no document is issued: the credit note of the refund stands. Not for one you refunded again in Stripe's own dashboard: of exactly this amount, it is taken as this one made good by itself, and counted once, unless timada is asking Stripe for a refund of that very amount at the time. Another amount counts as one more refund, with a credit note of its own."),
                    <div class="grid gap-6 md:grid-cols-2">
                        for (refund_id, amount, _) in &failed_refunds {
                            <form method="post" action=(href!(paid_back::paid_back, slug: slug.clone(), order_id: order_id.clone())) class="flex flex-col gap-4" data-order-paid-back=(refund_id)>
                                <input type="hidden" name="refund_id" value=(refund_id)>
                                <p id=(format!("order-paid-back-{refund_id}")) class="text-sm text-muted-foreground">(amount) " · " (refund_id)</p>
                                field(
                                    field_label(attrs: attributes! { for=(format!("order-paid-back-note-{refund_id}")) }, "How the " (amount) " were paid back")
                                    input(attrs: attributes! { id=(format!("order-paid-back-note-{refund_id}")) name="note" type="text" required="" maxlength=(MAX_NOTE_LEN) placeholder="Bank transfer of 12 March" aria-describedby=(format!("order-paid-back-{refund_id}")) })
                                )
                                <div>
                                    button(attrs: attributes! { type="submit" aria-describedby=(format!("order-paid-back-{refund_id}")) }, "Paid back another way")
                                </div>
                            </form>
                        }
                    </div>
                )
            }

            if !maybe_another.is_empty() {
                section_card(
                    title: Some("Refund made in Stripe"),
                    description: Some("Of the amount of a refund that failed, it was taken as that one made good. If it was for something else, other goods of the same price say, tell it apart: it then counts as a refund of its own, with its credit note, and the one that failed is owed to the shopper again."),
                    <div class="flex flex-col gap-4">
                        for (second, amount) in &maybe_another {
                            <form method="post" action=(href!(another_refund::another_refund, slug: slug.clone(), order_id: order_id.clone())) class="flex flex-wrap items-center gap-4" data-order-another-refund=(second)>
                                <input type="hidden" name="refund_id" value=(second)>
                                <p id=(format!("another-refund-{second}")) class="text-sm text-muted-foreground">(amount) " · " (second)</p>
                                button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" aria-describedby=(format!("another-refund-{second}")) }, "It was another refund")
                            </form>
                        }
                    </div>
                )
            }

            if can_capture || can_fulfil || can_cancel || can_settle_outside {
                section_card(
                    title: Some("Next step"),
                    <div class="grid gap-6 md:grid-cols-2">
                        if can_settle_outside {
                            <form method="post" action=(href!(settle_outside::settle_outside, slug: slug.clone(), order_id: order_id.clone())) class="flex flex-col gap-4" data-order-settle-outside="">
                                <p class="text-sm text-muted-foreground">"The hold on the shopper's payment lapsed while AliExpress may have this order: nothing can be taken through Stripe any more. Once the shopper paid you another way, say so here: the order counts as paid, its invoice is issued, and AliExpress's tracking fulfils it."</p>
                                field(
                                    field_label(attrs: attributes! { for="order-settle-note" }, "How it was paid (optional)")
                                    input(attrs: attributes! { id="order-settle-note" name="note" type="text" maxlength=(MAX_NOTE_LEN) })
                                )
                                <div>
                                    button(attrs: attributes! { type="submit" }, "Settled outside timada")
                                </div>
                            </form>
                        }
                        if can_capture {
                            <form method="post" action=(href!(capture::capture, slug: slug.clone(), order_id: order_id.clone())) class="flex flex-col gap-4">
                                <p class="text-sm text-muted-foreground">(if awaits_supplier {
                                    "Taken on its own once the goods are bought on AliExpress. Take it now when you buy them by hand."
                                } else {
                                    "The money is only held until it is taken."
                                })</p>
                                <div>
                                    button(attrs: attributes! { type="submit" }, (capture_label))
                                </div>
                            </form>
                        }
                        if let Some(waits) = fulfil_waits.filter(|_| can_fulfil) {
                            <div class="flex flex-col gap-2" data-order-fulfil-waits="">
                                <h3 class="text-sm font-medium">"Not marked as fulfilled yet"</h3>
                                <p class="text-sm text-muted-foreground">(waits)</p>
                            </div>
                        } else if can_fulfil {
                            <form method="post" action=(href!(fulfil::fulfil, slug: slug.clone(), order_id: order_id.clone())) class="flex flex-col gap-4">
                                field(
                                    field_label(attrs: attributes! { for="order-tracking" }, "Tracking number (optional)")
                                    input(attrs: attributes! { id="order-tracking" name="tracking" type="text" maxlength=(MAX_TRACKING_LEN) })
                                )
                                field(
                                    field_label(attrs: attributes! { for="order-tracking-url" }, "Tracking link (optional)")
                                    input(attrs: attributes! { id="order-tracking-url" name="tracking_url" type="url" placeholder="https://" maxlength=(MAX_TRACKING_URL_LEN) })
                                    <p class="text-sm text-muted-foreground">"The carrier's page for this parcel, if you want the shopper to open it. The order page shows the number either way."</p>
                                )
                                <div>
                                    button(attrs: attributes! { type="submit" }, "Mark as fulfilled")
                                </div>
                            </form>
                        }
                        if can_cancel {
                            <form method="post" action=(href!(cancel::cancel, slug: slug.clone(), order_id: order_id.clone())) class="flex flex-col gap-4">
                                field(
                                    field_label(attrs: attributes! { for="order-cancel-reason" }, "Reason for cancelling")
                                    input(attrs: attributes! { id="order-cancel-reason" name="reason" type="text" required="" maxlength=(MAX_REASON_LEN) })
                                )
                                if supplier_ordered {
                                    <label class="flex items-start gap-2 text-sm">
                                        <input type="checkbox" name="supplier_cancelled" required="" class="mt-1">
                                        "AliExpress may already have this order: I cancel it there too."
                                    </label>
                                }
                                <div>
                                    button(variant: ButtonVariant::Destructive, attrs: attributes! { type="submit" }, (cancel_label))
                                </div>
                            </form>
                        }
                    </div>
                )
            }
        )
    })
}

/// The AliExpress side of an order, ready to render.
struct AliexpressCard {
    /// `none`, or the forward's status.
    status: &'static str,
    summary: &'static str,
    error: Option<String>,
    /// `(AliExpress order, its status, its tracking, what AliExpress asks
    /// for it)`.
    orders: Vec<(String, String, Option<String>, Option<String>)>,
    /// What AliExpress asks for the whole order against what the shop
    /// counted ([`bill_against`]).
    against: Option<(String, i64)>,
    notes: Vec<&'static str>,
    /// The button: its label, and whether it places again an order whose
    /// last attempt never said how it went.
    action: Option<(&'static str, bool)>,
    /// AliExpress orders of an attempt that overlapped the one recorded: to
    /// cancel there.
    also_placed: Vec<String>,
    /// Whether the merchant may say the order is not on AliExpress (an
    /// attempt never said how it went, and nothing is being placed now):
    /// `Some(true)` now, `Some(false)` once AliExpress's list had time to
    /// show it, `None` when there is nothing to say.
    rule_out: Option<bool>,
}

impl AliexpressCard {
    fn of(forward: Option<&ForwardState>, order: &OrderState, can_forward: bool, now: u64) -> Self {
        let Some(forward) = forward else {
            return Self {
                status: "none",
                summary: "Not placed on AliExpress.",
                error: None,
                orders: Vec::new(),
                against: None,
                notes: Vec::new(),
                action: can_forward.then_some(("Place on AliExpress", false)),
                also_placed: Vec::new(),
                rule_out: None,
            };
        };
        let mut shown = Self {
            status: forward.status.as_str(),
            summary: "",
            error: None,
            orders: Vec::new(),
            against: None,
            notes: Vec::new(),
            action: None,
            also_placed: forward.also_placed.clone(),
            rule_out: None,
        };
        match forward.status {
            ForwardStatus::Requested | ForwardStatus::Started => {
                shown.summary = "Being placed on AliExpress…";
                let waited = now.saturating_sub(forward.updated_at);
                // Asked for and taken on by no node a minute on: its account's
                // pace holds it back, and the sweep places it in turn. Nothing
                // was asked of AliExpress yet.
                if forward.status == ForwardStatus::Requested
                    && waited > crate::aliexpress::sync::WAITING_SECS
                {
                    shown.notes.push("Waiting its turn: it is placed on its own, in step with the account's other orders.");
                // As long as the sweep gives an attempt before saying it
                // stalled: one this old is surely over, or overtaken.
                } else if can_forward && waited > timada_aliexpress::FORWARD_STALL_SECS {
                    shown.notes.push("This is taking long: look at the account's orders on AliExpress before placing it again.");
                    shown.action = Some(("Place again", true));
                }
            }
            ForwardStatus::Failed => {
                shown.summary = "Not placed on AliExpress.";
                shown.error = forward.last_error.clone();
                if forward.retry_at().is_some() {
                    shown.notes.push("Nothing was bought: it is placed again on its own, up to five times over a day.");
                }
                shown.action = can_forward.then_some(("Place again", false));
            }
            ForwardStatus::Placed | ForwardStatus::Done => {
                shown.summary = if forward.fulfilled_tracking.is_some() {
                    "Placed on AliExpress, shipped, and the order fulfilled with its tracking."
                } else {
                    "Placed on AliExpress."
                };
                shown.orders = forward
                    .ae_orders
                    .iter()
                    .map(|order| {
                        let tracking =
                            (!order.tracking.is_empty()).then(|| order.tracking.join(", "));
                        let status = if order.closed {
                            "closed by AliExpress, nothing shipped"
                        } else {
                            ae_status_label(&order.status)
                        };
                        let bill = order.bill.as_ref().map(bill_label);
                        (order.id.clone(), status.to_owned(), tracking, bill)
                    })
                    .collect();
                if let Some(pay) = pay_note(forward) {
                    shown.notes.push(pay);
                }
                if !forward.complete {
                    shown.notes.push("Some items of this order are not from AliExpress: ship them, then mark the order as fulfilled.");
                }
                // What a closure came to is the order's to say: cancelled
                // while its money was only held, its goods told missing once
                // it was taken (#1096).
                let cancelled =
                    order.status == OrderStatus::Cancelled || order.pending_cancellation.is_some();
                let waiting = !order.unfilled.is_empty() || !order.replacement_offers.is_empty();
                let closed = forward.ae_orders.iter().any(|order| order.closed);
                if forward.all_closed() && forward.complete && cancelled {
                    shown.notes.push("AliExpress closed the order: nothing ships, so the shop's order is cancelled and the shopper's money given back.");
                } else if closed && waiting {
                    shown.notes.push("AliExpress closed its order for goods of this one: nothing ships of them. They are told missing under Replacements, and wait there for other products to be offered in their place or to be taken out of the order; nothing was cancelled or given back yet.");
                } else if forward.all_closed() && forward.complete {
                    shown.notes.push("AliExpress closed the order: nothing ships of what it held. What became of its goods is told under Replacements.");
                } else if closed {
                    shown.notes.push(
                        "AliExpress closed its order for part of this one: nothing ships of those goods. What became of them is told under Replacements; the others ship as ordered.",
                    );
                }
            }
        }
        shown
    }
}

/// What is left to do for a forward AliExpress still waits to be paid for;
/// `None` once it is paid, or closed.
fn pay_note(forward: &ForwardState) -> Option<&'static str> {
    forward.unpaid().then_some(if forward.pay_requested {
        "AliExpress was asked to pay it with the account's saved payment method; if it could not, pay it in AliExpress."
    } else {
        "Pay it in AliExpress."
    })
}

/// What AliExpress asks for one of its orders: `asks 13.01 $, of which 5.66 $
/// tax and duty and 1.99 $ delivery`.
fn bill_label(bill: &timada_aliexpress::AeBill) -> String {
    let money = |cents: u64| timada_catalog::format_money(cents, &bill.currency);
    let parts: Vec<String> = [
        (bill.tax_cents, "tax and duty"),
        (bill.shipping_cents, "delivery"),
    ]
    .into_iter()
    .filter_map(|(cents, what)| cents.map(|cents| format!("{} {what}", money(cents))))
    .collect();
    if parts.is_empty() {
        format!("asks {}", money(bill.total_cents))
    } else {
        format!(
            "asks {}, of which {}",
            money(bill.total_cents),
            parts.join(" and ")
        )
    }
}

/// What AliExpress asks for the whole order against what the shop counted
/// its goods and their border to cost when it sold them, and by how much
/// AliExpress asks more (less, below zero), in minor units: how a cost that
/// was wrong is seen (#868).
///
/// Said only where the two are the same thing: every line was bought on
/// AliExpress, each of its orders still open says what it asks in the
/// order's currency, and the shop knew what every line cost. Not once a
/// replacement was taken after the order was placed there: the order then
/// holds goods another forward buys, whose cost is counted and whose bill
/// is not among these.
fn bill_against(forward: &ForwardState, order: &OrderState) -> Option<(String, i64)> {
    if !forward.complete {
        return None;
    }
    let bought_apart = order
        .replacements
        .iter()
        .any(|answer| answer.accepted.is_some() && order.answered_since_ordered(answer));
    if bought_apart {
        return None;
    }
    let costs = order.costs.as_ref()?;
    let counted = costs
        .goods_cents(&order.lines)?
        .checked_add(costs.import_cents)?;
    let mut asked = 0u64;
    let mut open = 0;
    for ae_order in forward.ae_orders.iter().filter(|ae_order| !ae_order.closed) {
        let bill = ae_order.bill.as_ref()?;
        if !bill.currency.eq_ignore_ascii_case(&order.currency) {
            return None;
        }
        asked = asked.checked_add(bill.total_cents)?;
        open += 1;
    }
    if open == 0 {
        return None;
    }
    let money = |cents: u64| timada_catalog::format_money(cents, &order.currency);
    let over = i64::try_from(asked).ok()? - i64::try_from(counted).ok()?;
    let gap = match over {
        0 => "the same".to_owned(),
        over if over > 0 => format!("{} more than counted", money(over.unsigned_abs())),
        over => format!("{} less than counted", money(over.unsigned_abs())),
    };
    Some((
        format!(
            "AliExpress asks {} for the order. When it was sold, the shop counted {} for its goods and what the border takes: {gap}.",
            money(asked),
            money(counted)
        ),
        over,
    ))
}

/// `mailed` once the mail went out, else `none`: what the specs read.
fn order_mail_data(mail: Option<&OrderMailRow>) -> &'static str {
    match mail.map(OrderMailRow::status) {
        Some(MailStatus::Sent) => "mailed",
        _ => "none",
    }
}

/// How the page words where a mail stands while it has not gone out.
fn order_mail_words(mail: Option<&OrderMailRow>) -> String {
    match mail.map(|mail| (mail.status(), mail.reason.as_str())) {
        None => "Not mailed".to_owned(),
        Some((MailStatus::Sending | MailStatus::Sent, _)) => "Sending…".to_owned(),
        Some((MailStatus::Retrying, reason)) => {
            format!("Not sent yet: the mail server did not answer ({reason}), trying again")
        }
        Some((MailStatus::Undeliverable, reason)) => {
            format!("Could not be delivered: the server refused the address ({reason})")
        }
        Some((MailStatus::Failed, reason)) => {
            format!("Could not be sent: the mail server did not answer ({reason}); given up")
        }
    }
}

/// What an AliExpress order status means, for the merchant.
fn ae_status_label(status: &str) -> &str {
    match status {
        "" => "placed",
        "PLACE_ORDER_SUCCESS" => "awaiting payment",
        "PAYMENT_PROCESSING" | "FUND_PROCESSING" => "payment processing",
        "WAIT_SELLER_SEND_GOODS" => "paid, awaiting shipment",
        "SELLER_PART_SEND_GOODS" => "partly shipped",
        "WAIT_BUYER_ACCEPT_GOODS" => "shipped",
        "FINISH" => "delivered",
        "IN_CANCEL" => "being cancelled",
        other => other,
    }
}

#[derive(serde::Deserialize)]
pub struct SettleOutsideForm {
    #[serde(default)]
    pub note: String,
}

#[derive(serde::Deserialize)]
pub struct BoughtByHandForm {
    /// AliExpress's number for the order the member placed there.
    #[serde(default)]
    pub supplier_order_id: String,
    #[serde(default)]
    pub note: String,
}

#[derive(serde::Deserialize)]
pub struct PaidBackForm {
    /// Stripe's id of the refund that failed.
    pub refund_id: String,
    #[serde(default)]
    pub note: String,
}

#[derive(serde::Deserialize)]
pub struct AnotherRefundForm {
    /// Stripe's id of the refund that was taken for a failed one.
    pub refund_id: String,
}

#[derive(serde::Deserialize)]
pub struct FulfilForm {
    #[serde(default)]
    pub tracking: String,
    #[serde(default)]
    pub tracking_url: String,
}

#[derive(serde::Deserialize)]
pub struct CancelForm {
    pub reason: String,
    /// Ticked: the merchant cancels at the supplier what it may already
    /// have of the order.
    #[serde(default)]
    pub supplier_cancelled: Option<String>,
}

/// One arrival of the shopper at the shop: its channel, when, and each
/// thing its address said.
#[topcoat::view::component]
async fn source_click(
    cx: &Cx,
    title: &str,
    click: &timada_orders::Click,
    which: &str,
) -> Result<impl View> {
    let said: Vec<(&str, &str)> = [
        ("Campaign", &click.utm_campaign),
        ("Term", &click.utm_term),
        ("Content", &click.utm_content),
        ("Google click id (gclid)", &click.gclid),
        ("Google click id (gbraid)", &click.gbraid),
        ("Google click id (wbraid)", &click.wbraid),
        ("Meta click id (fbclid)", &click.fbclid),
        ("Came from", &click.referrer),
        ("Landed on", &click.landing),
    ]
    .into_iter()
    .filter_map(|(term, value)| Some((term, value.as_deref()?)))
    .collect();
    Ok(view! {
        <div data-order-source-click=(which)>
            <h3 class="text-sm font-medium">(title)</h3>
            <p class="text-sm">
                <span data-order-source-channel="">(click.channel())</span>
                " · " <time datetime=(click.at)>(format_time(click.at))</time>
            </p>
            <dl class="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
                for (term, value) in &said {
                    <dt class="text-muted-foreground">(*term)</dt>
                    <dd class="break-all">(*value)</dd>
                }
            </dl>
        </div>
    })
}

/// How far a parcel is, as the merchant reads it.
fn parcel_status(status: ParcelStatus) -> &'static str {
    match status {
        ParcelStatus::InfoReceived => "Announced to the carrier",
        ParcelStatus::InTransit => "On its way",
        ParcelStatus::OutForDelivery => "Out for delivery",
        ParcelStatus::ToCollect => "Waiting at a pick-up point",
        ParcelStatus::Delivered => "Delivered",
        ParcelStatus::FailedAttempt => "Delivery attempted",
        ParcelStatus::Exception => "In trouble",
    }
}
