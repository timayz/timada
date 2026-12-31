//! Mails the shopper of every order, under the shop's name, with a link to
//! the order on the shop's storefront when the merchant said where it
//! lives: its confirmation once placed, the payment taken once its invoice
//! is issued (so the page it links to shows it), its shipment with the
//! parcel number and where to follow it, its cancellation, saying
//! whether money goes back, and the products offered in place of goods the
//! supplier no longer has, with until when to choose, and the goods that
//! left it with nothing sent in their place when the shopper did not take
//! them out themselves, and the documents issued when goods already
//! invoiced were replaced by others. Then, unless the shop turned them off, the news
//! of each parcel as its carrier tells it: out for delivery, waiting at a
//! pick-up point, delivered, in trouble, each once per parcel, and while it
//! is on its way its latest steps, at most once a day.
//!
//! The order's own events owe the mails; this subscription sees them on
//! every node and hands each to the node's [`Mailroom`], which sends off the
//! cursor, a lane per shop, so a shop whose server does not answer holds up
//! its own mails and nobody else's (#482). The node that writes the claim on
//! the mail's stream first is the one that sends
//! ([`timada_core::Sending`], `OrderMail`), then records how it went: a
//! server that refuses the address for good leaves `MailUndeliverable`,
//! which the order's page shows; one that does not answer leaves
//! `MailDeferred`, and whichever node looks once the retry is due sends
//! again, until the retries run out or the mail's day is over (`MailFailed`,
//! shown too). A pass never fails for a mail server.
//!
//! A shop with no mail server of its own sends through the platform's. That
//! server mails about the orders the checkout placed and no other: an order
//! written into the shop's store by other means would have the platform
//! mail any address, so one whose payment the provider does not know as the
//! shop's is passed over (timada #431). A shop's own server is the shop's
//! to spend.

use std::sync::Arc;

use evento::{
    Executor,
    metadata::{Event, RawEvent},
    subscription::{Context, SubscriptionBuilder},
};
use timada_core::Sending;
use timada_invoicing::aggregator::book::InvoiceIssued;
use timada_orders::aggregator::{
    Cancelled, Fulfilled, OrderMail, ParcelFollowed, Placed, ReplacementDeclined,
    ReplacementOffered,
};
use timada_orders::{
    ORDER_MAIL_WINDOW_SECS, OrderStatus, PARCEL_UPDATE_EVERY_SECS, ParcelStatus, STOREFRONT_ACTOR,
    daily_parcel_mail, order_mail_id, parcel_mail, parcel_of_mail,
};
use timada_tenancy::ShopMailKind;
use topcoat::context::{Cx, context};

use crate::code_mails::claimant;
use crate::mail::{
    send_order_cancelled, send_order_confirmation_saying, send_order_documents,
    send_order_goods_removed, send_order_paid, send_order_replacement, send_order_shipped,
    send_parcel_news,
};
use crate::mail_fault::{Attempt, attempt};
use crate::mailroom::{Change, Kind, Mailroom, Outcome, OwedMail};
use crate::payments::OrderPayment;
use crate::seal::ParcelLinks;
use crate::shop_mail::ShopMail;

const DAY_SECS: u64 = 24 * 60 * 60;

/// How long the mail about an exchange's documents waits for documents
/// this node cannot read yet.
const DOCUMENTS_LOOK_AGAIN_SECS: u64 = 30;

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/order-mails";

/// Follows every tenant's orders and invoices into the mailroom's table,
/// and the mails' own streams back into it. Every node runs it; the node
/// that claims an order's mail first is the one that sends it.
pub fn subscription<E: Executor>(room: Arc<Mailroom>) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(room)
        .handler(on_placed())
        .handler(on_invoice_issued())
        .handler(on_fulfilled())
        .handler(on_cancelled())
        .handler(on_replacement_offered())
        .handler(on_replacement_declined())
        .handler(on_parcel_followed())
        .handler(on_order_mail_event())
        // A saga: it follows the node's own work group (the executor's default
        // routing key), so a work group's nodes do its work and the other
        // work groups' nodes leave it to them.
        .retry(5)
}

/// Writes that the event at `at` (unix seconds) owes the shopper of
/// `order_id` the mail `kind`.
async fn owe<E: Executor>(
    context: &Context<'_, E>,
    tenant: &str,
    order_id: &str,
    kind: ShopMailKind,
    version: u16,
    at: u64,
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    room.record(
        Kind::OrderMail(kind),
        tenant,
        order_id,
        Change::Owed {
            version,
            expires_at: at + ORDER_MAIL_WINDOW_SECS,
        },
        crate::auth::now(),
    )
    .await
}

#[evento::subscription]
async fn on_placed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Placed>,
) -> anyhow::Result<()> {
    owe(
        context,
        &event.tenant,
        &event.aggregate_id,
        ShopMailKind::OrderConfirmation,
        event.version,
        event.timestamp,
    )
    .await
}

#[evento::subscription]
async fn on_invoice_issued<E: Executor>(
    context: &Context<'_, E>,
    event: Event<InvoiceIssued>,
) -> anyhow::Result<()> {
    // The order's own invoice confirms the payment, once. One issued
    // later, for goods sent in place of others, is the second document of
    // an exchange (its credit note is issued first): the shopper is told
    // that both wait on the order's page (#1090), one mail per exchange,
    // the row keyed by the order and that invoice.
    if event.data.document_id != timada_invoicing::invoice_id(&event.data.order_id) {
        let room: Arc<Mailroom> = context.extract();
        return room
            .record(
                Kind::OrderMail(ShopMailKind::OrderDocuments),
                &event.tenant,
                &parcel_row(&event.data.order_id, &event.data.document_id),
                Change::Owed {
                    version: event.version,
                    expires_at: event.timestamp + ORDER_MAIL_WINDOW_SECS,
                },
                crate::auth::now(),
            )
            .await;
    }
    owe(
        context,
        &event.tenant,
        &event.data.order_id,
        ShopMailKind::OrderPaid,
        event.version,
        event.timestamp,
    )
    .await
}

#[evento::subscription]
async fn on_fulfilled<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Fulfilled>,
) -> anyhow::Result<()> {
    owe(
        context,
        &event.tenant,
        &event.aggregate_id,
        ShopMailKind::OrderShipped,
        event.version,
        event.timestamp,
    )
    .await
}

#[evento::subscription]
async fn on_cancelled<E: Executor>(
    context: &Context<'_, E>,
    event: Event<Cancelled>,
) -> anyhow::Result<()> {
    owe(
        context,
        &event.tenant,
        &event.aggregate_id,
        ShopMailKind::OrderCancelled,
        event.version,
        event.timestamp,
    )
    .await
}

/// An offer of replacements owes its shopper the mail that tells them, one
/// per offer (the row is keyed by the order and the moment it was made, so
/// goods offered in one go share a mail), worth sending until their answer
/// is due. Whether the offer still stands is asked when the mail is about
/// to go: one answered or taken back meanwhile is told to nobody.
#[evento::subscription]
async fn on_replacement_offered<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ReplacementOffered>,
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    room.record(
        Kind::OrderMail(ShopMailKind::OrderReplacement),
        &event.tenant,
        &parcel_row(&event.aggregate_id, &event.timestamp.to_string()),
        Change::Owed {
            version: event.version,
            expires_at: (event.timestamp + ORDER_MAIL_WINDOW_SECS).min(event.data.answer_before),
        },
        crate::auth::now(),
    )
    .await
}

