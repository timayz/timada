//! `/research/{study_id}/look?keyword=…`: what is searched around one
//! keyword of a study, looked at apart from its seeds. A keyword in the
//! study's list, or in another look's, opens one: a paid call as a seed's
//! fetch is, unless the keyword was fetched not long ago. The rows are read
//! beside the study's and the score reads none of them; the owner takes a
//! look into the study as a seed, with the rows it has, or forgets it.
//! Where the look's fetch stands is read from the study's stream, its rows
//! from the shared read model, a moment behind.

pub mod forget;
pub mod keep;
pub mod open;

use timada_core::page::{Cursor, PageFrom};
use timada_research::{
    FetchStatus, LookRecord, LookState, MAX_SEEDS, StudyState, keywords_of_look, normalize_seed,
};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{error::not_found, href, page, query_params},
    view::{View, attributes, component, view},
};

use super::{require_owned, study_id, study_url};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::pagination::{
    pagination, pagination_content, pagination_item, pagination_next, pagination_previous,
};
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::config::Config;
use crate::db::Db;
use crate::keywords::Keywords;
use crate::research::Spending;
use crate::ui::{
    LINK, Shell, Tone, document, empty_row, format_date, icons, notice, page_header, section_card,
};

/// The page shows this many keywords at once.
const PAGE_SIZE: i64 = 100;

#[topcoat::router::query_params(error = bad_request)]
struct LookQuery {
    /// The keyword looked around.
    keyword: String,
    /// The cursor of the row the page starts after (less searched keywords).
    after: Option<String>,
    /// The cursor of the row the page ends before (more searched keywords).
    before: Option<String>,
    error: Option<String>,
    message: Option<String>,
}

#[derive(serde::Serialize)]
struct LookLink<'a> {
    keyword: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
}

/// The page of the look at `keyword` on a study.
pub(crate) fn look_url(
    cx: &Cx,
    study_id: &str,
    keyword: &str,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(index, study_id: study_id.to_owned())
        .query(LookLink {
            keyword,
            after: None,
            before: None,
            error,
            message,
        })
        .resolve(cx)
}

/// The study's page at its looks.
pub(crate) fn looks_url(
    cx: &Cx,
    study_id: &str,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    format!("{}#looks", study_url(cx, study_id, error, message))
}

/// What a keyword's cell offers of the look around it.
pub(crate) enum Offer {
    /// Nothing: it is a seed of the study, the look being read, or too
    /// long to be searched around.
    Nothing,
    /// The study holds a look at it: its page, at no cost.
    Open(String),
    /// A click asks for one, a paid call.
    Ask,
}

impl Offer {
    /// What the cell of `keyword` offers on a page of `study`; `shown` is
    /// the look the page is of, and `enabled` whether a look can be
    /// fetched at all.
    pub(crate) fn of(
        cx: &Cx,
        study: &StudyState,
        keyword: &str,
        shown: Option<&str>,
        enabled: bool,
    ) -> Self {
        let Ok(named) = normalize_seed(keyword) else {
            return Self::Nothing;
        };
        if study.seed(&named).is_some() || shown == Some(named.as_str()) {
            Self::Nothing
        } else if study.look(&named).is_some() {
            Self::Open(look_url(cx, &study.id, &named, None, None))
        } else if enabled {
            Self::Ask
        } else {
            Self::Nothing
        }
    }
}

/// A keyword in a list, with the look around it: a link to the look the
/// study holds, or a button that asks for one. `from` is the look the list
/// is of, to come back to when the look is refused.
#[component]
pub async fn looked_keyword(
    cx: &Cx,
    study_id: &str,
    keyword: &str,
    offer: &Offer,
    #[default] from: Option<&str>,
) -> Result<impl View> {
    Ok(view! {
        if let Offer::Open(url) = offer {
            <a class=(LINK) href=(url) data-look-open=(keyword)>(keyword)</a>
        } else if matches!(offer, Offer::Ask) {
            <form method="post" action=(href!(open::open, study_id: study_id.to_owned())) class="inline">
                <input type="hidden" name="keyword" value=(keyword)>
                if let Some(from) = from {
                    <input type="hidden" name="from" value=(from)>
                }
                <button type="submit" class="cursor-pointer text-left font-medium text-primary underline-offset-4 hover:underline" data-look-ask=(keyword)>
                    (keyword)
                    <span class="sr-only">": look at what is searched around it"</span>
                </button>
            </form>
        } else {
            (keyword)
        }
    })
}

