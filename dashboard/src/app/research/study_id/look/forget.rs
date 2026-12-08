use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::looks_url;
use crate::app::research::study_id::require_owned;
use crate::app::research::{error_code, research};

#[derive(serde::Deserialize)]
pub struct LookForm {
    pub(super) keyword: String,
}

/// Forgets a look, with its keywords. The study's own are untouched.
#[route(POST)]
pub async fn forget(cx: &Cx, Form(form): Form<LookForm>) -> Result<SeeOther> {
    let (study, user_id) = require_owned(cx).await?;
    match research(cx)
        .forget_look(&user_id, &study.id, &form.keyword)
        .await
    {
        Ok(()) => Ok(see_other(looks_url(
            cx,
            &study.id,
            None,
            Some("Look forgotten."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(looks_url(
            cx,
            &study.id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
