//! `/t/{slug}/proposals`: the changes prepared for the shop that wait for a
//! person, for members with `proposals:prepare` or `proposals:approve`.
//! Those with `proposals:approve` say yes or no, to one after reading it
//! (and editing what it would write) or to several at once from the list;
//! a change to the catalog also asks for `products:manage`, as typing it
//! would. The list is grouped by what prepared the changes, and a second
//! tab keeps what was answered, and by whom. The proposals one call
//! prepared together (a batch) are also read and answered together, their
//! reason said once (`?batch=`). One that is marked (a price that loses
//! money) is never approved along with every other shown: it is ticked, or
//! opened.
//!
//! The lists come from the shared read model (a moment behind); a member
//! about to answer reads the proposal from its stream. Approving records
//! the yes: the change itself is made a moment later
//! ([`crate::proposals::apply`]).

pub mod answer;
pub mod new;
pub mod proposal_id;

use std::collections::HashMap;

use timada_core::page::{Cursor, PageFrom};
use timada_proposals::aggregator::Change;
use timada_proposals::{
    BatchRow, KIND_CATEGORY, KIND_PRODUCT, ProposalRow, ProposalState, ProposalStatus,
    answered_proposals, waiting_batches, waiting_in_batch, waiting_proposals, waiting_sources,
};
use timada_tenancy::{PERMISSION_PROPOSALS_APPROVE, PERMISSION_PROPOSALS_PREPARE};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{error::forbidden, href, page, query_params},
    view::{View, attributes, component, view},
};

use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::auth::now;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::checkbox::checkbox;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::proposals::{Proposals, Refusal, field_label, kind_label, permissions_of, source_label};
use crate::ui::{
    LINK, PageTab, Shell, Tone, cursor_pager, document, empty_row, format_time, notice,
    page_header, page_tabs, section_card, status_badge,
};

const PAGE_SIZE: i64 = 50;
/// How many batches the list names.
const BATCHES: i64 = 20;
/// The `view` of the tab of what was answered.
const HISTORY: &str = "history";
/// How much of a value a list shows.
const EXCERPT_LEN: usize = 160;

/// What the checkbox of a row is named after: followed by the proposal's
/// id.
pub const PICK_PREFIX: &str = "pick:";
/// What the hidden field of a row is named after, so a button can answer
/// every row shown: followed by the proposal's id.
pub const SHOWN_PREFIX: &str = "shown:";

#[topcoat::router::query_params(error = bad_request)]
struct ProposalsQuery {
    /// `history` for what was answered; what waits otherwise.
    view: Option<String>,
    /// The batch to read alone: what of it still waits.
    batch: Option<String>,
    /// The cursor of the row the page starts after (older ones).
    after: Option<String>,
    /// The cursor of the row the page ends before (newer ones).
    before: Option<String>,
    error: Option<String>,
    message: Option<String>,
}

#[derive(serde::Serialize)]
struct ProposalsLink<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    view: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<&'a str>,
}

/// The list of what waits, with a flash error code or message.
pub fn proposals_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

#[derive(serde::Serialize)]
struct BatchLink<'a> {
    batch: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
}

/// What still waits of the batch `batch_id`, with a flash error code or
/// message.
pub fn batch_url(
    cx: &Cx,
    slug: &str,
    batch_id: &str,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(index, slug: slug.to_owned())
        .query(BatchLink {
            batch: batch_id,
            error,
            message,
        })
        .resolve(cx)
}

/// The proposals gateway in the tenant's streams (403 while suspended).
pub fn gateway(access: &TenantAccess) -> Result<Proposals> {
    Ok(Proposals::new(
        access.executor()?.clone(),
        access.tenant_id(),
    ))
}

/// What a member may do with the shop's proposals.
pub struct Rights {
    pub prepare: bool,
    pub approve: bool,
}

