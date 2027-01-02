//! `/t/{slug}/payments`: how shoppers pay this tenant, for members with
//! `payments:manage`. The merchant connects its own Stripe account: the
//! publishable key (public), the secret key (checked against Stripe, then
//! kept sealed) and the signing secret of the webhook it registers at the
//! address shown here.
//!
//! The page also says which payment methods the account has turned on, as
//! last read from Stripe, and, for each country the shop delivers to,
//! which of the methods shoppers there expect is missing (#1113).

pub mod configure;
pub mod forget;
pub mod methods;
pub mod remove;

use std::sync::Arc;

use timada_tenancy::PERMISSION_PAYMENTS_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::cluster::Executor;
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::config::Config;
use crate::db::Db;
use crate::payments::{EndpointCheck, Payments, WEBHOOK_EVENTS};
use crate::ui::{
    Shell, Tone, document, fact, facts, format_time, icons, notice, page_header, section_card,
    status_badge,
};

#[topcoat::router::query_params(error = bad_request)]
struct PaymentsQuery {
    error: Option<String>,
    message: Option<String>,
}

pub fn payments_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// Tells the tenant's store what its payment settings now are, so a
/// storefront shows the payment form (or stops) at once. A failure only
/// delays it: the payment-setup subscription writes it too.
pub async fn publish_setup(cx: &Cx, access: &TenantAccess) {
    let payments = context::<Arc<Payments>>(cx);
    let published = async {
        let Some(tenant) = payments
            .active_tenant(context::<Executor>(cx), &access.tenant.id)
            .await?
        else {
            return Ok(());
        };
        let executor = access.executor().map_err(|err| anyhow::anyhow!("{err}"))?;
        crate::payments::publish_setup(payments, &tenant, executor.clone()).await
    };
    if let Err(err) = published.await {
        tracing::warn!(tenant = %access.tenant.slug, %err, "cannot tell the store how its shoppers pay");
    }
}

