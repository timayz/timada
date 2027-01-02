//! `/research/{study_id}/country`: the same study for another country. The
//! owner picks where, then says what that country searches, seed by seed
//! beside this study's: a word-for-word rendering is not what a country
//! types, so nothing is translated here and every word is the owner's to
//! check before anything is paid. The new study takes what was said of
//! this one's sale, its brands and its count of products at the supplier,
//! and keeps which of its seeds stands for which of this one's, so the two
//! countries are read side by side. When this study is linked to a shop,
//! the new one is linked to it too unless the owner unticks it: the shop
//! then goes by one study in each country. A form that is refused (a seed
//! too many, a name too long) is answered with the page as it was typed:
//! up to twenty seeds are not typed twice.
//!
//! Where the language differs and the platform has a writer, the owner may
//! have the seeds drafted (`super::seed_drafts`, #1208): one paid call to
//! the writer for the whole list, whose answer fills the form as a
//! machine's draft, each to be checked. Nothing is fetched on it.

use timada_research::{
    CountrySeed, CountryStudy, MAX_NAME_LEN, MAX_SEEDS, StudyState, studies_of_family,
};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{content::Form, error::see_other, href, page, query_params},
    view::{View, attributes, component, view},
};

use super::{require_owned, study_id, study_url};
use crate::app::research::new::{
    DEFAULT_OTHER_LANGUAGE, chosen_place, other_languages, place_options,
};
use crate::app::research::{error_code, research};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonVariant, button};
use crate::components::card::CARD;
use crate::components::field::{field, field_description, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::components::textarea::textarea;
use crate::config::Config;
use crate::db::Db;
use crate::keywords::Keywords;
use crate::research::format_usd;
use crate::ui::{LINK, Shell, describe_error, document, icons, notice, page_header};

/// The studies of the niche the page looks through for one already
/// searched in the place picked.
const FAMILY_READ: i64 = 100;

#[topcoat::router::query_params(error = bad_request)]
struct CountryQuery {
    /// `DE:de`, picked from the list.
    place: Option<String>,
    /// A country outside the list (`MQ`), and its language.
    other_country: Option<String>,
    other_language: Option<String>,
    error: Option<String>,
}

#[derive(serde::Serialize)]
struct CountryLink<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    other_country: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    other_language: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

/// The form for another country of a study: at the choice of the place, or
/// with `place` (`DE:de`) at the seeds of that place.
pub fn country_url(cx: &Cx, of_study: &str, place: Option<&str>, error: Option<&str>) -> String {
    href!(index, study_id: of_study.to_owned())
        .query(CountryLink {
            place,
            other_country: None,
            other_language: None,
            error,
        })
        .resolve(cx)
}

/// The shop the study is linked to, when its owner may still manage its
/// catalog: the one a study made for another country can be linked to as
/// well.
async fn own_shop(
    cx: &Cx,
    study: &timada_research::StudyState,
    user_id: &str,
) -> Result<Option<timada_tenancy::TenantState>> {
    let Some(tenant_id) = &study.shop else {
        return Ok(None);
    };
    Ok(crate::app::tenants::tenancy(cx)
        .load_tenant(tenant_id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .filter(|tenant| {
            !tenant.is_offline() && tenant.can(user_id, timada_tenancy::PERMISSION_PRODUCTS_MANAGE)
        }))
}

/// The VAT rate in a price in `country`, where the platform knows one: a
/// member of the European Union has its standard rate, and so has the
/// United Kingdom, whose VAT a seller from abroad owes on every parcel
/// worth 135 £ or less (#969). Elsewhere what the source said of its own
/// is kept, for the owner to correct.
pub(crate) fn vat_there(country: &str) -> Option<u32> {
    let country = country.to_ascii_uppercase();
    (timada_invoicing::tax::in_eu(&country) || country == timada_invoicing::tax::GREAT_BRITAIN)
        .then(|| timada_invoicing::tax::rate_bps(&country, ""))
}

/// What the form of the seeds posted, to show it again when it is refused.
#[derive(Debug, Default)]
pub struct Typed {
    name: String,
    /// What was typed beside each seed of this study, by that seed.
    seeds: Vec<(String, String)>,
    /// The seeds that country has of its own, as typed.
    more: String,
    /// The excluded words, when the form had the field.
    excluded: Option<String>,
    link: bool,
}

impl Typed {
    /// The form as it starts for `study` in `country`, with `seeds` a
    /// writer drafted in place of the empty inputs: nothing else was typed
    /// yet, so the name and the link are the ones the page starts with.
    pub fn drafted(study: &StudyState, country: &str, seeds: Vec<(String, String)>) -> Self {
        Self {
            name: starting_name(study, country),
            seeds,
            more: String::new(),
            excluded: None,
            link: true,
        }
    }
}

/// The name the form proposes for the study of `country`.
fn starting_name(study: &StudyState, country: &str) -> String {
    format!("{} · {country}", study.name)
        .chars()
        .take(MAX_NAME_LEN)
        .collect()
}

/// What the page says of the seeds a writer drafted, or of why it drafted
/// none, when it is shown in answer to that request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Draft {
    /// How many were drafted, and what the call cost (millionths of a US
    /// dollar).
    Made(usize, u64),
    /// Why none was.
    Not(String),
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let (study, user_id) = require_owned(cx).await?;
    let query = query_params::<CountryQuery>(cx)?;
    Ok(view! {
        country_page(
            study: &study,
            user_id: &user_id,
            asked_place: query.place.as_deref(),
            other_country: query.other_country.as_deref(),
            other_language: query.other_language.as_deref(),
            said_error: query.error.as_deref(),
        )
    })
}

/// The page: the choice of the place, or the seeds of the place picked.
/// `known` is a place the form's own answer already checked, and `typed`
/// what that form held, shown again in place of the starting values;
/// `draft` what became of a draft of the seeds just asked of the writer.
#[component]
pub(super) async fn country_page(
    cx: &Cx,
    study: &StudyState,
    user_id: &str,
    #[default] asked_place: Option<&str>,
    #[default] other_country: Option<&str>,
    #[default] other_language: Option<&str>,
    #[default] known: Option<&(String, String)>,
    #[default] said_error: Option<&str>,
    #[default] typed: Option<&Typed>,
    #[default] draft: Option<&Draft>,
) -> Result<impl View> {
    let keywords = context::<Keywords>(cx);
    let options = place_options(keywords).await;
    let elsewhere = match &options {
        Ok(_) => other_languages(keywords).await,
        Err(_) => Vec::new(),
    };
    let unavailable = options.as_ref().err().map(|code| describe_error(code));
    let here = format!("{}:{}", study.country, study.language);
    // The place the study is searched in already is not one to pick.
    let options: Vec<(String, String)> = options
        .unwrap_or_default()
        .into_iter()
        .filter(|option| option.value != here)
        .map(|option| (option.value, option.label))
        .collect();
    // The place picked, once the source said it covers it.
    let asked = asked_place.is_some() || other_country.is_some_and(|c| !c.trim().is_empty());
    let picked = if let Some(known) = known {
        Some(Ok(known.clone()))
    } else if asked && unavailable.is_none() {
        Some(
            chosen_place(
                keywords,
                asked_place.unwrap_or_default(),
                other_country.unwrap_or_default(),
                other_language.unwrap_or_default(),
            )
            .await,
        )
    } else {
        None
    };
    let (place, place_error) = match picked {
        Some(Ok((country, language))) if country == study.country && language == study.language => {
            (None, Some("study_same_place"))
        }
        Some(Ok(place)) => (Some(place), None),
        Some(Err(code)) => (None, Some(code)),
        None => (None, None),
    };
    let error = said_error.or(place_error);
    let back = study_url(cx, &study.id, None, None);
    let title = format!("{} · Another country", study.name);
    let subtitle = format!(
        "This study is searched in {} · {}. The same niche is studied again where you say, with what that country searches.",
        study.country, study.language
    );
    // The form of the seeds, for the place picked.
    let same_language = place
        .as_ref()
        .is_some_and(|(_, language)| *language == study.language);
    let seeds: Vec<(String, String)> = study
        .seeds
        .iter()
        .map(|seed| {
            let there = match typed {
                // As it was typed, an input left empty included.
                Some(typed) => typed
                    .seeds
                    .iter()
                    .find(|(from, _)| *from == seed.seed)
                    .map(|(_, there)| there.clone())
                    .unwrap_or_default(),
                None if same_language => seed.seed.clone(),
                None => String::new(),
            };
            (seed.seed.clone(), there)
        })
        .collect();
    let more = typed.map(|typed| typed.more.clone()).unwrap_or_default();
    let link_ticked = typed.is_none_or(|typed| typed.link);
    let (country, language) = place.clone().unwrap_or_default();
    let there = format!("{country} · {language}");
    let name: String = match typed {
        Some(typed) => typed.name.clone(),
        None => starting_name(study, &country),
    };
    // The writer drafts the seeds where the language differs: in the same
    // language each seed starts as this study's.
    let writer = context::<crate::writer::Writers>(cx);
    let draft_cost = writer
        .0
        .as_ref()
        .filter(|_| place.is_some() && !same_language && !study.seeds.is_empty())
        .map(|writer| {
            format!(
                "One paid call to the writer for the whole list, {} at the most, counted in the day's budget for text drafts. It fills the inputs below in place of what they hold. What it gives is a machine's draft of what a shopper there would type, not a dictionary's word: check each before you start the study. Nothing is fetched from the keyword source here.",
                crate::writer::format_usd(writer.most_usd_micros())
            )
        });
    let draft_said = draft.map(|draft| match draft {
        Draft::Made(count, cost) => (
            true,
            format!(
                "The writer drafted {count} of {} seeds for {} ({}). These are a machine's drafts: check each, correct what that country says otherwise, and empty the ones you would not search. Nothing was fetched.",
                study.seeds.len(),
                language_label(&language),
                crate::writer::format_usd(*cost)
            ),
        ),
        Draft::Not(reason) => (false, format!("No seed was drafted. {reason}")),
    });
    let draft_button = format!("Draft the seeds in {}", language_label(&language));
    let said = study.inputs_set_at.is_some();
    let excluded_here = study.inputs.excluded_words.join("\n");
    let excluded_there = match typed.and_then(|typed| typed.excluded.clone()) {
        Some(typed) => typed,
        None if same_language => excluded_here.clone(),
        None => String::new(),
    };
    let excluded_hint = if study.inputs.excluded_words.is_empty() {
        "The words that drop the keywords that hold them, in that country's language, one a line. This study excludes none.".to_owned()
    } else if same_language {
        "The words that drop the keywords that hold them, one a line: this study's, as the language is the same.".to_owned()
    } else {
        format!(
            "The words that drop the keywords that hold them, in that country's language, one a line. This study excludes: {}.",
            study.inputs.excluded_words.join(", ")
        )
    };
    let vat = vat_there(&country);
    let taken_over = match (said, vat) {
        (false, _) => "Nothing was said of this study's sale yet: the new study starts bare, and you say its sale on its page.".to_owned(),
        (true, Some(bps)) => format!(
            "The new study starts from what you said of this one: the sale's price and costs, the brands and the count of products at the supplier. The VAT in the price becomes that country's standard rate, {}.{:02} %. Sending a parcel there, the payment fee and the price itself may differ: correct them on the new study's page.",
            bps / 100,
            bps % 100
        ),
        (true, None) => "The new study starts from what you said of this one: the sale's price and costs, its VAT, the brands and the count of products at the supplier. The tax in a price there, sending a parcel and the border may differ: correct them on the new study's page.".to_owned(),
    };
    let config = &context::<Config>(cx).research;
    let cost = keywords.0.as_ref().map_or_else(String::new, |source| {
        let reused = match config.reuse_days {
            0 => String::new(),
            1 => ", unless it was fetched in the last day in that country and language: it is then answered from that fetch at no cost".to_owned(),
            days => format!(", unless it was fetched in the last {days} days in that country and language: it is then answered from that fetch at no cost"),
        };
        format!(
            "Nothing is paid until you start the study. Its keywords are then fetched at once: one paid call to the keyword source for each seed, {} at the most{reused}. The first results of its main keywords are searched there when you ask for them: another country has other first results. A study holds {MAX_SEEDS} seeds at the most.",
            format_usd(source.most_usd_micros()),
        )
    });
    // A study of the niche searched there already: said, and not refused.
    let already = match &place {
        Some((country, language)) => {
            studies_of_family(context::<Db>(cx), study.origin(), FAMILY_READ)
                .await
                .map_err(topcoat::Error::from_anyhow)?
                .into_iter()
                .find(|row| {
                    row.owner_id == user_id && row.country == *country && row.language == *language
                })
                .map(|row| (row.id, row.name))
        }
        None => None,
    };
    let shop_name = own_shop(cx, study, user_id)
        .await?
        .map(|tenant| tenant.name);
    let id = study.id.clone();
    // A form shown again as it was typed is not kept current: reading the
    // page again at its address would put the first step in its place,
    // and what was typed would be lost after all.
    let shell = match typed {
        Some(_) => Shell::page("research"),
        None => Shell::page("research").follows("research"),
    };
    Ok(view! {
        document(
            title: &title,
            shell: shell,
            page_header(
                title: "The same study for another country",
                subtitle: Some(&subtitle),
            )
            notice(error: error)
            <p class="mb-4 text-sm">
                <a class=(LINK) href=(&back)>"Back to " (&study.name)</a>
            </p>
            if let Some(unavailable) = unavailable {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" data-research-disabled="" },
                    icon(data: icons::WARNING)
                    alert_description((unavailable))
                )
            } else if place.is_none() {
                <form method="get" action=(href!(index, study_id: id.clone())) class=(topcoat::view::class!(CARD, "gap-4 px-6")) data-country-place="">
                    field(
                        field_label(attrs: attributes! { for="country-place" }, "Searched in")
                        select(
                            attrs: attributes! { id="country-place" name="place" required="" },
                            for (value, label) in &options {
                                <option value=(value)>(label)</option>
                            }
                        )
                    )
                    if !elsewhere.is_empty() {
                        <fieldset class="grid gap-4 rounded-md border p-4" data-other-place="">
                            <legend class="px-1 text-sm font-medium">"Or in a country the list does not have"</legend>
                            <p id="country-other-hint" class="text-sm text-muted-foreground">
                                "Its two letters, as MQ for Martinique. There the keyword source has search volumes and costs per click alone. Left empty, the study is searched in the place picked above."
                            </p>
                            field(
                                field_label(attrs: attributes! { for="country-other-country" }, "Country")
                                input(attrs: attributes! { id="country-other-country" name="other_country" maxlength="2" pattern="[A-Za-z]{2}" autocomplete="off" class="w-24 uppercase" aria-describedby="country-other-hint" placeholder="MQ" })
                            )
                            field(
                                field_label(attrs: attributes! { for="country-other-language" }, "Language")
                                select(
                                    attrs: attributes! { id="country-other-language" name="other_language" },
                                    for language in &elsewhere {
                                        <option value=(&language.code) selected=(language.code == DEFAULT_OTHER_LANGUAGE)>(&language.name)</option>
                                    }
                                )
                            )
                        </fieldset>
                    }
                    <p class="text-sm text-muted-foreground">"Nothing is paid here: the next step shows this study's seeds for you to say what that country searches."</p>
                    <div>
                        button(attrs: attributes! { type="submit" }, "Continue")
                    </div>
                </form>
            } else {
                if let Some((id, name)) = &already {
                    alert(
                        variant: AlertVariant::Info,
                        attrs: attributes! { class="mb-4" data-country-already=(id) },
                        icon(data: icons::INFO)
                        alert_description(
                            "This niche is studied there already: "
                            <a class="font-medium underline underline-offset-4" href=(href!(super::index, study_id: id.clone()))>(name)</a>
                            ". Starting another gives it a second study there."
                        )
                    )
                }
                if let Some((made, said)) = &draft_said {
                    alert(
                        variant: if *made { AlertVariant::Info } else { AlertVariant::Warning },
                        attrs: attributes! { class="mb-4" role="status" data-country-drafted=(if *made { "yes" } else { "no" }) },
                        icon(data: if *made { icons::INFO } else { icons::WARNING })
                        alert_description((said))
                    )
                }
                if let Some(cost) = &draft_cost {
                    <form method="post" action=(href!(super::seed_drafts::seed_drafts, study_id: id.clone())) class=(topcoat::view::class!(CARD, "mb-4 gap-3 px-6")) data-country-draft="">
                        <input type="hidden" name="country" value=(&country)>
                        <input type="hidden" name="language" value=(&language)>
                        <p id="country-draft-cost" class="text-sm whitespace-normal text-muted-foreground">(cost)</p>
                        <div>
                            button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" aria-describedby="country-draft-cost" }, (&draft_button))
                        </div>
                    </form>
                }
                <form method="post" action=(href!(start, study_id: id.clone())) class=(topcoat::view::class!(CARD, "gap-4 px-6")) data-country-seeds=(&there)>
                    <input type="hidden" name="country" value=(&country)>
                    <input type="hidden" name="language" value=(&language)>
                    <p class="text-sm" data-country-there="">
                        "Searched in " <strong>(&there)</strong> ". "
                        <a class=(LINK) href=(href!(index, study_id: id.clone()))>"Pick another place"</a>
                    </p>
                    field(
                        field_label(attrs: attributes! { for="country-name" }, "Name of the new study")
                        input(attrs: attributes! { id="country-name" name="name" required="" maxlength="80" value=(&name) })
                    )
                    <fieldset class="grid gap-3">
                        <legend class="text-sm font-medium">"What that country searches, seed by seed"</legend>
                        <p id="country-seeds-hint" class="text-sm text-muted-foreground">
                            if same_language {
                                "The language is the same, so each seed starts as this study's: change the ones that country says otherwise. One left empty is passed over."
                            } else {
                                "For each seed of this study, type what a shopper of that country would type for it: the word they search, which is not always the word a dictionary gives. One left empty is passed over."
                            }
                        </p>
                        for (at, (from, there)) in seeds.iter().enumerate() {
                            <div class="grid gap-1 sm:grid-cols-2 sm:items-center sm:gap-3" data-country-seed=(from)>
                                <label class="text-sm" for=(format!("country-seed-{at}"))>(from)</label>
                                <input type="hidden" name="from" value=(from)>
                                input(attrs: attributes! { id=(format!("country-seed-{at}")) name="seed" maxlength="80" value=(there) aria-describedby="country-seeds-hint" })
                            </div>
                        }
                    </fieldset>
                    field(
                        field_label(attrs: attributes! { for="country-more" }, "Seeds that country has of its own, one a line")
                        textarea(attrs: attributes! { id="country-more" name="more" rows="3" aria-describedby="country-more-hint" }, (&more))
                        field_description(attrs: attributes! { id="country-more-hint" }, "What is searched there and stands for no seed of this study.")
                    )
                    if said {
                        field(
                            field_label(attrs: attributes! { for="country-excluded" }, "Excluded words")
                            textarea(attrs: attributes! { id="country-excluded" name="excluded" rows="3" aria-describedby="country-excluded-hint" }, (&excluded_there))
                            field_description(attrs: attributes! { id="country-excluded-hint" }, (&excluded_hint))
                        )
                    }
                    if let Some(shop) = &shop_name {
                        <label class="flex items-start gap-2 text-sm">
                            <input type="checkbox" name="link" value="yes" checked=(link_ticked) class="mt-0.5 size-4" data-country-link="">
                            <span>"Link it to " (shop) ": the shop goes by the new study for " (&there) ", beside this one."</span>
                        </label>
                    }
                    <p class="text-sm whitespace-normal text-muted-foreground" data-country-taken-over="">(&taken_over)</p>
                    <p id="country-cost" class="text-sm whitespace-normal text-muted-foreground" data-country-cost="">(&cost)</p>
                    <div>
                        button(variant: ButtonVariant::Primary, attrs: attributes! { type="submit" aria-describedby="country-cost" }, "Start the study and fetch its keywords")
                    </div>
                </form>
            }
        )
    })
}