/// The tenant, for a member who prepares proposals or answers them: 403
/// for anyone else.
pub async fn require_reader(cx: &Cx) -> Result<(TenantAccess, Rights)> {
    let access = require_tenant(cx).await?;
    let rights = Rights {
        prepare: access.can(cx, PERMISSION_PROPOSALS_PREPARE).await?,
        approve: access.can(cx, PERMISSION_PROPOSALS_APPROVE).await?,
    };
    if !rights.prepare && !rights.approve {
        return Err(forbidden().into());
    }
    Ok((access, rights))
}

/// The word for where a proposal stands, and its colour.
pub fn status_of(status: ProposalStatus, expired: bool) -> (&'static str, Tone) {
    match status {
        ProposalStatus::Waiting if expired => ("Expired", Tone::Neutral),
        ProposalStatus::Waiting => ("Waiting", Tone::Warning),
        ProposalStatus::Approved => ("Approved", Tone::Info),
        ProposalStatus::Applied => ("Applied", Tone::Success),
        ProposalStatus::Refused => ("Refused", Tone::Neutral),
        ProposalStatus::Withdrawn => ("Withdrawn", Tone::Neutral),
        ProposalStatus::OutOfDate => ("Out of date", Tone::Danger),
        ProposalStatus::Failed => ("Not applied", Tone::Danger),
    }
}

/// What ended a proposal, in a sentence; empty while it waits.
pub fn outcome_of(status: ProposalStatus, note: &str) -> String {
    match status {
        ProposalStatus::OutOfDate => match note.split_once(": ") {
            Some((field, found)) => format!(
                "{} was changed meanwhile, to: {}",
                field_label(field),
                if found.is_empty() { "(empty)" } else { found }
            ),
            None => "Its subject was changed meanwhile.".to_owned(),
        },
        _ => note.to_owned(),
    }
}

/// The names of the members `ids` name, by id. An id that is no member's
/// (a rule, an agent) is shown as it is.
pub async fn names(cx: &Cx, ids: Vec<String>) -> Result<HashMap<String, String>> {
    let users = timada_identity::users_by_ids(context::<Db>(cx), &ids)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    Ok(users
        .into_iter()
        .map(|user| (user.id, user.label))
        .collect())
}

/// `id` as a name of `names`, or as it is.
pub fn name_of(names: &HashMap<String, String>, id: &str) -> String {
    names.get(id).cloned().unwrap_or_else(|| id.to_owned())
}

