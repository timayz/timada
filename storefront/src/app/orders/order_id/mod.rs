//! `/orders/{order_id}`: an order this browser placed, or one the shopper
//! signed in on it placed with their address, read from the store. Anyone
//! else is sent to sign in first (the link in the order's confirmation mail
//! may be opened on another device): an order id is not a password.

pub mod cancel;
pub mod documents;
pub mod review;
pub mod revise;

use timada_storefront::format_date;
use timada_storefront::{
    DocumentKind, MAX_BODY_LEN, MAX_PHOTOS, MAX_TITLE_LEN, OrderStatus, ParcelStatus, Rendition,
    ReviewState, ReviewStatus, documents as order_documents, format_amount_fr, menu, order,
    parcels, picture_url, review_of, stars, store,
};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{not_found, redirect},
        href, module_param, page, query_params,
    },
    view::{View, view},
};

use crate::app::account::sign_in::sign_in_url;
use crate::app::blog::long_date;
use crate::app::lang::spoken;
use crate::app::words::{Worded, t};
use crate::app::{delivery_days, document, money, say};
use crate::shopper::holds_order;

module_param!(pub order_id);

#[topcoat::router::query_params(error = bad_request)]
pub(crate) struct OrderQuery {
    pub error: Option<String>,
    /// The product a refusal or a confirmation is about.
    pub product: Option<String>,
    pub reviewed: Option<String>,
    pub revised: Option<String>,
    /// Back from cancelling it: done, or `error` says why not.
    pub cancelled: Option<String>,
}

/// The order's page after the shopper asked to cancel it: done, or the
/// refusal.
pub fn cancelled_url(cx: &Cx, order_id: &str, error: Option<&str>) -> String {
    #[derive(serde::Serialize)]
    struct Link<'a> {
        cancelled: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<&'a str>,
    }
    href!(index, order_id: order_id.to_owned())
        .query(Link {
            cancelled: "1",
            error,
        })
        .resolve(cx)
}

/// The order's page, with a refusal or a confirmation about the review of
/// one of its products.
pub fn order_url(cx: &Cx, order_id: &str, product: &str, error: Option<&str>) -> String {
    review_url(cx, order_id, product, error, false)
}

/// The order's page after a change to a waiting review: a refusal, or a
/// confirmation of the change.
pub fn revised_url(cx: &Cx, order_id: &str, product: &str, error: Option<&str>) -> String {
    review_url(cx, order_id, product, error, true)
}

fn review_url(
    cx: &Cx,
    order_id: &str,
    product: &str,
    error: Option<&str>,
    revised: bool,
) -> String {
    #[derive(serde::Serialize)]
    struct Link<'a> {
        product: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reviewed: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        revised: Option<&'a str>,
    }
    let done = error.is_none().then_some("1");
    let link = Link {
        product,
        error,
        reviewed: done.filter(|_| !revised),
        revised: done.filter(|_| revised),
    };
    format!(
        "{}#review-{product}",
        href!(index, order_id: order_id.to_owned())
            .query(link)
            .resolve(cx)
    )
}

