//! `/t/{slug}/orders`: the orders shoppers placed on the tenant's
//! storefronts, for members with `orders:read`; those with `orders:manage`
//! move them along on an order's own page. The list comes from the shared
//! read model (a moment behind), an order's page reads its stream.
//! `?parcels=watch` lists instead the parcels to look at: not delivered,
//! and in trouble, late or with no news for a week. `?unsent=1` keeps the
//! orders whose money was taken and that wait with goods nobody will send.

pub mod export;
pub mod order_id;

use timada_core::page::{Cursor, PageFrom};
use timada_orders::{
    Command, OrderFilter, OrderStatus, ParcelStatus, STUCK_AFTER_DAYS, Unsent, count_orders,
    failed_returns, orders_of_tenant, parcels_to_watch, unsent_count,
};
use timada_tenancy::PERMISSION_ORDERS_READ;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, class, view},
};

use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::cluster::Executor;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::export::{export_card, schedule_card, schedule_view};
use crate::ui::{
    LINK, Shell, Tone, cursor_pager, document, empty_row, filter_bar, format_time, notice,
    page_header, section_card, status_badge,
};

const PAGE_SIZE: i64 = 50;

/// The parcels to look at the page lists at most: the longest silent.
const WATCH_LIMIT: i64 = 200;

/// The payments given back that never arrived the page lists at most: the
/// latest to fail.
const NEVER_ARRIVED_LIMIT: i64 = 50;

/// The value of `parcels` that lists the parcels to look at.
const WATCH: &str = "watch";

/// The value of `unsent` the page's own links and form set.
const UNSENT: &str = "1";

#[topcoat::router::query_params(error = bad_request)]
struct OrdersQuery {
    /// One of the stored status values; anything else lists every order.
    status: Option<String>,
    /// Matches the reference, the e-mail address or the name it ships to.
    q: Option<String>,
    /// `watch` lists the parcels to look at instead of the orders.
    parcels: Option<String>,
    /// Set, only the orders whose money was taken and that wait with goods
    /// nobody will send.
    unsent: Option<String>,
    /// The cursor of the row the page starts after (older orders).
    after: Option<String>,
    /// The cursor of the row the page ends before (newer orders).
    before: Option<String>,
    error: Option<String>,
    message: Option<String>,
}

#[derive(serde::Serialize)]
struct OrdersLink<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    q: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parcels: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unsent: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<&'a str>,
}

/// The list of the orders matching an e-mail address.
pub fn orders_of_email_url(cx: &Cx, slug: &str, email: &str) -> String {
    href!(index, slug: slug.to_owned())
        .query(OrdersLink {
            status: None,
            q: Some(email),
            parcels: None,
            unsent: None,
            after: None,
            before: None,
        })
        .resolve(cx)
}

