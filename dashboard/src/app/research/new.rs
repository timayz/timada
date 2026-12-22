//! `/research/new`: any signed-in user starts a study and owns it. The form
//! offers the countries and languages the keyword source has every figure
//! for. Another country is typed by its two letters, with a language of
//! those the source takes there: the source is asked whether it has
//! anything for the two before the study is started, since a study in a
//! place it does not cover could never be fetched (#927).

use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, page, query_params, route,
    },
    view::{View, attributes, view},
};

use super::{error_code, research, study_id};
use crate::auth::require_user;
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::button;
use crate::components::card::CARD;
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::textarea::textarea;
use crate::keywords::{KeywordError, Keywords, Language, Place};
use crate::ui::{Shell, describe_error, document, icons, notice, page_header};

#[topcoat::router::query_params(error = bad_request)]
struct NewQuery {
    error: Option<String>,
}

#[derive(serde::Serialize)]
struct NewLink<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

pub fn new_study_url(cx: &Cx, error: Option<&str>) -> String {
    href!(new).query(NewLink { error }).resolve(cx)
}

/// The place a new study is searched in unless its owner picks another.
pub(crate) const DEFAULT_PLACE: &str = "FR:fr";

/// One choice of the form's list: a country in one of its languages.
pub(crate) struct PlaceOption {
    /// `FR:fr`, as the form posts it.
    pub value: String,
    /// `France · French`.
    pub label: String,
}

/// What the form offers, by country name; or the code of why it offers
/// nothing.
pub(crate) async fn place_options(
    keywords: &Keywords,
) -> std::result::Result<Vec<PlaceOption>, &'static str> {
    let places = places(keywords).await?;
    let mut options: Vec<PlaceOption> = places
        .iter()
        .flat_map(|place| {
            place.languages.iter().map(|language| PlaceOption {
                value: format!("{}:{}", place.country, language.code),
                label: format!("{} · {}", place.name, language.name),
            })
        })
        .collect();
    options.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(options)
}

/// The places the source covers; or the code of why none can be told.
async fn places(keywords: &Keywords) -> std::result::Result<Vec<Place>, &'static str> {
    let Some(source) = &keywords.0 else {
        return Err("keywords_disabled");
    };
    source.places().await.map_err(|err| {
        tracing::warn!(error = %err, "the keyword source's countries could not be read");
        "keyword_places_unavailable"
    })
}

/// The languages a country outside the list may be searched in; none when
/// they cannot be told, and the form then offers the list alone.
pub(crate) async fn other_languages(keywords: &Keywords) -> Vec<Language> {
    let Some(source) = &keywords.0 else {
        return Vec::new();
    };
    source.other_languages().await.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "the keyword source's other languages could not be read");
        Vec::new()
    })
}

/// The language picked for another country unless its owner picks one.
pub(crate) const DEFAULT_OTHER_LANGUAGE: &str = "fr";

#[page]
pub async fn new(cx: &Cx) -> Result<impl View> {
    require_user(cx).await?;
    let query = query_params::<NewQuery>(cx)?;
    let options = place_options(context::<Keywords>(cx)).await;
    let elsewhere = match &options {
        Ok(_) => other_languages(context::<Keywords>(cx)).await,
        Err(_) => Vec::new(),
    };
    let unavailable = options.as_ref().err().map(|code| describe_error(code));
    let options = options.unwrap_or_default();
    Ok(view! {
        document(
            title: "Start a study",
            shell: Shell::page("research"),
            page_header(
                title: "Start a study",
                subtitle: Some("Name the niche and give the keywords it starts from. Nothing is fetched yet: you ask for the keywords on the study's page."),
            )
            notice(error: query.error.as_deref())
            if let Some(unavailable) = unavailable {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" data-research-disabled="" },
                    icon(data: icons::WARNING)
                    alert_description((unavailable))
                )
            } else {
                <form method="post" action=(href!(create)) class=(topcoat::view::class!(CARD, "gap-4 px-6"))>
                    field(
                        field_label(attrs: attributes! { for="study-name" }, "Name")
                        input(attrs: attributes! { id="study-name" name="name" required="" maxlength="80" placeholder="Cat trees" })
                    )
                    field(
                        field_label(attrs: attributes! { for="study-seeds" }, "Seed keywords, one a line")
                        textarea(attrs: attributes! { id="study-seeds" name="seeds" required="" rows="4" aria-describedby="study-seeds-hint" placeholder="arbre à chat" })
                        <p id="study-seeds-hint" class="text-sm text-muted-foreground">
                            "What a shopper would type. Each seed is fetched with the keywords that contain its words, up to 1,000 of them; a study holds 20 seeds at most."
                        </p>
                    )
                    field(
                        field_label(attrs: attributes! { for="study-place" }, "Searched in")
                        select(
                            attrs: attributes! { id="study-place" name="place" required="" },
                            for option in &options {
                                <option value=(&option.value) selected=(option.value == DEFAULT_PLACE)>(&option.label)</option>
                            }
                        )
                    )
                    if !elsewhere.is_empty() {
                        <fieldset class="grid gap-4 rounded-md border p-4" data-other-place="">
                            <legend class="px-1 text-sm font-medium">"Or in a country the list does not have"</legend>
                            <p id="study-other-hint" class="text-sm text-muted-foreground">
                                "Its two letters, as MQ for Martinique. There the keyword source has search volumes and costs per click alone: difficulty and what the searcher is after are not checked, and a small market may be too small to judge. Left empty, the study is searched in the place picked above."
                            </p>
                            field(
                                field_label(attrs: attributes! { for="study-other-country" }, "Country")
                                input(attrs: attributes! { id="study-other-country" name="other_country" maxlength="2" pattern="[A-Za-z]{2}" autocomplete="off" class="w-24 uppercase" aria-describedby="study-other-hint" placeholder="MQ" })
                            )
                            field(
                                field_label(attrs: attributes! { for="study-other-language" }, "Language")
                                select(
                                    attrs: attributes! { id="study-other-language" name="other_language" },
                                    for language in &elsewhere {
                                        <option value=(&language.code) selected=(language.code == DEFAULT_OTHER_LANGUAGE)>(&language.name)</option>
                                    }
                                )
                            )
                        </fieldset>
                    }
                    <div>
                        button(attrs: attributes! { type="submit" }, "Start the study")
                    </div>
                </form>
            }
        )
    })
}