/// Goods that leave an order with nothing sent in their place owe their
/// shopper the mail that says so, unless the shopper took them out
/// themselves on the shop, where the page told them: a member took them
/// out, with or without an offer, or the time to offer or to answer ran
/// out (#1154). One mail per answer, the row keyed by the order and the
/// version the answer was written at. Whether the order goes on without
/// them is asked when the mail is about to go: one cancelled whole has its
/// cancellation's mail.
#[evento::subscription]
async fn on_replacement_declined<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ReplacementDeclined>,
) -> anyhow::Result<()> {
    if event.data.declined_by == STOREFRONT_ACTOR {
        return Ok(());
    }
    let room: Arc<Mailroom> = context.extract();
    room.record(
        Kind::OrderMail(ShopMailKind::OrderGoodsRemoved),
        &event.tenant,
        &parcel_row(&event.aggregate_id, &event.version.to_string()),
        Change::Owed {
            version: event.version,
            expires_at: event.timestamp + ORDER_MAIL_WINDOW_SECS,
        },
        crate::auth::now(),
    )
    .await
}

/// The mail a parcel that far along is worth, if any: nothing is mailed of
/// a parcel only announced, which the shipping mail said already, and one on
/// its way is worth its news, at most once a day.
pub(crate) fn parcel_mail_kind(status: ParcelStatus) -> Option<ShopMailKind> {
    match status {
        ParcelStatus::OutForDelivery => Some(ShopMailKind::ParcelOutForDelivery),
        ParcelStatus::ToCollect => Some(ShopMailKind::ParcelToCollect),
        ParcelStatus::Delivered => Some(ShopMailKind::ParcelDelivered),
        ParcelStatus::FailedAttempt | ParcelStatus::Exception => Some(ShopMailKind::ParcelProblem),
        ParcelStatus::InTransit => Some(ShopMailKind::ParcelUpdate),
        ParcelStatus::InfoReceived => None,
    }
}

/// The table's key for a mail about the parcel `number` of `order_id`,
/// about its offer of replacements made at `number` (unix seconds),
/// about the goods that left it at the version `number` of its stream, or
/// about the exchange of goods whose invoice is the document `number`.
fn parcel_row(order_id: &str, number: &str) -> String {
    format!("{order_id}/{number}")
}

/// A parcel's news owes its shopper the mail of how far it now is, once
/// per parcel and mail: news the parcel has moved on from owes nothing, and
/// neither does news of a parcel whose mail already has a stream
/// (sent, being sent, given up on), whose own events keep its row. The
/// news of a parcel on its way is owed each time, and goes out at most once
/// a day ([`PARCEL_UPDATE_EVERY_SECS`]): whether it is time is asked when it
/// is about to go, and so is whether the shop sends the mail at all, as the
/// shop may turn it on or off meanwhile.
#[evento::subscription]
async fn on_parcel_followed<E: Executor>(
    context: &Context<'_, E>,
    event: Event<ParcelFollowed>,
) -> anyhow::Result<()> {
    let news = &event.data;
    let Some(kind) = parcel_mail_kind(ParcelStatus::of(&news.steps)) else {
        return Ok(());
    };
    // A journey recorded before its news named the order: history.
    if news.order_id.is_empty() {
        return Ok(());
    }
    // A delivery first heard of days after the parcel was handed over is
    // no news to its shopper.
    if timada_orders::delivered_long_before(&news.steps, event.timestamp) {
        return Ok(());
    }
    // News the parcel has moved on from (a pass over events seen before,
    // a node reading its history) owes nothing: only where it stands does.
    let stands = timada_orders::shipment_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
        .and_then(|shipment| {
            shipment
                .parcels
                .into_iter()
                .find(|parcel| parcel.number == news.number)
        })
        .and_then(|parcel| parcel_mail_kind(parcel.status()));
    if stands != Some(kind) {
        return Ok(());
    }
    // News on the way waits for the last such mail to be a day old.
    let mut wait = 0;
    if kind == ShopMailKind::ParcelUpdate {
        wait = PARCEL_UPDATE_EVERY_SECS;
    } else {
        let mail = parcel_mail(kind.key(), &news.number);
        let begun = timada_orders::order_mail_projection()
            .load(order_mail_id(&news.order_id, &mail))
            .tenant(&event.tenant)
            .execute(context.executor)
            .await?;
        if begun.is_some() {
            return Ok(());
        }
    }
    let room: Arc<Mailroom> = context.extract();
    room.record(
        Kind::OrderMail(kind),
        &event.tenant,
        &parcel_row(&news.order_id, &news.number),
        Change::Owed {
            version: event.version,
            expires_at: event.timestamp + ORDER_MAIL_WINDOW_SECS + wait,
        },
        crate::auth::now(),
    )
    .await
}

/// Follows a mail's own stream into the table: whichever of its events this
/// is, the row is written from where the stream stands now, which names the
/// order and the mail the row is keyed by. A pass that handles several of
/// its events writes the same row each time.
#[evento::subscription_all]
async fn on_order_mail_event<E: Executor>(
    context: &Context<'_, E>,
    event: RawEvent<OrderMail>,
) -> anyhow::Result<()> {
    let room: Arc<Mailroom> = context.extract();
    let Some(mail) = timada_orders::order_mail_projection()
        .load(&event.aggregate_id)
        .tenant(&event.tenant)
        .execute(context.executor)
        .await?
    else {
        return Ok(());
    };
    let (key, number) = parcel_of_mail(&mail.mail);
    let Some(kind) = Kind::parse(key) else {
        tracing::error!(tenant = %event.tenant, order = %mail.order_id, mail = %mail.mail, "not a mail about an order; left alone");
        return Ok(());
    };
    let Some(change) = change_of(&mail.sending) else {
        return Ok(());
    };
    let row = match number {
        Some(number) => parcel_row(&mail.order_id, number),
        None => mail.order_id.clone(),
    };
    room.record(kind, &event.tenant, &row, change, crate::auth::now())
        .await
}

/// What the table records of a mail's stream in state `sending`: nothing
/// while no node took it (the intent's row stands as it is). The tries are
/// the stream's own count (#521).
pub(crate) fn change_of(sending: &Sending) -> Option<Change> {
    Some(match sending {
        Sending::Pending => return None,
        Sending::Claimed { until, .. } => Change::Claimed { until: *until },
        Sending::Deferred {
            retry_at,
            attempts,
            reason,
        } => Change::Deferred {
            retry_at: *retry_at,
            attempts: *attempts,
            reason: reason.clone(),
        },
        Sending::Failed { reason, attempts } => Change::Failed {
            reason: reason.clone(),
            attempts: *attempts,
        },
        Sending::Sent | Sending::Undeliverable { .. } => Change::Settled,
    })
}

