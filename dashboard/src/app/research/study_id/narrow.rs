use timada_research::{MAX_NAME_LEN, NarrowStudy};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{competition_url, require_owned, study_url};
use crate::app::research::{error_code, research};
use crate::keywords::Keywords;

/// Starts a narrower study from main keywords of this one no specialist
/// holds: the ticked ones (`keyword`, once each) are its seeds, in this
/// study's country and language, with what was said of this one's sale to
/// start from. Their keywords are asked for at once, as the form says: the
/// requests are answered off the page (`crate::research`), each a paid call
/// unless a recent fetch answers it. Left unnamed (`name`), the new study
/// goes by its first keyword.
#[route(POST)]
pub async fn narrow(cx: &Cx, Form(form): Form<Vec<(String, String)>>) -> Result<SeeOther> {
    let (study, user_id) = require_owned(cx).await?;
    let back = |code: &str| Ok(see_other(competition_url(cx, &study.id, Some(code), None)));
    if !context::<Keywords>(cx).enabled() {
        return back("keywords_disabled");
    }
    let mut name = String::new();
    let mut seeds: Vec<String> = Vec::new();
    for (field, value) in form {
        match field.as_str() {
            "name" => name = value,
            "keyword" if !value.trim().is_empty() => seeds.push(value),
            _ => {}
        }
    }
    let Some(first) = seeds.first() else {
        return back("no_keyword_chosen");
    };
    if name.trim().is_empty() {
        name = first.chars().take(MAX_NAME_LEN).collect();
    }
    let studies = research(cx);
    let narrowed = match studies
        .narrow_study(&user_id, &study.id, NarrowStudy { name, seeds })
        .await
    {
        Ok(narrowed) => narrowed,
        Err(err) if err.is_user_facing() => return back(error_code(&err)),
        Err(err) => return Err(err.into()),
    };
    // The study exists whatever becomes of the request: its own page asks
    // again.
    match studies.request_fetch(&user_id, &narrowed.id, None).await {
        Ok(_) => Ok(see_other(study_url(
            cx,
            &narrowed.id,
            None,
            Some("Study started. Its keywords are being fetched."),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(study_url(
            cx,
            &narrowed.id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
