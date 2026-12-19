//! `/t/{slug}/orders/{order_id}/parcels`: what AliExpress says now of the
//! parcels of an order placed there, for members with `aliexpress:manage`.
//!
//! A page to check the following of a real order on: the dashboard asks
//! AliExpress where the parcels are on its own (as the order is fulfilled,
//! then from the sweep and on AliExpress's pushes), and nothing showed a
//! merchant what it was answered, or that it was refused. Here the question
//! is asked when the member presses the button, in English and in the
//! language the shopper reads the order's page in, and the page shows each
//! answer as AliExpress gave it and as it is read: the parcels, their steps,
//! and how far each step says the parcel is. Asking records nothing; the
//! second button records what AliExpress says, as the sweep would at its
//! next turn.

use std::sync::Arc;

use timada_aliexpress::forward_of_order;
use timada_orders::ParcelStatus;
use timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        error::{SeeOther, see_other},
        href, page, query_params, route,
    },
    view::{View, attributes, view},
};

use super::{order_id, order_url};
use crate::aliexpress::Aliexpress;
use crate::aliexpress::forward::ParcelsAsked;
use crate::app::t::slug::{TenantAccess, TenantNav, require_tenant, slug};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::db::Db;
use crate::ui::{LINK, Shell, document, format_time, notice, page_header, section_card};

#[topcoat::router::query_params(error = bad_request)]
struct ParcelsQuery {
    /// Set by the page's own button: asks AliExpress.
    ask: Option<String>,
    message: Option<String>,
}

#[derive(serde::Serialize)]
struct ParcelsLink<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
}

/// One step of a parcel, as AliExpress told it and as it is read.
struct StepRow {
    at: u64,
    name: String,
    description: String,
    status: &'static str,
}

/// One parcel of an answer.
struct ParcelRow {
    number: String,
    carrier: String,
    expected_at: u64,
    status: &'static str,
    /// Oldest first, as they are recorded.
    steps: Vec<StepRow>,
}

/// One answer, ready to render.
struct AnswerRow {
    title: String,
    asked_in: String,
    ae_order_id: String,
    /// The code and the message AliExpress refused with.
    refused: Option<(String, String)>,
    parcels: Vec<ParcelRow>,
    said: Option<String>,
}

