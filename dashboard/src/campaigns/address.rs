//! Where an ad leads, kept and changed (#1209).
//!
//! The ad of a campaign on the shop's name, and of a Demand Gen campaign,
//! leads to the address the shop had for the campaign's country the day
//! the campaign was created ([`super::address_today`]): `/en?country=GB`
//! while the shop has no address for the United Kingdom, `/en-gb` once it
//! has. The campaign keeps that address ([`CampaignState::ad_address`]),
//! so when a country gets an address of its own, or loses it, the
//! campaigns page says the ad leads elsewhere than the shop would send it
//! today ([`drift`]) and prepares the change as a proposal
//! ([`KIND_ADS_ADDRESS`]). Approved by a member who may manage the ads,
//! the ad's final URL is changed at Google Ads ([`apply`]), and recorded.
//!
//! Google looks at an ad again once where it leads changed: the proposal
//! says so. Only the ads that lead where the campaign says they do are
//! changed: one a member led elsewhere at Google Ads, to a page of a sale
//! say, is theirs, and so is an address the member typed while approving: it
//! is told again only once the shop would send the ad elsewhere than on the
//! day they chose. A campaign that shows in several countries, made before
//! each had its own, has no one address to be led to. A campaign made before its address was kept holds none:
//! the page offers the same proposal, which reads the ad at Google Ads and
//! changes it only where it leads elsewhere.
//!
//! A proposal that waited while the shop changed its addresses again ends
//! out of date ([`moved_since`]): the ad would be led where the shop no
//! longer is.

use std::collections::BTreeMap;

use timada_google::{
    ACCESS_ADS, CAMPAIGN_BRAND, CAMPAIGN_DEMAND, CAMPAIGN_LANGUAGE, CampaignState,
    campaign_of_subject, campaign_subject, normalize_ad_address,
};
use timada_proposals::{KIND_ADS_ADDRESS, ProposalState, waiting_about_subject};

use super::{Made, address_today, asked, connections, held, kind_label, refused, said};
use crate::cluster::Executor;
use crate::db::Db;
use crate::google::Google;
use crate::proposals::{Draft, Subject};

/// The address the campaign's ad leads to.
pub const FINAL_URL: &str = "final_url";

/// What the proposal is marked with: the person who answers reads it
/// before approving.
pub const REVIEW_WARNING: &str = "Changing where an ad leads sends it back to Google's review: it may stop showing until Google has looked at it again, usually within a day.";

/// How many of the proposals that wait about a campaign are looked at.
const WAITING_READ: i64 = 20;

/// Whether a campaign of `kind` has one ad of its own, which leads to the
/// shop: a Shopping campaign's ads lead to the products, by the feed.
pub fn has_address(kind: &str) -> bool {
    kind == CAMPAIGN_BRAND || kind == CAMPAIGN_DEMAND
}

pub fn field_label(field: &str) -> Option<&'static str> {
    (field == FINAL_URL).then_some("Where its ad leads (final URL)")
}

/// `value` as the proposal keeps it: a web address.
pub fn normalized(value: &str) -> Result<String, timada_google::GoogleError> {
    normalize_ad_address(value)
}

/// What the campaign's ad leads to against where the shop would send it
/// today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    /// Where it leads, as kept; empty for a campaign made before it was.
    pub held: String,
    /// Where the shop would send it today.
    pub today: String,
}

impl Drift {
    /// Whether the shop has pages worded for the campaign's country, which
    /// `today` leads to (`/en-gb`), rather than the ones of a language with
    /// the country named (`/en?country=GB`).
    pub fn to_own_pages(&self, language: &str, country: &str) -> bool {
        self.today
            .ends_with(&format!("/{language}-{}", country.to_ascii_lowercase()))
    }
}

/// Whether the ad of `campaign`, which stands for `country`, leads
/// elsewhere than the shop would send it today, or nobody kept where it
/// leads: `None` when it leads there, when a member chose another address
/// over that one, for a campaign with no ad of its own or that shows in
/// several countries, and for a shop that has no address.
pub async fn drift(
    store: &Executor,
    tenant_id: &str,
    campaign: &CampaignState,
    country: &str,
) -> anyhow::Result<Option<Drift>> {
    if !has_address(&campaign.kind) || campaign.countries().len() > 1 {
        return Ok(None);
    }
    let language = campaign.setting(CAMPAIGN_LANGUAGE);
    let Some(today) = address_today(store, tenant_id, language, country).await? else {
        return Ok(None);
    };
    // The country the shop is home to is not named in its address: an ad
    // that names it still leads to the very same page.
    let same = campaign.ad_address == today
        || campaign.ad_address == format!("{today}?country={country}")
        || campaign.ad_address_instead_of == today;
    Ok((!same).then(|| Drift {
        held: campaign.ad_address.clone(),
        today,
    }))
}

