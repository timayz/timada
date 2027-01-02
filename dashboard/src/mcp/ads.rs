//! The tools that prepare what a tuning round and the campaigns page
//! prepare, a country at a time: a bid, a search to exclude, a campaign. Each is the
//! proposal those prepare, of the same kind about the same subject, so one
//! an agent prepared and one a round prepared are answered alike, and the
//! second of two about one subject is found out of date.

use serde_json::{Value, json};
use timada_google::{
    CAMPAIGN_BRAND, CAMPAIGN_COUNTRY, CAMPAIGN_DEMAND, CAMPAIGN_SHOPPING, CampaignState,
    DEVICE_PREFIX, EXCLUDED, GROUP_PREFIX, TUNED_ADJUSTMENT, TUNED_BID, TUNED_DEVICES,
    TUNED_SEARCH, campaign_fields,
};
use timada_proposals::{KIND_ADS_BID, KIND_ADS_NEGATIVE_TERM, waiting_about};
use timada_tenancy::TenantState;

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::campaigns::{held_all, home_country};
use crate::proposals::Draft;
use crate::tuning::{campaign_about, device_label, in_country, may_tune, subject_in, tuned_in};

/// The country the arguments name, as typed; `None` for the shop's home
/// country.
fn country_of(arguments: &Value) -> Option<&str> {
    text(arguments, "country").map(str::trim)
}

/// The shop's Shopping campaign of `country` (its home country with none
/// named), once it may be tuned: it runs and has had its first weeks,
/// which a tuning round waits for too.
async fn tuned(
    caller: &Caller<'_>,
    tenant_id: &str,
    country: Option<&str>,
) -> Result<CampaignState, Refused> {
    if let Some(country) = country
        && timada_google::geo_target_of(&country.to_ascii_uppercase()).is_none()
    {
        return Err(Refused::Arguments(
            "« country » is a country's two letters, as DE.".to_owned(),
        ));
    }
    let (_, campaign, _) = tuned_in(caller.store, tenant_id, country).await?;
    if let Err(err) = may_tune(campaign.as_ref(), caller.now) {
        return Err(Refused::Tool(format!("Not prepared: {err}.")));
    }
    Ok(campaign.expect("a campaign that may be tuned"))
}

/// Every campaign timada holds for the shop, each with the country it is
/// for: what `ads_report` lists, for the rows of the account's report to
/// be told apart by country.
pub async fn campaigns_held(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let mut campaigns: Vec<Value> = Vec::new();
    for (country, campaign) in held_all(caller.store, tenant_id).await? {
        let mut held = json!({
            "country": country,
            "kind": campaign.kind,
            "campaign_id": campaign.campaign_id,
            "name": campaign.name,
            "shows_in": campaign.countries(),
            "running_since": campaign.live_at,
            "paused": campaign.is_held_paused(),
        });
        // Where its ad leads, for the two kinds that have one of their
        // own, and where the shop would send it today when that differs:
        // what propose_ad_address prepares the change of.
        if crate::campaigns::address::has_address(&campaign.kind) {
            held["ad_leads_to"] = match campaign.ad_address.as_str() {
                "" => Value::Null,
                address => json!(address),
            };
            if let Some(drift) =
                crate::campaigns::address::drift(caller.store, tenant_id, &campaign, &country)
                    .await?
            {
                held["ad_would_lead_to"] = json!(drift.today);
            }
        }
        campaigns.push(held);
    }
    Ok(json!(campaigns))
}

