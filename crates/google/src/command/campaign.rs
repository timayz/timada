//! The campaigns timada created in a shop's Google Ads account, and since
//! when each runs.
//!
//! A campaign is asked for through a proposal a member approves; the host
//! then creates it at Google Ads and records here what Google Ads called
//! it, the settings approved and the ad groups made, one stream a shop, a
//! kind and a country ([`country_campaign_id`]): each country has its own
//! budget, its own bids and its own pause, and shows that country's feed.
//! Nothing here says what the campaign costs or brings: that is read from
//! Google Ads every day, with every other campaign of the account.
//!
//! A shop's first campaigns were made one for all its countries
//! ([`campaign_stream_id`]). One of those keeps its stream and its
//! history and stands as the campaign of the shop's home country
//! ([`CampaignState::stands_for`]); as another country gets its own
//! campaign, it is asked to stop showing there (`LeaveRequested`).
//!
//! The countries a shop has a campaign in are listed on one stream of
//! the shop ([`campaign_book_id`]), written before the campaign's own, so
//! its campaigns are found again whatever it sells in now.
//!
//! A campaign created paused is set running by a member, here (the host
//! then tells Google Ads) or at Google Ads itself (the daily read then
//! sees it showing ads). Either way the moment it went live is recorded
//! once: what comes after counts its days from it. A campaign the host
//! paused keeps when ([`CampaignState::last_paused_at`]): Google Ads
//! goes on telling of the days before, on which it was shown, and those
//! say nothing of a campaign paused since.

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};

use crate::aggregator::{
    AdAddressChosen, AdAddressSet, AdjustmentSet, BidSet, Campaign, CampaignAdGroup, CampaignBook,
    CampaignCreated, CampaignListed, CampaignSetting, CountryLeft, LeaveFailed, LeaveRequested,
    LiveFailed, LiveRequested, PauseFailed, PauseRequested, Paused, TermExcluded, WentLive,
};
use crate::error::GoogleError;
use crate::value_object::{
    CAMPAIGN_BID, CAMPAIGN_COUNTRIES, CAMPAIGN_COUNTRY, CAMPAIGN_KINDS, CAMPAIGN_PHONE,
    CAMPAIGN_TABLET, MAX_ADS_NAME_LEN, MAX_KEYWORD_LEN, MAX_REASON_LEN, SETTLE_DAYS, TUNED_DEVICES,
    adjustment_percent, bid_cents, campaign_book_id, campaign_fields, campaign_stream_id,
    country_campaign_id, geo_target_of, normalize_campaign_field, normalize_customer_id, plan_of,
};

use super::Command;

/// How many times a write is decided again when another node wrote the
/// campaign's stream at the same moment.
const ATTEMPTS: usize = 5;

/// The write model of a shop's campaign of one kind in one country.
#[evento::projection(id = id, name = "timada-google/CampaignState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CampaignState {
    pub id: String,
    /// The shop.
    pub tenant_id: String,
    /// The Google Ads account it was created in.
    pub customer_id: String,
    pub kind: String,
    /// Google Ads' own number for it.
    pub campaign_id: String,
    pub name: String,
    /// What was approved: each field with its value.
    pub settings: Vec<(String, String)>,
    pub ad_groups: Vec<CampaignAdGroup>,
    /// The proposal it was approved through.
    pub proposal_id: String,
    /// Unix seconds.
    pub created_at: u64,
    /// A member asked for it to run and Google Ads was not told yet.
    pub live_requested: bool,
    /// Who asked.
    pub live_requested_by: String,
    /// Unix seconds since when it runs; `None` while it is paused.
    pub live_at: Option<u64>,
    /// Why Google Ads refused to set it running, the last time it was
    /// asked.
    pub live_error: Option<String>,
    /// The bids changed since it was created: the ad group, what a click
    /// is paid there at most (`0.32`), and when it was last changed (unix
    /// seconds).
    pub bids: Vec<(String, String, u64)>,
    /// The devices' adjustments changed since it was created: the device,
    /// the adjustment in hundredths (empty for none), and when.
    pub adjustments: Vec<(String, String, u64)>,
    /// The searches it no longer shows for.
    pub excluded_terms: Vec<String>,
    /// Unix seconds since when the host holds it paused, and why; `None`
    /// once a member asked for it to run again.
    pub paused: Option<(u64, String)>,
    /// Unix seconds of the last time the host paused it, whatever was
    /// asked since: what Google Ads says of the days up to it tells
    /// nothing of whether it runs now.
    pub last_paused_at: Option<u64>,
    /// Why Google Ads did not take the host's pause, the last time: it may
    /// still run there.
    pub pause_error: Option<String>,
    /// A member asked for it to be paused and Google Ads was not told yet.
    pub pause_requested: bool,
    /// Who asked.
    pub pause_requested_by: String,
    /// The countries it was made for and no longer shows in: each has a
    /// campaign of its own.
    pub left: Vec<String>,
    /// The countries it is asked to stop showing in, Google Ads not told
    /// yet, each with who asked.
    pub leaving: Vec<(String, String)>,
    /// The countries Google Ads did not take it out of, the last time,
    /// each with why: it still shows there.
    pub leave_errors: Vec<(String, String)>,
    /// Where its ad leads, as Google Ads was last told by here; empty for a
    /// Shopping campaign, whose ads lead to the products, and for a
    /// campaign made before this was kept.
    pub ad_address: String,
    /// Where the shop would have sent the ad when a member led it to an
    /// address of their choice instead; empty for one led where the shop
    /// sends it.
    pub ad_address_instead_of: String,
}