#[derive(serde::Deserialize)]
pub struct NewForm {
    name: String,
    seeds: String,
    /// `FR:fr`.
    place: String,
    /// A country outside the list (`MQ`); empty for the place above.
    #[serde(default)]
    other_country: String,
    #[serde(default)]
    other_language: String,
}

/// The country and language typed for a place outside the list, once the
/// source said it has keywords for them; or the code of why not.
async fn other_place(
    keywords: &Keywords,
    other_country: &str,
    other_language: &str,
) -> std::result::Result<(String, String), &'static str> {
    let Some(source) = &keywords.0 else {
        return Err("keywords_disabled");
    };
    let country =
        timada_research::normalize_country(other_country).map_err(|_| "unknown_study_country")?;
    let language =
        timada_research::normalize_language(other_language).map_err(|_| "unknown_study_country")?;
    match source.coverage(&country, &language).await {
        Ok(_) => Ok((country, language)),
        Err(KeywordError::Refused(reason)) => {
            tracing::info!(%country, %language, %reason, "no study started: the keyword source has nothing there");
            Err("unknown_study_country")
        }
        Err(err) => {
            tracing::warn!(error = %err, "the keyword source could not say what it has for a country");
            Err("keyword_places_unavailable")
        }
    }
}

/// The country and the language a form picked: `place` (`FR:fr`) from the
/// list, or with `other_country` a country outside it and one of the
/// languages the source takes there. Only a place the source covers: one
/// typed by hand could never be fetched. Or the code of why not.
pub(crate) async fn chosen_place(
    keywords: &Keywords,
    place: &str,
    other_country: &str,
    other_language: &str,
) -> std::result::Result<(String, String), &'static str> {
    if !other_country.trim().is_empty() {
        return other_place(keywords, other_country, other_language).await;
    }
    let places = places(keywords).await?;
    place
        .split_once(':')
        .filter(|(country, language)| {
            places.iter().any(|place| {
                place.country == *country && place.languages.iter().any(|l| l.code == *language)
            })
        })
        .map(|(country, language)| (country.to_owned(), language.to_owned()))
        .ok_or("invalid_study_place")
}

#[route(POST)]
pub async fn create(cx: &Cx, Form(form): Form<NewForm>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let (country, language) = match chosen_place(
        context::<Keywords>(cx),
        &form.place,
        &form.other_country,
        &form.other_language,
    )
    .await
    {
        Ok(place) => place,
        Err(code) => return Ok(see_other(new_study_url(cx, Some(code)))),
    };
    let input = timada_research::CreateStudy {
        name: form.name.clone(),
        seeds: form.seeds.lines().map(str::to_owned).collect(),
        country,
        language,
    };
    match research(cx).create_study(&user.id, input).await {
        Ok(study) => Ok(see_other(study_id::study_url(
            cx,
            &study.id,
            None,
            Some("Study started."),
        ))),
        Err(err) if err.is_user_facing() => {
            Ok(see_other(new_study_url(cx, Some(error_code(&err)))))
        }
        Err(err) => Err(err.into()),
    }
}