/// What the page shows under a product of the order: the shopper's review
/// as it stands, or the form to write one.
struct LineReview {
    product_id: String,
    name: String,
    /// The review as it stands, once written.
    review: Option<ReviewState>,
    /// The id and address of each of its photos, for its author to keep or
    /// drop while it waits.
    photos: Vec<(String, String)>,
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let order_id = order_id(cx);
    let Some(order) = order(cx, order_id).await? else {
        return Err(not_found().into());
    };
    if !holds_order(cx, order_id).await? {
        let here = href!(index, order_id: order_id.to_owned()).resolve(cx);
        return Err(redirect(sign_in_url(cx, Some(&here), None)).into());
    }
    let query = query_params::<OrderQuery>(cx)?;
    let nav = menu(cx).await?;
    // The sale, for the shop's tag, on the first showing after the payment.
    let sale = crate::app::tag::sale_events(cx, &order).await?;
    let documents = order_documents(cx, order_id).await?;
    // Where the parcels are, once the shop's supplier has told.
    let parcels = if order.status == OrderStatus::Fulfilled {
        parcels(cx, order_id).await?
    } else {
        Vec::new()
    };
    // Each parcel with news: how far it is, when it should arrive while it
    // is on its way, and its steps, latest first. A step reads in the
    // carrier's words when it has them in the visitor's language, else as
    // how far it says the parcel is.
    let language = spoken(cx);
    let parcels: Vec<_> = parcels
        .iter()
        .filter(|parcel| !parcel.steps.is_empty())
        .map(|parcel| {
            let expected = parcel
                .expected_at
                .filter(|_| parcel.status != ParcelStatus::Delivered)
                .map(|at| long_date(cx, i64::try_from(at).unwrap_or_default()))
                .map(|date| {
                    t!(order_parcel_expected, date: date)
                        .resolve(cx)
                        .into_owned()
                });
            let steps: Vec<_> = parcel
                .steps
                .iter()
                .rev()
                .map(|step| {
                    let day = (step.at > 0).then(|| {
                        (
                            format_date(step.at),
                            long_date(cx, i64::try_from(step.at).unwrap_or_default()),
                        )
                    });
                    let said = match parcel.wording_in(step, &language) {
                        Some(said) => said.to_owned(),
                        None => parcel_status(step.status).resolve(cx).into_owned(),
                    };
                    (step.status.key(), day, said)
                })
                .collect();
            (
                parcel.number.clone(),
                parcel.status.key(),
                parcel_status(parcel.status),
                expected,
                steps,
            )
        })
        .collect();
    // One review per product of the order, whatever variants of it it holds;
    // none before it is paid, for a cancelled order or a shop that takes no
    // reviews.
    let mut line_reviews: Vec<LineReview> = Vec::new();
    let reviewable = matches!(order.status, OrderStatus::Paid | OrderStatus::Fulfilled);
    if reviewable && store(cx).takes_reviews() {
        for line in &order.lines {
            if line_reviews
                .iter()
                .any(|seen| seen.product_id == line.product_id)
            {
                continue;
            }
            let review = review_of(cx, order_id, &line.product_id).await?;
            let photos = review
                .iter()
                .flat_map(|review| &review.photos)
                .map(|photo| {
                    (
                        photo.id.clone(),
                        picture_url(cx, &photo.id, Rendition::Listing),
                    )
                })
                .collect();
            line_reviews.push(LineReview {
                product_id: line.product_id.clone(),
                name: line.name.clone(),
                review,
                photos,
            });
        }
    }
    let order_key = order_id.to_owned();
    let status = match order.status {
        OrderStatus::Authorized | OrderStatus::Paid if order.pending_cancellation.is_some() => {
            t!(order_status_cancelling)
        }
        OrderStatus::Authorized if order.supplier.is_some() => {
            t!(order_status_authorized_supplier)
        }
        OrderStatus::Authorized => t!(order_status_authorized),
        OrderStatus::Paid => t!(order_status_paid),
        OrderStatus::Fulfilled => t!(order_status_fulfilled),
        OrderStatus::Cancelled if order.is_paid() => t!(order_status_refunded),
        OrderStatus::Cancelled => t!(order_status_cancelled),
    };
    let paid = order.is_paid();
    let cancellable = order.cancellable_by_shopper();
    // Back from cancelling: what came of it.
    let cancel_notice = query
        .cancelled
        .as_ref()
        .map(|_| match query.error.as_deref() {
            Some(code) => (true, say(code)),
            None => (false, t!(order_cancelled_notice)),
        });
    let title = t!(order_title, reference: &order.reference).resolve(cx);
    let currency = order.currency.clone();

    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            events: Some(&sale),
            <div class="wrap">
                <h1>(t!(order_thanks))</h1>
                <p>(t!(order_recorded_before)) " " <strong data-order-reference="">(&order.reference)</strong> " " (t!(order_recorded_after))</p>
                <p data-order-status=(order.status.as_str())>(status)</p>
                if let Some((refused, text)) = cancel_notice {
                    <p class="notice" role=(if refused { "alert" } else { "status" }) data-order-cancel-notice="">(text)</p>
                }
                if cancellable {
                    <details class="order-cancel" data-order-cancel="">
                        <summary>(t!(order_cancel))</summary>
                        <p>(t!(order_cancel_text))</p>
                        <form method="post" action=(href!(cancel::cancel, order_id: order_key.clone()))>
                            <button>(t!(order_cancel_confirm))</button>
                        </form>
                    </details>
                }
                if let Some(tracking) = &order.tracking {
                    <p>(t!(order_tracking_number)) " "
                        if let Some(link) = &order.tracking_url {
                            <a data-order-tracking="" href=(link) rel="noopener" target="_blank">(tracking)</a>
                        } else {
                            <span data-order-tracking="">(tracking)</span>
                        }
                    </p>
                }
                for (number, key, status, expected, steps) in &parcels {
                    <section class="parcel" data-order-parcel=(number) data-parcel-status=(*key)>
                        <h2>(t!(order_parcel, number: number))</h2>
                        <p class="parcel-status">
                            <strong>(status.clone())</strong>
                            if let Some(expected) = expected {
                                " · " <span data-parcel-expected="">(expected)</span>
                            }
                        </p>
                        <ol class="parcel-steps">
                            for (status, day, said) in steps {
                                <li data-step-status=(*status)>
                                    if let Some((machine, day)) = day {
                                        <time datetime=(machine)>(day)</time> " · "
                                    }
                                    (said)
                                </li>
                            }
                        </ol>
                    </section>
                }
                <table class="cart" data-order="">
                    <tbody>
                        for line in &order.lines {
                            <tr>
                                <td>
                                    (&line.name)
                                    if let Some(label) = &line.variant_label { " · " (label) }
                                </td>
                                <td>"× " (line.quantity)</td>
                                <td>(money(line.amount_cents() as i64, &currency))</td>
                            </tr>
                        }
                    </tbody>
                </table>
                if let Some(discount) = &order.discount {
                    <p data-order-discount=(&discount.code)>(t!(order_discount_before)) " " <code>(&discount.code)</code> (t!(order_discount_after, amount: money(discount.amount_cents as i64, &currency).resolve(cx)))</p>
                }
                if let Some(shipping) = &order.shipping_charge {
                    <p data-order-shipping=(&shipping.name)>
                        if shipping.amount_cents == 0 {
                            (t!(order_shipping, name: &shipping.name, amount: t!(order_shipping_free).resolve(cx)))
                        } else {
                            (t!(order_shipping, name: &shipping.name, amount: money(shipping.amount_cents as i64, &currency).resolve(cx)))
                        }
                    </p>
                }
                <p>(t!(order_total)) " " <strong class="price" data-order-total="">(money(order.total_cents as i64, &currency))</strong></p>
                if let Some(days) = order.delivery_window() {
                    <p data-order-delivery=(delivery_days(days))>(t!(order_delivery_estimate, days: delivery_days(days).resolve(cx)))</p>
                }
                <h2>(t!(order_shipping_address))</h2>
                <address data-order-address="">
                    (&order.shipping.name) <br>
                    (&order.shipping.line1) <br>
                    if let Some(line2) = &order.shipping.line2 { (line2) <br> }
                    (&order.shipping.postal_code) " " (&order.shipping.city) <br>
                    (&order.shipping.country)
                </address>
                if let Some(billing) = &order.billing {
                    <h2>(t!(order_billing_address))</h2>
                    <address data-order-billing="">
                        (&billing.name) <br>
                        (&billing.line1) <br>
                        if let Some(line2) = &billing.line2 { (line2) <br> }
                        (&billing.postal_code) " " (&billing.city) <br>
                        (&billing.country)
                    </address>
                }
                <p>(t!(order_confirmation_sent, email: &order.email))</p>
                if !line_reviews.is_empty() {
                    <h2 id="reviews">(t!(order_reviews_title))</h2>
                    for line in &line_reviews {
                        <section class="review" id=(format!("review-{}", line.product_id)) data-review-of=(&line.product_id)>
                            <h3>(&line.name)</h3>
                            if query.product.as_deref() == Some(line.product_id.as_str()) {
                                if let Some(code) = query.error.as_deref() {
                                    <p class="notice" role="alert">(say(code))</p>
                                }
                                if query.reviewed.is_some() && query.error.is_none() {
                                    <p role="status">(t!(order_review_sent))</p>
                                }
                                if query.revised.is_some() && query.error.is_none() {
                                    <p role="status">(t!(order_review_revised))</p>
                                }
                            }
                            if let Some(review) = &line.review {
                                <p data-review-status=(review.status.as_str())>
                                    <span class="rating" aria-label=(t!(rating_of_five, rating: review.rating))>(stars(review.rating))</span> " "
                                    (match review.status {
                                        ReviewStatus::Pending => t!(order_review_pending),
                                        ReviewStatus::Published => t!(order_review_published),
                                        ReviewStatus::Rejected => t!(order_review_rejected),
                                    })
                                    if let Some(reason) = review.rejection_reason.as_deref().filter(|reason| !reason.is_empty()) {
                                        " " (reason)
                                    }
                                </p>
                                if let Some(reply) = review.reply.as_deref().filter(|_| review.is_published()) {
                                    <blockquote class="review-reply" data-review-reply="">
                                        <p><strong>(t!(order_review_reply))</strong></p>
                                        <p>(reply)</p>
                                    </blockquote>
                                }
                                if review.status == ReviewStatus::Pending {
                                    <details class="review-edit" data-review-edit=(&line.product_id) open=(query.product.as_deref() == Some(line.product_id.as_str()) && query.error.is_some())>
                                        <summary>(t!(order_review_edit))</summary>
                                        <form method="post" enctype="multipart/form-data" action=(href!(revise::revise, order_id: order_key.clone()))>
                                            <input type="hidden" name="product_id" value=(&line.product_id)>
                                            <fieldset>
                                                <legend>(t!(order_review_rating))</legend>
                                                for value in (1u8..=5).rev() {
                                                    <label>
                                                        <input type="radio" name="rating" value=(value) required="" checked=(value == review.rating)>
                                                        " " (t!(order_review_stars, count: value))
                                                    </label> " "
                                                }
                                            </fieldset>
                                            <p>
                                                <label for=(format!("edit-title-{}", line.product_id))>(t!(order_review_title))</label>
                                                <input id=(format!("edit-title-{}", line.product_id)) name="title" type="text" maxlength=(MAX_TITLE_LEN) value=(review.title.as_deref().unwrap_or_default())>
                                            </p>
                                            <p>
                                                <label for=(format!("edit-body-{}", line.product_id))>(t!(order_review_body))</label>
                                                <textarea id=(format!("edit-body-{}", line.product_id)) name="body" rows="4" maxlength=(MAX_BODY_LEN) required="">(&review.body)</textarea>
                                            </p>
                                            if !line.photos.is_empty() {
                                                <fieldset>
                                                    <legend>(t!(order_review_kept_photos))</legend>
                                                    for (id, url) in &line.photos {
                                                        <label data-review-photo-keep=(id)>
                                                            <input type="checkbox" name="keep_photo" value=(id) checked="">
                                                            <img src=(url) alt=(t!(order_review_photo_alt)) width="64" height="64">
                                                            " " (t!(order_review_keep_photo))
                                                        </label> " "
                                                    }
                                                </fieldset>
                                            }
                                            <p>
                                                <label for=(format!("edit-photos-{}", line.product_id))>(t!(order_review_add_photos, max: MAX_PHOTOS))</label>
                                                <input id=(format!("edit-photos-{}", line.product_id)) name="photo" type="file" accept="image/jpeg,image/png,image/webp,image/gif" multiple="">
                                            </p>
                                            <button class="primary">(t!(order_review_save))</button>
                                        </form>
                                    </details>
                                }
                            } else {
                                <form method="post" enctype="multipart/form-data" action=(href!(review::review, order_id: order_key.clone()))>
                                    <input type="hidden" name="product_id" value=(&line.product_id)>
                                    <fieldset>
                                        <legend>(t!(order_review_rating))</legend>
                                        for value in (1u8..=5).rev() {
                                            <label>
                                                <input type="radio" name="rating" value=(value) required="">
                                                " " (t!(order_review_stars, count: value))
                                            </label> " "
                                        }
                                    </fieldset>
                                    <p>
                                        <label for=(format!("title-{}", line.product_id))>(t!(order_review_title))</label>
                                        <input id=(format!("title-{}", line.product_id)) name="title" type="text" maxlength=(MAX_TITLE_LEN)>
                                    </p>
                                    <p>
                                        <label for=(format!("body-{}", line.product_id))>(t!(order_review_body))</label>
                                        <textarea id=(format!("body-{}", line.product_id)) name="body" rows="4" maxlength=(MAX_BODY_LEN) required=""></textarea>
                                    </p>
                                    <p>
                                        <label for=(format!("photos-{}", line.product_id))>(t!(order_review_photos, max: MAX_PHOTOS))</label>
                                        <input id=(format!("photos-{}", line.product_id)) name="photo" type="file" accept="image/jpeg,image/png,image/webp,image/gif" multiple="">
                                    </p>
                                    <button class="primary">(t!(order_review_send))</button>
                                </form>
                            }
                        </section>
                    }
                }
                if paid || !documents.is_empty() {
                    <h2>(t!(order_invoice_title))</h2>
                }
                if paid && documents.is_empty() {
                    <p data-invoice-pending="">(t!(order_invoice_pending))</p>
                }
                <ul data-documents="">
                    for doc in &documents {
                        <li>
                            <a data-document=(&doc.label) href=(href!(documents::document_id::pdf, order_id: order_key.clone(), documents::document_id::document_id: doc.document_id.clone()))>
                                if doc.kind == DocumentKind::CreditNote {
                                    (t!(order_document_credit_note, label: &doc.label))
                                } else {
                                    (t!(order_document_invoice, label: &doc.label))
                                }
                            </a>
                            " · " (format_amount_fr(doc.total_cents, &doc.currency)) " (PDF)"
                        </li>
                    }
                </ul>
            </div>
        )
    })
}

/// How far a parcel is, or what one of its steps says of it, in the
/// visitor's language.
fn parcel_status(status: ParcelStatus) -> Worded<'static> {
    match status {
        ParcelStatus::InfoReceived => t!(order_parcel_info_received),
        ParcelStatus::InTransit => t!(order_parcel_in_transit),
        ParcelStatus::OutForDelivery => t!(order_parcel_out_for_delivery),
        ParcelStatus::ToCollect => t!(order_parcel_to_collect),
        ParcelStatus::Delivered => t!(order_parcel_delivered),
        ParcelStatus::FailedAttempt => t!(order_parcel_failed_attempt),
        ParcelStatus::Exception => t!(order_parcel_exception),
    }
}
