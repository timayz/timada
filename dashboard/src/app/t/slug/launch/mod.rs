//! `/t/{slug}/launch`: the shop's launch path, for members with
//! `orders:read`: every step between a shop with a name and a shop that is
//! advertised, in its order, done, to do or not checked, with where it is
//! put right. The steps the first campaign waits for are marked. A member
//! with `tenant:manage` says which of the steps timada cannot check hold,
//! and sets how large the catalog is planned (`crate::launch_path`).
//!
//! A country opened beside the one the shop started in has a path of its
//! own, shown by the same page (`?country=DE`): its study, its language
//! and what the catalog says in it, its delivery, payments, VAT, legal
//! pages, feed and campaign (`crate::launch_path::country`). The countries
//! are the ones the shop's shipping methods name and the ones it has a
//! study for.

pub mod check;
pub mod confirm;
pub mod targets;

use timada_launch::STEP_COUNTRY_NAME;
use timada_tenancy::{PERMISSION_ORDERS_READ, PERMISSION_TENANT_MANAGE};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::proposals::{name_of, names};
use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::campaigns::home_country;
use crate::components::badge::{BadgeVariant, badge};
use crate::components::button::{ButtonSize, ButtonVariant, button, button_variants};
use crate::components::field::{field, field_label as label};
use crate::components::input::input;
use crate::db::Db;
use crate::launch_path::country::{STEP_MARKET_CHECK, countries, country_path};
use crate::launch_path::{Fix, State, path};
use crate::sales_report::countries::country_name;
use crate::ui::chrome::section_url;
use crate::ui::{
    LINK, Shell, Tone, document, format_time, notice, page_header, section_card, status_badge,
};

#[topcoat::router::query_params(error = bad_request)]
struct LaunchQuery {
    error: Option<String>,
    message: Option<String>,
    /// The country whose path is shown: its two letters. The shop's own
    /// path when none is named.
    country: Option<String>,
}

#[derive(serde::Serialize)]
struct Shown<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    country: &'a str,
}

/// The page on the path of `country` (the shop's own when empty), with a
/// flash error code or message.
pub fn launch_url(
    cx: &Cx,
    slug: &str,
    country: &str,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(index, slug: slug.to_owned())
        .query(Shown {
            error,
            message,
            country,
        })
        .resolve(cx)
}

/// A path of the list the page is turned by: the shop's own, then one a
/// country.
struct Turn {
    /// Two letters; empty for the shop's own path.
    code: String,
    name: String,
    url: String,
    shown: bool,
}