/// Where a proposal's subject is edited, when it has a page.
pub fn subject_url(cx: &Cx, slug: &str, kind: &str, subject_id: &str) -> Option<String> {
    use super::{categories::category_id, products::product_id};
    if subject_id.is_empty() {
        return None;
    }
    // A translation is edited on the thing's translations page.
    if let Some((thing_id, _)) =
        timada_proposals::translated(subject_id).filter(|_| crate::translating::is_kind(kind))
    {
        let (slug, id) = (slug.to_owned(), thing_id.to_owned());
        return Some(match kind {
            timada_proposals::KIND_PRODUCT_TRANSLATION => format!(
                "{}?tab=translations",
                href!(product_id::index, slug: slug, product_id::product_id: id).resolve(cx)
            ),
            timada_proposals::KIND_CATEGORY_TRANSLATION => {
                href!(category_id::translations::index, slug: slug, category_id::category_id: id)
                    .resolve(cx)
            }
            timada_proposals::KIND_PAGE_TRANSLATION => {
                use super::pages::page_id;
                href!(page_id::translations::index, slug: slug, page_id::page_id: id).resolve(cx)
            }
            _ => {
                use super::articles::article_id;
                href!(article_id::translations::index, slug: slug, article_id::article_id: id)
                    .resolve(cx)
            }
        });
    }
    match kind {
        // Named on the shipping page, a language at a time.
        timada_proposals::KIND_SHIPPING_NAMES => {
            Some(href!(super::shipping::index, slug: slug.to_owned()).resolve(cx))
        }
        timada_proposals::KIND_WORDS => None,
        // The campaigns of its country.
        timada_proposals::KIND_ADS_CAMPAIGN | timada_proposals::KIND_ADS_ADDRESS => {
            let country = timada_google::campaign_of_subject(subject_id)
                .map_or("", |(_, country)| country);
            Some(super::ads::campaigns::campaigns_url(
                cx, slug, country, None, None,
            ))
        }
        KIND_PRODUCT => Some(
            href!(product_id::index, slug: slug.to_owned(), product_id::product_id: subject_id.to_owned())
                .resolve(cx),
        ),
        // The item's own page at the supplier.
        timada_proposals::KIND_IMPORT => Some(format!(
            "https://www.aliexpress.com/item/{subject_id}.html"
        )),
        // The order's own page, where its replacements are offered.
        timada_proposals::KIND_ORDER_REPLACEMENT => {
            let (order_id, _) = crate::replacements::proposed::goods_of(subject_id)?;
            Some(super::orders::order_id::order_url(
                cx, slug, order_id, None, None,
            ))
        }
        timada_proposals::KIND_NEW_OFFER | timada_proposals::KIND_OFFER => {
            Some(href!(super::offers::index, slug: slug.to_owned()).resolve(cx))
        }
        timada_proposals::KIND_NEW_DISCOUNT | timada_proposals::KIND_DISCOUNT => {
            Some(href!(super::discounts::index, slug: slug.to_owned()).resolve(cx))
        }
        // The Markets page, and the product's prices by country.
        timada_proposals::KIND_MARKET => {
            Some(href!(super::markets::index, slug: slug.to_owned()).resolve(cx))
        }
        timada_proposals::KIND_COUNTRY_COSTS => {
            Some(href!(super::costs::index, slug: slug.to_owned()).resolve(cx))
        }
        timada_proposals::KIND_CRAWLERS => {
            Some(href!(super::crawlers::index, slug: slug.to_owned()).resolve(cx))
        }
        timada_proposals::KIND_LANGUAGE => {
            Some(href!(super::languages::index, slug: slug.to_owned()).resolve(cx))
        }
        timada_proposals::KIND_COUNTRY_PRICE => {
            let (product, _) = crate::market_proposals::priced_in(subject_id)?;
            Some(format!(
                "{}?tab=countries",
                href!(product_id::index, slug: slug.to_owned(), product_id::product_id: product.to_owned())
                    .resolve(cx)
            ))
        }
        KIND_CATEGORY | timada_proposals::KIND_NEW_CATEGORY => Some(
            href!(category_id::index, slug: slug.to_owned(), category_id::category_id: subject_id.to_owned())
                .resolve(cx),
        ),
        _ => None,
    }
}