impl CampaignState {
    /// Whether the host holds it paused: paused by it, and neither asked
    /// to run nor seen running since.
    pub fn is_held_paused(&self) -> bool {
        self.paused.is_some() && self.live_at.is_none() && !self.live_requested
    }

    /// What `field` was approved at; empty for a setting left out.
    pub fn setting(&self, field: &str) -> &str {
        self.settings
            .iter()
            .find(|(named, _)| named == field)
            .map_or("", |(_, value)| value.as_str())
    }

    /// The country it was made for; empty for one made before each
    /// country had its own.
    pub fn country(&self) -> &str {
        self.setting(CAMPAIGN_COUNTRY)
    }

    /// Where it shows: its country, or, for one made before each country
    /// had its own, the countries it was given less the ones it left.
    pub fn countries(&self) -> Vec<&str> {
        match self.country() {
            "" => self
                .setting(CAMPAIGN_COUNTRIES)
                .split(", ")
                .filter(|country| !country.is_empty() && !self.has_left(country))
                .collect(),
            country => vec![country],
        }
    }

    /// Whether it no longer shows in `country`, which it was made for.
    pub fn has_left(&self, country: &str) -> bool {
        self.left.iter().any(|left| left == country)
    }

    /// Whether it is asked to stop showing in `country`.
    pub fn is_leaving(&self, country: &str) -> bool {
        self.leaving.iter().any(|(asked, _)| asked == country)
    }

    /// The country it is the campaign of, for a shop whose home country is
    /// `home`: its own; for one made before each country had its own, the
    /// shop's home when it shows there, the first country it shows in
    /// otherwise.
    pub fn stands_for<'a>(&'a self, home: &'a str) -> &'a str {
        match self.country() {
            "" => {
                let countries = self.countries();
                if countries.contains(&home) {
                    home
                } else {
                    countries.first().copied().unwrap_or(home)
                }
            }
            country => country,
        }
    }

    /// What a click of the ad group `ad_group_id` is paid at most, as
    /// timada last set it (`0.32`): the campaign's starting bid until it
    /// was changed.
    pub fn bid_of(&self, ad_group_id: &str) -> &str {
        self.bids
            .iter()
            .find(|(id, ..)| id == ad_group_id)
            .map_or_else(|| self.setting(CAMPAIGN_BID), |(_, bid, _)| bid.as_str())
    }

    /// How much more or less a click on `device` is paid, in hundredths
    /// as timada last set it; empty for none.
    pub fn adjustment_of(&self, device: &str) -> &str {
        self.adjustments
            .iter()
            .find(|(named, ..)| named == device)
            .map_or_else(
                || match device {
                    "mobile" => self.setting(CAMPAIGN_PHONE),
                    "tablet" => self.setting(CAMPAIGN_TABLET),
                    _ => "",
                },
                |(_, percent, _)| percent.as_str(),
            )
    }

