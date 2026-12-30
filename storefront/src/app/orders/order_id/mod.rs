//! `/orders/{order_id}`: an order this browser placed, or one the shopper
//! signed in on it placed with their address, read from the store. Anyone
//! else is sent to sign in first (the link in the order's confirmation mail
//! may be opened on another device): an order id is not a password. What
//! the link of a parcel's mail opens without that is [`tracking`].

pub mod cancel;
pub mod documents;
pub mod live;
pub mod parcel;
pub mod replacement;
pub mod review;
pub mod revise;
pub mod tracking;

use timada_storefront::{
    DocumentKind, MAX_BODY_LEN, MAX_PHOTOS, MAX_TITLE_LEN, OrderStatus, ReviewStatus,
    documents as order_documents, format_amount_fr, menu, order, order_mark, order_parcels,
    order_reviews, stars,
};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{not_found, redirect},
        href, module_param, page, query_params,
    },
    view::{Unescaped, View, view},
};

use crate::app::account::sign_in::sign_in_url;
use crate::app::blog::long_date;
use crate::app::words::t;
use crate::app::{delivery_days, document, money, say};
use parcel::parcel_cards;
use timada_storefront::browser::holds_order;

module_param!(pub order_id);

/// Listens for the order's moves (`live`) while the page is looked at, and
/// on each asks for the page again and puts in place what differs in the
/// parts marked `data-follows`. Without it the page stays as it loaded.
const FOLLOW_SCRIPT: &str = r#"
(() => {
  const at = document.currentScript.dataset.at;
  const parts = (page) => [...page.querySelectorAll("[data-follows]")];
  let source = null;
  const show = async () => {
    try {
      const response = await fetch(location.href, { headers: { Accept: "text/html" } });
      if (!response.ok || response.redirected) return;
      const next = parts(new DOMParser().parseFromString(await response.text(), "text/html"));
      parts(document).forEach((part, index) => {
        if (next[index] && part.innerHTML !== next[index].innerHTML) {
          part.innerHTML = next[index].innerHTML;
        }
      });
    } catch {
      // Offline: the next move asks again.
    }
  };
  const listen = () => {
    source = new EventSource(at);
    source.addEventListener("message", show);
  };
  const hush = () => {
    source?.close();
    source = null;
  };
  if (!document.hidden) listen();
  // A tab in the background keeps no connection, and looks again when shown.
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      hush();
    } else if (!source) {
      listen();
      show();
    }
  });
  addEventListener("pagehide", hush);
})();
"#;

#[topcoat::router::query_params(error = bad_request)]
pub(crate) struct OrderQuery {
    pub error: Option<String>,
    /// The product a refusal or a confirmation is about.
    pub product: Option<String>,
    pub reviewed: Option<String>,
    pub revised: Option<String>,
    /// Back from cancelling it: done, or `error` says why not.
    pub cancelled: Option<String>,
    /// Back from answering an offer of replacements: `1` for a product
    /// taken, `0` for the money back; `error` says why it did not count.
    pub replaced: Option<String>,
}

/// The order's page after the shopper answered an offer of replacements
/// (`taken`: with one of its products): done, or the refusal.
pub fn replaced_url(cx: &Cx, order_id: &str, taken: bool, error: Option<&str>) -> String {
    #[derive(serde::Serialize)]
    struct Link<'a> {
        replaced: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<&'a str>,
    }
    href!(index, order_id: order_id.to_owned())
        .query(Link {
            replaced: if taken { "1" } else { "0" },
            error,
        })
        .resolve(cx)
}

/// What the shopper is offered in place of goods of their order, ready to
/// render.
struct OfferView {
    product_id: String,
    variant_id: String,
    /// What the supplier no longer has, as it was sold.
    gone: String,
    quantity: u32,
    /// The day they answer before, written out.
    until: String,
    choices: Vec<ChoiceView>,
}

struct ChoiceView {
    product_id: String,
    variant_id: String,
    name: String,
    /// What one costs them, in minor units.
    unit_cents: u64,
    /// What their order is worth less with it, all of them together.
    less_cents: u64,
}

