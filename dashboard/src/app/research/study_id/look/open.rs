use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::look_url;
use crate::app::research::study_id::{list_url, require_owned};
use crate::app::research::{error_code, research};
use crate::keywords::Keywords;

/// A keyword's cell asks for the look around it.
#[derive(serde::Deserialize)]
pub struct OpenForm {
    keyword: String,
    /// The look whose list the keyword was in, to come back to.
    #[serde(default)]
    from: Option<String>,
    /// Set to fetch a look the study already holds again.
    #[serde(default)]
    again: Option<String>,
}

/// Opens the look around a keyword. The request is recorded here and
/// answered off the page (`crate::research`), as a seed's fetch is: the
/// look's page shows it on its way, then its rows or why there are none. A
/// look the study already holds is only gone to, at no cost.
#[route(POST)]
pub async fn open(cx: &Cx, Form(form): Form<OpenForm>) -> Result<SeeOther> {
    let (study, user_id) = require_owned(cx).await?;
    let back = |error: &str| {
        Ok(see_other(match form.from.as_deref() {
            Some(from) => look_url(cx, &study.id, from, Some(error), None),
            None => list_url(cx, &study.id, None, Some(error), None),
        }))
    };
    if !context::<Keywords>(cx).enabled() {
        return back("keywords_disabled");
    }
    match research(cx)
        .request_look(&user_id, &study.id, &form.keyword, form.again.is_some())
        .await
    {
        Ok(keyword) => Ok(see_other(look_url(cx, &study.id, &keyword, None, None))),
        Err(err) if err.is_user_facing() => back(error_code(&err)),
        Err(err) => Err(err.into()),
    }
}
