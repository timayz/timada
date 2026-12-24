//! The tools that prepare what a tuning round and the campaigns page
//! prepare: a bid, a search to exclude, a first campaign. Each is the
//! proposal those prepare, of the same kind about the same subject, so one
//! an agent prepared and one a round prepared are answered alike, and the
//! second of two about one subject is found out of date.

use serde_json::{Value, json};
use timada_google::{
    CAMPAIGN_BRAND, CAMPAIGN_COUNTRY, CAMPAIGN_SHOPPING, CampaignState, DEVICE_PREFIX, EXCLUDED,
    GROUP_PREFIX, TUNED_ADJUSTMENT, TUNED_BID, TUNED_DEVICES, TUNED_SEARCH, campaign_fields,
};
use timada_proposals::{KIND_ADS_BID, KIND_ADS_NEGATIVE_TERM, waiting_about};
use timada_tenancy::TenantState;

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::campaigns::{held_at_home, home_country};
use crate::proposals::Draft;
use crate::tuning::{device_label, may_tune};

/// The shop's first campaign, once it may be tuned: it runs and has had
/// its first weeks, which a tuning round waits for too.
async fn tuned(caller: &Caller<'_>, tenant_id: &str) -> Result<CampaignState, Refused> {
    let campaign = held_at_home(caller.store, tenant_id, CAMPAIGN_SHOPPING).await?;
    if let Err(err) = may_tune(campaign.as_ref(), caller.now) {
        return Err(Refused::Tool(format!("Not prepared: {err}.")));
    }
    Ok(campaign.expect("a campaign that may be tuned"))
}

/// What `ads_report` says of the shop's first campaign: what the tools
/// that prepare a bid or an excluded search take, with what each holds.
pub async fn first_campaign(caller: &Caller<'_>, tenant_id: &str) -> Result<Value, Refused> {
    let Some(campaign) = held_at_home(caller.store, tenant_id, CAMPAIGN_SHOPPING).await? else {
        return Ok(Value::Null);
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
    Ok(json!({
        "campaign_id": campaign.campaign_id,
        "name": campaign.name,
        "running_since": campaign.live_at,
        "left_alone_until": campaign.settles_at().filter(|settled| caller.now < *settled),
        "ad_groups": ad_groups,
        "devices": devices,
        "excluded_searches": campaign.excluded_terms,
    }))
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
    let campaign = tuned(caller, tenant_id).await?;
    let known = match (group, device) {
        (Some(group), _) => campaign
            .ad_groups
            .iter()
            .any(|held| held.ad_group_id == group),
        (_, Some(device)) => TUNED_DEVICES.contains(&device),
        _ => false,
    };
    if !known {
        return Err(Refused::Tool(match device {
            Some(_) => format!(
                "Not prepared: a device is one of {}.",
                TUNED_DEVICES.join(", ")
            ),
            None => "Not prepared: the shop's first campaign has no such ad group. ads_report names them under first_campaign.".to_owned(),
        }));
    }
    Ok(Draft {
        kind: KIND_ADS_BID.to_owned(),
        subject_id,
        values: vec![(field.to_owned(), value.to_owned())],
        reason,
        ..Draft::default()
    })
}

/// A search to propose excluding from the shop's first campaign, as typed.
pub async fn negative_term(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Draft, Refused> {
    let search = needed(arguments, "search")?.to_owned();
    let reason = needed(arguments, "reason")?.to_owned();
    let campaign = tuned(caller, tenant_id).await?;
    if campaign.excludes(&search) {
        return Err(Refused::Tool(
            "Not prepared: the campaign no longer shows for this search already.".to_owned(),
        ));
    }
    Ok(Draft {
        kind: KIND_ADS_NEGATIVE_TERM.to_owned(),
        subject_id: search,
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
        _ => {
            return Err(Refused::Arguments(format!(
                "« kind » is {CAMPAIGN_SHOPPING} or {CAMPAIGN_BRAND}."
            )));
        }
    };
    let reason = needed(arguments, "reason")?;
    let (store, db) = (caller.store, caller.db);
    let country = match text(arguments, CAMPAIGN_COUNTRY) {
        Some(country) => country.trim().to_ascii_uppercase(),
        None => home_country(store, &shop.id).await?,
    };
    let ready = crate::campaigns::ready(store, db, shop, kind, &country).await?;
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
    match crate::campaigns::draft(store, db, shop, (kind, &country), values, Some(reason)).await? {
        Ok(draft) => Ok(draft),
        Err(not) => Err(Refused::Tool(format!("Not prepared: {not}."))),
    }
}

/// What a device is called, for the answer of a bid on one.
pub fn about(draft: &Draft) -> Option<&'static str> {
    draft
        .subject_id
        .strip_prefix(DEVICE_PREFIX)
        .map(device_label)
}