/// What `ads_report` says of the shop's Shopping campaign in `country`
/// (its home country with none named): what the tools that prepare a bid
/// or an excluded search take, with what each holds. Then the campaign,
/// for the report to read its rows alone.
pub async fn campaign_report(
    caller: &Caller<'_>,
    tenant_id: &str,
    country: Option<&str>,
) -> Result<(Value, Option<CampaignState>), Refused> {
    let (country, campaign, _) = tuned_in(caller.store, tenant_id, country).await?;
    let Some(campaign) = campaign else {
        return Ok((Value::Null, None));
    };
    let ad_groups: Vec<Value> = campaign
        .ad_groups
        .iter()
        .map(|group| {
            json!({
                "ad_group_id": group.ad_group_id,
                "name": group.name,
                "category_id": group.category_id,
                "max_cpc": campaign.bid_of(&group.ad_group_id),
            })
        })
        .collect();
    let devices: Vec<Value> = TUNED_DEVICES
        .iter()
        .map(|device| {
            json!({
                "device": device,
                // In %, empty for a click paid as on a computer.
                "adjustment": campaign.adjustment_of(device),
            })
        })
        .collect();
    let report = json!({
        "country": country,
        "campaign_id": campaign.campaign_id,
        "name": campaign.name,
        "running_since": campaign.live_at,
        "left_alone_until": campaign.settles_at().filter(|settled| caller.now < *settled),
        "ad_groups": ad_groups,
        "devices": devices,
        "excluded_searches": campaign.excluded_terms,
    });
    Ok((report, Some(campaign)))
}

/// The proposal of `kind` that waits about `subject_id` already, for the
/// agent to know its own may be found out of date.
pub async fn waits_already(
    caller: &Caller<'_>,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
) -> Result<Option<String>, Refused> {
    Ok(waiting_about(caller.db, tenant_id, kind, subject_id).await?)
}

/// A bid to propose: what a click of an ad group is paid at most, or how
/// much more or less a click on a kind of device is.
pub async fn bid(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let group = text(arguments, "ad_group_id").map(str::trim);
    let device = text(arguments, "device").map(str::trim);
    let (subject_id, field, value) = match (group, device) {
        (Some(group), None) => (
            format!("{GROUP_PREFIX}{group}"),
            TUNED_BID,
            needed(arguments, "max_cpc")?,
        ),
        (None, Some(device)) => {
            // Empty is a value here: no adjustment.
            let Some(adjustment) = text(arguments, "adjustment") else {
                return Err(Refused::Arguments("Give « adjustment ».".to_owned()));
            };
            (
                format!("{DEVICE_PREFIX}{device}"),
                TUNED_ADJUSTMENT,
                adjustment,
            )
        }
        _ => {
            return Err(Refused::Arguments(
                "Give « ad_group_id » with « max_cpc », or « device » with « adjustment »."
                    .to_owned(),
            ));
        }
    };
    let reason = needed(arguments, "reason")?.to_owned();
    // An ad group is one campaign's: its number says the country. A
    // device is the country's named, the home country's with none.
    let campaign = match group {
        Some(_) => {
            let found = campaign_about(caller.store, tenant_id, &subject_id).await?;
            let Some((campaign, ..)) = found else {
                // No campaign at all says so first, as it always did.
                tuned(caller, tenant_id, country_of(arguments)).await?;
                return Err(Refused::Tool("Not prepared: no Shopping campaign of the shop has such an ad group. ads_report names them under campaign, a country at a time.".to_owned()));
            };
            if let Err(err) = may_tune(Some(&campaign), caller.now) {
                return Err(Refused::Tool(format!("Not prepared: {err}.")));
            }
            campaign
        }
        None => tuned(caller, tenant_id, country_of(arguments)).await?,
    };
    if device.is_some_and(|device| !TUNED_DEVICES.contains(&device)) {
        return Err(Refused::Tool(format!(
            "Not prepared: a device is one of {}.",
            TUNED_DEVICES.join(", ")
        )));
    }
    let subject_id = match group {
        Some(_) => subject_id,
        None => subject_in(&subject_id, &campaign),
    };
    Ok(Draft {
        kind: KIND_ADS_BID.to_owned(),
        subject_id,
        values: vec![(field.to_owned(), value.to_owned())],
        reason,
        ..Draft::default()
    })
}

/// A search to propose excluding from the shop's Shopping campaign of a
/// country, as typed.
pub async fn negative_term(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let search = needed(arguments, "search")?.to_owned();
    let reason = needed(arguments, "reason")?.to_owned();
    let campaign = tuned(caller, tenant_id, country_of(arguments)).await?;
    if campaign.excludes(&search) {
        return Err(Refused::Tool(
            "Not prepared: the campaign no longer shows for this search already.".to_owned(),
        ));
    }
    Ok(Draft {
        kind: KIND_ADS_NEGATIVE_TERM.to_owned(),
        subject_id: subject_in(&search, &campaign),
        values: vec![(TUNED_SEARCH.to_owned(), EXCLUDED.to_owned())],
        reason,
        ..Draft::default()
    })
}