/// A language's name for a sentence, its code when it has none.
fn language_label(language: &str) -> &str {
    timada_core::languages::language_name(language).unwrap_or(language)
}

/// Starts the study for the country picked, from the seeds typed: each
/// input of the form follows the seed of this study it stands for
/// (`from`, then `seed`), and `more` lists the ones that country has of its
/// own. Its keywords are asked for at once, as the form says: the requests
/// are answered off the page (`crate::research`), each a paid call unless
/// a recent fetch answers it. A form that is refused is answered with the
/// page, what was typed in it.
#[page(POST)]
pub async fn start(cx: &Cx, Form(form): Form<Vec<(String, String)>>) -> Result<impl View> {
    let (study, user_id) = require_owned(cx).await?;
    let mut typed = Typed::default();
    let mut country = String::new();
    let mut language = String::new();
    let mut from: Option<String> = None;
    let mut seeds: Vec<CountrySeed> = Vec::new();
    for (field, value) in form {
        match field.as_str() {
            "name" => typed.name = value,
            "country" => country = value,
            "language" => language = value,
            "excluded" => typed.excluded = Some(value),
            "from" => from = Some(value),
            "link" => typed.link = true,
            "seed" => {
                let from = from.take();
                if let Some(from) = &from {
                    typed.seeds.push((from.clone(), value.clone()));
                }
                seeds.push(CountrySeed { seed: value, from });
            }
            "more" => {
                seeds.extend(value.lines().map(|seed| CountrySeed {
                    seed: seed.to_owned(),
                    from: None,
                }));
                typed.more = value;
            }
            _ => {}
        }
    }
    let (place, code) =
        match begin(cx, &study, &user_id, (country, language), seeds, &typed).await? {
            Begun::Go(url) => return Err(see_other(url).into()),
            Begun::Refused(place, code) => (place, code),
        };
    Ok(view! {
        country_page(
            study: &study,
            user_id: &user_id,
            known: Some(&place),
            said_error: Some(code),
            typed: Some(&typed),
        )
    })
}