/// Where a look stands, as a page words it.
pub(crate) struct LookLine {
    pub keyword: String,
    pub url: String,
    /// `fetching`, `fetched`, `failed` or `stalled`: what a test reads.
    pub state: &'static str,
    pub label: &'static str,
    pub tone: Tone,
    pub keywords: u32,
    /// The day of the fetch its rows come from.
    pub fetched: Option<String>,
    pub error: Option<String>,
    /// What the button that fetches it again says; none while a fetch is
    /// on its way, or so recent that asking again would give it back.
    pub action: Option<&'static str>,
}

impl LookLine {
    /// `reuse_secs`: for how long a fetch answers a new one of its
    /// keyword.
    pub(crate) fn of(cx: &Cx, study_id: &str, look: &LookState, now: u64, reuse_secs: u64) -> Self {
        let fresh = look
            .fetched_at
            .is_some_and(|at| now.saturating_sub(at) < reuse_secs);
        let (state, label, tone, action) = if look.is_fetching(now) {
            ("fetching", "Fetching…", Tone::Info, None)
        } else {
            match look.status {
                FetchStatus::Fetched => (
                    "fetched",
                    "Fetched",
                    Tone::Success,
                    (!fresh).then_some("Fetch again"),
                ),
                FetchStatus::Failed => ("failed", "Failed", Tone::Danger, Some("Try again")),
                // Asked for long ago and never answered: the node that took
                // it on stopped.
                _ => ("stalled", "No answer", Tone::Warning, Some("Try again")),
            }
        };
        Self {
            keyword: look.keyword.clone(),
            url: look_url(cx, study_id, &look.keyword, None, None),
            state,
            label,
            tone,
            keywords: look.keywords,
            fetched: look.fetched_at.map(format_date),
            error: look.last_error.clone(),
            action,
        }
    }
}

/// A figure the source may have nothing for: never shown as a zero.
fn figure(value: Option<i64>) -> String {
    value.map_or_else(|| "–".to_owned(), |value| value.to_string())
}

/// One keyword of the look, as the page words it.
struct Row {
    keyword: String,
    offer: Offer,
    volume: String,
    difficulty: String,
    cpc: String,
    intent: String,
}