/// A step as the page shows it.
struct Line {
    key: &'static str,
    label: &'static str,
    state: State,
    tone: Tone,
    detail: String,
    /// Where it is put right: what the link says, its address, and whether
    /// it leaves timada.
    fix: Option<(&'static str, String, bool)>,
    before_ads: bool,
    confirms: bool,
    /// Who said it holds, and when.
    word: Option<(String, u64)>,
}

/// The steps of one part of the path.
struct Part {
    name: &'static str,
    lines: Vec<Line>,
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ORDERS_READ)
        .await?;
    let query = query_params::<LaunchQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let can_manage = access.can(cx, PERMISSION_TENANT_MANAGE).await?;
    let failed = topcoat::Error::from_anyhow;
    let store = access.executor()?.clone();
    let db = context::<Db>(cx);
    let home = home_country(&store, access.tenant_id())
        .await
        .map_err(failed)?;
    let others = countries(&store, db, access.tenant_id())
        .await
        .map_err(failed)?;
    // A country is shown its path as soon as it is named, whether or not
    // the shop has anything there yet: the path says where to start.
    let country = query
        .country
        .as_deref()
        .and_then(timada_launch::normalize_country)
        .filter(|country| *country != home)
        .unwrap_or_default();
    let abroad = !country.is_empty();
    let steps = if abroad {
        let rates = context::<std::sync::Arc<dyn crate::ecb::EuroRates>>(cx);
        country_path(&store, (db, rates.as_ref()), &access.tenant, &country)
            .await
            .map_err(failed)?
            .steps
    } else {
        path(&store, db, &access.tenant).await.map_err(failed)?
    };
    let mut turns = vec![Turn {
        code: String::new(),
        name: format!("{} · the shop", country_name(&home)),
        url: launch_url(cx, &access.tenant.slug, "", None, None),
        shown: !abroad,
    }];
    for code in others.iter().chain(
        // One named by hand, before a method or a study names it.
        (abroad && !others.contains(&country)).then_some(&country),
    ) {
        turns.push(Turn {
            name: country_name(code).to_owned(),
            url: launch_url(cx, &access.tenant.slug, code, None, None),
            shown: *code == country,
            code: code.clone(),
        });
    }
    let country_label = country_name(&country).to_owned();
    let (per_category, products) =
        timada_launch::Command::new(access.executor()?.clone(), access.tenant_id())
            .load_launch()
            .await
            .map_err(failed)?
            .map(|launch| launch.path_targets())
            .unwrap_or((
                timada_launch::DEFAULT_PRODUCTS_PER_CATEGORY,
                timada_launch::DEFAULT_PRODUCTS,
            ));
    let names = names(
        cx,
        steps
            .iter()
            .filter_map(|step| Some(step.confirmed.as_ref()?.0.clone()))
            .collect(),
    )
    .await?;
    let user_id = access.user_id.clone();
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let done = steps
        .iter()
        .filter(|step| step.state == State::Done)
        .count();
    let all = steps.len();
    let waits = steps
        .iter()
        .filter(|step| step.before_ads && step.state != State::Done)
        .count();
    let mut parts: Vec<Part> = Vec::new();
    for step in steps {
        let fix = step.fix.map(|(says, fix)| match fix {
            Fix::Section(key) => (says, section_url(cx, &slug, key), false),
            Fix::Study(Some(id)) => (
                says,
                href!(
                    crate::app::research::study_id::index,
                    crate::app::research::study_id::study_id: id
                )
                .resolve(cx),
                false,
            ),
            Fix::Study(None) => (says, href!(crate::app::research::index).resolve(cx), false),
            // The form is its owner's: anyone else is shown the studies.
            Fix::StudyAgain { study_id, owner_id } if owner_id == user_id => (
                says,
                crate::app::research::study_id::country::country_url(cx, &study_id, None, None),
                false,
            ),
            Fix::StudyAgain { .. } => (
                "Open the studies",
                href!(crate::app::research::index).resolve(cx),
                false,
            ),
            Fix::Campaigns => (
                says,
                href!(super::ads::campaigns::index, slug: slug.clone()).resolve(cx),
                false,
            ),
            Fix::CampaignsOf(country) => (
                says,
                super::ads::campaigns::campaigns_url(cx, &slug, &country, None, None),
                false,
            ),
            Fix::Outside(address) => (says, address, true),
        });
        let line = Line {
            key: step.key,
            label: step.label,
            state: step.state,
            tone: match step.state {
                State::Done => Tone::Success,
                State::ToDo => Tone::Warning,
                State::NotChecked => Tone::Neutral,
            },
            detail: step.detail,
            fix,
            before_ads: step.before_ads,
            confirms: step.confirms,
            word: step.confirmed.map(|(by, at)| (name_of(&names, &by), at)),
        };
        match parts.last_mut() {
            Some(part) if part.name == step.group => part.lines.push(line),
            _ => parts.push(Part {
                name: step.group,
                lines: vec![line],
            }),
        }
    }
    let title = if abroad {
        format!("Opening {country_label} · {}", tenant.name)
    } else {
        format!("Launch path · {}", tenant.name)
    };
    let heading = if abroad {
        format!("Opening {country_label}")
    } else {
        "Launch path".to_owned()
    };
    let subtitle = if abroad {
        "What to get right between a shop that sells at home and a shop that is advertised in this country, in its order. Each step reads what timada already knows, and asks you only where it cannot."
    } else {
        "What to get right between a shop with a name and a shop that is advertised, in its order. Each step reads what timada already knows, and asks you only where it cannot."
    };
    let confirm_url = href!(confirm::confirm, slug: slug.clone()).resolve(cx);
    let check_url = href!(check::check, slug: slug.clone()).resolve(cx);
    let targets_url = href!(targets::targets, slug: slug.clone()).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "launch").follows("launch google catalog proposals tenancy research pages orders/Order orders/ShippingMethods orders/ReturnPolicy orders/Storefront orders/PaymentMethod"),
            page_header(
                title: &heading,
                subtitle: Some(subtitle),
                status_badge(
                    tone: if done == all { Tone::Success } else { Tone::Neutral },
                    attrs: attributes! { data-launch-done=(done) data-launch-steps=(all) },
                    (done) " of " (all) " done"
                )
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if turns.len() > 1 {
                <nav aria-label="Countries" class="mb-6 flex flex-wrap gap-2" data-launch-countries="">
                    for turn in &turns {
                        <a
                            class=(button_variants(if turn.shown { ButtonVariant::Primary } else { ButtonVariant::Outline }, ButtonSize::Sm))
                            href=(&turn.url)
                            aria-current=(turn.shown.then_some("page"))
                            data-launch-country=(&turn.code)
                        >
                            (&turn.name)
                        </a>
                    }
                </nav>
            }

            if waits > 0 {
                <p class="mb-6 text-sm text-muted-foreground" data-launch-waits=(waits)>
                    if abroad {
                        (waits) " of the steps marked « before ads » do not hold: the country's Shopping campaign is not prepared until they do."
                    } else {
                        (waits) " of the steps marked « before ads » do not hold: the first campaign is not prepared until they do."
                    }
                </p>
            }

            for part in &parts {
                section_card(
                    title: Some(part.name),
                    <ul class="flex flex-col gap-5">
                        for line in &part.lines {
                            <li class="flex flex-col gap-1" data-launch-step=(line.key) data-launch-state=(line.state.key())>
                                <div class="flex flex-wrap items-center gap-2">
                                    status_badge(tone: line.tone, (line.state.label()))
                                    <span class="font-medium">(line.label)</span>
                                    if line.before_ads {
                                        badge(variant: BadgeVariant::Outline, attrs: attributes! { data-launch-before-ads="" }, "Before ads")
                                    }
                                </div>
                                <p class="text-sm text-muted-foreground" data-launch-detail="">(&line.detail)</p>
                                if let Some((by, at)) = &line.word {
                                    <p class="text-sm text-muted-foreground" data-launch-word="">
                                        "Said by " (by) " · " <time datetime=(at)>(format_time(*at))</time>
                                    </p>
                                }
                                <div class="flex flex-wrap items-center gap-4">
                                    if let Some((says, address, outside)) = &line.fix {
                                        if *outside {
                                            <a class=(LINK) href=(address) rel="noopener noreferrer" target="_blank">(says)</a>
                                        } else {
                                            <a class=(LINK) href=(address)>(says)</a>
                                        }
                                    }
                                    if line.key == STEP_MARKET_CHECK && can_manage {
                                        <form method="post" action=(&check_url) data-launch-check="">
                                            <input type="hidden" name="country" value=(&country) />
                                            button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, (if line.state == State::Done { "Check the market again" } else { "Check the market" }))
                                        </form>
                                    }
                                    if line.confirms && can_manage && (line.state != State::ToDo || line.key == STEP_COUNTRY_NAME || line.key == STEP_MARKET_CHECK) {
                                        <form method="post" action=(&confirm_url)>
                                            <input type="hidden" name="step" value=(line.key) />
                                            <input type="hidden" name="country" value=(&country) />
                                            if line.word.is_some() {
                                                button(variant: ButtonVariant::Ghost, size: ButtonSize::Sm, attrs: attributes! { type="submit" name="holds" value="no" }, "Take it back")
                                            } else {
                                                button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" name="holds" value="yes" }, (if line.key == STEP_COUNTRY_NAME { "They stay as they are" } else if line.key == STEP_MARKET_CHECK { "Go on as it is" } else { "I checked: it holds" }))
                                            }
                                        </form>
                                    }
                                </div>
                            </li>
                        }
                    </ul>
                )
            }

            if !abroad {
            section_card(
                title: Some("How large the catalog is planned"),
                description: Some("What the path holds the categories and the catalog to."),
                <form method="post" action=(&targets_url) data-launch-targets="">
                    <fieldset disabled=(!can_manage) class="flex max-w-xl flex-col gap-4">
                        field(
                            label(attrs: attributes! { for="launch-per-category" }, "Products in every category at the bottom of the tree")
                            input(attrs: attributes! { id="launch-per-category" name="per_category" type="number" min="1" max="100000" required="" value=(per_category) class="w-32" })
                        )
                        field(
                            label(attrs: attributes! { for="launch-products" }, "Products in the shop")
                            input(attrs: attributes! { id="launch-products" name="products" type="number" min="1" max="100000" required="" value=(products) class="w-32" })
                        )
                        if can_manage {
                            <div>button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Save")</div>
                        }
                    </fieldset>
                </form>
            )
            }
        )
    })
}