/// Where Stripe sends this tenant's payment notices.
pub fn webhook_url(cx: &Cx, tenant_id: &str) -> String {
    format!(
        "{}/stripe/webhooks/{tenant_id}",
        context::<Config>(cx).server.url.trim_end_matches('/')
    )
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PAYMENTS_MANAGE)
        .await?;
    let query = query_params::<PaymentsQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    // What the account had turned on when it was last read, country by
    // country: none for a suspended shop, which has no store to read.
    let offered = match (&access.tenant.payments, access.executor()) {
        (Some(_), Ok(store)) => Some(
            Offered::read(store, access.tenant_id())
                .await
                .map_err(topcoat::Error::from_anyhow)?,
        ),
        _ => None,
    };
    let TenantAccess { tenant, .. } = access;
    let enabled = context::<Arc<Payments>>(cx).enabled();
    let webhook = webhook_url(cx, &tenant.id);
    let slug = tenant.slug.clone();
    let settings = tenant.payments.clone();
    // Stopped, the keys stay until the merchant forgets them: how many
    // payments are still held or owed, and from when that is allowed.
    let stopped = match settings.as_ref().and_then(|settings| settings.stopped_at) {
        Some(stopped_at) => Some(Stopped {
            owed: timada_orders::money_owed(context::<Db>(cx), &tenant.id)
                .await
                .map_err(topcoat::Error::from_anyhow)?,
            forgettable_at: stopped_at + timada_tenancy::FORGET_PAYMENTS_AFTER_SECS,
        }),
        None => None,
    };
    // What the account's endpoint at Stripe sends, asked of Stripe itself:
    // an event it lacks is never an error anywhere, only a notice that does
    // not come.
    let payments = context::<Arc<Payments>>(cx);
    let endpoint = match payments
        .account_of(&tenant)
        .map_err(topcoat::Error::from_anyhow)?
    {
        Some(account) => payments.endpoint_check(&account, &tenant.id).await,
        None => None,
    };
    let endpoint_warning = endpoint.as_ref().and_then(endpoint_warning);
    let title = format!("Payments · {}", tenant.name);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "payments"),
            page_header(title: "Payments", subtitle: Some("How shoppers pay this tenant: its own Stripe account."))
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if !enabled {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-6" },
                    icon(data: icons::WARNING)
                    alert_description("Payments are not enabled on this platform: the operator has to set them up first.")
                )
            }

            section_card(
                title: Some("Stripe"),
                if let Some(settings) = &settings {
                    <div class="mb-4" data-payments="stripe">
                        facts(
                            if stopped.is_some() {
                                fact(term: "Status", status_badge(tone: Tone::Warning, attrs: attributes! { data-payments-stopped="" }, "Stopped"))
                            } else {
                                fact(term: "Status", status_badge(tone: Tone::Success, "Connected"))
                            }
                            fact(term: "Publishable key", <code data-publishable-key="">(&settings.publishable_key)</code>)
                            fact(term: "Secret key", "Saved, never shown again")
                            fact(term: "Webhook signing secret", "Saved, never shown again")
                            if endpoint == Some(EndpointCheck::Complete) {
                                fact(term: "Endpoint at Stripe", <span data-webhook-endpoint="complete">"Sends every event this shop needs"</span>)
                            }
                            fact(term: "Since", <time datetime=(settings.configured_at)>(format_time(settings.configured_at))</time>)
                        )
                    </div>
                    if let Some((kind, warning)) = &endpoint_warning {
                        alert(
                            variant: AlertVariant::Warning,
                            attrs: attributes! { class="mb-4" data-webhook-endpoint=(*kind) },
                            icon(data: icons::WARNING)
                            alert_description((warning))
                        )
                    }
                    if let Some(stopped) = &stopped {
                        <p class="mb-4 text-sm text-muted-foreground" data-payments-forgetting="">
                            "Payments stopped. The keys stay until you forget them, to settle what is still held. "
                            (stopped.owed_note())
                            " They can be forgotten from "
                            <time datetime=(stopped.forgettable_at)>(format_time(stopped.forgettable_at))</time>
                            ", once nothing is held or owed."
                        </p>
                        <form method="post" action=(href!(forget::forget, slug: slug.clone()))>
                            button(variant: ButtonVariant::Destructive, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Forget the keys")
                        </form>
                    } else {
                        <form method="post" action=(href!(remove::remove, slug: slug.clone()))>
                            button(variant: ButtonVariant::Destructive, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Stop taking payments")
                        </form>
                    }
                } else {
                    <p class="text-sm text-muted-foreground" data-payments="none">"Not set up: shoppers cannot pay yet."</p>
                }
            )

            if let Some(offered) = &offered {
                section_card(
                    title: Some("What shoppers are offered"),
                    description: Some("The payment methods turned on in the Stripe account, set against what the shoppers of each country the shop delivers to expect. A method turned on is still offered only where its country, its currency and the amount fit. Turning one on or off is done at Stripe, under Settings › Payment methods."),
                    attrs: attributes! { data-payment-offer=(if offered.read_at.is_some() { "read" } else { "unread" }) },
                    if let Some(read_at) = offered.read_at {
                        <div class="mb-4">
                            facts(
                                fact(term: "Turned on at Stripe", <span data-payment-methods=(&offered.keys)>(&offered.names)</span>)
                                fact(term: "Read from Stripe", <time datetime=(read_at)>(format_time(read_at))</time>)
                            )
                        </div>
                        if offered.stale {
                            alert(
                                variant: AlertVariant::Warning,
                                attrs: attributes! { class="mb-4" data-payment-offer-stale="" },
                                icon(data: icons::WARNING)
                                alert_description("This was read more than a month ago: the path for opening a country no longer goes by it. Read the account again.")
                            )
                        }
                        table(
                            attrs: attributes! { class="mb-4" },
                            table_header(
                                table_row(
                                    table_head("Country")
                                    table_head("Shoppers there expect")
                                    table_head("Missing")
                                )
                            )
                            table_body(
                                for country in &offered.countries {
                                    table_row(
                                        attrs: attributes! { data-payment-country=(&country.code) data-payment-missing=(&country.missing_keys) },
                                        table_cell((&country.name))
                                        table_cell((&country.expected))
                                        table_cell(
                                            if country.missing.is_empty() {
                                                <span class="text-muted-foreground">"Nothing"</span>
                                            } else {
                                                status_badge(tone: Tone::Warning, (&country.missing))
                                            }
                                            if let Some(cannot) = &country.cannot {
                                                <p class="mt-1 text-sm text-muted-foreground">(cannot)</p>
                                            }
                                        )
                                    )
                                }
                            )
                        )
                    } else {
                        <p class="mb-4 text-sm text-muted-foreground">"The account was not read yet: nothing says here which of the methods a country expects is missing."</p>
                    }
                    <form method="post" action=(href!(methods::methods, slug: slug.clone()))>
                        button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, (if offered.read_at.is_some() { "Read the account again" } else { "Read the account's payment methods" }))
                    </form>
                )
            }

            section_card(
                title: Some(match &settings {
                    Some(_) if stopped.is_some() => "Take payments again",
                    Some(_) => "Replace the keys",
                    None => "Connect a Stripe account",
                }),
                <ol class="mb-4 list-decimal space-y-1 pl-5 text-sm text-muted-foreground">
                    <li>"In the Stripe dashboard, under Developers › API keys, copy the publishable and the secret key."</li>
                    <li>
                        "Under Developers › Webhooks, add an endpoint at "
                        <code class="text-foreground" data-webhook-url="">(&webhook)</code>
                        " for the events "
                        for (index, event) in WEBHOOK_EVENTS.iter().enumerate() {
                            (match index {
                                0 => "",
                                last if last + 1 == WEBHOOK_EVENTS.len() => " and ",
                                _ => ", ",
                            })
                            <code class="text-foreground">(*event)</code>
                        }
                        ", and copy its signing secret."
                    </li>
                </ol>
                <form method="post" action=(href!(configure::configure, slug: slug.clone())) class="flex max-w-xl flex-col gap-4">
                    field(
                        field_label(attrs: attributes! { for="payments-publishable" }, "Publishable key")
                        input(attrs: attributes! {
                            id="payments-publishable" name="publishable_key" required="" placeholder="pk_live_…" class="font-mono"
                        })
                    )
                    field(
                        field_label(attrs: attributes! { for="payments-secret" }, "Secret key")
                        input(attrs: attributes! {
                            id="payments-secret" name="secret_key" type="password" required="" placeholder="sk_live_…" autocomplete="off" class="font-mono"
                        })
                    )
                    field(
                        field_label(attrs: attributes! { for="payments-webhook" }, "Webhook signing secret")
                        input(attrs: attributes! {
                            id="payments-webhook" name="webhook_secret" type="password" required="" placeholder="whsec_…" autocomplete="off" class="font-mono"
                        })
                    )
                    <div>
                        button(attrs: attributes! { type="submit" }, "Save")
                    </div>
                </form>
            )
        )
    })
}

