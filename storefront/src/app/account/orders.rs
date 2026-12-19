//! `/account/orders`: every order placed with the signed-in shopper's
//! address, on any device, newest first.

use timada_storefront::{OrderStatus, menu, shopper_orders};
use topcoat::{
    Result,
    context::Cx,
    router::{error::redirect, href, page, query_params},
    view::{View, view},
};

use crate::app::account::{AccountQuery, Part, SignedIn, account_head, signed_in};
use crate::app::document;
use crate::app::orders::order_id::{index as order_page, order_id};
use crate::app::words::{Worded, t};
use timada_storefront::browser::forget_shopper;

/// An order's status, as the orders table shows it.
fn status_label(status: OrderStatus) -> Worded<'static> {
    match status {
        OrderStatus::Authorized => t!(account_status_authorized),
        OrderStatus::Paid => t!(account_status_paid),
        OrderStatus::Fulfilled => t!(account_status_fulfilled),
        OrderStatus::Cancelled => t!(account_status_cancelled),
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let SignedIn {
        token, to_sign_in, ..
    } = signed_in(cx, Part::Orders).await?;
    let orders = match shopper_orders(cx, &token).await? {
        Ok(orders) => orders,
        Err(refusal) if refusal.is_signed_out() => {
            forget_shopper(cx);
            return Err(redirect(to_sign_in).into());
        }
        Err(_) => Vec::new(),
    };
    let query = query_params::<AccountQuery>(cx)?;
    let nav = menu(cx).await?;
    let title = Part::Orders.title().resolve(cx);
    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            <div class="wrap" data-account-orders="">
                account_head(part: Part::Orders, query: &query)
                if orders.is_empty() {
                    <p>(t!(account_orders_empty))</p>
                } else {
                    <table class="history">
                        <thead>
                            <tr><th>(t!(account_orders_reference))</th><th>(t!(account_orders_items))</th><th>(t!(account_orders_total))</th><th>(t!(account_orders_status))</th></tr>
                        </thead>
                        <tbody>
                            for order in &orders {
                                <tr data-account-order=(&order.reference)>
                                    <td><a href=(href!(order_page, order_id: order.id.clone()))>(&order.reference)</a></td>
                                    <td>(order.item_count)</td>
                                    <td>(order.total_label())</td>
                                    <td>(status_label(order.status()))</td>
                                </tr>
                            }
                        </tbody>
                    </table>
                }
            </div>
        )
    })
}
