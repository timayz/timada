use serde::Deserialize;
use timada_google::campaign_subject;
use timada_proposals::{KIND_ADS_ADDRESS, waiting_about};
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
use crate::campaigns::address::draft;
use crate::db::Db;
use crate::proposals::Refusal;

#[derive(Deserialize)]
pub struct AddressForm {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    country: String,
}

/// Prepares, as a proposal, leading a country's ad where the shop would
/// send it today: nothing is sent to Google Ads until a member approves
/// it. Refused when the ad leads there already, and while one waits.
#[route(POST)]
pub async fn address(cx: &Cx, Form(form): Form<AddressForm>) -> Result<SeeOther> {
    let access = require_tenant(cx).await?;
    access.require_permission(cx, PERMISSION_ADS_MANAGE).await?;
    let kind = known(&form.kind).ok_or_else(not_found)?;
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
    let waits = waiting_about(
        db,
        access.tenant_id(),
        KIND_ADS_ADDRESS,
        &campaign_subject(kind, &country),
    )
    .await
    .map_err(failed)?;
    if waits.is_some() {
        return refused("ad_address_waits");
    }
    let draft = match draft(store, access.tenant_id(), (kind, &country), None)
        .await
        .map_err(failed)?
    {
        Ok(mut draft) => {
            draft.source = timada_proposals::SOURCE_PERSON.to_owned();
            draft
        }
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
                "The change is prepared. Approve it to lead the ad there at Google Ads: Google then looks at the ad again.",
            ),
        ))),
        Err(Refusal::Other(err)) => Err(failed(err)),
        Err(err) => match err.code() {
            Some(code) => refused(code),
            None => Err(topcoat::Error::from_anyhow(anyhow::anyhow!(err))),
        },
    }
}