/// Sends the mail `kind` about the order `owed` names at `now` (unix
/// seconds), from the mailroom: checks it is the shopper's to get, claims
/// it, mails it, records how it went.
pub(crate) async fn send(
    room: &Mailroom,
    owed: &OwedMail,
    kind: ShopMailKind,
    now: u64,
) -> anyhow::Result<Outcome> {
    let tenant_id = owed.tenant_id.as_str();
    // A parcel's mail is keyed by its order and its number, an offer of
    // replacements by its order and the moment it was made, goods taken
    // out by the order and the version they left at, and the documents of
    // an exchange by the order and the exchange's invoice.
    let numbered = kind.is_parcel_mail()
        || matches!(
            kind,
            ShopMailKind::OrderReplacement
                | ShopMailKind::OrderGoodsRemoved
                | ShopMailKind::OrderDocuments
        );
    let (order_id, number) = match owed.stream_id.split_once('/') {
        Some((order_id, number)) if numbered => (order_id, Some(number)),
        _ => (owed.stream_id.as_str(), None),
    };
    if numbered && number.is_none() {
        tracing::error!(tenant = %tenant_id, row = %owed.stream_id, mail = kind.key(), "a mail keyed by a parcel, an offer, goods taken out or an exchange that names none; dropped");
        return Ok(Outcome::Dropped);
    }
    let orders = timada_orders::Command::new(room.store.clone(), tenant_id);
    // Read whole: what is written with the event (a discount, the shipping)
    // is in the same commit.
    let Some(order) = orders.load_order(order_id).await? else {
        return Ok(Outcome::Left);
    };
    // Money the merchant collected outside timada was never taken from the
    // card: the two settled it between them, and the mail would say
    // otherwise.
    if kind == ShopMailKind::OrderPaid && order.settled_outside.is_some() {
        return Ok(Outcome::Dropped);
    }
    let Some(shop) = timada_tenancy::Command(room.store.clone())
        .load_tenant(tenant_id)
        .await?
    else {
        return Ok(Outcome::Left);
    };
    // A parcel's mail goes out only from a shop that turned it on, and only
    // while the parcel is still that far: one delivered meanwhile is not
    // told it is out for delivery.
    let parcel = match number.filter(|_| kind.is_parcel_mail()) {
        Some(number) => {
            if !shop.sends_parcel_mail(kind) {
                return Ok(Outcome::Dropped);
            }
            let parcel = orders
                .load_shipment(order_id)
                .await?
                .and_then(|shipment| {
                    shipment
                        .parcels
                        .into_iter()
                        .find(|parcel| parcel.number == number)
                })
                .filter(|parcel| parcel_mail_kind(parcel.status()) == Some(kind));
            let Some(parcel) = parcel else {
                return Ok(Outcome::Dropped);
            };
            Some(parcel)
        }
        None => None,
    };
    // The offers this mail tells of: those made at that moment and still
    // standing. Answered or taken back since, nobody is told.
    let made_at = number
        .filter(|_| kind == ShopMailKind::OrderReplacement)
        .and_then(|at| at.parse::<u64>().ok());
    let offers: Vec<&timada_orders::ReplacementOffer> = order
        .replacement_offers
        .iter()
        .filter(|offer| Some(offer.offered_at) == made_at)
        .collect();
    if kind == ShopMailKind::OrderReplacement && (offers.is_empty() || !order.may_replace()) {
        return Ok(Outcome::Dropped);
    }
    // The goods this mail tells of: those that left at that version, with
    // nothing sent in their place, on an order that goes on without them.
    // One cancelled whole (they were all it held, or it was cancelled
    // since) has its cancellation's mail, which says where the money goes.
    let removed = number
        .filter(|_| kind == ShopMailKind::OrderGoodsRemoved)
        .and_then(|version| version.parse::<u16>().ok())
        .and_then(|version| {
            order
                .replacements
                .iter()
                .find(|answer| answer.version == version)
        })
        .filter(|answer| answer.accepted.is_none() && !answer.by_shopper);
    if kind == ShopMailKind::OrderGoodsRemoved
        && (removed.is_none()
            || order.pending_cancellation.is_some()
            || order.status == OrderStatus::Cancelled)
    {
        return Ok(Outcome::Dropped);
    }
    // The exchange this mail tells of: the one whose invoice the row
    // names, with its two documents. An invoice the order knows no exchange
    // for is told to nobody; documents this node cannot read yet (the
    // invoice's number is reserved before its own stream is written) are
    // looked for again in a moment.
    let exchange = match number.filter(|_| kind == ShopMailKind::OrderDocuments) {
        Some(document_id) => {
            let Some((answer, taken)) = order.exchanges().find(|(answer, _)| {
                timada_invoicing::exchange_invoice_id(&order.id, &answer.version.to_string())
                    == document_id
            }) else {
                return Ok(Outcome::Dropped);
            };
            let invoicing = timada_invoicing::Command::new(room.store.clone(), tenant_id);
            let Some(documents) = invoicing
                .load_exchange(&order.id, &answer.version.to_string())
                .await?
            else {
                return Ok(Outcome::Later(now + DOCUMENTS_LOOK_AGAIN_SECS));
            };
            Some((answer, taken, documents))
        }
        None => None,
    };
    // The mail's name on the order's mail streams. The news of a parcel on
    // its way is named by the day it goes out, and goes out once the last
    // one (today's or yesterday's) is a day old, if the carrier said
    // anything since.
    let mail = match (number, &parcel) {
        (Some(number), Some(parcel)) if kind == ShopMailKind::ParcelUpdate => {
            let today = now / DAY_SECS;
            let mut last_sent = None;
            for day in [today, today.saturating_sub(1)] {
                let name = daily_parcel_mail(kind.key(), number, day);
                let sent_at = orders
                    .load_order_mail(order_id, &name)
                    .await?
                    .and_then(|mail| mail.sent_at);
                last_sent = last_sent.max(sent_at);
            }
            if let Some(sent_at) = last_sent {
                if parcel.updated_at <= sent_at {
                    return Ok(Outcome::Dropped);
                }
                if now < sent_at + PARCEL_UPDATE_EVERY_SECS {
                    return Ok(Outcome::Later(sent_at + PARCEL_UPDATE_EVERY_SECS));
                }
            }
            daily_parcel_mail(kind.key(), number, today)
        }
        (Some(number), _) => parcel_mail(kind.key(), number),
        (None, _) => kind.key().to_owned(),
    };
    let mail = mail.as_str();
    let cx = Cx::new().with_shared(room.mail.clone());
    // The platform's server speaks for the orders the checkout placed alone.
    // A provider that does not answer is asked again at the next look; one
    // that knows no such payment settles it: the shopper has the order's
    // page.
    if !context::<ShopMail>(&cx).has_shop_mails_server(&shop) {
        match room.payments.order_payment(&shop, &order).await {
            Ok(OrderPayment::Held | OrderPayment::Gone) => {}
            Ok(OrderPayment::Unknown) => {
                tracing::warn!(tenant = %tenant_id, order = %order.id, mail = kind.key(), "order mail not sent: the provider knows no payment of this order, and the platform's server would send it");
                return Ok(Outcome::Dropped);
            }
            Err(err) => {
                tracing::warn!(tenant = %tenant_id, order = %order.id, mail = kind.key(), error = %format!("{err:#}"), "order mail not sent yet: the payment provider did not answer, and the platform's server would send it");
                return Ok(Outcome::Left);
            }
        }
    }
    // The order's page asks who reads it; the mails about a parcel link to
    // the page that says where it is, which their link alone opens.
    // Under the address the shopper read the shop at, else the one of the
    // language the mail is written in (#1109).
    let read_in = crate::mail_links::languages_of(&room.store, tenant_id).await?;
    let link = orders.storefront_address().await?.map(|address| {
        let address = crate::mail_links::read_at(
            &address,
            read_in.as_ref(),
            &[
                order.language.as_deref(),
                Some(shop.mail_language_for(kind, order.language.as_deref())),
            ],
            Some(&order.shipping.country),
        );
        if kind == ShopMailKind::OrderShipped || kind.is_parcel_mail() {
            context::<ParcelLinks>(&cx).page(&address, tenant_id, &order.id)
        } else {
            format!("{address}/orders/{}", order.id)
        }
    });
    // What the checkout said of taxes asked for at the door, said again
    // by the confirmation.
    let taxes_at_delivery = kind == ShopMailKind::OrderConfirmation
        && crate::payments::costs::taxed_at_delivery(&room.store, tenant_id, &order).await?;
    if !orders
        .claim_order_mail(
            &order.id,
            mail,
            owed.expires_at.max(0) as u64,
            claimant(room, now),
        )
        .await?
    {
        return Ok(Outcome::Left);
    }
    let link = link.as_deref();
    let sent = attempt(async {
        if let Some(parcel) = &parcel {
            return send_parcel_news(&cx, &shop, &order, kind, parcel, link).await;
        }
        match kind {
            ShopMailKind::OrderPaid => send_order_paid(&cx, &shop, &order, link).await,
            ShopMailKind::OrderShipped => send_order_shipped(&cx, &shop, &order, link).await,
            ShopMailKind::OrderCancelled => send_order_cancelled(&cx, &shop, &order, link).await,
            ShopMailKind::OrderReplacement => {
                send_order_replacement(&cx, &shop, &order, &offers, link).await
            }
            ShopMailKind::OrderDocuments => match &exchange {
                Some((answer, taken, documents)) => {
                    send_order_documents(
                        &cx,
                        &shop,
                        &order,
                        (answer, taken),
                        (&documents.credit_note.label, &documents.invoice.label),
                        link,
                    )
                    .await
                }
                // Dropped above.
                None => Ok(()),
            },
            ShopMailKind::OrderGoodsRemoved => match removed {
                Some(answer) => send_order_goods_removed(&cx, &shop, &order, answer, link).await,
                // Dropped above: a mail of this kind with no goods never
                // gets here.
                None => Ok(()),
            },
            _ => send_order_confirmation_saying(&cx, &shop, &order, link, taxes_at_delivery).await,
        }
    })
    .await;
    match sent {
        Attempt::Sent => {
            tracing::info!(tenant = %tenant_id, order = %order.id, mail = kind.key(), "order mail sent");
            orders.record_order_mail_sent(&order.id, mail).await?;
            Ok(Outcome::Sent)
        }
        Attempt::Undeliverable(reason) => {
            tracing::warn!(tenant = %tenant_id, order = %order.id, mail = kind.key(), %reason, "order mail not deliverable");
            orders
                .record_order_mail_undeliverable(&order.id, mail, &reason)
                .await?;
            Ok(Outcome::Recorded)
        }
        Attempt::NotSent(reason) => {
            tracing::warn!(tenant = %tenant_id, order = %order.id, mail = kind.key(), %reason, "order mail not sent; deferred");
            orders
                .record_order_mail_not_sent(&order.id, mail, &room.node, &reason, now)
                .await?;
            Ok(Outcome::Deferred)
        }
    }
}

