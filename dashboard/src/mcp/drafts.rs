//! A text draft asked of the writer by an agent: the texts of a product or
//! of a category, written by the writer, checked against what the shop
//! holds, and prepared as the proposal the writer prepares for a member,
//! its source naming the agent's key. The call costs money: the key must be
//! one its user let spend, and it is counted against the shop's cap of the
//! day and the platform's by the code that drafts for the pages
//! ([`crate::writer::drafts`]).

use serde_json::{Value, json};
use timada_proposals::{KIND_CATEGORY, KIND_PRODUCT};
use timada_writer::aggregator::Requested;
use timada_writer::{DraftStatus, RequestDraft, open_draft_of};

use timada_proposals::translation_subject;
use timada_tenancy::TenantState;

use super::tools::text;
use super::translations::{THINGS, other_language};
use super::{Caller, Refused};
use crate::proposals::subject;
use crate::writer::drafts::{NO_WRITER, draft_one};

/// How long, and how often, a call waits for a draft another node took on.
const WAIT: std::time::Duration = std::time::Duration::from_millis(500);
const WAITS: usize = 80;

/// Asks the writer for the texts of a product or a category of the shop,
/// and answers with the proposal they wait as.
pub async fn draft(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    caller.may_spend()?;
    let (kind, subject_id) = match (
        text(arguments, "product_id"),
        text(arguments, "category_id"),
    ) {
        (Some(id), None) => (KIND_PRODUCT, id.trim()),
        (None, Some(id)) => (KIND_CATEGORY, id.trim()),
        _ => {
            return Err(Refused::Arguments(
                "Give « product_id » or « category_id », one of the two.".to_owned(),
            ));
        }
    };
    let keyword = text(arguments, "keyword").unwrap_or_default();
    drafted(caller, tenant_id, kind, subject_id, keyword).await
}

/// Asks the writer for what a product, a category, a page or an article
/// of the shop says in one of its other languages, and answers with the
/// proposal the translation waits as and the search it was written for.
pub async fn translation(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    caller.may_spend()?;
    let named: Vec<&(&str, &str, &str)> = THINGS
        .iter()
        .filter(|(_, id_name, _)| text(arguments, id_name).is_some_and(|id| !id.trim().is_empty()))
        .collect();
    let [(_, id_name, kind)] = named.as_slice() else {
        return Err(Refused::Arguments(
            "Give one of « product_id », « category_id », « page_id » or « article_id »."
                .to_owned(),
        ));
    };
    if let Some((reads, _)) = crate::translating::permissions(kind) {
        caller.holds(shop, reads)?;
    }
    let language = other_language(caller, &shop.id, arguments).await?;
    let thing_id = text(arguments, id_name).unwrap_or_default().trim();
    let subject_id = translation_subject(thing_id, &language);
    let keyword = text(arguments, "keyword").unwrap_or_default();
    let mut answer = drafted(caller, &shop.id, kind, &subject_id, keyword).await?;
    answer["language"] = json!(language);
    // The search the writer wrote for, as its proposal says it.
    if let Some(proposal_id) = answer["proposal_id"].as_str() {
        let proposal = crate::proposals::Proposals::new(caller.store.clone(), &shop.id)
            .load_proposal(proposal_id)
            .await?;
        let written_for = proposal.as_ref().and_then(|proposal| {
            proposal
                .facts
                .iter()
                .find(|fact| fact.label == crate::writer::drafts::WRITTEN_FOR)
        });
        if let Some(fact) = written_for {
            answer["written_for"] = json!(fact.value);
        }
    }
    Ok(answer)
}

/// Asks the writer for the draft of `kind` about `subject_id`, makes the
/// call at once, and answers with what came of it.
async fn drafted(
    caller: &Caller<'_>,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    keyword: &str,
) -> Result<Value, Refused> {
    let (Some(writers), Some(spending)) = (
        caller.deps.writers.filter(|writers| writers.enabled()),
        caller.deps.writing,
    ) else {
        return Err(Refused::Tool(NO_WRITER.to_owned()));
    };
    let store = caller.store;
    let Some(held) = subject(store, tenant_id, kind, subject_id, None).await? else {
        return Err(Refused::Tool(
            if crate::translating::is_kind(kind) {
                "Not drafted: the shop has no such thing to translate."
            } else {
                "Not drafted: the shop has no such product or category."
            }
            .to_owned(),
        ));
    };
    if open_draft_of(caller.db, tenant_id, subject_id, caller.now)
        .await?
        .is_some()
    {
        return Err(Refused::Tool(
            "Not drafted: a draft is on its way for it already, and will wait under Proposals."
                .to_owned(),
        ));
    }
    let drafts = timada_writer::Command::new(store.clone(), tenant_id);
    let through = caller.source();
    let draft_id = match drafts
        .request_draft(
            caller.user_id,
            RequestDraft {
                kind: kind.to_owned(),
                subject_id: subject_id.to_owned(),
                subject_name: held.name,
                keyword: keyword.to_owned(),
                through: through.clone(),
            },
        )
        .await
    {
        Ok(id) => id,
        Err(err) if err.is_user_facing() => {
            return Err(Refused::Tool(format!("Not drafted: {err}.")));
        }
        Err(err) => return Err(Refused::Fault(err.into())),
    };
    let Some(requested) = drafts.load_draft(&draft_id).await? else {
        return Err(Refused::Fault(anyhow::anyhow!(
            "the draft {draft_id} just asked for is not there"
        )));
    };
    // The draft itself, as the saga would make it: whichever takes it on
    // first asks the writer, and the draft says what came of it.
    draft_one(
        writers,
        store,
        caller.db,
        spending,
        tenant_id,
        &draft_id,
        &Requested {
            kind: requested.kind.clone(),
            subject_id: requested.subject_id.clone(),
            subject_name: requested.subject_name.clone(),
            keyword: requested.keyword.clone(),
            requested_by: requested.requested_by.clone(),
            through: requested.through.clone(),
        },
        caller.now,
    )
    .await?;
    let gone = || Refused::Fault(anyhow::anyhow!("the draft {draft_id} is not there"));
    // A node that took the draft on before this call did is waited for a
    // while: the writer takes its time.
    let mut drafted = drafts.load_draft(&draft_id).await?.ok_or_else(gone)?;
    for _ in 0..WAITS {
        if !matches!(
            drafted.status,
            DraftStatus::Requested | DraftStatus::Started
        ) {
            break;
        }
        tokio::time::sleep(WAIT).await;
        drafted = drafts.load_draft(&draft_id).await?.ok_or_else(gone)?;
    }
    caller.spend(drafted.cost_usd_micros);
    match drafted.status {
        DraftStatus::Drafted => Ok(json!({
            "proposal_id": drafted.proposal_id,
            "status": "waiting",
            "cost_usd": drafted.cost_usd_micros as f64 / 1_000_000.0,
            // What the texts state that the shop's data does not.
            "to_check": drafted.to_check,
            "note": "Drafted. The texts wait as a proposal: nothing changes until a person approves it on the dashboard.",
        })),
        DraftStatus::Failed => Err(Refused::Tool(format!("Not drafted: {}", drafted.reason))),
        // Another node took it on: its proposal comes in a moment.
        _ => Ok(json!({
            "draft_id": draft_id,
            "status": "on its way",
            "note": "The writer is at it on another node: its texts will wait under Proposals, where list_proposals shows them.",
        })),
    }
}