/// What a proposal about where a campaign's ad leads is about, as the shop
/// holds it now: the campaign, with the address it keeps. `None` when the
/// shop has no such campaign, or it has no ad of its own.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    subject_id: &str,
) -> anyhow::Result<Option<Subject>> {
    let Some((kind, country)) =
        campaign_of_subject(subject_id).filter(|(kind, _)| has_address(kind))
    else {
        return Ok(None);
    };
    Ok(held(store, tenant_id, kind, country)
        .await?
        .map(|campaign| Subject {
            name: format!("{} · {country} · where its ad leads", kind_label(kind)),
            values: BTreeMap::from([(FINAL_URL.to_owned(), campaign.ad_address)]),
            currency: None,
        }))
}

/// Why no change of address is prepared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotPrepared {
    /// The shop has no such campaign, or it has no ad of its own.
    NoCampaign,
    /// The ad leads where the shop would send it today, or where a member
    /// chose over that.
    Same,
    /// The shop has not said where shoppers find it: nowhere to send an ad.
    NoAddress,
    /// The campaign shows in several countries, each with its address.
    SeveralCountries,
}

impl NotPrepared {
    pub fn code(self) -> &'static str {
        match self {
            Self::NoCampaign => "google_invalid_campaign",
            Self::Same => "ad_address_same",
            Self::NoAddress => "ad_address_none",
            Self::SeveralCountries => "ad_address_several_countries",
        }
    }
}

/// The proposal that leads the ad of the shop's campaign of `kind` in
/// `country` where the shop would send it today.
pub async fn draft(
    store: &Executor,
    tenant_id: &str,
    (kind, country): (&str, &str),
    reason: Option<String>,
) -> anyhow::Result<Result<Draft, NotPrepared>> {
    let Some(campaign) = held(store, tenant_id, kind, country).await? else {
        return Ok(Err(NotPrepared::NoCampaign));
    };
    let Some(drift) = drift(store, tenant_id, &campaign, country).await? else {
        return Ok(Err(if !has_address(kind) {
            NotPrepared::NoCampaign
        } else if campaign.countries().len() > 1 {
            NotPrepared::SeveralCountries
        } else if address_today(
            store,
            tenant_id,
            campaign.setting(CAMPAIGN_LANGUAGE),
            country,
        )
        .await?
        .is_none()
        {
            NotPrepared::NoAddress
        } else {
            NotPrepared::Same
        }));
    };
    let mut facts = vec![("Campaign".to_owned(), campaign.name.clone())];
    if !drift.held.is_empty() {
        facts.push((
            "Ads changed".to_owned(),
            format!(
                "the ones that lead to {}: one led elsewhere at Google Ads by hand is left as it is",
                drift.held
            ),
        ));
    } else {
        facts.push((
            "Leads today to".to_owned(),
            "not kept: the campaign was made before timada kept it. The ad is read at Google Ads once approved, and changed only if it leads elsewhere."
                .to_owned(),
        ));
    }
    Ok(Ok(Draft {
        kind: KIND_ADS_ADDRESS.to_owned(),
        subject_id: campaign_subject(kind, country),
        values: vec![(FINAL_URL.to_owned(), drift.today.clone())],
        reason: reason.unwrap_or_else(|| {
            format!(
                "The shop would send an ad for {country} to {} today: its address for the country changed since the campaign was created.",
                drift.today
            )
        }),
        warnings: vec![REVIEW_WARNING.to_owned()],
        facts,
        ..Draft::default()
    }))
}

/// The proposal that waits to lead the ad of the campaign `subject_id` to
/// `today`, and may still be approved at `now` (unix seconds): one prepared
/// for another address, or past its date, leads it nowhere.
pub async fn waits(
    db: &Db,
    tenant_id: &str,
    subject_id: &str,
    today: &str,
    now: u64,
) -> anyhow::Result<Option<String>> {
    Ok(
        waiting_about_subject(db, tenant_id, subject_id, WAITING_READ)
            .await?
            .into_iter()
            .find(|row| {
                row.kind == KIND_ADS_ADDRESS
                    && !row.is_expired(now)
                    && row
                        .changes
                        .0
                        .iter()
                        .any(|change| change.field == FINAL_URL && change.after == today)
            })
            .map(|row| row.id),
    )
}

/// Whether `address` is one of the shop at `shop`: its own address, or a
/// path, a query or a fragment of it. `https://acme.example.org` begins as
/// `https://acme.example` does, and is somebody else's.
fn is_the_shops(address: &str, shop: &str) -> bool {
    address
        .strip_prefix(shop.trim_end_matches('/'))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
}

/// Where the shop would send the ad by now, when that is no longer where
/// the proposal about `subject_id` leads it (`after`): the country's
/// address was taken off, or changed again, while the proposal waited.
/// Empty for a shop that has no address any more. `None` while it still
/// holds, and for an address the member typed (`edited`), which is theirs
/// to choose.
pub async fn moved_since(
    store: &Executor,
    tenant_id: &str,
    subject_id: &str,
    after: &str,
    edited: bool,
) -> anyhow::Result<Option<String>> {
    if edited {
        return Ok(None);
    }
    let Some((kind, country)) = campaign_of_subject(subject_id) else {
        return Ok(None);
    };
    let Some(campaign) = held(store, tenant_id, kind, country).await? else {
        return Ok(None);
    };
    let language = campaign.setting(CAMPAIGN_LANGUAGE);
    let today = address_today(store, tenant_id, language, country)
        .await?
        .unwrap_or_default();
    Ok((today != after).then_some(today))
}

