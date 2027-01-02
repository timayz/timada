//! `/t/{slug}/ads/campaigns`: the campaigns timada creates in the shop's
//! Google Ads account, for members with `orders:read`, a country at a
//! time (`?country=DE`; the shop's home country to start with): a
//! Shopping campaign, an ad group a category, that shows the country's
//! feed, and a small Search campaign on the shop's own name in the
//! country's language, and, once the Shopping campaign runs, a Demand Gen
//! campaign that shows the same feed where people are not searching.
//! Each country has its own budget, bids and pause.
//! Each campaign says what it still waits for, and a member with
//! `ads:manage` fills its settings and prepares it as a proposal: nothing
//! is sent to Google Ads before a member read the whole of it and
//! approved (`crate::campaigns`). Once created, the page says whether it
//! runs and since when, and to leave it alone for its first three weeks;
//! a member sets it running, or pauses it, from here.
//!
//! A campaign on the shop's name and a Demand Gen campaign say where
//! their ad leads. When the country got an address of its own since
//! (`/en-gb`), or lost it, the page says the ad leads elsewhere than the
//! shop would send it today, and a member with `ads:manage` prepares the
//! change as a proposal (`crate::campaigns::address`).
//!
//! The campaign a shop was given before each country had its own stands
//! as its home country's: the page says where it still shows, and that it
//! is taken out of a country when that country gets its own.

pub mod address;
pub mod leave;
pub mod live;
pub mod pause;
pub mod prepare;