/// A country's campaign to propose, as the campaigns page prepares it:
/// the settings the agent gives, and for the others what the page's form
/// starts from. With no country named, the shop's home country.
pub async fn campaign(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Draft, Refused> {
    // The winners' campaign is a tuning round's to prepare.
    let kind = match needed(arguments, "kind")? {
        CAMPAIGN_SHOPPING => CAMPAIGN_SHOPPING,
        CAMPAIGN_BRAND => CAMPAIGN_BRAND,
        CAMPAIGN_DEMAND => CAMPAIGN_DEMAND,
        _ => {
            return Err(Refused::Arguments(format!(
                "« kind » is {CAMPAIGN_SHOPPING}, {CAMPAIGN_BRAND} or {CAMPAIGN_DEMAND}."
            )));
        }
    };
    let reason = needed(arguments, "reason")?;
    let (store, db) = (caller.store, caller.db);
    let country = match text(arguments, CAMPAIGN_COUNTRY) {
        Some(country) => country.trim().to_ascii_uppercase(),
        None => home_country(store, &shop.id).await?,
    };
    // Without a source of rates, a country paid in another currency says
    // nothing of what a sale there leaves.
    let no_rates = timada_invoicing::rates::RateTable::default();
    let rates = caller.deps.rates.unwrap_or(&no_rates);
    let ready = crate::campaigns::ready(store, (db, rates), shop, kind, &country).await?;
    let values: Vec<(String, String)> = campaign_fields(kind)
        .iter()
        .map(|field| {
            let value = match text(arguments, field) {
                Some(given) => given.to_owned(),
                None => ready
                    .defaults
                    .iter()
                    .find(|(named, _)| named == field)
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default(),
            };
            ((*field).to_owned(), value)
        })
        .collect();
    match crate::campaigns::draft(
        store,
        (db, rates),
        shop,
        (kind, &country),
        values,
        Some(reason),
    )
    .await?
    {
        Ok(draft) => Ok(draft),
        Err(not) => Err(Refused::Tool(format!("Not prepared: {not}."))),
    }
}

/// What a device is called, for the answer of a bid on one.
pub fn about(draft: &Draft) -> Option<&'static str> {
    in_country(&draft.subject_id)
        .0
        .strip_prefix(DEVICE_PREFIX)
        .map(device_label)
}

/// The proposal that leads the ad of a country's campaign on the shop's
/// name, or of its Demand Gen campaign, where the shop would send it
/// today.
pub async fn ad_address(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let reason = needed(arguments, "reason")?.to_owned();
    let kind = needed(arguments, "kind")?;
    let Some(kind) = [CAMPAIGN_BRAND, CAMPAIGN_DEMAND]
        .into_iter()
        .find(|known| *known == kind)
    else {
        return Err(Refused::Arguments(
            "« kind » is brand or demand: the campaigns whose ad leads to the shop.".to_owned(),
        ));
    };
    let country = match text(arguments, "country").map(str::trim) {
        None | Some("") => home_country(caller.store, &shop.id).await?,
        Some(country) => country.to_ascii_uppercase(),
    };
    match crate::campaigns::address::draft(caller.store, &shop.id, (kind, &country), Some(reason))
        .await?
    {
        Ok(draft) => Ok(draft),
        Err(crate::campaigns::address::NotPrepared::Same) => Err(Refused::Tool(format!(
            "The ad of {country}'s campaign already leads where the shop would send it today, or where a member chose over that."
        ))),
        Err(crate::campaigns::address::NotPrepared::NoAddress) => Err(Refused::Tool(
            "The shop has not said where its shoppers find it: there is nowhere to lead an ad to."
                .to_owned(),
        )),
        Err(crate::campaigns::address::NotPrepared::SeveralCountries) => Err(Refused::Tool(
            "This campaign was made before each country had its own, and shows in several: no one address is theirs all. propose_ads_campaign gives a country its own."
                .to_owned(),
        )),
        Err(crate::campaigns::address::NotPrepared::NoCampaign) => Err(Refused::Tool(format!(
            "The shop has no such campaign in {country}."
        ))),
    }
}