impl Row {
    fn of(cx: &Cx, study: &StudyState, look: &str, row: &LookRecord, enabled: bool) -> Self {
        Self {
            offer: Offer::of(cx, study, &row.keyword, Some(look), enabled),
            keyword: row.keyword.clone(),
            volume: figure(row.volume),
            difficulty: figure(row.difficulty),
            cpc: row.cpc_usd_cents.map_or_else(
                || "–".to_owned(),
                |cents| format!("${}", timada_core::format_amount(cents as u64)),
            ),
            intent: row.intent.clone().unwrap_or_else(|| "–".to_owned()),
        }
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let (study, _) = require_owned(cx).await?;
    let query = query_params::<LookQuery>(cx)?;
    let Some(look) = normalize_seed(&query.keyword)
        .ok()
        .and_then(|keyword| study.look(&keyword).cloned())
    else {
        return Err(not_found().into());
    };
    let now = crate::auth::now();
    let enabled = context::<Keywords>(cx).enabled();
    let spending = Spending::new(&context::<Config>(cx).research);
    let line = LookLine::of(cx, &study.id, &look, now, spending.reuse_secs);
    let after = query.after.as_deref().and_then(Cursor::parse);
    let before = query.before.as_deref().and_then(Cursor::parse);
    let listed = keywords_of_look(
        context::<Db>(cx),
        &study.id,
        &look.keyword,
        PageFrom::of(after.as_ref(), before.as_ref()),
        PAGE_SIZE,
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    let id = study.id.clone();
    let page_link = |after: Option<&str>, before: Option<&str>| {
        href!(index, study_id: id.clone())
            .query(LookLink {
                keyword: &look.keyword,
                after,
                before,
                error: None,
                message: None,
            })
            .resolve(cx)
    };
    let more_searched = listed
        .newer
        .as_ref()
        .map(|cursor| page_link(None, Some(&cursor.param())));
    let less_searched = listed
        .older
        .as_ref()
        .map(|cursor| page_link(Some(&cursor.param()), None));
    let paged = more_searched.is_some() || less_searched.is_some();
    let rows: Vec<Row> = listed
        .rows
        .iter()
        .map(|row| Row::of(cx, &study, &look.keyword, row, enabled))
        .collect();
    let fetched = look.status == FetchStatus::Fetched;
    let can_keep = fetched && study.seeds.len() < MAX_SEEDS;
    let keywords_title = match look.keywords {
        1 => "1 keyword".to_owned(),
        n => format!("{n} keywords"),
    };
    let empty = if line.state == "fetching" {
        "The keywords are on their way."
    } else if fetched && look.keywords > 0 {
        // The read model is a moment behind the study.
        "The keywords are being listed."
    } else {
        "No keyword around this one."
    };
    let title = format!("{} · {} · Research", look.keyword, study.name);
    let subtitle = format!(
        "What is searched around this keyword in {} · {}, looked at for {}. None of it counts in the study's score.",
        study.country, study.language, study.name
    );
    let open_url = href!(open::open, study_id: id.clone()).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::page("research").follows("research"),
            page_header(
                title: &look.keyword,
                subtitle: Some(&subtitle),
                h1_attrs: attributes! { data-look=(&look.keyword) data-look-status=(line.state) },
                <a class=(LINK) href=(study_url(cx, &id, None, None)) data-back-to-study="">"Back to " (&study.name)</a>
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())
            if line.state == "fetching" {
                alert(
                    variant: AlertVariant::Info,
                    attrs: attributes! { class="mb-4" data-look-fetching="" },
                    icon(data: icons::INFO)
                    alert_description("The keywords are being fetched, which takes a few seconds.")
                )
            }
            if let Some(error) = &line.error {
                alert(
                    variant: AlertVariant::Warning,
                    attrs: attributes! { role="alert" class="mb-4" data-look-error="" },
                    icon(data: icons::WARNING)
                    alert_description((error))
                )
            }

            section_card(
                title: Some(&keywords_title),
                description: Some("As the last fetch of the look gave them, the most searched first. A keyword opens a look of its own: one paid call to the keyword source, unless it was fetched not long ago. The cost per click is the source's, in US dollars."),
                attrs: attributes! { id="keywords" data-look-keywords=(look.keywords) },
                table(
                    table_header(
                        table_row(
                            table_head("Keyword")
                            table_head("Searches a month")
                            table_head("Difficulty")
                            table_head("Cost per click")
                            table_head("Intent")
                        )
                    )
                    table_body(
                        if rows.is_empty() {
                            empty_row(colspan: 5, text: empty)
                        }
                        for row in &rows {
                            table_row(
                                attrs: attributes! { data-keyword=(&row.keyword) },
                                table_cell(attrs: attributes! { class="font-medium" },
                                    looked_keyword(study_id: &id, keyword: &row.keyword, offer: &row.offer, from: Some(&look.keyword))
                                )
                                table_cell(attrs: attributes! { class="tabular-nums" data-volume="" }, (&row.volume))
                                table_cell(attrs: attributes! { class="tabular-nums" data-difficulty="" }, (&row.difficulty))
                                table_cell(attrs: attributes! { class="tabular-nums" data-cpc="" }, (&row.cpc))
                                table_cell(attrs: attributes! { data-intent="" }, (&row.intent))
                            )
                        }
                    )
                )
                if paged {
                    pagination(
                        attrs: attributes! { class="mt-4" },
                        pagination_content(
                            if let Some(more_searched) = more_searched {
                                pagination_item(pagination_previous(label: "More searched", attrs: attributes! { href=(more_searched) rel="prev" }))
                            }
                            if let Some(less_searched) = less_searched {
                                pagination_item(pagination_next(label: "Less searched", attrs: attributes! { href=(less_searched) rel="next" }))
                            }
                        )
                    )
                }
            )

            section_card(
                title: Some("The look"),
                description: Some("Taking it into the study makes the keyword a seed with the keywords listed here: nothing is fetched or paid, and the study is scored again with them."),
                <div class="flex flex-wrap items-center gap-2">
                    if can_keep {
                        <form method="post" action=(href!(keep::keep, study_id: id.clone()))>
                            <input type="hidden" name="keyword" value=(&look.keyword)>
                            button(attrs: attributes! { type="submit" data-look-keep="" }, "Add to the study as a seed")
                        </form>
                    }
                    if let Some(action) = line.action.filter(|_| enabled) {
                        <form method="post" action=(&open_url)>
                            <input type="hidden" name="keyword" value=(&look.keyword)>
                            <input type="hidden" name="again" value="yes">
                            button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" data-look-again="" }, (action))
                        </form>
                    }
                    <form method="post" action=(href!(forget::forget, study_id: id.clone()))>
                        <input type="hidden" name="keyword" value=(&look.keyword)>
                        button(variant: ButtonVariant::Outline, size: ButtonSize::Md, attrs: attributes! { type="submit" data-look-forget="" }, "Forget this look")
                    </form>
                </div>
                if let Some(day) = &line.fetched {
                    <p class="mt-3 text-sm text-muted-foreground">"Fetched on " <time datetime=(day)>(day)</time> "."</p>
                }
            )
        )
    })
}
