//! `/orders/{order_id}/tracking?key=`: where an order's parcels are, for
//! whoever holds the link its shipping and parcel mails carry, signed in or
//! not: the key is the dashboard's signature of the order, checked there.
//! The page says how far each parcel is and when the order was promised,
//! and nothing of who ordered, what, or where it goes: that is the order's
//! own page, which asks who reads it.

use timada_storefront::{OrderStatus, ParcelStatus, menu};
use topcoat::{
    Result,
    context::Cx,
    router::{error::not_found, href, page, query_params},
    view::{View, view},
};

use super::order_id;
use super::parcel::parcel_cards;
use crate::app::blog::long_date;
use crate::app::document;
use crate::app::words::t;

#[topcoat::router::query_params(error = bad_request)]
struct TrackingQuery {
    key: Option<String>,
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let order_id = order_id(cx);
    let query = query_params::<TrackingQuery>(cx)?;
    let key = query.key.as_deref().unwrap_or_default();
    let Some(order) = timada_storefront::tracking(cx, order_id, key).await? else {
        return Err(not_found().into());
    };
    let nav = menu(cx).await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let late = order.is_late(now);
    let day = |at: u64| long_date(cx, i64::try_from(at).unwrap_or_default());
    let arrived = !order.parcels.is_empty()
        && order
            .parcels
            .iter()
            .all(|parcel| parcel.status == ParcelStatus::Delivered);
    // When the shop promised it for, until it is there or will never be.
    let promised = order
        .expected_between()
        .filter(|_| order.status != OrderStatus::Cancelled && !arrived);
    let expected = promised.filter(|_| !late).map(|(first, last)| {
        let (first, last) = (day(first), day(last));
        if first == last {
            t!(order_parcel_expected, date: first)
        } else {
            t!(tracking_expected_between, first: first, last: last)
        }
        .resolve(cx)
        .into_owned()
    });
    let overdue = promised
        .filter(|_| late)
        .map(|(_, last)| t!(tracking_late, date: day(last)).resolve(cx).into_owned());
    let state = match order.status {
        OrderStatus::Cancelled => Some(t!(tracking_cancelled)),
        OrderStatus::Fulfilled if order.parcels.iter().all(|parcel| parcel.steps.is_empty()) => {
            Some(t!(tracking_no_news))
        }
        OrderStatus::Fulfilled => None,
        _ => Some(t!(tracking_not_shipped)),
    };
    let title = t!(tracking_title, reference: &order.reference).resolve(cx);
    let order_page = href!(super::index, order_id: order_id.to_owned()).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            <div class="wrap" data-tracking=(order.status.as_str())>
                <h1>(&*title)</h1>
                if let Some(state) = state {
                    <p data-tracking-state="">(state)</p>
                }
                if let Some(expected) = &expected {
                    <p data-tracking-expected="">(expected)</p>
                }
                if let Some(overdue) = &overdue {
                    <p class="notice" data-tracking-late="">(overdue)</p>
                }
                if let Some(tracking) = &order.tracking {
                    <p>(t!(order_tracking_number)) " "
                        if let Some(link) = &order.tracking_url {
                            <a data-order-tracking="" href=(link) rel="noopener noreferrer" target="_blank">(tracking)</a>
                        } else {
                            <span data-order-tracking="">(tracking)</span>
                        }
                    </p>
                }
                parcel_cards(parcels: &order.parcels, late: late)
                <p><a data-tracking-order="" href=(&order_page)>(t!(tracking_see_order))</a></p>
            </div>
        )
    })
}