    /// Unix seconds of the last change to the bid of `subject` (an ad
    /// group's number, or a device); `None` for one left as created.
    pub fn changed_at(&self, subject: &str) -> Option<u64> {
        self.bids
            .iter()
            .chain(&self.adjustments)
            .find(|(named, ..)| named == subject)
            .map(|(.., at)| *at)
    }

    /// Whether the campaign no longer shows for the search `term`.
    pub fn excludes(&self, term: &str) -> bool {
        self.excluded_terms.iter().any(|held| held == term)
    }

    /// Unix seconds until when a campaign that runs is left alone; `None`
    /// while it is paused.
    pub fn settles_at(&self) -> Option<u64> {
        self.live_at.map(|at| at + SETTLE_DAYS * 86_400)
    }
}

pub fn campaign_projection<E: Executor>() -> Projection<E, CampaignState> {
    Projection::new::<Campaign>()
        .handler(on_campaign_created())
        .handler(on_live_requested())
        .handler(on_went_live())
        .handler(on_live_failed())
        .handler(on_bid_set())
        .handler(on_adjustment_set())
        .handler(on_term_excluded())
        .handler(on_paused())
        .handler(on_pause_failed())
        .handler(on_pause_requested())
        .handler(on_leave_requested())
        .handler(on_country_left())
        .handler(on_leave_failed())
        .handler(on_ad_address_set())
        .handler(on_ad_address_chosen())
        .strict()
}

#[evento::handler]
async fn on_campaign_created(
    event: Event<CampaignCreated>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    // Another account's campaign stands in place of the one before, whole.
    *campaign = CampaignState {
        id: event.aggregate_id.to_owned(),
        aggregate_version: campaign.aggregate_version,
        tenant_id: event.data.tenant_id.to_owned(),
        customer_id: event.data.customer_id.to_owned(),
        kind: event.data.kind.to_owned(),
        campaign_id: event.data.campaign_id.to_owned(),
        name: event.data.name.to_owned(),
        settings: event
            .data
            .settings
            .iter()
            .map(|setting| (setting.field.clone(), setting.value.clone()))
            .collect(),
        ad_groups: event.data.ad_groups.to_owned(),
        proposal_id: event.data.proposal_id.to_owned(),
        created_at: event.timestamp,
        live_at: event.data.live.then_some(event.timestamp),
        ..CampaignState::default()
    };
    Ok(())
}

#[evento::handler]
async fn on_live_requested(
    event: Event<LiveRequested>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    campaign.live_requested = true;
    campaign.live_requested_by = event.data.requested_by.to_owned();
    campaign.live_error = None;
    campaign.paused = None;
    campaign.pause_error = None;
    Ok(())
}

#[evento::handler]
async fn on_went_live(event: Event<WentLive>, campaign: &mut CampaignState) -> anyhow::Result<()> {
    campaign.live_requested = false;
    campaign.live_error = None;
    campaign.live_at = Some(event.data.at);
    campaign.paused = None;
    campaign.pause_error = None;
    Ok(())
}

#[evento::handler]
async fn on_live_failed(
    event: Event<LiveFailed>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    campaign.live_requested = false;
    campaign.live_error = Some(event.data.reason.to_owned());
    Ok(())
}

/// Puts `value` in place of the one `list` holds for `key`, changed at
/// `at`.
fn put(list: &mut Vec<(String, String, u64)>, key: &str, value: &str, at: u64) {
    match list.iter_mut().find(|(named, ..)| named == key) {
        Some(held) => *held = (key.to_owned(), value.to_owned(), at),
        None => list.push((key.to_owned(), value.to_owned(), at)),
    }
}

#[evento::handler]
async fn on_bid_set(event: Event<BidSet>, campaign: &mut CampaignState) -> anyhow::Result<()> {
    put(
        &mut campaign.bids,
        &event.data.ad_group_id,
        &event.data.bid,
        event.timestamp,
    );
    Ok(())
}

#[evento::handler]
async fn on_adjustment_set(
    event: Event<AdjustmentSet>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    put(
        &mut campaign.adjustments,
        &event.data.device,
        &event.data.percent,
        event.timestamp,
    );
    Ok(())
}