fn rows(asked: ParcelsAsked) -> Vec<AnswerRow> {
    asked
        .answers
        .into_iter()
        .map(|answer| {
            let (refused, parcels) = match answer.read {
                Ok(parcels) => (None, parcels),
                Err(refusal) => (Some(refusal), Vec::new()),
            };
            AnswerRow {
                title: format!(
                    "AliExpress order {} · asked in {}",
                    answer.ae_order_id, answer.asked_in
                ),
                asked_in: answer.asked_in,
                ae_order_id: answer.ae_order_id,
                refused,
                parcels: parcels
                    .into_iter()
                    .map(|parcel| ParcelRow {
                        status: ParcelStatus::of(&parcel.steps).key(),
                        steps: parcel
                            .steps
                            .iter()
                            .map(|step| StepRow {
                                at: step.at,
                                status: ParcelStatus::of_step(step).key(),
                                name: step.name.clone(),
                                description: step.description.clone(),
                            })
                            .collect(),
                        number: parcel.number,
                        carrier: parcel.carrier,
                        expected_at: parcel.expected_at,
                    })
                    .collect(),
                said: answer.said,
            }
        })
        .collect()
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let query = query_params::<ParcelsQuery>(cx)?;
    let order_id = order_id(cx).to_owned();
    let db = context::<Db>(cx);
    let forward = forward_of_order(db, access.tenant_id(), &order_id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    // What was asked, when the button was pressed and there is a forward.
    let asked = match (&forward, query.ask.is_some()) {
        (Some(forward), true) => {
            let aliexpress = context::<Arc<Aliexpress>>(cx);
            let store = access.executor()?.clone();
            let shop = aliexpress
                .connected_shop(&store, access.tenant_id(), crate::auth::now())
                .await
                .map_err(topcoat::Error::from_anyhow)?;
            Some(match shop {
                Some((tenant, company)) => aliexpress
                    .ask_parcels(&store, &tenant, &company, &forward.id)
                    .await
                    .map_err(topcoat::Error::from_anyhow)?,
                None => ParcelsAsked::default(),
            })
        }
        _ => None,
    };
    let not_connected = asked.as_ref().is_some_and(|asked| !asked.connected);
    let language = asked.as_ref().and_then(|asked| asked.language.clone());
    let answered = asked.is_some();
    let answers = asked.map(rows).unwrap_or_default();
    let nothing_shipped = answered && !not_connected && answers.is_empty();
    let (ae_orders, tracking): (Vec<&str>, Vec<&str>) = forward
        .as_ref()
        .map(|forward| {
            (
                forward
                    .ae_orders
                    .iter()
                    .map(|order| order.id.as_str())
                    .collect(),
                forward
                    .ae_orders
                    .iter()
                    .flat_map(|order| order.tracking.iter().map(String::as_str))
                    .collect(),
            )
        })
        .unwrap_or_default();
    let (ae_orders, tracking) = (ae_orders.join(" "), tracking.join(" "));
    let nav = TenantNav::of(cx, &access).await?;
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let back = order_url(cx, &slug, &order_id, None, None);
    let here = href!(index, slug: slug.clone(), order_id: order_id.clone()).resolve(cx);
    let title = format!("Parcels on AliExpress · {}", tenant.name);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "orders"),
            page_header(
                title: "Parcels, as AliExpress tells of them now",
                subtitle: Some("Asks AliExpress where this order's parcels are and shows what it answers. Asking records nothing.")
            )
            notice(error: None, message: query.message.as_deref())
            <p class="mb-4 text-sm"><a class=(LINK) href=(&back) data-parcels-back="">"Back to the order"</a></p>

            if forward.is_none() {
                section_card(
                    attrs: attributes! { data-parcels-none="" },
                    <p class="text-sm">"This order was not placed on AliExpress: there is no parcel to ask about."</p>
                )
            } else {
                section_card(
                    title: Some("Ask now"),
                    attrs: attributes! { data-parcels-ask="" },
                    <p class="mb-3 text-sm">
                        "AliExpress order(s): " <code data-parcels-ae-orders="">(if ae_orders.is_empty() { "none yet" } else { ae_orders.as_str() })</code>
                        " · parcel number(s): " <code data-parcels-tracking="">(if tracking.is_empty() { "none yet" } else { tracking.as_str() })</code>
                    </p>
                    <div class="flex flex-wrap gap-3">
                        <form method="get" action=(&here)>
                            <input type="hidden" name="ask" value="1">
                            button(size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Ask AliExpress now")
                        </form>
                        <form method="post" action=(&here)>
                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Record what AliExpress says")
                        </form>
                    </div>
                    <p class="mt-3 text-sm text-muted-foreground">
                        "« Record » does what the dashboard does on its own every few hours: it reads the parcels and keeps what changed, for the order's page and the shopper's."
                    </p>
                )
            }

            if not_connected {
                alert(
                    variant: AlertVariant::Destructive,
                    attrs: attributes! { role="alert" class="mb-4" data-parcels-not-connected="" },
                    alert_description(
                        "Nothing was asked: this shop cannot call AliExpress now. Its company is not connected to AliExpress, or AliExpress no longer takes its access. The dashboard does not follow its parcels either while that lasts."
                    )
                )
            }
            if nothing_shipped {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="status" class="mb-4" data-parcels-nothing-shipped="" },
                    alert_description(
                        "Nothing was asked: none of this order's AliExpress orders has a parcel number yet."
                    )
                )
            }
            if answered && !not_connected && !nothing_shipped {
                <p class="mb-4 text-sm" data-parcels-language=(language.as_deref().unwrap_or(""))>
                    if let Some(language) = &language {
                        "The shopper reads this order's page in « " (language) " »."
                    } else {
                        "The language the shopper reads this order's page in is not known: asked in English only."
                    }
                </p>
            }

            for answer in &answers {
                section_card(
                    title: Some(answer.title.as_str()),
                    attrs: attributes! { data-parcels-answer=(&answer.asked_in) data-parcels-answer-order=(&answer.ae_order_id) },
                    if let Some((code, message)) = &answer.refused {
                        <p class="mb-3 text-sm text-destructive" data-parcels-refused=(code)>
                            "AliExpress refused, or its answer could not be read: " <code>(code)</code>
                            if !message.is_empty() { " · " (message) }
                        </p>
                    } else if answer.parcels.is_empty() {
                        <p class="mb-3 text-sm" data-parcels-empty="">"AliExpress answered with no parcel."</p>
                    }
                    for parcel in &answer.parcels {
                        <div class="mb-4" data-parcels-parcel=(&parcel.number) data-parcel-status=(parcel.status)>
                            <p class="mb-2 text-sm font-medium">
                                "Parcel " <code>(&parcel.number)</code>
                                " · read as " <code>(parcel.status)</code>
                                if !parcel.carrier.is_empty() { " · " (&parcel.carrier) }
                                if parcel.expected_at > 0 {
                                    " · expected " <time datetime=(parcel.expected_at)>(format_time(parcel.expected_at))</time>
                                }
                            </p>
                            if parcel.steps.is_empty() {
                                <p class="text-sm text-muted-foreground">"No step."</p>
                            }
                            <ol class="space-y-1 text-sm">
                                for step in parcel.steps.iter().rev() {
                                    <li data-step-status=(step.status)>
                                        if step.at > 0 {
                                            <time class="tabular-nums text-muted-foreground" datetime=(step.at)>(format_time(step.at))</time>
                                            " · "
                                        }
                                        if !step.name.is_empty() { <strong>(&step.name)</strong> " · " }
                                        (&step.description)
                                        <span class="text-muted-foreground">" · read as " (step.status)</span>
                                    </li>
                                }
                            </ol>
                        </div>
                    }
                    if let Some(said) = &answer.said {
                        <details>
                            <summary class="cursor-pointer text-sm text-muted-foreground">"The answer as AliExpress gave it"</summary>
                            <pre class="mt-2 max-h-96 overflow-auto rounded border p-3 text-xs" data-parcels-said="">(said)</pre>
                        </details>
                    }
                )
            }
        )
    })
}