/// The orders gateway in the tenant's streams (403 while suspended).
pub fn orders(access: &TenantAccess) -> Result<Command<Executor>> {
    Ok(Command::new(access.executor()?.clone(), access.tenant_id()))
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ORDERS_READ)
        .await?;
    let query = query_params::<OrdersQuery>(cx)?;
    let q = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let status = query.status.as_deref().and_then(OrderStatus::parse);
    let after = query.after.as_deref().and_then(Cursor::parse);
    let before = query.before.as_deref().and_then(Cursor::parse);
    let from = PageFrom::of(after.as_ref(), before.as_ref());
    let nav = TenantNav::of(cx, &access).await?;
    let schedule = schedule_view(cx, &access, timada_orders::ExportKind::Orders).await?;
    let TenantAccess { tenant, .. } = access;
    let pool = context::<Db>(cx);
    let unsent = query.unsent.as_deref().is_some_and(|set| !set.is_empty());
    let filter = OrderFilter::default()
        .status(status)
        .search(q)
        .unsent(unsent);
    // Counted on every showing, like the parcels to look at.
    let waiting = unsent_count(pool, &tenant.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // Payments given back whose refund failed at Stripe: money the shop
    // owes a shopper, who may have no order to find it on.
    let never_arrived = failed_returns(pool, &tenant.id, NEVER_ARRIVED_LIMIT)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let waiting_said = match waiting {
        1 => "1 paid order waits with goods nobody will send".to_owned(),
        n => format!("{n} paid orders wait with goods nobody will send"),
    };
    let waiting_link = href!(index, slug: tenant.slug.clone())
        .query(OrdersLink {
            status: None,
            q: None,
            parcels: None,
            unsent: Some(UNSENT),
            after: None,
            before: None,
        })
        .resolve(cx);
    let total = count_orders(pool, &tenant.id, &filter)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let listed = orders_of_tenant(pool, &tenant.id, &filter, from, PAGE_SIZE)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let rows = listed.rows;
    // The parcels to look at: counted on every showing, listed when asked.
    let now = crate::auth::now() as i64;
    let watched = parcels_to_watch(pool, &tenant.id, now, WATCH_LIMIT + 1)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let watching = query.parcels.as_deref() == Some(WATCH);
    let watch_count = match watched.len() as i64 {
        n if n > WATCH_LIMIT => format!("{WATCH_LIMIT}+ parcels to look at"),
        1 => "1 parcel to look at".to_owned(),
        n => format!("{n} parcels to look at"),
    };
    let watch_link = href!(index, slug: tenant.slug.clone())
        .query(OrdersLink {
            status: None,
            q: None,
            parcels: Some(WATCH),
            unsent: None,
            after: None,
            before: None,
        })
        .resolve(cx);
    let all_link = href!(index, slug: tenant.slug.clone()).resolve(cx);
    let watched: Vec<_> = watched
        .into_iter()
        .take(WATCH_LIMIT as usize)
        .map(|row| {
            let mut why = Vec::new();
            if row.is_in_trouble() {
                why.push(("trouble", Tone::Danger, "In trouble".to_owned()));
            }
            if row.is_late(now) {
                why.push(("late", Tone::Warning, "Late".to_owned()));
            }
            if row.is_stuck(now) {
                let said = format!("No news for {STUCK_AFTER_DAYS} days");
                why.push(("stuck", Tone::Warning, said));
            }
            (row, why)
        })
        .collect();
    let slug = tenant.slug.clone();
    let page_link = {
        let slug = slug.clone();
        move |after: Option<&str>, before: Option<&str>| {
            href!(index, slug: slug.clone())
                .query(OrdersLink {
                    status: status.map(OrderStatus::as_str),
                    q,
                    parcels: None,
                    unsent: unsent.then_some(UNSENT),
                    after,
                    before,
                })
                .resolve(cx)
        }
    };
    let newer = listed
        .newer
        .map(|cursor| page_link(None, Some(&cursor.param())));
    let older = listed
        .older
        .map(|cursor| page_link(Some(&cursor.param()), None));
    let summary = match total {
        1 => "1 order".to_owned(),
        n => format!("{n} orders"),
    };
    let title = format!("Orders · {}", tenant.name);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "orders").follows("orders"),
            page_header(title: "Orders", subtitle: Some("What shoppers placed on the storefronts."))
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if watching {
                section_card(
                    title: Some("Parcels to look at"),
                    description: Some("Not delivered, and in trouble (a failed delivery, a return, held or lost), past the last day the order was promised for, or with no news from the carrier for a week. The longest silent first."),
                    action: Some(("Every order", all_link.clone())),
                    table(
                        attrs: attributes! { data-parcels-watch="" },
                        table_header(
                            table_row(
                                table_head("Order")
                                table_head("Parcel")
                                table_head("Status")
                                table_head("Why")
                                table_head("Last news")
                                table_head("Promised by")
                            )
                        )
                        table_body(
                            if watched.is_empty() {
                                empty_row(colspan: 6, text: "No parcel needs a look.")
                            }
                            for (row, why) in &watched {
                                table_row(
                                    attrs: attributes! { data-watched-parcel=(&row.number) data-parcel-status=(&row.status) },
                                    table_cell(
                                        <a class=(class!(LINK, "font-mono")) href=(href!(order_id::index, slug: slug.clone(), order_id::order_id: row.order_id.clone()))>(&row.reference)</a>
                                    )
                                    table_cell(attrs: attributes! { class="font-mono" }, (&row.number))
                                    table_cell((parcel_label(row.status())))
                                    table_cell(
                                        for (key, tone, said) in why {
                                            <span class="mr-1" data-parcel-why=(*key)>status_badge(tone: *tone, (said))</span>
                                        }
                                    )
                                    table_cell(<time datetime=(row.last_news_at)>(format_time(row.last_news_at as u64))</time>)
                                    table_cell(
                                        if let Some(by) = row.promised_by {
                                            <time datetime=(by)>(timada_core::civil::format_date(by as u64))</time>
                                        } else {
                                            "—"
                                        }
                                    )
                                )
                            }
                        )
                    )
                )
            } else if !watched.is_empty() {
                <p class="mb-4 text-sm" data-parcels-to-watch=(watched.len())>
                    <a class=(LINK) href=(&watch_link)>(&watch_count)</a>
                    ": in trouble, late or with no news for a week."
                </p>
            }

            if !watching && !never_arrived.is_empty() {
                section_card(
                    title: Some("Given back, never arrived"),
                    description: Some("Payments that bought nothing and were sent back, whose refund failed at Stripe. The shopper has not received the money, which is back on the shop's Stripe balance: send it to them another way, a bank transfer for instance."),
                    table(
                        attrs: attributes! { data-returns-failed=(never_arrived.len()) },
                        table_header(
                            table_row(
                                table_head("Shopper")
                                table_head(attrs: attributes! { class="text-right" }, "Amount")
                                table_head("Payment")
                                table_head("Stripe said")
                                table_head("Failed")
                                table_head("Order")
                            )
                        )
                        table_body(
                            for owed in &never_arrived {
                                table_row(
                                    attrs: attributes! { data-return-failed=(&owed.payment_id) },
                                    table_cell((&owed.email))
                                    table_cell(attrs: attributes! { class="text-right tabular-nums" }, (timada_core::format_money(owed.amount_cents.max(0) as u64, &owed.currency)))
                                    table_cell(attrs: attributes! { class="font-mono text-xs" }, (&owed.payment_id) " · " (&owed.refund_id))
                                    table_cell((owed.reason.as_deref().unwrap_or("—")))
                                    table_cell(<time datetime=(owed.failed_at)>(format_time(owed.failed_at.max(0) as u64))</time>)
                                    table_cell(
                                        if let Some(order_id) = &owed.order_id {
                                            <a class=(LINK) href=(href!(order_id::index, slug: tenant.slug.clone(), order_id: order_id.clone()))>"Open"</a>
                                        } else {
                                            "None placed"
                                        }
                                    )
                                )
                            }
                        )
                    )
                )
            }

            if !watching && waiting > 0 {
                <p class="mb-4 text-sm" data-orders-unsent=(waiting)>
                    <a class=(LINK) href=(&waiting_link)>(&waiting_said)</a>
                    ": AliExpress will not send them, or was never given the order. Left alone, they are refunded once the days the shop gives are over."
                </p>
            }

            if !watching {
            section_card(
                filter_bar(
                    <label class="sr-only" for="orders-search">"Search"</label>
                    input(attrs: attributes! {
                        id="orders-search" name="q" type="search" value=(q.unwrap_or(""))
                        class="sm:max-w-xs" placeholder="Reference, e-mail or name"
                    })
                    <label class="sr-only" for="orders-status">"Status"</label>
                    select(
                        attrs: attributes! { id="orders-status" name="status" class="w-44" },
                        <option value="">"Every status"</option>
                        for option in OrderStatus::ALL {
                            <option value=(option.as_str()) selected=(status == Some(option))>(option.label())</option>
                        }
                    )
                    <label class="flex items-center gap-2 text-sm" for="orders-unsent">
                        <input type="checkbox" id="orders-unsent" name="unsent" value=(UNSENT) checked=(unsent)>
                        "Goods nobody sends"
                    </label>
                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Filter")
                )
                table(
                    table_header(
                        table_row(
                            table_head("Reference")
                            table_head("Placed")
                            table_head("Customer")
                            table_head(attrs: attributes! { class="text-right" }, "Items")
                            table_head(attrs: attributes! { class="text-right" }, "Total")
                            table_head("Status")
                        )
                    )
                    table_body(
                        if rows.is_empty() {
                            empty_row(colspan: 6, text: if unsent { "No paid order waits with goods nobody will send." } else { "No order yet." })
                        }
                        for row in &rows {
                            table_row(
                                attrs: attributes! { data-order=(&row.reference) data-order-status=(&row.status) },
                                table_cell(
                                    <a class=(class!(LINK, "font-mono")) href=(href!(order_id::index, slug: slug.clone(), order_id::order_id: row.id.clone()))>(&row.reference)</a>
                                )
                                table_cell(<time datetime=(row.placed_at)>(format_time(row.placed_at as u64))</time>)
                                table_cell(
                                    <span class="block font-medium">(&row.name)</span>
                                    <span class="block text-xs text-muted-foreground">(&row.email)</span>
                                )
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (row.item_count))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-order-total="" }, (row.total_label()))
                                table_cell(
                                    status_badge(tone: order_tone(row.status()), (row.status().label()))
                                    if let Some(what) = row.unsent() {
                                        <span class="ml-1" data-order-unsent=(what.as_str())>status_badge(tone: Tone::Danger, (unsent_label(what)))</span>
                                    }
                                )
                            )
                        }
                    )
                )
                cursor_pager(summary: &summary, newer: newer, older: older)
            )
            }
            export_card(
                action: href!(export::export, slug: slug.clone()).resolve(cx),
                description: "The orders placed over some days, one line per item with its price, quantity and kind of goods for VAT; each line says again what is the order's own: who and where it ships to, its discount, shipping, total and refunds, its invoice's number and VAT, and what brought the shopper.",
            )
            schedule_card(
                action: href!(super::export_schedule::export_schedule, slug: slug.clone()).resolve(cx),
                schedule: &schedule,
            )
        )
    })
}

/// How far a parcel is, as the merchant reads it.
pub(crate) fn parcel_label(status: ParcelStatus) -> &'static str {
    match status {
        ParcelStatus::InfoReceived => "Announced to the carrier",
        ParcelStatus::InTransit => "On its way",
        ParcelStatus::OutForDelivery => "Out for delivery",
        ParcelStatus::ToCollect => "Ready to collect",
        ParcelStatus::Delivered => "Delivered",
        ParcelStatus::FailedAttempt => "Delivery attempted, without success",
        ParcelStatus::Exception => "In trouble",
    }
}

/// What a paid order waits for with nothing on its way, in a word.
pub(crate) fn unsent_label(what: Unsent) -> &'static str {
    match what {
        Unsent::Goods => "Goods missing",
        Unsent::Order => "Not placed",
    }
}

/// The colour of an order's status.
pub(crate) fn order_tone(status: OrderStatus) -> Tone {
    match status {
        OrderStatus::Authorized => Tone::Warning,
        OrderStatus::Paid => Tone::Info,
        OrderStatus::Fulfilled => Tone::Success,
        OrderStatus::Cancelled => Tone::Danger,
    }
}