use timada_google::{
    CAMPAIGN_AD_GROUPS, CAMPAIGN_BID, CAMPAIGN_BUSINESS_NAME, CAMPAIGN_COUNTRY,
    CAMPAIGN_DAILY_BUDGET, CAMPAIGN_DEMAND, CAMPAIGN_DESCRIPTION, CAMPAIGN_DESCRIPTIONS,
    CAMPAIGN_FEED_LABEL, CAMPAIGN_HEADLINE, CAMPAIGN_HEADLINES, CAMPAIGN_KEYWORDS, CAMPAIGN_KINDS,
    CAMPAIGN_LANGUAGE, CAMPAIGN_NAME, CAMPAIGN_PHONE, CAMPAIGN_SHOPPING, CAMPAIGN_START,
    CAMPAIGN_TABLET, CAMPAIGN_WINNERS, MAX_CAMPAIGN_AD_GROUPS, SETTLE_DAYS, START_LIVE,
    START_PAUSED, campaign_subject,
};
use timada_proposals::{KIND_ADS_CAMPAIGN, waiting_about};
use timada_tenancy::{PERMISSION_ADS_MANAGE, PERMISSION_ORDERS_READ};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::super::proposals::proposal_id;
use super::super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::auth::now;
use crate::campaigns::{
    Check, countries_of, field_label, held, held_all, is_long, kind_label, ready,
};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button, button_variants};
use crate::components::field::{field, field_description, field_label as label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::textarea::textarea;
use crate::db::Db;
use crate::ui::{
    LINK, Shell, Tone, document, fact, facts, format_time, icons, notice, page_header,
    section_card, status_badge,
};

#[topcoat::router::query_params(error = bad_request)]
struct CampaignsQuery {
    error: Option<String>,
    message: Option<String>,
    /// The country shown: its two letters.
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

/// The page on `country` (the shop's home country when empty), with a
/// flash error code or message.
pub fn campaigns_url(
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

/// A country of the list the page is turned by.
struct Country {
    code: String,
    /// How many campaigns it has.
    campaigns: usize,
    url: String,
    shown: bool,
}

/// One setting of the form that prepares a campaign.
struct Setting {
    field: &'static str,
    label: &'static str,
    value: String,
    hint: String,
    long: bool,
}

/// Where a campaign's ad leads, when that is not where the shop would
/// send it today.
struct Elsewhere {
    /// Where it leads, as kept; empty for a campaign made before it was.
    held: String,
    today: String,
    /// Whether `today` is pages worded for the country.
    own_pages: bool,
    /// The proposal that waits to lead it to `today`, once one was
    /// prepared.
    waiting: Option<String>,
}

/// A campaign Google Ads holds.
struct Created {
    /// Where its ad leads, as kept; empty for a campaign with no ad of its
    /// own, and for one made before it was kept.
    ad_address: String,
    elsewhere: Option<Elsewhere>,
    name: String,
    /// Google Ads' number for it.
    number: String,
    created_at: u64,
    ad_groups: usize,
    /// The proposal it was approved through.
    proposal: String,
    live_at: Option<u64>,
    /// Unix seconds until when it is left alone; 0 once that is over, or
    /// while it is paused.
    settling_until: u64,
    /// A member asked for it to run and Google Ads was not told yet.
    asked: bool,
    live_error: Option<String>,
    /// Why the host holds it paused, when it does.
    held_paused: Option<String>,
    /// Why Google Ads did not take the host's pause: it may still run.
    pause_error: Option<String>,
    /// A member asked for it to be paused and Google Ads was not told yet.
    pause_asked: bool,
    /// The feed it shows, by its label; empty for one that shows every
    /// feed, and for a campaign on the shop's name.
    feed_label: String,
    /// The language of its ad; empty for a Shopping campaign.
    language: String,
    /// For one made before each country had its own: the countries it
    /// shows in. Empty for a country's own campaign.
    shows_in: Vec<String>,
    /// The countries it is being taken out of.
    leaving: Vec<String>,
    /// The countries Google Ads did not take it out of, each with why.
    leave_errors: Vec<(String, String)>,
}

/// One kind of campaign as the page shows it.
struct Card {
    kind: &'static str,
    title: &'static str,
    about: &'static str,
    created: Option<Created>,
    /// A proposal that waits for an answer, in place of the form.
    waiting: Option<String>,
    checks: Vec<Check>,
    ready: bool,
    settings: Vec<Setting>,
    /// What the form leaves out, for the member to know.
    notes: Vec<String>,
}

/// What a setting's field says under it, in the form of a campaign of
/// `kind`.
fn hint_of(kind: &str, field: &str, currency: &str) -> String {
    match field {
        CAMPAIGN_DAILY_BUDGET if kind == CAMPAIGN_DEMAND => format!(
            "In {currency}: what the campaign may spend in a day, on average. Google sets what a click is paid, and refuses a budget under its least for a campaign of this kind (about 5 a day)."
        ),
        CAMPAIGN_FEED_LABEL if kind == CAMPAIGN_DEMAND => {
            "The label Merchant Center knows this country's feed under, the one its Shopping campaign shows: the campaign shows that feed's products, but the ones kept out of ads."
                .to_owned()
        }
        CAMPAIGN_LANGUAGE if kind == CAMPAIGN_DEMAND => {
            "The two letters of the language the ad is written in: it shows to the people of the country who read it, and leads to the shop's pages in that language, at the address the shop has for the country the day the campaign is created. When the country gets an address of its own later, this page says so and prepares the change of the ad's final URL for you to approve."
                .to_owned()
        }
        CAMPAIGN_HEADLINE => {
            "One line of 40 characters at most, shown above the products.".to_owned()
        }
        CAMPAIGN_DESCRIPTION => "One line of 90 characters at most.".to_owned(),
        CAMPAIGN_BUSINESS_NAME => {
            "25 characters at most, shown beside the shop's logo. The logo is the one of the shop's mails, set on a white square."
                .to_owned()
        }
        CAMPAIGN_NAME => {
            "What Google Ads calls it. No other campaign of the account may bear the name."
                .to_owned()
        }
        CAMPAIGN_DAILY_BUDGET => {
            format!("In {currency}: what the campaign may spend in a day, on average.")
        }
        CAMPAIGN_BID => format!("In {currency}: the most a click is paid, to start with."),
        CAMPAIGN_FEED_LABEL => {
            "The label Merchant Center knows this country's feed under: the campaign shows that feed's products and no other. Add the country's feed in Merchant Center under this label first; the Shopping feed's page gives its address."
                .to_owned()
        }
        CAMPAIGN_LANGUAGE => {
            "The two letters of the language the ad is written in. It leads to the shop's pages in that language, so it is one the shop is read in, at the address the shop has for the country the day the campaign is created. When the country gets an address of its own later, this page says so and prepares the change of the ad's final URL for you to approve."
                .to_owned()
        }
        CAMPAIGN_PHONE | CAMPAIGN_TABLET => {
            "How much less (-55) or more (20) a click there is paid than on a computer. Empty for the same."
                .to_owned()
        }
        CAMPAIGN_START => {
            "Paused, it shows nothing until you set it running, here or at Google Ads.".to_owned()
        }
        CAMPAIGN_AD_GROUPS => {
            "One ad group a line: the category's id, then the name the ad group takes. Remove a line to leave a category out."
                .to_owned()
        }
        CAMPAIGN_KEYWORDS => {
            "The searches the ad shows for, a line each: the shop's name as people type it."
                .to_owned()
        }
        CAMPAIGN_HEADLINES => {
            "Three to fifteen, a line each, of 30 characters at most. Google shows two or three at a time."
                .to_owned()
        }
        CAMPAIGN_DESCRIPTIONS => {
            "Two to four, a line each, of 90 characters at most.".to_owned()
        }
        _ => String::new(),
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_ORDERS_READ)
        .await?;
    let query = query_params::<CampaignsQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let can_manage = access.can(cx, PERMISSION_ADS_MANAGE).await?;
    let store = access.executor()?.clone();
    let db = context::<Db>(cx);
    let failed = topcoat::Error::from_anyhow;
    let now = now();
    // The countries the shop delivers to, its home first, then the ones
    // it no longer delivers to and still has a campaign in.
    let all = held_all(&store, access.tenant_id()).await.map_err(failed)?;
    let mut codes = countries_of(&store, access.tenant_id())
        .await
        .map_err(failed)?;
    for (country, _) in &all {
        if !codes.contains(country) {
            codes.push(country.clone());
        }
    }
    if codes.is_empty() {
        codes.push(
            crate::campaigns::home_country(&store, access.tenant_id())
                .await
                .map_err(failed)?,
        );
    }
    let asked = query
        .country
        .as_deref()
        .map(|country| country.trim().to_ascii_uppercase());
    let country = asked
        .filter(|asked| codes.contains(asked))
        .unwrap_or_else(|| codes[0].clone());
    let countries: Vec<Country> = codes
        .iter()
        .map(|code| Country {
            campaigns: all.iter().filter(|(held, _)| held == code).count(),
            url: campaigns_url(cx, &access.tenant.slug, code, None, None),
            shown: *code == country,
            code: code.clone(),
        })
        .collect();
    let mut cards = Vec::with_capacity(CAMPAIGN_KINDS.len());
    for kind in CAMPAIGN_KINDS {
        let campaign = held(&store, access.tenant_id(), kind, &country)
            .await
            .map_err(failed)?;
        // A tuning round proposes the winners' campaign: it has no form
        // here, and nothing to show before one did.
        let proposed = kind == CAMPAIGN_WINNERS;
        let waiting = match campaign {
            Some(_) => None,
            None => waiting_about(
                db,
                access.tenant_id(),
                KIND_ADS_CAMPAIGN,
                &campaign_subject(kind, &country),
            )
            .await
            .map_err(failed)?,
        };
        if proposed && campaign.is_none() && waiting.is_none() {
            continue;
        }
        let elsewhere = match &campaign {
            Some(held) => {
                match crate::campaigns::address::drift(&store, access.tenant_id(), held, &country)
                    .await
                    .map_err(failed)?
                {
                    Some(drift) => Some(Elsewhere {
                        waiting: crate::campaigns::address::waits(
                            db,
                            access.tenant_id(),
                            &campaign_subject(kind, &country),
                            &drift.today,
                            now,
                        )
                        .await
                        .map_err(failed)?,
                        own_pages: drift.to_own_pages(held.setting(CAMPAIGN_LANGUAGE), &country),
                        held: drift.held,
                        today: drift.today,
                    }),
                    None => None,
                }
            }
            None => None,
        };
        let created = campaign.map(|campaign| Created {
            ad_address: campaign.ad_address.clone(),
            elsewhere,
            held_paused: campaign
                .is_held_paused()
                .then(|| campaign.paused.as_ref().map(|(_, why)| why.clone()))
                .flatten(),
            settling_until: campaign
                .settles_at()
                .filter(|until| now < *until)
                .unwrap_or(0),
            pause_asked: campaign.pause_requested,
            feed_label: campaign.setting(CAMPAIGN_FEED_LABEL).to_owned(),
            language: campaign.setting(CAMPAIGN_LANGUAGE).to_owned(),
            shows_in: match campaign.country() {
                "" => campaign
                    .countries()
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            },
            leaving: campaign
                .leaving
                .iter()
                .map(|(country, _)| country.clone())
                .collect(),
            leave_errors: campaign.leave_errors.clone(),
            name: campaign.name,
            number: campaign.campaign_id,
            created_at: campaign.created_at,
            ad_groups: campaign.ad_groups.len(),
            proposal: campaign.proposal_id,
            live_at: campaign.live_at,
            asked: campaign.live_requested,
            live_error: campaign.live_error,
            pause_error: campaign.pause_error,
        });
        let mut card = Card {
            kind,
            title: kind_label(kind),
            about: match kind {
                CAMPAIGN_SHOPPING => {
                    "Standard Shopping with manual bids, for this country alone: it shows the country's feed, one ad group a category, the categories kept out of ads left out."
                }
                CAMPAIGN_WINNERS => {
                    "A Shopping campaign for the products that sell well in this country: it outranks the country's Shopping campaign for them and bids higher. A tuning round proposes it."
                }
                CAMPAIGN_DEMAND => {
                    "The country's feed again, shown where people are not searching (YouTube, Discover, Gmail) to the people Google takes for likely buyers, under one ad signed with the shop's logo. Google sets its bids from the sales the account has counted, so it comes after the Shopping campaign; no tuning round changes it, and its cost is counted with the country's."
                }
                _ => {
                    "A small Search campaign on the shop's own name, in this country's language, so that whoever looks for the shop there finds it first."
                }
            },
            created,
            waiting,
            checks: Vec::new(),
            ready: false,
            settings: Vec::new(),
            notes: Vec::new(),
        };
        if card.created.is_none() && !proposed {
            let rates = context::<std::sync::Arc<dyn crate::ecb::EuroRates>>(cx);
            let ready = ready(&store, (db, rates.as_ref()), &access.tenant, kind, &country)
                .await
                .map_err(failed)?;
            card.ready = ready.is_ready();
            if !ready.left_out.is_empty() {
                card.notes.push(format!(
                    "Kept out of ads, so left out: {}.",
                    ready.left_out.join(", ")
                ));
            }
            if ready.over > 0 {
                card.notes.push(format!(
                    "A campaign is created with {MAX_CAMPAIGN_AD_GROUPS} ad groups at most: {} more categories are left for you to add at Google Ads.",
                    ready.over
                ));
            }
            card.settings = ready
                .defaults
                .iter()
                // The country is the one the page is on.
                .filter(|(field, _)| *field != CAMPAIGN_COUNTRY)
                .map(|(field, value)| Setting {
                    field,
                    label: field_label(field),
                    value: value.clone(),
                    hint: hint_of(kind, field, &ready.currency),
                    long: is_long(field),
                })
                .collect();
            card.checks = ready.checks;
        }
        cards.push(card);
    }
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let title = format!("Campaigns · Google Ads · {}", tenant.name);
    let ads_page = href!(super::index, slug: slug.clone()).resolve(cx);
    let tuning_page = href!(super::tuning::index, slug: slug.clone()).resolve(cx);
    let prepare_url = href!(prepare::prepare, slug: slug.clone()).resolve(cx);
    let live_url = href!(live::live, slug: slug.clone()).resolve(cx);
    let pause_url = href!(pause::pause, slug: slug.clone()).resolve(cx);
    let leave_url = href!(leave::leave, slug: slug.clone()).resolve(cx);
    let address_url = href!(address::address, slug: slug.clone()).resolve(cx);
    let feed_page = href!(super::super::feed::index, slug: slug.clone()).resolve(cx);
    let settle_note = format!(
        "Leave it as it is for its first {SETTLE_DAYS} days: a change made on a few days of numbers is a guess."
    );

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "ads").follows("google proposals"),
            page_header(
                title: "Campaigns",
                subtitle: Some("What timada creates for you in Google Ads, a country at a time: each country has its own campaigns, with their own budget, bids and pause, in the one Google Ads account. You fill the settings, read the whole campaign as a proposal and approve it: nothing is sent to Google Ads before."),
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(&tuning_page)>"Tuning"</a>
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(&ads_page)>"Back to Google Ads"</a>
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            <nav aria-label="Countries" class="mb-6 flex flex-wrap gap-2" data-campaign-countries="">
                for listed in &countries {
                    <a
                        class=(button_variants(if listed.shown { ButtonVariant::Primary } else { ButtonVariant::Outline }, ButtonSize::Sm))
                        href=(&listed.url)
                        aria-current=(listed.shown.then_some("page"))
                        data-campaign-country=(&listed.code)
                    >
                        (&listed.code)
                        <span class="ml-1 opacity-70">
                            match listed.campaigns {
                                0 => { "· no campaign" }
                                1 => { "· 1 campaign" }
                                n => { "· " (n) " campaigns" }
                            }
                        </span>
                    </a>
                }
            </nav>
            <p class="mb-6 text-sm text-muted-foreground">
                "The countries are the ones the shop's shipping methods name. Each has its own "
                <a class=(LINK) href=(&feed_page)>"feed"</a>
                ", which its Shopping campaign shows."
            </p>

            for card in &cards {
                section_card(
                    title: Some(card.title),
                    description: Some(card.about),
                    attrs: attributes! { data-campaign=(card.kind) data-country=(&country) },
                    if let Some(created) = &card.created {
                        facts(
                            fact(term: "Campaign", attrs: attributes! { data-campaign-name="" }, (&created.name) " · number " (&created.number))
                            fact(
                                term: "Created",
                                <time datetime=(created.created_at)>(format_time(created.created_at))</time>
                                " · "
                                <a class=(LINK) href=(href!(proposal_id::index, slug: slug.clone(), proposal_id::proposal_id: created.proposal.clone()))>"as approved"</a>
                            )
                            fact(term: "Ad groups", (created.ad_groups))
                            if !created.shows_in.is_empty() {
                                fact(term: "Shows in", attrs: attributes! { data-campaign-shows-in="" }, (created.shows_in.join(", ")))
                            } else if !created.feed_label.is_empty() {
                                fact(term: "Feed", attrs: attributes! { data-campaign-feed="" }, "the one Merchant Center knows as « " (&created.feed_label) " »")
                            } else if !created.language.is_empty() {
                                fact(term: "Language", attrs: attributes! { data-campaign-language="" }, (&created.language))
                            }
                            if !created.ad_address.is_empty() {
                                fact(term: "Ad led to, by timada", attrs: attributes! { data-campaign-address="" }, (&created.ad_address))
                            }
                            fact(
                                term: "Status",
                                if let Some(live_at) = created.live_at {
                                    status_badge(tone: Tone::Success, attrs: attributes! { data-campaign-status="live" }, "Live")
                                    " since " <time datetime=(live_at)>(format_time(live_at))</time>
                                    if created.pause_asked {
                                        " · " <span data-campaign-pausing="">"being paused"</span>
                                    }
                                } else if created.asked {
                                    status_badge(tone: Tone::Info, attrs: attributes! { data-campaign-status="asked" }, "Being set running")
                                } else {
                                    status_badge(tone: Tone::Neutral, attrs: attributes! { data-campaign-status="paused" }, "Paused")
                                    if let Some(why) = &created.held_paused {
                                        " " <span data-campaign-held-paused="">(why)</span>
                                    }
                                }
                            )
                        )
                        if created.shows_in.len() > 1 {
                            <p class="mt-4 text-sm text-muted-foreground" data-campaign-first="">
                                "Made before each country had its own campaign, it keeps its history and stands as " (&country) "'s. It shows in every country it was made for, on one budget, until a country gets a campaign of its own: it is then taken out of that country."
                            </p>
                        }
                        if !created.leaving.is_empty() {
                            <p class="mt-4 text-sm" data-campaign-leaving="">
                                "Being taken out of " (created.leaving.join(", ")) " at Google Ads."
                            </p>
                        }
                        for (left, error) in &created.leave_errors {
                            alert(
                                variant: AlertVariant::Destructive,
                                attrs: attributes! { role="alert" class="mt-4" data-campaign-leave-error=(left) },
                                icon(data: icons::WARNING)
                                alert_description(
                                    "It still shows in " (left) ", beside " (left) "'s own campaign: the two share the country. " (error)
                                    if can_manage {
                                        <form method="post" action=(&leave_url) class="mt-2">
                                            <input type="hidden" name="kind" value=(card.kind) />
                                            <input type="hidden" name="country" value=(&country) />
                                            <input type="hidden" name="left" value=(left) />
                                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Ask again")
                                        </form>
                                    }
                                )
                            )
                        }
                        if let Some(elsewhere) = &created.elsewhere {
                            alert(
                                attrs: attributes! { class="mt-4" data-campaign-address-elsewhere="" },
                                icon(data: icons::INFO)
                                alert_description(
                                    if elsewhere.held.is_empty() {
                                        "Where its ad leads was not kept when the campaign was made. The shop would send an ad for " (&country) " to "
                                        <span class="font-medium" data-campaign-address-today="">(&elsewhere.today)</span>
                                        " today: the change reads the ad at Google Ads and moves it only if it leads elsewhere."
                                    } else {
                                        "Its ad leads to " (&elsewhere.held) ", the address the shop had for " (&country) " when the campaign was made. Today the shop would send it to "
                                        <span class="font-medium" data-campaign-address-today="">(&elsewhere.today)</span>
                                        (if elsewhere.own_pages {
                                            ", the pages worded for the country. The storefront sends visitors on there already: led there itself, the ad spares them the detour, and Google reads the page it advertises."
                                        } else {
                                            "."
                                        })
                                    }
                                    " Google looks at an ad again once where it leads changed."
                                    if let Some(waiting) = &elsewhere.waiting {
                                        <span class="mt-2 block" data-campaign-address-waiting="">
                                            "The change is prepared and waits for an answer: "
                                            <a class=(LINK) href=(href!(proposal_id::index, slug: slug.clone(), proposal_id::proposal_id: waiting.clone()))>"read the proposal"</a> "."
                                        </span>
                                    } else if can_manage {
                                        <form method="post" action=(&address_url) class="mt-2">
                                            <input type="hidden" name="kind" value=(card.kind) />
                                            <input type="hidden" name="country" value=(&country) />
                                            button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Prepare the change")
                                        </form>
                                    }
                                )
                            )
                        }
                        if let Some(error) = &created.pause_error {
                            alert(
                                variant: AlertVariant::Destructive,
                                attrs: attributes! { role="alert" class="mt-4" data-campaign-pause-error="" },
                                icon(data: icons::WARNING)
                                alert_description("It was not paused at Google Ads, and may still be spending. " (error) " Pause it in Google Ads.")
                            )
                        }
                        if let Some(error) = &created.live_error {
                            alert(
                                variant: AlertVariant::Destructive,
                                attrs: attributes! { role="alert" class="mt-4" data-campaign-live-error="" },
                                icon(data: icons::WARNING)
                                alert_description("It was not set running. " (error))
                            )
                        }
                        if created.settling_until > 0 {
                            alert(
                                attrs: attributes! { class="mt-4" data-campaign-settling="" },
                                icon(data: icons::INFO)
                                alert_description(
                                    (&settle_note) " Until "
                                    <time datetime=(created.settling_until)>(format_time(created.settling_until))</time> "."
                                )
                            )
                        }
                        if created.live_at.is_none() && !created.asked && can_manage {
                            <form method="post" action=(&live_url) class="mt-4">
                                <input type="hidden" name="kind" value=(card.kind) />
                                <input type="hidden" name="country" value=(&country) />
                                button(size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Set it running")
                            </form>
                            <p class="mt-2 text-sm text-muted-foreground">"Setting it running at Google Ads does as well: the daily read notices the first day it showed an ad."</p>
                        }
                        if created.live_at.is_some() && !created.pause_asked && can_manage {
                            <form method="post" action=(&pause_url) class="mt-4">
                                <input type="hidden" name="kind" value=(card.kind) />
                                <input type="hidden" name="country" value=(&country) />
                                button(size: ButtonSize::Sm, variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Pause it")
                            </form>
                            <p class="mt-2 text-sm text-muted-foreground">"Paused, it shows no ad and spends nothing in " (&country) "; the other countries' campaigns run on. It keeps its settings and its history."</p>
                        }
                    } else {
                        <ul class="flex flex-col gap-2 text-sm" data-campaign-checks="">
                            for check in &card.checks {
                                <li class="flex items-start gap-2" data-campaign-check=(check.key) data-met=(check.met.to_string())>
                                    if check.met {
                                        status_badge(tone: Tone::Success, "Ready")
                                    } else {
                                        status_badge(tone: Tone::Warning, "Missing")
                                    }
                                    <span>
                                        (check.label)
                                        if !check.met {
                                            <span class="block text-muted-foreground">(&check.missing)</span>
                                        }
                                    </span>
                                </li>
                            }
                        </ul>
                        if let Some(waiting) = &card.waiting {
                            <p class="mt-4 text-sm" data-campaign-waiting="">
                                "It is prepared and waits for an answer: "
                                <a class=(LINK) href=(href!(proposal_id::index, slug: slug.clone(), proposal_id::proposal_id: waiting.clone()))>"read the proposal"</a> "."
                            </p>
                        } else if !card.ready {
                            <p class="mt-4 text-sm text-muted-foreground" data-campaign-not-ready="">"The campaign is prepared once nothing is missing."</p>
                        } else if !can_manage {
                            <p class="mt-4 text-sm text-muted-foreground">"Preparing it needs the permission to manage the ads."</p>
                        } else {
                            <form method="post" action=(&prepare_url) class="mt-6 flex max-w-3xl flex-col gap-4" data-campaign-form="">
                                <input type="hidden" name="kind" value=(card.kind) />
                                <input type="hidden" name="country" value=(&country) />
                                for setting in &card.settings {
                                    field(
                                        label(attrs: attributes! { for=(format!("{}-{}", card.kind, setting.field)) }, (setting.label))
                                        field_description(attrs: attributes! { id=(format!("{}-{}-hint", card.kind, setting.field)) }, (&setting.hint))
                                        if setting.field == CAMPAIGN_START {
                                            select(
                                                attrs: attributes! { id=(format!("{}-{}", card.kind, setting.field)) name=(setting.field) aria-describedby=(format!("{}-{}-hint", card.kind, setting.field)) class="w-48" },
                                                <option value=(START_PAUSED) selected=(setting.value == START_PAUSED)>"Paused"</option>
                                                <option value=(START_LIVE) selected=(setting.value == START_LIVE)>"Live"</option>
                                            )
                                        } else if setting.long {
                                            textarea(
                                                attrs: attributes! { id=(format!("{}-{}", card.kind, setting.field)) name=(setting.field) rows="6" aria-describedby=(format!("{}-{}-hint", card.kind, setting.field)) },
                                                (&setting.value)
                                            )
                                        } else {
                                            input(attrs: attributes! { id=(format!("{}-{}", card.kind, setting.field)) name=(setting.field) type="text" value=(&setting.value) aria-describedby=(format!("{}-{}-hint", card.kind, setting.field)) })
                                        }
                                    )
                                }
                                for note in &card.notes {
                                    <p class="text-sm text-muted-foreground" data-campaign-note="">(note)</p>
                                }
                                <div>button(attrs: attributes! { type="submit" }, "Prepare the campaign")</div>
                            </form>
                        }
                    }
                )
            }
        )
    })
}

/// Whether `kind` is a campaign the page prepares; its name as kept.
pub(super) fn known(kind: &str) -> Option<&'static str> {
    CAMPAIGN_KINDS.into_iter().find(|known| *known == kind)
}