/// Reads the order's parcels from AliExpress and records what changed, as
/// the sweep does at its turn, then back to this page saying what came of
/// it.
#[route(POST)]
pub async fn record(cx: &Cx) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ALIEXPRESS_MANAGE)
        .await?;
    let order_id = order_id(cx).to_owned();
    let slug = access.tenant.slug.clone();
    let back = |cx: &Cx, message: &str| {
        see_other(
            href!(index, slug: slug.clone(), order_id: order_id.clone())
                .query(ParcelsLink {
                    message: Some(message),
                })
                .resolve(cx),
        )
    };
    let db = context::<Db>(cx);
    let Some(forward) = forward_of_order(db, access.tenant_id(), &order_id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
    else {
        return Ok(back(cx, "This order was not placed on AliExpress."));
    };
    let aliexpress = context::<Arc<Aliexpress>>(cx);
    let store = access.executor()?.clone();
    let now = crate::auth::now();
    let Some((tenant, company)) = aliexpress
        .connected_shop(&store, access.tenant_id(), now)
        .await
        .map_err(topcoat::Error::from_anyhow)?
    else {
        return Ok(back(
            cx,
            "Nothing recorded: this shop cannot call AliExpress now.",
        ));
    };
    let followed = aliexpress
        .follow_parcels(&store, &tenant, &company, &forward.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    timada_aliexpress::note_parcels_followed(
        db,
        access.tenant_id(),
        &forward.id,
        now,
        followed.changed > 0,
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    let message = match (followed.changed, followed.over) {
        (0, true) => "Nothing new to record: every parcel reads as delivered, or the order is not one whose parcels are followed.".to_owned(),
        (0, false) => "Nothing new to record: AliExpress says what is already kept, or did not answer (press « Ask AliExpress now » to see).".to_owned(),
        (1, _) => "Recorded: 1 parcel had news.".to_owned(),
        (changed, _) => format!("Recorded: {changed} parcels had news."),
    };
    Ok(back(cx, &message))
}
