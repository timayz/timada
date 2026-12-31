use serde::Deserialize;
use timada_google::{
    CAMPAIGN_AD_GROUPS, CAMPAIGN_BID, CAMPAIGN_BUSINESS_NAME, CAMPAIGN_COUNTRY,
    CAMPAIGN_DAILY_BUDGET, CAMPAIGN_DESCRIPTION, CAMPAIGN_DESCRIPTIONS, CAMPAIGN_FEED_LABEL,
    CAMPAIGN_HEADLINE, CAMPAIGN_HEADLINES, CAMPAIGN_KEYWORDS, CAMPAIGN_LANGUAGE, CAMPAIGN_NAME,
    CAMPAIGN_PHONE, CAMPAIGN_START, CAMPAIGN_TABLET, campaign_fields,
};
use timada_tenancy::PERMISSION_ADS_MANAGE;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, not_found, see_other},
        route,
    },
};

use super::{campaigns_url, known};
use crate::app::t::slug::proposals::proposal_id::proposal_url;
use crate::app::t::slug::require_tenant;
use crate::auth::now;
use crate::campaigns::draft;
use crate::db::Db;
use crate::proposals::Refusal;

#[derive(Deserialize)]
pub struct CampaignForm {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    daily_budget: String,
    #[serde(default)]
    bid: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    feed_label: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    phone_adjustment: String,
    #[serde(default)]
    tablet_adjustment: String,
    #[serde(default)]
    start: String,
    #[serde(default)]
    ad_groups: String,
    #[serde(default)]
    keywords: String,
    #[serde(default)]
    headlines: String,
    #[serde(default)]
    descriptions: String,
    #[serde(default)]
    headline: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    business_name: String,
}

impl CampaignForm {
    fn value(&self, field: &str) -> &str {
        match field {
            CAMPAIGN_NAME => &self.name,
            CAMPAIGN_DAILY_BUDGET => &self.daily_budget,
            CAMPAIGN_BID => &self.bid,
            CAMPAIGN_COUNTRY => &self.country,
            CAMPAIGN_FEED_LABEL => &self.feed_label,
            CAMPAIGN_LANGUAGE => &self.language,
            CAMPAIGN_PHONE => &self.phone_adjustment,
            CAMPAIGN_TABLET => &self.tablet_adjustment,
            CAMPAIGN_START => &self.start,
            CAMPAIGN_AD_GROUPS => &self.ad_groups,
            CAMPAIGN_KEYWORDS => &self.keywords,
            CAMPAIGN_HEADLINES => &self.headlines,
            CAMPAIGN_DESCRIPTIONS => &self.descriptions,
            CAMPAIGN_HEADLINE => &self.headline,
            CAMPAIGN_DESCRIPTION => &self.description,
            CAMPAIGN_BUSINESS_NAME => &self.business_name,
            _ => "",
        }
    }
}

/// Prepares a country's campaign as a proposal, with the settings the member typed:
/// nothing is sent to Google Ads until a member approves it. Refused, with
/// what is missing, while the shop is not ready.
#[route(POST)]
pub async fn prepare(cx: &Cx, Form(form): Form<CampaignForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access.require_permission(cx, PERMISSION_ADS_MANAGE).await?;
    // The winners' campaign is a tuning round's to prepare.
    let kind = known(&form.kind)
        .filter(|kind| *kind != timada_google::CAMPAIGN_WINNERS)
        .ok_or_else(not_found)?;
    let slug = access.tenant.slug.as_str();
    let store = access.executor()?;
    let db = context::<Db>(cx);
    let failed = topcoat::Error::from_anyhow;
    let country = form.country.trim().to_ascii_uppercase();
    let refused = |code: &str| {
        Ok(see_other(campaigns_url(
            cx,
            slug,
            &country,
            Some(code),
            None,
        )))
    };
    let values: Vec<(String, String)> = campaign_fields(kind)
        .iter()
        .map(|field| ((*field).to_owned(), form.value(field).to_owned()))
        .collect();
    let rates = context::<std::sync::Arc<dyn crate::ecb::EuroRates>>(cx);
    let draft = match draft(
        store,
        (db, rates.as_ref()),
        &access.tenant,
        (kind, &country),
        values,
        None,
    )
    .await
    .map_err(failed)?
    {
        Ok(draft) => draft,
        Err(not) => return refused(not.code()),
    };
    let prepared =
        crate::proposals::prepare(store, access.tenant_id(), &access.user_id, draft, now()).await;
    match prepared {
        Ok(id) => Ok(see_other(proposal_url(
            cx,
            slug,
            &id,
            None,
            Some(
                "The campaign is prepared. Read it, change what you want, and approve it to create it in Google Ads.",
            ),
        ))),
        Err(Refusal::Other(err)) => Err(failed(err)),
        Err(err) => match err.code() {
            Some(code) => refused(code),
            None => Err(topcoat::Error::from_anyhow(anyhow::anyhow!(err))),
        },
    }
}