/// What the account offers, as the page shows it.
struct Offered {
    /// Unix seconds the account was last read; `None` when it never was.
    read_at: Option<u64>,
    /// Whether that reading is too old for the path to go by.
    stale: bool,
    /// The methods turned on, as Stripe names them, a space apart; and as
    /// a shopper knows them, for a person.
    keys: String,
    names: String,
    countries: Vec<OfferedIn>,
}

/// One country the shop delivers to, with what it expects.
struct OfferedIn {
    code: String,
    name: String,
    expected: String,
    /// The expected methods the account has turned off, for a person,
    /// and as Stripe names them, a space apart.
    missing: String,
    missing_keys: String,
    /// What the checkout cannot offer at all, in a sentence.
    cannot: Option<String>,
}

impl Offered {
    async fn read(store: &Executor, tenant_id: &str) -> anyhow::Result<Self> {
        use crate::payments::offer::{self, Standing};

        let offer = timada_orders::Command::new(store.clone(), tenant_id)
            .load_payment_offer()
            .await?;
        let Some(offer) = offer else {
            return Ok(Self {
                read_at: None,
                stale: false,
                keys: String::new(),
                names: String::new(),
                countries: Vec::new(),
            });
        };
        // The countries its shipping methods name, its home country first;
        // a shop that names none sells at home.
        let mut countries = crate::campaigns::countries_of(store, tenant_id).await?;
        if countries.is_empty() {
            countries.push(crate::campaigns::home_country(store, tenant_id).await?);
        }
        let names: Vec<&str> = offer
            .methods
            .iter()
            .map(|method| method_name(method))
            .collect();
        Ok(Self {
            read_at: Some(offer.read_at),
            stale: !offer::stands(&offer, crate::auth::now()),
            keys: offer.methods.join(" "),
            names: if names.is_empty() {
                "None".to_owned()
            } else {
                names.join(", ")
            },
            countries: countries
                .into_iter()
                .map(|code| {
                    let stands = offer::expected_in(&code, &offer);
                    let off = offer::standing_as(&stands, Standing::Off);
                    let cannot = offer::standing_as(&stands, Standing::NotOffered);
                    OfferedIn {
                        name: crate::sales_report::countries::country_name(&code).to_owned(),
                        expected: stands
                            .iter()
                            .map(|(method, _)| *method)
                            .collect::<Vec<_>>()
                            .join(", "),
                        missing: off.join(", "),
                        missing_keys: off
                            .iter()
                            .filter_map(|method| offer::stripe_name(method))
                            .collect::<Vec<_>>()
                            .join(" "),
                        cannot: (!cannot.is_empty())
                            .then(|| format!("The checkout does not offer {}.", cannot.join(", "))),
                        code,
                    }
                })
                .collect(),
        })
    }
}