/// Leads the ad of the campaign the approved `proposal` names to the
/// address it says, at Google Ads, and records it, as the member who
/// approved. An ad that leads neither there nor where the campaign says it
/// does was led by hand at Google Ads: it is left as it is, and the change
/// refused when there is no other. `Err` only when the store failed.
pub async fn apply(
    store: &Executor,
    google: &Google,
    tenant_id: &str,
    proposal: &ProposalState,
) -> anyhow::Result<Made> {
    let Some((kind, country)) =
        campaign_of_subject(&proposal.subject_id).filter(|(kind, _)| has_address(kind))
    else {
        return refused("It names no campaign with an ad of its own.");
    };
    let Some((before, after)) = proposal
        .change(FINAL_URL)
        .map(|change| (change.before.as_str(), change.after.as_str()))
    else {
        return refused("It says no address.");
    };
    // The shop changed its addresses between the approval and now.
    let moved = moved_since(
        store,
        tenant_id,
        &proposal.subject_id,
        after,
        proposal.edited,
    )
    .await?;
    if let Some(today) = moved {
        return refused(match today.as_str() {
            "" => "The shop has no address for the ad to lead to any more.".to_owned(),
            today => {
                format!("The shop would send this ad to {today} by now: prepare the change again.")
            }
        });
    }
    // An ad of the shop's leads to the shop: nowhere else is this
    // proposal's to send it.
    let address = timada_orders::Command::new(store.clone(), tenant_id)
        .storefront_address()
        .await?;
    if !address.is_some_and(|address| is_the_shops(after, &address)) {
        return refused("An ad of the shop's leads to the shop's own address.");
    }
    let Some(campaign) = held(store, tenant_id, kind, country).await? else {
        return refused("The shop no longer has this campaign.");
    };
    let connections = connections(store.clone());
    let Some((connection, account)) = connections
        .load_connection(tenant_id)
        .await?
        .filter(|connection| connection.reads(ACCESS_ADS))
        .and_then(|connection| {
            let account = connection.ads.clone()?;
            Some((connection, account))
        })
    else {
        return refused("The shop has no Google Ads account to change it in.");
    };
    let campaign_id = campaign.campaign_id.as_str();
    let read = asked(google, store, &connection, |access| {
        let account = &account;
        async move { google.ads_campaign_ads(&access, account, campaign_id).await }
    })
    .await;
    let ads = match read {
        Ok(ads) => ads,
        Err(fault) => return refused(said(&fault)),
    };
    if ads.is_empty() {
        return refused("The campaign has no ad at Google Ads any more. Nothing was changed.");
    }
    // The ones that lead where the campaign says they do: an approval seen
    // twice changes nothing the second time. Nobody knows where the ads of a
    // campaign that kept no address led: each that leads elsewhere is.
    let (there, others): (Vec<_>, Vec<_>) = ads.into_iter().partition(|(_, leads)| leads == after);
    let (led, by_hand): (Vec<_>, Vec<_>) = others
        .into_iter()
        .partition(|(_, leads)| before.is_empty() || leads == before);
    if let Some((_, leads)) = by_hand.first()
        && led.is_empty()
        && there.is_empty()
    {
        return refused(format!(
            "At Google Ads its ad leads to {leads}, where it was led by hand. Nothing was changed."
        ));
    }
    let led: Vec<String> = led.into_iter().map(|(ad, _)| ad).collect();
    if !led.is_empty() {
        let set = asked(google, store, &connection, |access| {
            let (account, led) = (&account, &led);
            async move { google.ads_set_final_url(&access, account, led, after).await }
        })
        .await;
        if let Err(fault) = set {
            return refused(said(&fault));
        }
    }
    // An address the member typed in place of the shop's is their choice,
    // and kept as one: the page does not offer the shop's again.
    let language = campaign.setting(CAMPAIGN_LANGUAGE);
    let today = address_today(store, tenant_id, language, country)
        .await?
        .unwrap_or_default();
    let (by, id) = (proposal.answered_by.as_str(), campaign.id.as_str());
    let recorded = if proposal.edited && after != today {
        connections
            .record_chosen_ad_address(by, id, after, &today, &proposal.id)
            .await
    } else {
        connections
            .record_ad_address(by, id, after, &proposal.id)
            .await
    };
    match recorded {
        Ok(_) => {
            tracing::info!(tenant = %tenant_id, %kind, %country, campaign = %campaign_id, changed = led.len(), by_hand = by_hand.len(), "a campaign's ad leads to another address");
            Ok(Made::Done)
        }
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => refused(format!("Not recorded: {err}.")),
    }
}