/// What became of a form of seeds.
enum Begun {
    /// Where to go next: the new study, or the choice of a place again.
    Go(String),
    /// Refused for the place checked, with the code of why: the form is
    /// shown again as it was typed.
    Refused((String, String), &'static str),
}

/// Makes the study a form of seeds asks for, links it and asks for its
/// keywords.
async fn begin(
    cx: &Cx,
    study: &StudyState,
    user_id: &str,
    (country, language): (String, String),
    seeds: Vec<CountrySeed>,
    typed: &Typed,
) -> Result<Begun> {
    let keywords = context::<Keywords>(cx);
    let place = format!("{country}:{language}");
    // Only a place the source covers, as for a study started on its own:
    // one from the list, or else one it says it has keywords for. A place
    // that is none goes back to the choice of one.
    let chosen = if keywords.enabled() {
        match chosen_place(keywords, &place, "", "").await {
            Ok(place) => Ok(place),
            Err("invalid_study_place") => chosen_place(keywords, "", &country, &language).await,
            Err(code) => Err(code),
        }
    } else {
        Err("keywords_disabled")
    };
    let (country, language) = match chosen {
        Ok(place) => place,
        Err(code) => return Ok(Begun::Go(country_url(cx, &study.id, None, Some(code)))),
    };
    let input = CountryStudy {
        name: typed.name.clone(),
        vat_bps: vat_there(&country),
        country: country.clone(),
        language: language.clone(),
        seeds,
        excluded_words: typed
            .excluded
            .as_ref()
            .map(|words| words.lines().map(str::to_owned).collect()),
    };
    let studies = research(cx);
    let made = match studies.study_for_country(user_id, &study.id, input).await {
        Ok(made) => made,
        Err(err) if err.is_user_facing() => {
            return Ok(Begun::Refused((country, language), error_code(&err)));
        }
        Err(err) => return Err(err.into()),
    };
    // The shop of this study goes by the new one for its country. A link
    // that cannot be made leaves the study there: its page links it.
    if typed.link
        && let Some(tenant) = own_shop(cx, study, user_id).await?
    {
        match studies.link_own_study(user_id, &made.id, &tenant.id).await {
            Ok(()) => {}
            Err(err) if err.is_user_facing() => {
                tracing::info!(study = %made.id, error = %err, "the study made for another country was not linked to the shop");
            }
            Err(err) => return Err(err.into()),
        }
    }
    // The study exists whatever becomes of the request: its own page asks
    // again.
    Ok(Begun::Go(
        match studies.request_fetch(user_id, &made.id, None).await {
            Ok(_) => study_url(
                cx,
                &made.id,
                None,
                Some("Study started. Its keywords are being fetched."),
            ),
            Err(err) if err.is_user_facing() => {
                study_url(cx, &made.id, Some(error_code(&err)), None)
            }
            Err(err) => return Err(err.into()),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::vat_there;

    #[test]
    fn a_study_of_the_eu_or_the_united_kingdom_starts_with_the_standard_rate() {
        assert_eq!(vat_there("DE"), Some(1_900));
        assert_eq!(vat_there("fr"), Some(2_000));
        // Owed by a seller from abroad on every parcel worth 135 £ or less.
        assert_eq!(vat_there("GB"), Some(2_000));
        assert_eq!(vat_there("gb"), Some(2_000));
        // Elsewhere the platform knows none.
        assert_eq!(vat_there("US"), None);
        assert_eq!(vat_there("CH"), None);
    }
}