/// A payment method as a shopper knows it, by Stripe's name for it.
fn method_name(method: &str) -> &str {
    match method {
        "card" => "cards",
        "apple_pay" => "Apple Pay",
        "google_pay" => "Google Pay",
        other => timada_invoicing::payment_method_name(other).unwrap_or(other),
    }
}

/// What the page warns of when the endpoint at Stripe does not send all the
/// shop needs, under the name its markup carries; `None` when it does.
fn endpoint_warning(check: &EndpointCheck) -> Option<(&'static str, String)> {
    match check {
        EndpointCheck::Complete => None,
        EndpointCheck::Lacks(events) => Some((
            "lacks",
            format!(
                "The endpoint in Stripe does not send {}. Add {} to it under Developers › Webhooks: \
                 what Stripe does not say reaches this shop late, or never (an order paid with \
                 iDEAL or Bancontact, a refund made in Stripe, a refund that failed).",
                events.join(", "),
                if events.len() == 1 { "it" } else { "them" },
            ),
        )),
        EndpointCheck::Disabled => Some((
            "disabled",
            "The endpoint in Stripe is disabled: Stripe tells this shop nothing. Enable it under \
             Developers › Webhooks."
                .to_owned(),
        )),
        EndpointCheck::NotFound => Some((
            "none",
            "This Stripe account has no endpoint at the address below: Stripe tells this shop \
             nothing, unless its events are forwarded by other means (the Stripe CLI). Add one \
             under Developers › Webhooks."
                .to_owned(),
        )),
    }
}

/// A tenant that stopped taking payments, as its page tells it.
struct Stopped {
    /// Payments still held or owed, as the orders read model counts them.
    owed: i64,
    /// Unix seconds from which the keys may be forgotten.
    forgettable_at: u64,
}

impl Stopped {
    fn owed_note(&self) -> String {
        match self.owed {
            0 => "Nothing is held or owed any more.".to_owned(),
            1 => "One payment is still held or owed.".to_owned(),
            n => format!("{n} payments are still held or owed."),
        }
    }
}