/// How answering one proposal went.
pub enum Answered {
    Done,
    /// Its subject changed since it was prepared: ended, not applied.
    OutOfDate,
    /// Left as it was, with the code of why.
    Left(&'static str),
    /// Left as it was: the shop would not take a value, and says why in
    /// a sentence of its own.
    Refused(String),
}

/// Approves `proposal` for the member, with the values they changed. A
/// change the member may not make themselves is left alone.
pub async fn approve_one(
    cx: &Cx,
    access: &TenantAccess,
    proposal: &ProposalState,
    edits: Vec<(String, String)>,
) -> Result<Answered> {
    let Some((_, manage)) = permissions_of(&proposal.kind) else {
        return Ok(Answered::Left("proposal_no_applier"));
    };
    if !access.can(cx, manage).await? {
        return Ok(Answered::Left("not_allowed"));
    }
    let approved = crate::proposals::approve(
        access.executor()?,
        access.tenant_id(),
        &access.user_id,
        proposal,
        edits,
        now(),
    )
    .await;
    match approved {
        Ok(()) => Ok(Answered::Done),
        Err(Refusal::OutOfDate) => Ok(Answered::OutOfDate),
        Err(Refusal::Setup(why)) => Ok(Answered::Refused(why)),
        Err(refusal) => match refusal.code() {
            Some(code) => Ok(Answered::Left(code)),
            None => Err(topcoat::Error::from_anyhow(refusal.into())),
        },
    }
}

/// Refuses the proposal `proposal_id` for the member.
pub async fn refuse_one(
    access: &TenantAccess,
    proposal_id: &str,
    reason: &str,
) -> Result<Answered> {
    match gateway(access)?
        .refuse(&access.user_id, proposal_id, reason)
        .await
    {
        Ok(()) => Ok(Answered::Done),
        Err(err) => match err.code() {
            Some(code) => Ok(Answered::Left(code)),
            None => Err(topcoat::Error::from_anyhow(err.into())),
        },
    }
}

/// Whether a fact is a picture a page may show: the one an import's
/// proposal says, at a secure address.
pub fn is_picture(label: &str, value: &str) -> bool {
    label == crate::aliexpress::proposed::FACT_PICTURE && value.starts_with("https://")
}

/// The start of a value, for a list.
fn excerpt(value: &str) -> String {
    if value.chars().count() <= EXCERPT_LEN {
        return value.to_owned();
    }
    let cut: String = value.chars().take(EXCERPT_LEN).collect();
    format!("{}…", cut.trim_end())
}

/// One field of a proposal, as a list shows it.
pub struct ChangeLine {
    pub field: String,
    pub label: String,
    pub before: String,
    pub after: String,
}

impl ChangeLine {
    pub fn of(change: &Change, whole: bool) -> Self {
        let show = |value: &str| {
            if whole {
                value.to_owned()
            } else {
                excerpt(value)
            }
        };
        Self {
            field: change.field.clone(),
            label: field_label(&change.field),
            before: show(&change.before),
            after: show(&change.after),
        }
    }
}

/// What a proposal would change: each field, what it holds and what it
/// would take.
#[component]
pub async fn change_list(cx: &Cx, changes: &[ChangeLine]) -> Result<impl View> {
    Ok(view! {
        <dl class="grid gap-2 text-sm">
            for change in changes {
                <div data-proposal-change=(&change.field)>
                    <dt class="font-medium">(&change.label)</dt>
                    <dd class="whitespace-pre-line">
                        if change.before.is_empty() {
                            <span class="text-muted-foreground">"(empty)"</span>
                        } else {
                            <del class="text-muted-foreground" data-proposal-before="">(&change.before)</del>
                        }
                        <span aria-hidden="true">" → "</span>
                        <span class="sr-only">" becomes "</span>
                        if change.after.is_empty() {
                            <span class="text-muted-foreground">"(empty)"</span>
                        } else {
                            <ins class="font-medium no-underline" data-proposal-after="">(&change.after)</ins>
                        }
                    </dd>
                </div>
            }
        </dl>
    })
}

/// A row of either list.
struct Row {
    id: String,
    href: String,
    kind: &'static str,
    subject: String,
    changes: Vec<ChangeLine>,
    reason: String,
    prepared_by: String,
    at: i64,
    valid_until: i64,
    status: &'static str,
    status_key: &'static str,
    tone: Tone,
    expired: bool,
    /// Who answered and what came of it, for the history.
    outcome: String,
    /// What a person should see before approving it.
    warnings: Vec<String>,
    /// What it says beside its changes: a label, its value.
    facts: Vec<(String, String)>,
    /// Where the batch it was prepared in is read, when it was in one.
    batch: Option<String>,
}

/// A batch that holds something waiting, as the list names it.
struct Batch {
    id: String,
    href: String,
    waiting: i64,
    source: String,
    reason: String,
    prepared_by: String,
    at: i64,
}

fn batch_of(cx: &Cx, slug: &str, row: &BatchRow, names: &HashMap<String, String>) -> Batch {
    Batch {
        id: row.batch_id.clone(),
        href: batch_url(cx, slug, &row.batch_id, None, None),
        waiting: row.waiting,
        source: source_label(&row.source),
        reason: row.reason.clone(),
        prepared_by: name_of(names, &row.prepared_by),
        at: row.prepared_at,
    }
}

/// The rows of what waits that one thing prepared.
struct Group {
    source: String,
    label: String,
    /// How many of its proposals wait, on every page.
    waiting: u64,
    rows: Vec<Row>,
}

fn row_of(cx: &Cx, slug: &str, row: &ProposalRow, names: &HashMap<String, String>) -> Row {
    let status = row.status();
    let expired = row.is_expired(now());
    let (label, tone) = status_of(status, expired);
    let outcome = outcome_of(status, &row.note);
    let outcome = match (row.answered_by.is_empty(), outcome.is_empty()) {
        (true, _) => outcome,
        (false, true) => format!("By {}", name_of(names, &row.answered_by)),
        (false, false) => format!("By {}. {outcome}", name_of(names, &row.answered_by)),
    };
    Row {
        id: row.id.clone(),
        href: href!(proposal_id::index, slug: slug.to_owned(), proposal_id::proposal_id: row.id.clone())
            .resolve(cx),
        kind: kind_label(&row.kind),
        subject: row.subject_name.clone(),
        changes: row
            .changes
            .0
            .iter()
            .map(|change| ChangeLine::of(change, false))
            .collect(),
        reason: excerpt(&row.reason),
        prepared_by: name_of(names, &row.prepared_by),
        at: row.listed_at,
        valid_until: row.valid_until,
        status: label,
        status_key: if expired { "expired" } else { status.as_str() },
        tone,
        expired,
        outcome,
        warnings: row.warnings.0.clone(),
        facts: row
            .facts
            .0
            .iter()
            .map(|fact| (fact.label.clone(), fact.value.clone()))
            .collect(),
        batch: (!row.batch_id.is_empty()).then(|| batch_url(cx, slug, &row.batch_id, None, None)),
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let (access, rights) = require_reader(cx).await?;
    let query = query_params::<ProposalsQuery>(cx)?;
    let history = query.view.as_deref() == Some(HISTORY);
    let nav = TenantNav::of(cx, &access).await?;
    let TenantAccess { tenant, .. } = access;
    let db = context::<Db>(cx);
    let after = query.after.as_deref().and_then(Cursor::parse);
    let before = query.before.as_deref().and_then(Cursor::parse);
    let from = PageFrom::of(after.as_ref(), before.as_ref());
    // One batch alone: what of it still waits, whole.
    let batch_id = query
        .batch
        .as_deref()
        .filter(|id| !id.is_empty() && !history);
    let listed = if let Some(batch_id) = batch_id {
        waiting_in_batch(db, &tenant.id, batch_id)
            .await
            .map(|rows| timada_core::page::Page {
                rows,
                newer: None,
                older: None,
            })
    } else if history {
        answered_proposals(db, &tenant.id, from, PAGE_SIZE).await
    } else {
        waiting_proposals(db, &tenant.id, from, PAGE_SIZE).await
    }
    .map_err(topcoat::Error::from_anyhow)?;
    let batch_rows = if history || batch_id.is_some() {
        Vec::new()
    } else {
        waiting_batches(db, &tenant.id, BATCHES)
            .await
            .map_err(topcoat::Error::from_anyhow)?
    };
    let sources = waiting_sources(db, &tenant.id)
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let waiting: u64 = sources.iter().map(|(_, count)| count).sum();
    let names = names(
        cx,
        listed
            .rows
            .iter()
            .flat_map(|row| [row.prepared_by.clone(), row.answered_by.clone()])
            .chain(batch_rows.iter().map(|batch| batch.prepared_by.clone()))
            .filter(|id| !id.is_empty())
            .collect(),
    )
    .await?;
    let slug = tenant.slug.clone();
    let batches: Vec<Batch> = batch_rows
        .iter()
        .map(|row| batch_of(cx, &slug, row, &names))
        .collect();
    // What the batch read alone says once for all its rows.
    let reading = batch_id.map(|id| {
        let first = listed.rows.first();
        (
            id.to_owned(),
            first.map(|row| row.reason.clone()).unwrap_or_default(),
            listed
                .rows
                .iter()
                .filter(|row| !row.warnings.0.is_empty())
                .count(),
        )
    });
    let rows: Vec<(String, Row)> = listed
        .rows
        .iter()
        .map(|row| (row.source.clone(), row_of(cx, &slug, row, &names)))
        .collect();
    // What waits, by what prepared it, in the order the sources sort in.
    let mut groups: Vec<Group> = Vec::new();
    let mut answered: Vec<Row> = Vec::new();
    for (source, row) in rows {
        if history {
            answered.push(row);
            continue;
        }
        match groups.iter_mut().find(|group| group.source == source) {
            Some(group) => group.rows.push(row),
            None => groups.push(Group {
                label: source_label(&source),
                waiting: sources
                    .iter()
                    .find(|(name, _)| name == &source)
                    .map_or(0, |(_, count)| *count),
                source,
                rows: vec![row],
            }),
        }
    }
    groups.sort_by(|a, b| a.source.cmp(&b.source));
    let view_param = history.then_some(HISTORY);
    let page_link = |after: Option<&str>, before: Option<&str>| {
        href!(index, slug: slug.clone())
            .query(ProposalsLink {
                view: view_param,
                batch: None,
                after,
                before,
            })
            .resolve(cx)
    };
    let newer = listed
        .newer
        .as_ref()
        .map(|cursor| page_link(None, Some(&cursor.param())));
    let older = listed
        .older
        .as_ref()
        .map(|cursor| page_link(Some(&cursor.param()), None));
    let tabs = [
        PageTab {
            label: "Waiting",
            href: href!(index, slug: slug.clone()).resolve(cx),
            count: Some(waiting as usize),
            current: !history,
        },
        PageTab {
            label: "Answered",
            href: href!(index, slug: slug.clone())
                .query(ProposalsLink {
                    view: Some(HISTORY),
                    batch: None,
                    after: None,
                    before: None,
                })
                .resolve(cx),
            count: None,
            current: history,
        },
    ];
    let title = format!("Proposals · {}", tenant.name);
    let summary = if reading.is_some() {
        "In the order they were prepared".to_owned()
    } else if history {
        "Latest answered first".to_owned()
    } else {
        "Latest prepared first".to_owned()
    };
    let answer_url = href!(answer::answer, slug: slug.clone()).resolve(cx);
    let can_approve = rights.approve;

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "proposals").follows("proposals"),
            page_header(
                title: "Proposals",
                subtitle: Some("Changes prepared for the shop by a rule, a writer, an agent or a member. Nothing is applied until someone approves it."),
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())
            page_tabs(label: "Proposals", tabs: &tabs)

            if !history {
                if let Some((id, reason, marked)) = &reading {
                    section_card(
                        title: Some("One batch"),
                        description: Some("Prepared together, for one reason. Answer them one by one, the ones you tick, or all at once."),
                        attrs: attributes! { data-proposal-batch=(id) },
                        if groups.is_empty() {
                            <p class="text-sm text-muted-foreground" data-proposals-empty="">"Nothing of this batch waits any more."</p>
                        } else {
                            <p class="whitespace-pre-line text-sm" data-proposal-batch-reason="">(reason)</p>
                        }
                        if *marked > 0 {
                            <p class="mt-2 text-sm text-destructive" data-proposal-batch-marked=(*marked)>(marked) " marked: “Approve all shown” leaves those out. Tick them, or open them, to approve them."</p>
                        }
                        <p class="mt-4"><a class=(LINK) href=(href!(index, slug: slug.clone()).resolve(cx))>"Everything that waits"</a></p>
                    )
                } else if groups.is_empty() {
                    section_card(
                        <p class="text-sm text-muted-foreground" data-proposals-empty="">"Nothing waits for an answer."</p>
                    )
                }
                if !batches.is_empty() {
                    section_card(
                        title: Some("Batches"),
                        description: Some("Changes prepared together, for one reason: read and answer each batch as a whole."),
                        table(
                            table_header(
                                table_row(
                                    table_head("Prepared")
                                    table_head("Why")
                                    table_head("Waiting")
                                    table_head(<span class="sr-only">"Read"</span>)
                                )
                            )
                            table_body(
                                for batch in &batches {
                                    table_row(
                                        attrs: attributes! { data-proposal-batch-row=(&batch.id) },
                                        table_cell(
                                            attrs: attributes! { class="align-top text-sm" },
                                            <span class="block">(&batch.prepared_by) " · " (&batch.source)</span>
                                            <time class="text-muted-foreground" datetime=(batch.at)>(format_time(batch.at as u64))</time>
                                        )
                                        table_cell(attrs: attributes! { class="whitespace-normal align-top text-sm" }, (excerpt(&batch.reason)))
                                        table_cell(attrs: attributes! { class="align-top" data-proposal-batch-waiting=(batch.waiting) }, (batch.waiting))
                                        table_cell(attrs: attributes! { class="align-top" }, <a class=(LINK) href=(&batch.href)>"Read the batch"</a>)
                                    )
                                }
                            )
                        )
                    )
                }
                for group in &groups {
                    section_card(
                        title: Some(&group.label),
                        attrs: attributes! { data-proposal-group=(&group.source) data-proposal-waiting=(group.waiting) },
                        <form method="post" action=(&answer_url)>
                            if let Some((id, ..)) = &reading {
                                <input type="hidden" name="batch" value=(id)>
                            }
                            table(
                                table_header(
                                    table_row(
                                        if can_approve {
                                            table_head(<span class="sr-only">"Select"</span>)
                                        }
                                        table_head("About")
                                        table_head("Change")
                                        table_head("Why")
                                        table_head("Prepared")
                                        table_head("Status")
                                    )
                                )
                                table_body(
                                    for row in &group.rows {
                                        table_row(
                                            attrs: attributes! { data-proposal=(&row.id) data-proposal-status=(row.status_key) },
                                            if can_approve {
                                                table_cell(
                                                    attrs: attributes! { class="align-top" },
                                                    <input type="hidden" name=(format!("{SHOWN_PREFIX}{}", row.id)) value="1">
                                                    checkbox(attrs: attributes! {
                                                        name=(format!("{PICK_PREFIX}{}", row.id))
                                                        aria-label=(format!("Select the change to {}", row.subject))
                                                    })
                                                )
                                            }
                                            table_cell(
                                                attrs: attributes! { class="whitespace-normal align-top" },
                                                <a class=(LINK) href=(&row.href)>(&row.subject)</a>
                                                <span class="block text-sm text-muted-foreground">(row.kind)</span>
                                            )
                                            table_cell(
                                                attrs: attributes! { class="whitespace-normal align-top" },
                                                change_list(changes: &row.changes)
                                                for (label, value) in &row.facts {
                                                    if is_picture(label, value) {
                                                        <img class="mt-2 size-16 rounded-md object-cover" src=(value) alt="" loading="lazy" referrerpolicy="no-referrer" data-proposal-picture="">
                                                    } else {
                                                        <p class="mt-2 text-sm text-muted-foreground" data-proposal-fact="">(label) ": " (value)</p>
                                                    }
                                                }
                                                for warning in &row.warnings {
                                                    <p class="mt-2 text-sm text-destructive" data-proposal-warning="">(warning)</p>
                                                }
                                            )
                                            table_cell(
                                                attrs: attributes! { class="whitespace-normal align-top text-sm" },
                                                if reading.is_none() {
                                                    (&row.reason)
                                                    if let Some(batch) = &row.batch {
                                                        <a class=(format!("{LINK} mt-1 block")) href=(batch)>"Part of a batch"</a>
                                                    }
                                                } else {
                                                    <span class="text-muted-foreground">"As above"</span>
                                                }
                                            )
                                            table_cell(
                                                attrs: attributes! { class="align-top text-sm" },
                                                <span class="block">(&row.prepared_by)</span>
                                                <time class="text-muted-foreground" datetime=(row.at)>(format_time(row.at as u64))</time>
                                            )
                                            table_cell(
                                                attrs: attributes! { class="align-top" },
                                                status_badge(tone: row.tone, (row.status))
                                                if !row.expired {
                                                    <span class="mt-1 block text-sm text-muted-foreground">"Until " <time datetime=(row.valid_until)>(format_time(row.valid_until as u64))</time></span>
                                                }
                                            )
                                        )
                                    }
                                )
                            )
                            if can_approve {
                                <div class="mt-4 flex flex-wrap gap-2 px-6">
                                    button(size: ButtonSize::Sm, attrs: attributes! { type="submit" name="verdict" value="approve" }, "Approve the selected")
                                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" name="verdict" value="refuse" }, "Refuse the selected")
                                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" name="verdict" value="approve_all" }, "Approve all shown")
                                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" name="verdict" value="refuse_all" }, "Refuse all shown")
                                </div>
                            }
                        </form>
                    )
                }
            } else {
                section_card(
                    table(
                        table_header(
                            table_row(
                                table_head("About")
                                table_head("Change")
                                table_head("Prepared by")
                                table_head("Outcome")
                                table_head("At")
                            )
                        )
                        table_body(
                            if answered.is_empty() {
                                empty_row(colspan: 5, text: "No proposal was answered yet.")
                            }
                            for row in &answered {
                                table_row(
                                    attrs: attributes! { data-proposal=(&row.id) data-proposal-status=(row.status_key) },
                                    table_cell(
                                        attrs: attributes! { class="whitespace-normal align-top" },
                                        <a class=(LINK) href=(&row.href)>(&row.subject)</a>
                                        <span class="block text-sm text-muted-foreground">(row.kind)</span>
                                    )
                                    table_cell(attrs: attributes! { class="whitespace-normal align-top" }, change_list(changes: &row.changes))
                                    table_cell(attrs: attributes! { class="align-top text-sm" }, (&row.prepared_by))
                                    table_cell(
                                        attrs: attributes! { class="whitespace-normal align-top" },
                                        status_badge(tone: row.tone, (row.status))
                                        <span class="mt-1 block text-sm text-muted-foreground" data-proposal-outcome="">(&row.outcome)</span>
                                    )
                                    table_cell(attrs: attributes! { class="align-top text-sm" }, <time datetime=(row.at)>(format_time(row.at as u64))</time>)
                                )
                            }
                        )
                    )
                )
            }
            cursor_pager(summary: &summary, newer: newer, older: older)
            if rights.prepare {
                <p class="text-sm text-muted-foreground">"To prepare a change by hand, open a product or a category and choose “Suggest a change”."</p>
            }
        )
    })
}