#[cfg(test)]
mod tests {
    use evento::{Evento, Turso};
    use timada_core::{MailStatus, RETRY_DELAYS_SECS, Sending};
    use timada_orders::{PROVIDER_STRIPE, Payment, ShippingAddress};
    use timada_tenancy::{ConfigurePayments, CreateTenant, TenantState};
    use topcoat::mail::{Mailbox, MemoryTransport, Transport};

    use super::*;
    use crate::code_mails::tests::{mail_context, vault};
    use crate::mail_fault::fake_smtp;
    use crate::mailroom::tests::{room_paid_through, rows, store};
    use crate::payments::fake::FakeGateway;

    const ORDER: &str = "order-1";
    const CART: &str = "cart-1";
    const PAYMENT: &str = "pi_1";

    /// A shop paid through `gateway`, with an order placed for a payment the
    /// gateway holds; the shop.
    async fn shop_with_order(store: &Turso, room: &Mailroom, gateway: &FakeGateway) -> TenantState {
        let evento = Evento::new(store.clone());
        let tenancy = timada_tenancy::Command(evento.clone());
        let shop = tenancy
            .create_tenant(CreateTenant {
                name: "Acme Tea".to_owned(),
                owner_user_id: "user-alice".to_owned(),
            })
            .await
            .unwrap();
        tenancy
            .configure_payments(
                "user-alice",
                &shop.id,
                ConfigurePayments {
                    provider: PROVIDER_STRIPE.into(),
                    publishable_key: "pk_test_123".into(),
                    secret_key_sealed: room.payments.seal(&shop.id, "sk_test_good").unwrap(),
                    webhook_secret_sealed: room.payments.seal(&shop.id, "whsec_test").unwrap(),
                },
            )
            .await
            .unwrap();
        gateway.hold(PAYMENT, &shop.id, CART, 1000);
        evento::append(ORDER)
            .tenant(&shop.id)
            .original_version(0)
            .event(&Placed {
                reference: "K7Q4-MZP2".to_owned(),
                cart_id: CART.to_owned(),
                email: "ada@example.com".to_owned(),
                shipping: ShippingAddress::default(),
                note: None,
                lines: Vec::new(),
                currency: "EUR".to_owned(),
                total_cents: 1000,
                payment: Payment {
                    provider: PROVIDER_STRIPE.to_owned(),
                    payment_id: PAYMENT.to_owned(),
                    amount_cents: 1000,
                    currency: "EUR".to_owned(),
                    capture_before: None,
                },
                supplier: None,
                placed_by: "storefront".to_owned(),
            })
            .commit(&evento)
            .await
            .unwrap();
        tenancy.load_tenant(&shop.id).await.unwrap().unwrap()
    }

    /// A mailroom for `node` over `store`, mailing through `transport` and
    /// asking `gateway` about the payments.
    fn node(
        store: &Turso,
        transport: impl Transport + 'static,
        gateway: &Arc<FakeGateway>,
        node: &str,
    ) -> Arc<Mailroom> {
        room_paid_through(
            store,
            mail_context(transport),
            vault(),
            gateway.clone(),
            node,
        )
    }

    async fn pass(store: &Turso, room: &Arc<Mailroom>) {
        subscription::<Turso>(room.clone())
            .ephemeral()
            .no_retry()
            .run_once(store)
            .await
            .expect("a pass never fails for a mail");
    }

    /// A pass and a sweep at `now`: what a node does with a new intent.
    async fn run(store: &Turso, room: &Arc<Mailroom>, now: u64) -> usize {
        pass(store, room).await;
        // The pass stamped the rows with the clock, which may have ticked
        // past the test's `now` meanwhile: sweep at whichever is later. A
        // failed send is stamped with that later time too, so a test reads
        // its retry off the stream rather than reckon it from `now`.
        room.sweep(now.max(crate::auth::now())).await.unwrap()
    }

    async fn mail_of(store: &Turso, shop: &TenantState, kind: ShopMailKind) -> Sending {
        timada_orders::Command::new(Evento::new(store.clone()), &shop.id)
            .load_order_mail(ORDER, kind.key())
            .await
            .unwrap()
            .map(|mail| mail.sending)
            .unwrap_or_default()
    }

    /// The order's mails as the merchant's page reads them.
    async fn shown(store: &Turso, shop: &TenantState) -> Vec<(String, MailStatus)> {
        let db = crate::db::Db::from(store.clone());
        timada_orders::read_model_subscription::<Turso>(db.clone())
            .ephemeral()
            .run_once(store)
            .await
            .unwrap();
        timada_orders::order_mails(&db, &shop.id, ORDER)
            .await
            .unwrap()
            .into_iter()
            .map(|mail| (mail.mail.clone(), mail.status()))
            .collect()
    }

