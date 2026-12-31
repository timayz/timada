//! The shop a study is linked to, said by its owner: a shop whose catalog
//! they may manage goes by the study for the study's country and language:
//! that country's launch path reads its verdict, and the texts drafted in
//! that language read its keywords. No campaign reads a study. A shop goes
//! by one study a country and language, the last linked.

use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::tree::manageable_shop;
use super::{require_owned, study_url};
use crate::app::research::{error_code, research};

#[derive(serde::Deserialize)]
pub struct ShopForm {
    /// `unlink` to take the study off its shop; anything else links it.
    #[serde(default)]
    verdict: String,
    /// The slug of the shop to link it to.
    #[serde(default)]
    shop: String,
}

/// The study's page at its shop.
fn shop_url(cx: &Cx, study_id: &str, error: Option<&str>, message: Option<&str>) -> String {
    format!("{}#shop", study_url(cx, study_id, error, message))
}

/// Links the study to a shop its owner may manage the catalog of, or takes
/// it off the shop it is linked to.
#[route(POST)]
pub async fn shop(cx: &Cx, Form(form): Form<ShopForm>) -> Result<SeeOther> {
    let (study, user_id) = require_owned(cx).await?;
    let back = |error: Option<&str>, message: Option<&str>| {
        Ok(see_other(shop_url(cx, &study.id, error, message)))
    };
    let (answered, message) = if form.verdict == "unlink" {
        (
            research(cx).unlink_shop(&user_id, &study.id).await,
            "The study is linked to no shop.".to_owned(),
        )
    } else {
        let Some(tenant) = manageable_shop(cx, &user_id, form.shop.trim()).await? else {
            return back(Some("shop_not_manageable"), None);
        };
        (
            research(cx)
                .link_own_study(&user_id, &study.id, &tenant.id)
                .await,
            format!(
                "Linked: {} goes by this study for {} · {}.",
                tenant.name, study.country, study.language
            ),
        )
    };
    match answered {
        Ok(()) => back(None, Some(&message)),
        Err(err) if err.is_user_facing() => back(Some(error_code(&err)), None),
        Err(err) => Err(err.into()),
    }
}