/// What answering several proposals came to, in a sentence.
pub fn tally_message(
    approve: bool,
    done: usize,
    out_of_date: usize,
    left: usize,
    marked: usize,
) -> String {
    let mut parts = Vec::new();
    if done > 0 {
        parts.push(if approve {
            format!("{done} approved: the changes are being made.")
        } else {
            format!("{done} refused.")
        });
    }
    if out_of_date > 0 {
        parts.push(format!(
            "{out_of_date} out of date: what they were about changed meanwhile, so nothing was applied."
        ));
    }
    if left > 0 {
        parts.push(format!(
            "{left} left as they were: answered already, past their date, or not yours to approve."
        ));
    }
    if marked > 0 {
        parts.push(format!(
            "{marked} marked ones were left: tick them, or open them, to approve them."
        ));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tally_says_what_happened_to_each() {
        assert_eq!(
            tally_message(true, 2, 0, 0, 0),
            "2 approved: the changes are being made."
        );
        assert_eq!(tally_message(false, 1, 0, 0, 0), "1 refused.");
        assert!(tally_message(true, 1, 0, 0, 2).ends_with("to approve them."));
        let mixed = tally_message(true, 1, 1, 1, 0);
        assert!(mixed.contains("1 approved"), "{mixed}");
        assert!(mixed.contains("1 out of date"), "{mixed}");
        assert!(mixed.contains("1 left as they were"), "{mixed}");
    }

    #[test]
    fn an_out_of_date_note_reads_as_a_sentence() {
        assert_eq!(
            outcome_of(ProposalStatus::OutOfDate, "name: Gants cuir"),
            "Name was changed meanwhile, to: Gants cuir"
        );
        assert_eq!(outcome_of(ProposalStatus::Refused, "Not now."), "Not now.");
        assert_eq!(excerpt(&"x".repeat(200)).chars().count(), EXCERPT_LEN + 1);
    }
}
