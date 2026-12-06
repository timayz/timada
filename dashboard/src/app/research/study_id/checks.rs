use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{require_owned, study_url};
use crate::app::research::{error_code, research};

#[derive(serde::Deserialize)]
pub struct ChecksForm {
    /// `take` to take what was suggested; anything else dismisses it.
    verdict: String,
}

/// Answers what an agent suggested for the study's hand checks. Taken, its
/// brands and its count of products are the study's at once; its sites are
/// marked for the owner a moment later (`crate::research::mark_taken`).
#[route(POST)]
pub async fn checks(cx: &Cx, Form(form): Form<ChecksForm>) -> Result<SeeOther> {
    let (study, user_id) = require_owned(cx).await?;
    let (answered, message) = if form.verdict == "take" {
        (
            research(cx).take_checks(&user_id, &study.id).await,
            "Taken: the study is scored with it. The sites are marked in a moment.",
        )
    } else {
        (
            research(cx).dismiss_checks(&user_id, &study.id).await,
            "Dismissed.",
        )
    };
    match answered {
        Ok(()) => Ok(see_other(study_url(cx, &study.id, None, Some(message)))),
        Err(err) if err.is_user_facing() => Ok(see_other(study_url(
            cx,
            &study.id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