    /// Two nodes see the order placed; one mails its confirmation, under
    /// the shop's name, and the other finds it taken.
    #[tokio::test]
    async fn an_order_confirmation_is_mailed_once_however_many_nodes_see_it() {
        let store = store().await;
        let gateway = FakeGateway::new();
        let transport = MemoryTransport::new();
        let node_a = node(&store, transport.clone(), &gateway, "node-a");
        let node_b = node(&store, transport.clone(), &gateway, "node-b");
        let shop = shop_with_order(&store, &node_a, &gateway).await;
        let now = crate::auth::now();

        assert_eq!(run(&store, &node_a, now).await, 1);
        assert_eq!(run(&store, &node_b, now).await, 0);
        assert_eq!(run(&store, &node_a, now).await, 0);

        let mails = transport.sent();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to(), [Mailbox::new("ada@example.com").unwrap()]);
        assert_eq!(mails[0].subject(), "Your Acme Tea order K7Q4-MZP2");
        assert_eq!(
            mail_of(&store, &shop, ShopMailKind::OrderConfirmation).await,
            Sending::Sent
        );
        assert_eq!(
            shown(&store, &shop).await,
            [("order_confirmation".to_owned(), MailStatus::Sent)]
        );
        // The passes after the send see it settled on the mail's stream.
        pass(&store, &node_a).await;
        pass(&store, &node_b).await;
        assert!(rows(&store).await.is_empty());
    }

    /// A shop's server that does not answer defers the mail: the merchant's
    /// page says so, and the retry, due later, goes out from whichever node
    /// looks.
    #[tokio::test]
    async fn a_server_that_does_not_answer_defers_the_mail_until_the_retry() {
        let store = store().await;
        let gateway = FakeGateway::new();
        let down = node(
            &store,
            fake_smtp::transport(fake_smtp::closed_port()),
            &gateway,
            "node-a",
        );
        let shop = shop_with_order(&store, &down, &gateway).await;
        let now = crate::auth::now();

        assert_eq!(run(&store, &down, now).await, 0);
        let mail = mail_of(&store, &shop, ShopMailKind::OrderConfirmation).await;
        let Sending::Deferred {
            retry_at,
            attempts: 1,
            ..
        } = mail
        else {
            panic!("{mail:?}");
        };
        assert_eq!(
            shown(&store, &shop).await,
            [("order_confirmation".to_owned(), MailStatus::Retrying)]
        );
        // Not before the retry is due.
        assert_eq!(run(&store, &down, retry_at - 1).await, 0);
        assert_eq!(
            mail_of(&store, &shop, ShopMailKind::OrderConfirmation)
                .await
                .attempts(),
            1
        );
        // The pass handled the three events of the mail's stream: the table
        // counts the one try they record (#521).
        assert_eq!(rows(&store).await[0].attempts, 1);

        let transport = MemoryTransport::new();
        let back = node(&store, transport.clone(), &gateway, "node-b");
        assert_eq!(run(&store, &back, retry_at).await, 1);
        assert_eq!(transport.sent().len(), 1);
        assert_eq!(
            mail_of(&store, &shop, ShopMailKind::OrderConfirmation).await,
            Sending::Sent
        );
    }

    /// A shop's server down for good: every try of the schedule fails, and
    /// the last gives the mail up. The cluster page counts the tries the
    /// mail's stream made, however many of its events each pass handled
    /// (#521).
    #[tokio::test]
    async fn a_server_down_for_good_gives_the_mail_up_after_the_schedule() {
        let store = store().await;
        let gateway = FakeGateway::new();
        let down = node(
            &store,
            fake_smtp::transport(fake_smtp::closed_port()),
            &gateway,
            "node-a",
        );
        let shop = shop_with_order(&store, &down, &gateway).await;

        assert_eq!(run(&store, &down, crate::auth::now()).await, 0);
        for tried in 1..=RETRY_DELAYS_SECS.len() {
            let mail = mail_of(&store, &shop, ShopMailKind::OrderConfirmation).await;
            let Sending::Deferred { retry_at, .. } = mail else {
                panic!("try {tried}: {mail:?}");
            };
            assert_eq!(run(&store, &down, retry_at).await, 0);
        }
        let tries = RETRY_DELAYS_SECS.len() as u32 + 1;
        let mail = mail_of(&store, &shop, ShopMailKind::OrderConfirmation).await;
        assert!(
            matches!(&mail, Sending::Failed { attempts, .. } if *attempts == tries),
            "{mail:?}"
        );
        pass(&store, &down).await;
        let owed = rows(&store).await;
        assert_eq!(owed.len(), 1);
        assert!(owed[0].failed);
        assert_eq!(owed[0].attempts, i64::from(tries));
    }

    /// The platform's server speaks for the orders the checkout placed
    /// alone: a payment the provider does not know drops the mail, a
    /// provider that does not answer leaves it for the next look. A payment
    /// mail of an order settled outside is nobody's to get.
    #[tokio::test]
    async fn the_platforms_server_mails_about_the_orders_the_provider_knows() {
        let store = store().await;
        let gateway = FakeGateway::new();
        let transport = MemoryTransport::new();
        let room = node(&store, transport.clone(), &gateway, "node-a");
        let shop = shop_with_order(&store, &room, &gateway).await;
        let now = crate::auth::now();

        // The provider is away: the mail waits, unclaimed.
        gateway.set_down(Some("stripe is away"));
        assert_eq!(run(&store, &room, now).await, 0);
        assert_eq!(
            mail_of(&store, &shop, ShopMailKind::OrderConfirmation).await,
            Sending::Pending
        );
        let waiting = rows(&store).await;
        assert_eq!(waiting.len(), 1);
        assert!(waiting[0].due_at > now as i64, "put off to the next look");
        // Back, and the payment known: sent.
        gateway.set_down(None);
        assert_eq!(room.sweep(waiting[0].due_at as u64).await.unwrap(), 1);
        assert_eq!(transport.sent().len(), 1);

        // A mail about an order whose payment the provider never saw.
        let orders = timada_orders::Command::new(Evento::new(store.clone()), &shop.id);
        evento::append("order-forged")
            .tenant(&shop.id)
            .original_version(0)
            .event(&Placed {
                reference: "FORGED-1".to_owned(),
                cart_id: "cart-forged".to_owned(),
                email: "anyone@example.com".to_owned(),
                shipping: ShippingAddress::default(),
                note: None,
                lines: Vec::new(),
                currency: "EUR".to_owned(),
                total_cents: 1000,
                payment: Payment {
                    provider: PROVIDER_STRIPE.to_owned(),
                    payment_id: "pi_forged".to_owned(),
                    amount_cents: 1000,
                    currency: "EUR".to_owned(),
                    capture_before: None,
                },
                supplier: None,
                placed_by: "forged".to_owned(),
            })
            .commit(&Evento::new(store.clone()))
            .await
            .unwrap();
        assert_eq!(run(&store, &room, now).await, 0);
        assert_eq!(transport.sent().len(), 1, "nothing more went out");
        assert!(
            orders
                .load_order_mail("order-forged", "order_confirmation")
                .await
                .unwrap()
                .is_none(),
            "never claimed"
        );
        assert!(rows(&store).await.is_empty(), "dropped");

        // The money was settled outside: no payment mail.
        evento::append(ORDER)
            .tenant(&shop.id)
            .original_version(1)
            .event(&timada_orders::aggregator::SettledOutside {
                note: None,
                settled_by: "user-alice".to_owned(),
            })
            .commit(&Evento::new(store.clone()))
            .await
            .unwrap();
        room.record(
            Kind::OrderMail(ShopMailKind::OrderPaid),
            &shop.id,
            ORDER,
            Change::Owed {
                version: 2,
                expires_at: now + ORDER_MAIL_WINDOW_SECS,
            },
            now,
        )
        .await
        .unwrap();
        assert_eq!(room.sweep(now).await.unwrap(), 0);
        assert_eq!(transport.sent().len(), 1);
        assert!(rows(&store).await.is_empty());
        assert_eq!(
            mail_of(&store, &shop, ShopMailKind::OrderPaid).await,
            Sending::Pending
        );
    }

    /// A delivery first recorded twelve days after the parcel was handed
    /// over, as a real one was in 2026-12, is mailed to no one.
    #[tokio::test]
    async fn a_delivery_heard_of_days_late_is_not_mailed() {
        use timada_orders::{ParcelNews, ParcelStep};

        let store = store().await;
        let gateway = FakeGateway::new();
        let transport = MemoryTransport::new();
        let room = node(&store, transport.clone(), &gateway, "node-a");
        let shop = shop_with_order(&store, &room, &gateway).await;
        let now = crate::auth::now();
        let orders = timada_orders::Command::new(Evento::new(store.clone()), &shop.id);
        // The confirmation.
        assert_eq!(run(&store, &room, now).await, 1);
        let news = ParcelNews {
            number: "LZ1".to_owned(),
            steps: vec![ParcelStep {
                at: now - 12 * DAY_SECS,
                description: "Package delivered.".to_owned(),
                ..ParcelStep::default()
            }],
            ..ParcelNews::default()
        };
        assert!(
            orders
                .record_parcel_tracking("timada-aliexpress", ORDER, news)
                .await
                .unwrap()
        );
        assert_eq!(run(&store, &room, now).await, 0);
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);
        assert_eq!(transport.sent().len(), 1);
    }

    /// Goods a paid order's supplier will not send leave it when the shop's
    /// time to offer something is over: the shopper is mailed which, and
    /// what goes back. Goods they took out themselves on the shop are told
    /// there, and goods that were all the order held leave it to the
    /// cancellation's mail.
    #[tokio::test]
    async fn goods_taken_out_of_an_order_are_told_to_the_shopper_who_did_not_take_them_out() {
        use timada_orders::{Declined, OrderLine, ReplacementChoice};

        let store = store().await;
        let gateway = FakeGateway::new();
        let transport = MemoryTransport::new();
        let room = node(&store, transport.clone(), &gateway, "node-a");
        let shop = shop_with_order(&store, &room, &gateway).await;
        let evento = Evento::new(store.clone());
        let orders = timada_orders::Command::new(evento.clone(), &shop.id);
        // Another order of the shop, of three products a supplier sends.
        const SENT: &str = "order-2";
        let line =
            |product_id: &str, name: &str, unit_amount_cents: u64, quantity: u32| OrderLine {
                product_id: product_id.to_owned(),
                name: name.to_owned(),
                unit_amount_cents,
                quantity,
                ..Default::default()
            };
        gateway.hold("pi_2", &shop.id, "cart-2", 4100);
        evento::append(SENT)
            .tenant(&shop.id)
            .original_version(0)
            .event(&Placed {
                reference: "B3N8-TR5W".to_owned(),
                cart_id: "cart-2".to_owned(),
                email: "ada@example.com".to_owned(),
                shipping: ShippingAddress::default(),
                note: None,
                lines: vec![
                    line("mug", "Mug", 1250, 2),
                    line("plate", "Plate", 900, 1),
                    line("bowl", "Bowl", 700, 1),
                ],
                currency: "EUR".to_owned(),
                total_cents: 4100,
                payment: Payment {
                    provider: PROVIDER_STRIPE.to_owned(),
                    payment_id: "pi_2".to_owned(),
                    amount_cents: 4100,
                    currency: "EUR".to_owned(),
                    capture_before: None,
                },
                supplier: Some("aliexpress".to_owned()),
                placed_by: "storefront".to_owned(),
            })
            .commit(&evento)
            .await
            .unwrap();
        let dashboard = crate::payments::DASHBOARD_ACTOR;
        orders
            .begin_supplier_order(dashboard, SENT, "aliexpress", 0)
            .await
            .unwrap();
        orders.request_capture(dashboard, SENT).await.unwrap();
        orders
            .record_payment(dashboard, SENT, "pi_2", 4100)
            .await
            .unwrap();
        let now = crate::auth::now();
        // The two confirmations.
        assert_eq!(run(&store, &room, now).await, 2);

        // The supplier closed the mugs, and the shop offered nothing in time.
        orders
            .record_unfilled_line(dashboard, SENT, "mug", None, "aliexpress", "Closed.")
            .await
            .unwrap();
        let settled = orders
            .expire_missing(dashboard, SENT, "mug", None, u64::MAX, 0)
            .await
            .unwrap();
        assert_eq!(settled, Some(Declined::Dropped));
        assert_eq!(run(&store, &room, now).await, 1);
        let mails = transport.sent();
        assert_eq!(mails.len(), 3);
        assert_eq!(mails[2].to(), [Mailbox::new("ada@example.com").unwrap()]);
        assert_eq!(
            mails[2].subject(),
            "Part of your Acme Tea order B3N8-TR5W cannot be sent"
        );
        let body = format!("{:?}", mails[2]);
        for text in [
            "Mug",
            "× 2 is taken out of your order",
            "€25.00",
            "on its way back to you",
        ] {
            assert!(body.contains(text), "{text}: {body}");
        }
        let order = orders.load_order(SENT).await.unwrap().unwrap();
        let answer = order.replacements.last().unwrap();
        let mail = parcel_mail("order_goods_removed", &answer.version.to_string());
        assert_eq!(
            orders
                .load_order_mail(SENT, &mail)
                .await
                .unwrap()
                .unwrap()
                .sending,
            Sending::Sent
        );
        // Seen again (a pass over events read before): told already.
        pass(&store, &room).await;
        assert_eq!(run(&store, &room, now).await, 0);
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);
        orders
            .record_refund(dashboard, SENT, "re_1", 2500)
            .await
            .unwrap();

        // The plate is offered a product for, and the shopper takes their
        // money back on the shop instead: its page told them, and the
        // offer's mail, answered meanwhile, has nothing left to ask.
        orders
            .record_unfilled_line(dashboard, SENT, "plate", None, "aliexpress", "Closed.")
            .await
            .unwrap();
        let choice = ReplacementChoice {
            product_id: "dish".to_owned(),
            name: "Dish".to_owned(),
            unit_amount_cents: 800,
            ..Default::default()
        };
        orders
            .offer_replacement(
                "user-alice",
                SENT,
                "plate",
                None,
                vec![choice],
                now,
                DAY_SECS,
            )
            .await
            .unwrap();
        let declined = orders
            .decline_replacement(STOREFRONT_ACTOR, SENT, "plate", None, now)
            .await
            .unwrap();
        assert_eq!(declined, Declined::Dropped);
        assert_eq!(run(&store, &room, now).await, 0);
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);
        orders
            .record_refund(dashboard, SENT, "re_2", 900)
            .await
            .unwrap();

        // The bowl is all the order still holds: a member takes it out, the
        // order is to be cancelled, and its cancellation's mail will say so.
        orders
            .record_unfilled_line(dashboard, SENT, "bowl", None, "aliexpress", "Closed.")
            .await
            .unwrap();
        let whole = orders
            .refund_missing("user-alice", SENT, "bowl", None)
            .await
            .unwrap();
        assert!(matches!(whole, Declined::Cancelling(_)), "{whole:?}");
        assert_eq!(run(&store, &room, now).await, 0);
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);
        assert_eq!(transport.sent().len(), 3);
    }

    /// Goods of a paid order are replaced by others: once the exchange's
    /// credit note and invoice are issued the shopper is mailed their
    /// numbers, once, and the shop's page is answered every document of
    /// the order, which its live mark counts too (#1090).
    #[tokio::test]
    async fn the_documents_of_an_exchange_are_told_and_given_to_the_shopper() {
        use timada_invoicing::{
            Address, Ledger, NewCreditNote, NewExchange, NewInvoice, NewInvoiceLine, Seller,
            TaxDocument, tax::TaxProfile,
        };
        use timada_orders::{OrderLine, ReplacementChoice};

        use crate::cluster::LocalReads;

        let store = store().await;
        let gateway = FakeGateway::new();
        let transport = MemoryTransport::new();
        let room = node(&store, transport.clone(), &gateway, "node-a");
        let shop = shop_with_order(&store, &room, &gateway).await;
        let evento = Evento::new(store.clone());
        let orders = timada_orders::Command::new(evento.clone(), &shop.id);
        const SENT: &str = "order-2";
        let line =
            |product_id: &str, name: &str, unit_amount_cents: u64, quantity: u32| OrderLine {
                product_id: product_id.to_owned(),
                name: name.to_owned(),
                unit_amount_cents,
                quantity,
                ..Default::default()
            };
        gateway.hold("pi_2", &shop.id, "cart-2", 3400);
        evento::append(SENT)
            .tenant(&shop.id)
            .original_version(0)
            .event(&Placed {
                reference: "B3N8-TR5W".to_owned(),
                cart_id: "cart-2".to_owned(),
                email: "ada@example.com".to_owned(),
                shipping: ShippingAddress::default(),
                note: None,
                lines: vec![line("mug", "Mug", 1250, 2), line("plate", "Plate", 900, 1)],
                currency: "EUR".to_owned(),
                total_cents: 3400,
                payment: Payment {
                    provider: PROVIDER_STRIPE.to_owned(),
                    payment_id: "pi_2".to_owned(),
                    amount_cents: 3400,
                    currency: "EUR".to_owned(),
                    capture_before: None,
                },
                supplier: Some("aliexpress".to_owned()),
                placed_by: "storefront".to_owned(),
            })
            .commit(&evento)
            .await
            .unwrap();
        let dashboard = crate::payments::DASHBOARD_ACTOR;
        orders
            .begin_supplier_order(dashboard, SENT, "aliexpress", 0)
            .await
            .unwrap();
        orders.request_capture(dashboard, SENT).await.unwrap();
        orders
            .record_payment(dashboard, SENT, "pi_2", 3400)
            .await
            .unwrap();
        let now = crate::auth::now();
        let invoicing = timada_invoicing::Command::new(evento.clone(), &shop.id);
        let goods = |name: &str, quantity: u32, unit_amount_cents: u64| NewInvoiceLine {
            name: name.to_owned(),
            quantity,
            unit_amount_cents,
            tax_category: "standard".to_owned(),
            ..Default::default()
        };
        let buyer = Address {
            name: "Ada Lovelace".to_owned(),
            postal_code: "75002".to_owned(),
            city: "Paris".to_owned(),
            country: "FR".to_owned(),
            ..Default::default()
        };
        let first = invoicing
            .issue_invoice(
                NewInvoice {
                    company_id: "company-1".to_owned(),
                    tenant_id: shop.id.clone(),
                    series_code: String::new(),
                    order_id: SENT.to_owned(),
                    order_reference: "B3N8-TR5W".to_owned(),
                    paid_at: now,
                    payment_method: timada_invoicing::PAYMENT_METHOD_CARD.to_owned(),
                    seller: Seller {
                        address: Address {
                            name: "Acme SAS".to_owned(),
                            ..Default::default()
                        },
                        siret: "12002701600092".to_owned(),
                        vat_number: Some("FR85120027016".to_owned()),
                        ..Default::default()
                    },
                    buyer: buyer.clone(),
                    buyer_email: "ada@example.com".to_owned(),
                    delivery: buyer,
                    currency: "EUR".to_owned(),
                    lines: vec![goods("Mug", 2, 1250), goods("Plate", 1, 900)],
                    discount: None,
                    shipping: None,
                    total_cents: 3400,
                    issued_by: "test".to_owned(),
                    tax: TaxProfile {
                        vat_registered: true,
                        oss_registered: false,
                        uk_vat_registered: false,
                        ioss_registered: false,
                    },
                    buyer_vat_number: None,
                    vies_reference: None,
                    unchecked_vat_number: None,
                    euro_rate: None,
                    uk_vat_number: None,
                    pound_rate: None,
                },
                &Ledger(evento.clone()),
                now,
            )
            .await
            .unwrap();
        // The two confirmations and the payment's mail.
        assert_eq!(run(&store, &room, now).await, 3);

        // The supplier closed the mugs; the shopper takes cups for them.
        orders
            .record_unfilled_line(dashboard, SENT, "mug", None, "aliexpress", "Closed.")
            .await
            .unwrap();
        let cup = ReplacementChoice {
            product_id: "cup".to_owned(),
            name: "Cup".to_owned(),
            variant_label: Some("Blue".to_owned()),
            unit_amount_cents: 1250,
            ..Default::default()
        };
        orders
            .offer_replacement("user-alice", SENT, "mug", None, vec![cup], now, DAY_SECS)
            .await
            .unwrap();
        orders
            .accept_replacement(STOREFRONT_ACTOR, SENT, "mug", None, "cup", None, now)
            .await
            .unwrap();
        let order = orders.load_order(SENT).await.unwrap().unwrap();
        let (answer, _) = order.exchanges().next().expect("an exchange");
        let key = answer.version.to_string();
        // The offer's mail has nothing left to ask.
        assert_eq!(run(&store, &room, now).await, 0);
        let shown = || async {
            let (status, body) = crate::store_carts::documents(
                &crate::store_carts::gateway(evento.clone(), &shop.id),
                &LocalReads(evento.clone()),
                SENT,
            )
            .await
            .unwrap();
            assert_eq!(status, topcoat::router::StatusCode::OK);
            let documents: Vec<TaxDocument> = serde_json::from_value(body).unwrap();
            documents
                .into_iter()
                .map(|document| document.label)
                .collect::<Vec<_>>()
        };
        let mark = || async {
            crate::store_carts::order_mark(&LocalReads(evento.clone()), &shop.id, SENT)
                .await
                .unwrap()
                .unwrap()
        };
        assert_eq!(shown().await, std::slice::from_ref(&first.label));
        // Not issued yet, the exchange's two are listened for already.
        let (stands, later) = mark().await;
        assert_eq!(stands, "paid/1/");
        assert_eq!(later.len(), 2);

        let exchange = invoicing
            .issue_exchange(
                NewExchange {
                    order_id: SENT.to_owned(),
                    key: key.clone(),
                    earlier: Vec::new(),
                    returned: vec![goods("Mug", 2, 1250)],
                    sent: vec![goods("Cup", 2, 1250)],
                    discount_cents: 0,
                    issued_by: "test".to_owned(),
                },
                now + 60,
            )
            .await
            .unwrap();
        assert_eq!(run(&store, &room, now + 60).await, 1);
        let mails = transport.sent();
        let told = mails.last().unwrap();
        assert_eq!(told.to(), [Mailbox::new("ada@example.com").unwrap()]);
        assert_eq!(
            told.subject(),
            "New documents for your Acme Tea order B3N8-TR5W"
        );
        let body = format!("{told:?}");
        for text in [
            "Mug",
            "× 2 could not be sent",
            "Cup · Blue",
            exchange.credit_note.label.as_str(),
            exchange.invoice.label.as_str(),
        ] {
            assert!(body.contains(text), "{text}: {body}");
        }
        // Seen again: told already.
        pass(&store, &room).await;
        assert_eq!(run(&store, &room, now + 60).await, 0);
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);

        // The shop's page is given the three, as they were issued, and a
        // refund's credit note after them; the mark counts what it shows.
        assert_eq!(
            shown().await,
            [
                first.label.clone(),
                exchange.credit_note.label.clone(),
                exchange.invoice.label.clone()
            ]
        );
        assert_eq!(mark().await.0, "paid/3/");
        orders
            .record_refund(dashboard, SENT, "re_1", 900)
            .await
            .unwrap();
        let credit = invoicing
            .issue_credit_note(
                NewCreditNote {
                    order_id: SENT.to_owned(),
                    refund_id: "re_1".to_owned(),
                    amount_cents: 900,
                    issued_by: "test".to_owned(),
                    ..Default::default()
                },
                now + 120,
            )
            .await
            .unwrap();
        assert_eq!(
            shown().await,
            [
                first.label,
                exchange.credit_note.label,
                exchange.invoice.label,
                credit.label
            ]
        );
        let (stands, later) = mark().await;
        assert_eq!(stands, "paid/4/");
        assert_eq!(later.len(), 3);
        // A refund's credit note owes no mail of this kind.
        assert_eq!(run(&store, &room, now + 120).await, 0);
    }

    /// A shop that turned a parcel's mails on tells its shopper once per
    /// parcel when it gets that far; a shop that did not tells nothing, nor
    /// is anything told of a parcel on its way.
    #[tokio::test]
    async fn a_parcels_news_is_mailed_once_per_parcel_unless_the_shop_turned_it_off() {
        use timada_orders::{ParcelNews, ParcelStep};

        let store = store().await;
        let gateway = FakeGateway::new();
        let transport = MemoryTransport::new();
        let room = node(&store, transport.clone(), &gateway, "node-a");
        let shop = shop_with_order(&store, &room, &gateway).await;
        let now = crate::auth::now();
        let orders = timada_orders::Command::new(Evento::new(store.clone()), &shop.id);
        let tell = |number: &'static str, said: &'static [&'static str]| {
            let orders = &orders;
            async move {
                let steps = said
                    .iter()
                    .enumerate()
                    .map(|(at, description)| ParcelStep {
                        at: now + at as u64,
                        description: (*description).to_owned(),
                        ..ParcelStep::default()
                    })
                    .collect();
                let news = ParcelNews {
                    number: number.to_owned(),
                    steps,
                    ..ParcelNews::default()
                };
                assert!(
                    orders
                        .record_parcel_tracking("timada-aliexpress", ORDER, news)
                        .await
                        .unwrap()
                );
            }
        };
        // The confirmation, then the news of a parcel on its way.
        assert_eq!(run(&store, &room, now).await, 1);
        tell("LP1", &["Departed from origin country"]).await;
        assert_eq!(run(&store, &room, now).await, 1);
        let update = transport.sent()[1].clone();
        assert_eq!(
            update.subject(),
            "On its way: your Acme Tea order K7Q4-MZP2"
        );
        let body = format!("{update:?}");
        assert!(body.contains("Departed from origin country"), "{body}");
        // The same news seen again (a pass over events read before) is told
        // already.
        assert_eq!(run(&store, &room, now).await, 0);
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);
        // More news the same day waits for the last mail to be a day old,
        // then goes with the latest steps, the newest first.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let arrived: &[&str] = &["Departed from origin country", "Arrived in France"];
        tell("LP1", arrived).await;
        assert_eq!(run(&store, &room, now).await, 0);
        let waiting = rows(&store).await;
        assert_eq!(waiting.len(), 1, "{waiting:?}");
        assert_eq!(waiting[0].kind, "parcel_update");
        let due = waiting[0].due_at as u64;
        assert!(
            due >= now + PARCEL_UPDATE_EVERY_SECS && due <= now + PARCEL_UPDATE_EVERY_SECS + 60,
            "{due} against {now}"
        );
        assert_eq!(room.sweep(due - 1).await.unwrap(), 0);
        assert_eq!(room.sweep(due).await.unwrap(), 1);
        let body = format!("{:?}", transport.sent()[2]);
        let (newest, oldest) = (
            body.find("Arrived in France").expect("the newest step"),
            body.find("Departed from origin country")
                .expect("the oldest"),
        );
        assert!(newest < oldest, "{body}");
        pass(&store, &room).await;
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);
        let updates = [
            daily_parcel_mail("parcel_update", "LP1", now / DAY_SECS),
            daily_parcel_mail("parcel_update", "LP1", due / DAY_SECS),
        ];
        assert_ne!(updates[0], updates[1]);

        // Out for delivery, in a shop that turned that mail off: dropped.
        let picks = ["parcel_delivered".to_owned(), "parcel_problem".to_owned()];
        timada_tenancy::Command(Evento::new(store.clone()))
            .set_parcel_mails("user-alice", &shop.id, &picks)
            .await
            .unwrap();
        tell("LP1", &["Departed from origin country", "Out for delivery"]).await;
        assert_eq!(run(&store, &room, now).await, 0);
        assert!(rows(&store).await.is_empty());
        assert_eq!(transport.sent().len(), 3);

        tell(
            "LP1",
            &[
                "Departed from origin country",
                "Out for delivery",
                "Package delivered",
            ],
        )
        .await;
        assert_eq!(run(&store, &room, now).await, 1);
        let mails = transport.sent();
        assert_eq!(mails.len(), 4);
        assert_eq!(mails[3].to(), [Mailbox::new("ada@example.com").unwrap()]);
        assert_eq!(
            mails[3].subject(),
            "Delivered: your Acme Tea order K7Q4-MZP2"
        );
        let body = format!("{:?}", mails[3]);
        assert!(body.contains("LP1"), "{body}");
        assert!(
            body.contains("The carrier says: Package delivered"),
            "{body}"
        );
        let delivered = parcel_mail("parcel_delivered", "LP1");
        assert_eq!(
            orders
                .load_order_mail(ORDER, &delivered)
                .await
                .unwrap()
                .unwrap()
                .sending,
            Sending::Sent
        );
        pass(&store, &room).await;
        assert!(rows(&store).await.is_empty(), "{:?}", rows(&store).await);

        // More news of a parcel still delivered: told already.
        tell(
            "LP1",
            &[
                "Departed from origin country",
                "Out for delivery",
                "Package delivered",
                "Signed by recipient",
            ],
        )
        .await;
        assert_eq!(run(&store, &room, now).await, 0);
        assert!(rows(&store).await.is_empty());

        // Another parcel of the order has its own mails: one in trouble,
        // then delivered after all.
        tell("LP2", &["Delivery attempted: nobody was home"]).await;
        assert_eq!(run(&store, &room, now).await, 1);
        tell("LP2", &["Delivery attempted: nobody was home", "Delivered"]).await;
        assert_eq!(run(&store, &room, now).await, 1);
        let subjects: Vec<String> = transport
            .sent()
            .iter()
            .skip(4)
            .map(|mail| mail.subject().to_owned())
            .collect();
        assert_eq!(
            subjects,
            [
                "A problem with the delivery of your Acme Tea order K7Q4-MZP2",
                "Delivered: your Acme Tea order K7Q4-MZP2",
            ]
        );
        let mut told: Vec<String> = shown(&store, &shop)
            .await
            .into_iter()
            .filter(|(_, status)| *status == MailStatus::Sent)
            .map(|(mail, _)| mail)
            .collect();
        told.sort();
        let mut expected = vec![
            "order_confirmation".to_owned(),
            "parcel_delivered/LP1".to_owned(),
            "parcel_delivered/LP2".to_owned(),
            "parcel_problem/LP2".to_owned(),
        ];
        expected.extend(updates);
        expected.sort();
        assert_eq!(told, expected);
        pass(&store, &room).await;
        assert!(rows(&store).await.is_empty());
    }
}
