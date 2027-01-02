//! `POST /research/{study_id}/seed_drafts`: the writer drafts what another
//! country searches for the seeds of a study (#1208), and the form of
//! that country is shown with its answer in the inputs, for the owner to
//! check each. One paid call to the writer, counted in the day's budget
//! for text drafts. Nothing is fetched from the keyword source and no
//! study is started: the owner starts it from the form as before.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context},
    router::{content::Form, error::see_other, page},
    view::{View, view},
};

use super::country::{Draft, Typed, country_page, country_url};
use super::require_owned;
use crate::app::research::new::chosen_place;
use crate::keywords::Keywords;
use crate::writer::drafts::NO_WRITER;
use crate::writer::{Spending, Writers};

#[derive(Deserialize)]
pub struct SeedDraftsForm {
    country: String,
    language: String,
}

#[page(POST)]
pub async fn seed_drafts(cx: &Cx, Form(form): Form<SeedDraftsForm>) -> Result<impl View> {
    let (study, user_id) = require_owned(cx).await?;
    // Only a place the source covers, as the form of the seeds checks it:
    // a draft for a place no study can be started in is paid for nothing.
    let keywords = context::<Keywords>(cx);
    let place = format!("{}:{}", form.country, form.language);
    let chosen = if keywords.enabled() {
        match chosen_place(keywords, &place, "", "").await {
            Ok(place) => Ok(place),
            Err("invalid_study_place") => {
                chosen_place(keywords, "", &form.country, &form.language).await
            }
            Err(code) => Err(code),
        }
    } else {
        Err("keywords_disabled")
    };
    let place = match chosen {
        Ok(place) if place.1 != study.language => place,
        // The same language: each seed starts as this study's already.
        Ok(place) => {
            let place = format!("{}:{}", place.0, place.1);
            return Err(see_other(country_url(cx, &study.id, Some(&place), None)).into());
        }
        Err(code) => return Err(see_other(country_url(cx, &study.id, None, Some(code))).into()),
    };
    let (seeds, draft) = match &context::<Writers>(cx).0 {
        None => (Vec::new(), Draft::Not(NO_WRITER.to_owned())),
        Some(writer) => {
            let drafted = crate::writer::seeds::draft(
                writer.as_ref(),
                context::<crate::cluster::Executor>(cx),
                *context::<Spending>(cx),
                &study,
                (&place.0, &place.1),
                crate::auth::now(),
            )
            .await
            .map_err(topcoat::Error::from_anyhow)?;
            match drafted {
                Ok(drafted) => {
                    let made = Draft::Made(drafted.seeds.len(), drafted.cost_usd_micros);
                    (drafted.seeds, made)
                }
                Err((reason, _)) => (Vec::new(), Draft::Not(reason)),
            }
        }
    };
    // Shown as a form that was typed, drafted or not: the page is then not
    // read again at this address, which only takes the request.
    let typed = Typed::drafted(&study, &place.0, seeds);
    Ok(view! {
        country_page(
            study: &study,
            user_id: &user_id,
            known: Some(&place),
            typed: Some(&typed),
            draft: Some(&draft),
        )
    })
}