/// `Name · Label`.
fn named(name: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{name} · {label}"),
        None => name.to_owned(),
    }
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
    let sale = timada_storefront::sale_events(cx, &order).await?;
    let documents = order_documents(cx, order_id).await?;
    // Where the parcels are, once the shop's supplier has told, and one
    // review per product of the order.
    let parcels = order_parcels(cx, &order).await?;
    let line_reviews = order_reviews(cx, &order).await?;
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
    // Where the page hears the order move, told what it shows now.
    #[derive(serde::Serialize)]
    struct Seen<'a> {
        seen: &'a str,
    }
    let seen = order_mark(
        order.status,
        documents.len(),
        parcels
            .iter()
            .map(|parcel| (parcel.steps.len(), parcel.updated_at)),
    );
    let moves = href!(live::live, order_id: order_key.clone())
        .query(Seen { seen: &seen })
        .resolve(cx);
    let cancellable = order.cancellable_by_shopper();
    // Back from cancelling: what came of it.
    let cancel_notice = query
        .cancelled
        .as_ref()
        .map(|_| match query.error.as_deref() {
            Some(code) => (true, say(code)),
            // Taken at checkout by a method that cannot hold money: it
            // comes back by a refund, in days.
            None if paid => (false, t!(order_cancelled_notice_paid)),
            None => (false, t!(order_cancelled_notice)),
        });
    // What they are offered in place of goods the supplier no longer has.
    let offers: Vec<OfferView> = order
        .replacement_offers
        .iter()
        .filter(|_| order.may_replace())
        .filter_map(|offer| {
            let lines: Vec<_> = order
                .lines
                .iter()
                .filter(|line| {
                    line.product_id == offer.product_id && line.variant_id == offer.variant_id
                })
                .collect();
            let first = lines.first()?;
            Some(OfferView {
                product_id: offer.product_id.clone(),
                variant_id: offer.variant_id.clone().unwrap_or_default(),
                gone: named(&first.name, first.variant_label.as_deref()),
                quantity: lines.iter().map(|line| line.quantity).sum(),
                until: long_date(cx, i64::try_from(offer.answer_before).unwrap_or_default()),
                choices: offer
                    .choices
                    .iter()
                    .map(|choice| ChoiceView {
                        product_id: choice.product_id.clone(),
                        variant_id: choice.variant_id.clone().unwrap_or_default(),
                        name: named(&choice.name, choice.variant_label.as_deref()),
                        unit_cents: choice.unit_for(first.unit_amount_cents),
                        // What the order is worth less with it, or, once
                        // the money is taken, what is refunded: a discount
                        // code keeping its share either way.
                        less_cents: order.replacement_less_cents(
                            &offer.product_id,
                            offer.variant_id.as_deref(),
                            Some(choice),
                        ),
                    })
                    .collect(),
            })
        })
        .collect();
    // With the money taken already (the supplier took the order, then
    // closed it), what they are owed back is refunded, not left uncharged.
    // Back from answering one: what came of it.
    let replaced_notice = query
        .replaced
        .as_deref()
        .map(|taken| match query.error.as_deref() {
            Some(code) => (true, say(code)),
            None if taken == "1" => (false, t!(order_replacement_done)),
            None if paid => (false, t!(order_replacement_refunded_paid)),
            None => (false, t!(order_replacement_refunded)),
        });
    // What they answered so far: whether they took a product, what went,
    // what came, and whether the money had been taken by then.
    let answered: Vec<(bool, String, String, bool)> = order
        .replacements
        .iter()
        .map(|answer| {
            let gone = named(&answer.name, answer.variant_label.as_deref());
            match &answer.accepted {
                Some(taken) => (
                    true,
                    gone,
                    named(&taken.name, taken.variant_label.as_deref()),
                    answer.paid,
                ),
                None => (false, gone, String::new(), answer.paid),
            }
        })
        .collect();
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
                // Kept as the order stands without a load (`FOLLOW_SCRIPT`):
                // it ships, then each of its parcels' steps comes as read.
                <div data-follows="">
                <p data-order-status=(order.status.as_str())>(status)</p>
                if let Some((refused, text)) = cancel_notice {
                    <p class="notice" role=(if refused { "alert" } else { "status" }) data-order-cancel-notice="">(text)</p>
                }
                if cancellable {
                    <details class="order-cancel" data-order-cancel="">
                        <summary>(t!(order_cancel))</summary>
                        if paid {
                            <p>(t!(order_cancel_text_paid))</p>
                        } else {
                            <p>(t!(order_cancel_text))</p>
                        }
                        <form method="post" action=(href!(cancel::cancel, order_id: order_key.clone()))>
                            <button>(t!(order_cancel_confirm))</button>
                        </form>
                    </details>
                }
                if let Some((refused, text)) = replaced_notice {
                    <p class="notice" role=(if refused { "alert" } else { "status" }) data-order-replacement-notice="">(text)</p>
                }
                for offer in &offers {
                    <section class="order-replacement" data-order-replacement=(&offer.gone)>
                        <h2>(t!(order_replacement_title))</h2>
                        <p>(t!(order_replacement_text, name: &offer.gone, quantity: offer.quantity))</p>
                        if paid {
                            <p>(t!(order_replacement_until_paid, date: &offer.until))</p>
                        } else {
                            <p>(t!(order_replacement_until, date: &offer.until))</p>
                        }
                        <ul>
                            for choice in &offer.choices {
                                <li data-replacement-choice=(&choice.name)>
                                    <strong>(&choice.name)</strong> " · "
                                    (t!(order_replacement_price, price: money(choice.unit_cents as i64, &currency).resolve(cx)))
                                    if choice.less_cents > 0 && paid {
                                        " · " (t!(order_replacement_less_paid, amount: money(choice.less_cents as i64, &currency).resolve(cx)))
                                    } else if choice.less_cents > 0 {
                                        " · " (t!(order_replacement_less, amount: money(choice.less_cents as i64, &currency).resolve(cx)))
                                    }
                                    <form method="post" action=(href!(replacement::replacement, order_id: order_key.clone()))>
                                        <input type="hidden" name="product" value=(&offer.product_id)>
                                        <input type="hidden" name="variant" value=(&offer.variant_id)>
                                        <input type="hidden" name="choice_product" value=(&choice.product_id)>
                                        <input type="hidden" name="choice_variant" value=(&choice.variant_id)>
                                        <button>(t!(order_replacement_take))</button>
                                    </form>
                                </li>
                            }
                        </ul>
                        <form method="post" action=(href!(replacement::replacement, order_id: order_key.clone())) data-replacement-refund="">
                            <input type="hidden" name="product" value=(&offer.product_id)>
                            <input type="hidden" name="variant" value=(&offer.variant_id)>
                            if paid {
                                <p>(t!(order_replacement_refund_text_paid))</p>
                            } else {
                                <p>(t!(order_replacement_refund_text))</p>
                            }
                            <button>(t!(order_replacement_refund))</button>
                        </form>
                    </section>
                }
                for (taken, gone, name, was_paid) in &answered {
                    <p data-order-replaced=(if *taken { "accepted" } else { "refunded" })>
                        if *taken {
                            (t!(order_replaced, name: name, gone: gone))
                        } else if *was_paid {
                            (t!(order_replacement_removed_paid, gone: gone))
                        } else {
                            (t!(order_replacement_removed, gone: gone))
                        }
                    </p>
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
                parcel_cards(parcels: &parcels)
                </div>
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
                // Kept as the order stands too: the invoice is issued a
                // moment after the payment.
                <div data-follows="">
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
                                // What each is: an exchange of goods
                                // leaves a credit note that gives no
                                // money back and an invoice that follows
                                // the order's first.
                                if doc.kind == DocumentKind::CreditNote && doc.refund_id.is_none() {
                                    (t!(order_document_credit_note_goods, label: &doc.label))
                                } else if doc.kind == DocumentKind::CreditNote {
                                    (t!(order_document_credit_note, label: &doc.label))
                                } else if doc.invoice_document_id.is_some() {
                                    (t!(order_document_invoice_goods, label: &doc.label))
                                } else {
                                    (t!(order_document_invoice, label: &doc.label))
                                }
                            </a>
                            " · " (format_amount_fr(doc.total_cents, &doc.currency)) " (PDF)"
                        </li>
                    }
                </ul>
                </div>
                <script data-at=(&moves)>(Unescaped::new_unchecked(FOLLOW_SCRIPT))</script>
            </div>
        )
    })
}