#[evento::handler]
async fn on_term_excluded(
    event: Event<TermExcluded>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    if !campaign.excludes(&event.data.term) {
        campaign.excluded_terms.push(event.data.term.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_paused(event: Event<Paused>, campaign: &mut CampaignState) -> anyhow::Result<()> {
    campaign.live_requested = false;
    campaign.pause_requested = false;
    campaign.live_at = None;
    campaign.paused = Some((event.timestamp, event.data.reason.to_owned()));
    campaign.last_paused_at = Some(event.timestamp);
    campaign.pause_error = None;
    Ok(())
}

#[evento::handler]
async fn on_pause_failed(
    event: Event<PauseFailed>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    campaign.pause_requested = false;
    campaign.pause_error = Some(event.data.reason.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_pause_requested(
    event: Event<PauseRequested>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    campaign.pause_requested = true;
    campaign.pause_requested_by = event.data.requested_by.to_owned();
    campaign.pause_error = None;
    Ok(())
}

#[evento::handler]
async fn on_leave_requested(
    event: Event<LeaveRequested>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    let country = &event.data.country;
    campaign
        .leave_errors
        .retain(|(failed, _)| failed != country);
    if !campaign.is_leaving(country) {
        campaign
            .leaving
            .push((country.to_owned(), event.data.requested_by.to_owned()));
    }
    Ok(())
}

#[evento::handler]
async fn on_country_left(
    event: Event<CountryLeft>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    let country = &event.data.country;
    campaign.leaving.retain(|(asked, _)| asked != country);
    campaign
        .leave_errors
        .retain(|(failed, _)| failed != country);
    if !campaign.has_left(country) {
        campaign.left.push(country.to_owned());
    }
    Ok(())
}

#[evento::handler]
async fn on_leave_failed(
    event: Event<LeaveFailed>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    let country = &event.data.country;
    campaign.leaving.retain(|(asked, _)| asked != country);
    campaign
        .leave_errors
        .retain(|(failed, _)| failed != country);
    campaign
        .leave_errors
        .push((country.to_owned(), event.data.reason.to_owned()));
    Ok(())
}

#[evento::handler]
async fn on_ad_address_set(
    event: Event<AdAddressSet>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    campaign.ad_address = event.data.final_url.to_owned();
    campaign.ad_address_instead_of = String::new();
    Ok(())
}

#[evento::handler]
async fn on_ad_address_chosen(
    event: Event<AdAddressChosen>,
    campaign: &mut CampaignState,
) -> anyhow::Result<()> {
    campaign.ad_address = event.data.final_url.to_owned();
    campaign.ad_address_instead_of = event.data.instead_of.to_owned();
    Ok(())
}

/// The longest address an ad is recorded as leading to.
pub const MAX_AD_ADDRESS_LEN: usize = 2_048;

/// An address an ad may lead to, as kept: `http(s)://…`, no blank in it.
pub fn normalize_ad_address(address: &str) -> Result<String, GoogleError> {
    let address = address.trim();
    let web = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .is_some_and(|rest| !rest.is_empty());
    if !web || address.len() > MAX_AD_ADDRESS_LEN || address.contains(char::is_whitespace) {
        return Err(GoogleError::InvalidAdAddress);
    }
    Ok(address.to_owned())
}

/// The countries a shop has a campaign in, kind by kind.
#[evento::projection(id = id, name = "timada-google/CampaignBookState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct CampaignBookState {
    pub id: String,
    /// A kind, then a country.
    pub listed: Vec<(String, String)>,
}

pub fn campaign_book_projection<E: Executor>() -> Projection<E, CampaignBookState> {
    Projection::new::<CampaignBook>()
        .handler(on_campaign_listed())
        .strict()
}

#[evento::handler]
async fn on_campaign_listed(
    event: Event<CampaignListed>,
    book: &mut CampaignBookState,
) -> anyhow::Result<()> {
    book.id = event.aggregate_id.to_owned();
    let line = (event.data.kind.to_owned(), event.data.country.to_owned());
    if !book.listed.contains(&line) {
        book.listed.push(line);
    }
    Ok(())
}

/// A campaign Google Ads took, as the host got it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedCampaign {
    /// One of [`CAMPAIGN_KINDS`].
    pub kind: String,
    /// The Google Ads account it was created in.
    pub customer_id: String,
    /// Google Ads' own number for it.
    pub campaign_id: String,
    /// What was approved: each field with its value.
    pub settings: Vec<(String, String)>,
    pub ad_groups: Vec<CampaignAdGroup>,
    /// The proposal it was approved through.
    pub proposal_id: String,
    /// Where its ad leads, for a campaign on the shop's name or a Demand
    /// Gen campaign; empty for any other.
    pub final_url: String,
}

/// Whether `id` is one of Google Ads' own: digits.
fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.chars().all(|c| c.is_ascii_digit())
}

impl<E: Executor> Command<E> {
    /// The campaign of `kind` a shop was given before each country had its
    /// own; `None` for a shop that has none.
    pub async fn load_first_campaign(
        &self,
        tenant_id: &str,
        kind: &str,
    ) -> anyhow::Result<Option<CampaignState>> {
        self.load_campaign_by_id(&campaign_stream_id(tenant_id, kind))
            .await
    }

    /// The campaign whose stream is `id`; `None` for no such stream.
    pub async fn load_campaign_by_id(&self, id: &str) -> anyhow::Result<Option<CampaignState>> {
        campaign_projection().load(id).execute(&self.0).await
    }

    /// A shop's campaign of `kind` in `country` as it stands, for a shop
    /// whose home country is `home`: the one made for the country, or the
    /// one made before each country had its own when it stands for that
    /// country. `None` before one was created.
    pub async fn load_campaign(
        &self,
        tenant_id: &str,
        kind: &str,
        country: &str,
        home: &str,
    ) -> anyhow::Result<Option<CampaignState>> {
        let own = self
            .load_campaign_by_id(&country_campaign_id(tenant_id, kind, country))
            .await?;
        if own.is_some() {
            return Ok(own);
        }
        Ok(self
            .load_first_campaign(tenant_id, kind)
            .await?
            .filter(|first| first.stands_for(home) == country))
    }

    /// Every campaign recorded for a shop: the ones made before each
    /// country had its own, then the ones its book lists.
    pub async fn load_campaigns(&self, tenant_id: &str) -> anyhow::Result<Vec<CampaignState>> {
        let mut campaigns = Vec::new();
        for kind in CAMPAIGN_KINDS {
            campaigns.extend(self.load_first_campaign(tenant_id, kind).await?);
        }
        let book = campaign_book_projection()
            .load(campaign_book_id(tenant_id))
            .execute(&self.0)
            .await?;
        for (kind, country) in book.map(|book| book.listed).unwrap_or_default() {
            campaigns.extend(
                self.load_campaign_by_id(&country_campaign_id(tenant_id, &kind, &country))
                    .await?,
            );
        }
        Ok(campaigns)
    }

    /// Lists `country` among the ones the shop has a campaign of `kind`
    /// in, unless it is listed.
    async fn list_campaign(
        &self,
        tenant_id: &str,
        kind: &str,
        country: &str,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        let id = campaign_book_id(tenant_id);
        for _ in 0..ATTEMPTS {
            let book = campaign_book_projection()
                .load(&id)
                .execute(&self.0)
                .await?;
            let mut write = match &book {
                Some(book) => {
                    if book
                        .listed
                        .iter()
                        .any(|(listed, there)| listed == kind && there == country)
                    {
                        return Ok(());
                    }
                    book.write()?
                }
                None => {
                    let mut write = evento::append(&id);
                    write.original_version(0);
                    write
                }
            };
            write.event(&CampaignListed {
                tenant_id: tenant_id.to_owned(),
                kind: kind.to_owned(),
                country: country.to_owned(),
            });
            write.routing_key_opt(routing_key.clone());
            match write.commit(&self.0).await {
                Ok(_) => return Ok(()),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }

    /// Loads the campaign of the stream `id`, lets `decide` say what to
    /// write, and writes it; again when another write came in between.
    /// `decide` returns `false` when there is nothing to write. Whether
    /// something was written.
    async fn settle_campaign<F>(
        &self,
        id: &str,
        routing_key: Option<String>,
        decide: F,
    ) -> Result<bool, GoogleError>
    where
        F: Fn(Option<&CampaignState>, &mut evento::WriteBuilder) -> Result<bool, GoogleError>,
    {
        for _ in 0..ATTEMPTS {
            let loaded = self.load_campaign_by_id(id).await?;
            let mut write = match &loaded {
                Some(campaign) => campaign.write()?,
                None => {
                    let mut write = evento::append(id);
                    write.original_version(0);
                    write
                }
            };
            if !decide(loaded.as_ref(), &mut write)? {
                return Ok(false);
            }
            write.routing_key_opt(routing_key.clone());
            match write.commit(&self.0).await {
                Ok(_) => return Ok(true),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Records the campaign Google Ads took for the shop. Whether it was
    /// written: the same campaign recorded already (by another node that
    /// saw the same approval) is left as it is.
    pub async fn record_campaign(
        &self,
        actor: &str,
        tenant_id: &str,
        created: CreatedCampaign,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let customer_id = normalize_customer_id(&created.customer_id)?;
        if !is_id(&created.campaign_id)
            || created
                .ad_groups
                .iter()
                .any(|group| !is_id(&group.ad_group_id))
        {
            return Err(GoogleError::InvalidCampaign);
        }
        // Kept as a proposal keeps them, so what was approved reads back
        // the same; a setting no campaign of the kind takes is refused.
        let mut settings = Vec::with_capacity(created.settings.len());
        for field in campaign_fields(&created.kind) {
            let value = created
                .settings
                .iter()
                .find(|(named, _)| named == field)
                .map_or("", |(_, value)| value.as_str());
            let value = normalize_campaign_field(&created.kind, field, value)?;
            settings.push(((*field).to_owned(), value));
        }
        let plan = plan_of(
            &created.kind,
            settings
                .iter()
                .map(|(field, value)| (field.as_str(), value.as_str())),
        )?;
        let event = CampaignCreated {
            tenant_id: tenant_id.to_owned(),
            customer_id,
            kind: created.kind.clone(),
            campaign_id: created.campaign_id.clone(),
            name: plan.name.clone(),
            settings: settings
                .into_iter()
                .map(|(field, value)| CampaignSetting { field, value })
                .collect(),
            ad_groups: created
                .ad_groups
                .iter()
                .map(|group| CampaignAdGroup {
                    ad_group_id: group.ad_group_id.clone(),
                    category_id: group.category_id.clone(),
                    name: group.name.trim().chars().take(MAX_ADS_NAME_LEN).collect(),
                })
                .collect(),
            live: plan.live,
            proposal_id: created.proposal_id.clone(),
            created_by: actor.to_owned(),
        };
        // Where its ad leads is kept with it: what says, later, that the
        // shop would send it elsewhere.
        let address = match created.final_url.trim() {
            "" => None,
            address => Some(AdAddressSet {
                final_url: normalize_ad_address(address)?,
                proposal_id: created.proposal_id.clone(),
                set_by: actor.to_owned(),
            }),
        };
        // Listed first: a campaign is never there without its line.
        self.list_campaign(tenant_id, &created.kind, &plan.country, routing_key.clone())
            .await?;
        let id = country_campaign_id(tenant_id, &created.kind, &plan.country);
        self.settle_campaign(&id, routing_key, |campaign, write| {
            let recorded = campaign.is_some_and(|campaign| {
                campaign.customer_id == event.customer_id
                    && campaign.campaign_id == event.campaign_id
            });
            if recorded {
                return Ok(false);
            }
            write.event(&event);
            if let Some(address) = &address {
                write.event(address);
            }
            Ok(true)
        })
        .await
    }

    /// Records that the ad of the campaign of the stream `id` now leads to
    /// `final_url`, as Google Ads was told. Whether it was written: the
    /// same address again is left alone.
    pub async fn record_ad_address(
        &self,
        actor: &str,
        id: &str,
        final_url: &str,
        proposal_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let final_url = normalize_ad_address(final_url)?;
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if campaign.ad_address == final_url {
                return Ok(false);
            }
            write.event(&AdAddressSet {
                final_url: final_url.clone(),
                proposal_id: proposal_id.to_owned(),
                set_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// [`record_ad_address`](Self::record_ad_address) for an address a
    /// member typed in place of `instead_of`, where the shop would have
    /// sent the ad.
    pub async fn record_chosen_ad_address(
        &self,
        actor: &str,
        id: &str,
        final_url: &str,
        instead_of: &str,
        proposal_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let final_url = normalize_ad_address(final_url)?;
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if campaign.ad_address == final_url && campaign.ad_address_instead_of == instead_of {
                return Ok(false);
            }
            write.event(&AdAddressChosen {
                final_url: final_url.clone(),
                instead_of: instead_of.to_owned(),
                proposal_id: proposal_id.to_owned(),
                chosen_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Asks for the paused campaign of the stream `id` to run: the host then
    /// tells Google Ads. Asked again while the first is not answered is a
    /// no-op.
    pub async fn request_live(
        &self,
        actor_user_id: &str,
        id: &str,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if campaign.live_at.is_some() {
                return Err(GoogleError::CampaignLive);
            }
            if campaign.live_requested {
                return Ok(false);
            }
            write.event(&LiveRequested {
                requested_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Records that the campaign of the stream `id`, number `campaign_id` at
    /// Google Ads, runs since `at` (unix seconds). Whether it was written:
    /// one that runs already, or another campaign than the one recorded,
    /// is left alone. It never runs since before it was created, nor since
    /// before the host last paused it.
    pub async fn record_live(
        &self,
        actor: &str,
        id: &str,
        campaign_id: &str,
        at: u64,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        self.settle_campaign(id, routing_key, |campaign, write| {
            let Some(campaign) = campaign.filter(|campaign| campaign.campaign_id == campaign_id)
            else {
                return Ok(false);
            };
            if campaign.live_at.is_some() {
                return Ok(false);
            }
            write.event(&WentLive {
                // Never before it existed (a clock that disagrees), nor
                // before its last pause: it was set running after it.
                at: at
                    .max(campaign.created_at)
                    .max(campaign.last_paused_at.unwrap_or(0)),
                noticed_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that Google Ads refused to set the shop's campaign of
    /// `kind` running, and why. One nobody asks to run any more is left
    /// alone.
    pub async fn record_live_failure(
        &self,
        actor: &str,
        id: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        self.settle_campaign(id, routing_key, |campaign, write| {
            if !campaign.is_some_and(|campaign| campaign.live_requested) {
                return Ok(false);
            }
            write.event(&LiveFailed {
                reason: reason.clone(),
                failed_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Records that the host paused the campaign of the stream `id`, number
    /// `campaign_id` at Google Ads, and why. Whether it was written:
    /// another campaign than the one recorded, or one held paused already,
    /// is left alone.
    pub async fn record_paused(
        &self,
        actor: &str,
        id: &str,
        campaign_id: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        self.settle_campaign(id, routing_key, |campaign, write| {
            let Some(campaign) = campaign.filter(|campaign| campaign.campaign_id == campaign_id)
            else {
                return Ok(false);
            };
            if campaign.is_held_paused() {
                return Ok(false);
            }
            write.event(&Paused {
                reason: reason.clone(),
                paused_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that Google Ads did not take the host's pause of the campaign
    /// of the stream `id`, number `campaign_id`, and why. Whether it was
    /// written: another campaign than the one recorded, one held paused,
    /// or the same reason again, is left alone.
    pub async fn record_pause_failure(
        &self,
        actor: &str,
        id: &str,
        campaign_id: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        self.settle_campaign(id, routing_key, |campaign, write| {
            let Some(campaign) = campaign.filter(|campaign| campaign.campaign_id == campaign_id)
            else {
                return Ok(false);
            };
            if campaign.is_held_paused() || campaign.pause_error.as_deref() == Some(&reason) {
                return Ok(false);
            }
            write.event(&PauseFailed {
                reason: reason.clone(),
                failed_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that a click of the ad group `ad_group_id` of the campaign
    /// of the stream `id` is now paid `bid` at most (`0.32`), as Google
    /// Ads was told. Whether it was written: the same bid again is left
    /// alone.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_bid(
        &self,
        actor: &str,
        id: &str,
        ad_group_id: &str,
        bid: &str,
        proposal_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let cents = bid_cents(bid).ok_or(GoogleError::InvalidCampaignAmount)?;
        let bid = timada_core::money::format_amount(cents);
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if !campaign
                .ad_groups
                .iter()
                .any(|group| group.ad_group_id == ad_group_id)
            {
                return Err(GoogleError::InvalidTuned);
            }
            if campaign.bid_of(ad_group_id) == bid {
                return Ok(false);
            }
            write.event(&BidSet {
                ad_group_id: ad_group_id.to_owned(),
                bid: bid.clone(),
                proposal_id: proposal_id.to_owned(),
                set_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that a click on `device` is now paid `percent` hundredths
    /// more or less by the campaign of the stream `id` (empty for the
    /// same), as Google Ads was told. Whether it was written.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_adjustment(
        &self,
        actor: &str,
        id: &str,
        device: &str,
        percent: &str,
        proposal_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        if !TUNED_DEVICES.contains(&device) {
            return Err(GoogleError::InvalidTuned);
        }
        let percent = match adjustment_percent(percent).ok_or(GoogleError::InvalidAdjustment)? {
            0 => String::new(),
            percent => percent.to_string(),
        };
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if campaign.adjustment_of(device) == percent {
                return Ok(false);
            }
            write.event(&AdjustmentSet {
                device: device.to_owned(),
                percent: percent.clone(),
                proposal_id: proposal_id.to_owned(),
                set_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that the campaign of the stream `id` no longer shows for the
    /// search `term`, as Google Ads was told. Whether it was written.
    pub async fn record_excluded_term(
        &self,
        actor: &str,
        id: &str,
        term: &str,
        proposal_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let term = term.trim();
        if term.is_empty() || term.chars().count() > MAX_KEYWORD_LEN {
            return Err(GoogleError::InvalidTuned);
        }
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if campaign.excludes(term) {
                return Ok(false);
            }
            write.event(&TermExcluded {
                term: term.to_owned(),
                proposal_id: proposal_id.to_owned(),
                excluded_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Asks for the running campaign of the stream `id` to be paused: the
    /// host then tells Google Ads. Asked again while the first is not
    /// answered is a no-op.
    pub async fn request_pause(
        &self,
        actor_user_id: &str,
        id: &str,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if campaign.live_at.is_none() {
                return Err(GoogleError::CampaignNotLive);
            }
            if campaign.pause_requested {
                return Ok(false);
            }
            write.event(&PauseRequested {
                requested_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Asks for the campaign of the stream `id`, made before each country
    /// had its own, to stop showing in `country`: the host then tells
    /// Google Ads. Whether it was written: one that left it, or is asked
    /// to already, is left alone. Refused for a country it does not show
    /// in, and for the last one it shows in.
    pub async fn request_leave(
        &self,
        actor: &str,
        id: &str,
        country: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        if geo_target_of(country).is_none() {
            return Err(GoogleError::InvalidLeft);
        }
        self.settle_campaign(id, routing_key, |campaign, write| {
            let campaign = campaign.ok_or(GoogleError::NoCampaign)?;
            if campaign.has_left(country) || campaign.is_leaving(country) {
                return Ok(false);
            }
            let countries = campaign.countries();
            if !campaign.country().is_empty()
                || !countries.contains(&country)
                || countries.len() < 2
            {
                return Err(GoogleError::InvalidLeft);
            }
            write.event(&LeaveRequested {
                country: country.to_owned(),
                requested_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that the campaign of the stream `id` no longer shows in
    /// `country`, as Google Ads was told. Whether it was written.
    pub async fn record_left(
        &self,
        actor: &str,
        id: &str,
        country: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        self.settle_campaign(id, routing_key, |campaign, write| {
            if !campaign.is_some_and(|campaign| campaign.is_leaving(country)) {
                return Ok(false);
            }
            write.event(&CountryLeft {
                country: country.to_owned(),
                left_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that Google Ads did not take the campaign of the stream
    /// `id` out of `country`, and why. Whether it was written: one nobody
    /// asks to leave it any more is left alone.
    pub async fn record_leave_failure(
        &self,
        actor: &str,
        id: &str,
        country: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        self.settle_campaign(id, routing_key, |campaign, write| {
            if !campaign.is_some_and(|campaign| campaign.is_leaving(country)) {
                return Ok(false);
            }
            write.event(&LeaveFailed {
                country: country.to_owned(),
                reason: reason.clone(),
                failed_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }
}
