use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::forget::LookForm;
use super::looks_url;
use crate::app::research::study_id::{require_owned, study_url};
use crate::app::research::{error_code, research};

/// Takes a look into the study as a seed, with the keywords it has:
/// nothing is fetched. The study is scored again, off the page.
#[route(POST)]
pub async fn keep(cx: &Cx, Form(form): Form<LookForm>) -> Result<SeeOther> {
    let (study, user_id) = require_owned(cx).await?;
    match research(cx)
        .keep_look(&user_id, &study.id, &form.keyword)
        .await
    {
        Ok(()) => Ok(see_other(study_url(
            cx,
            &study.id,
            None,
            Some("The look is a seed of the study now."),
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
