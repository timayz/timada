//! What waits on a shop, read a page at a time and by what it is about,
//! and what a key takes back of what it prepared.
//!
//! A second proposal about a field of a product or a category, about what
//! a product or a sale costs in a country, or about the replacements for
//! the same goods of an order, does not wait beside the first when the
//! same key prepared both: the first is withdrawn, and ends saying which
//! one stands in its place. Nothing a
//! person or another key prepared is ever withdrawn that way. A first one
//! that also changes fields the second leaves alone is not dropped for
//! them: the second is refused, with the first one's id, and the agent
//! decides (#924).

use serde_json::{Value, json};
use timada_core::page::{Cursor, PageFrom};
use timada_proposals::{
    KIND_CATEGORY, KIND_COUNTRY_COSTS, KIND_COUNTRY_PRICE, KIND_PRODUCT, KINDS, ProposalError,
    ProposalRow, waiting_about_subject, waiting_of_kind, waiting_proposals,
};

use super::tools::{needed, text};
use super::{Caller, Refused};
use crate::proposals::{Draft, Proposals};

/// How many proposals a page of the list holds at most.
const LISTED: i64 = 100;

/// One waiting proposal as the list says it.
fn listed(caller: &Caller<'_>, source: &str, row: &ProposalRow) -> Value {
    json!({
        "id": row.id,
        "kind": row.kind,
        "about": row.subject_name,
        "subject_id": row.subject_id,
        "prepared_by": row.source,
        // Whether this key prepared it, and so may take it back.
        "yours": row.prepared_by == caller.user_id && row.source == source,
        "prepared_at": row.prepared_at,
        "batch_id": (!row.batch_id.is_empty()).then_some(&row.batch_id),
        "marked": row.warnings.0,
        "facts": row.facts.0.iter().map(|fact| json!({
            "label": fact.label,
            "value": fact.value,
        })).collect::<Vec<_>>(),
        "reason": row.reason,
        "changes": row.changes.0.iter().map(|change| json!({
            "field": change.field,
            "from": change.before,
            "to": change.after,
        })).collect::<Vec<_>>(),
    })
}

/// The proposals that wait on the shop: a page of them, those of one kind,
/// or those about one product or category.
pub async fn list(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let kind = match text(arguments, "kind").map(str::trim) {
        None | Some("") => None,
        Some(kind) if KINDS.contains(&kind) => Some(kind),
        Some(_) => {
            return Err(Refused::Arguments(format!(
                "« kind » is one of: {}.",
                KINDS.join(", ")
            )));
        }
    };
    let cursor = match text(arguments, "cursor") {
        None => None,
        Some(given) => Some(Cursor::parse(given).ok_or_else(|| {
            Refused::Arguments("« cursor » is what an earlier answer gave.".to_owned())
        })?),
    };
    let source = caller.source();
    // What the agent prepared a moment ago is in the list it reads next.
    caller.read_models_shown().await;
    if let Some(subject_id) = text(arguments, "subject_id").map(str::trim) {
        let rows = waiting_about_subject(caller.db, tenant_id, subject_id, LISTED).await?;
        let waiting: Vec<Value> = rows
            .iter()
            .filter(|row| kind.is_none_or(|kind| row.kind == kind))
            .map(|row| listed(caller, &source, row))
            .collect();
        return Ok(json!({ "waiting": waiting, "more": false, "cursor": null }));
    }
    let from = cursor.as_ref().map_or(PageFrom::First, PageFrom::Older);
    let page = match kind {
        Some(kind) => waiting_of_kind(caller.db, tenant_id, kind, from, LISTED).await?,
        None => waiting_proposals(caller.db, tenant_id, from, LISTED).await?,
    };
    let waiting: Vec<Value> = page
        .rows
        .iter()
        .map(|row| listed(caller, &source, row))
        .collect();
    Ok(json!({
        "waiting": waiting,
        "more": page.older.is_some(),
        "cursor": page.older.as_ref().map(Cursor::param),
    }))
}

/// Takes back a waiting proposal the key prepared.
pub async fn withdraw(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let proposal_id = needed(arguments, "proposal_id")?;
    let reason = text(arguments, "reason").unwrap_or_default();
    let reason = match reason.trim() {
        "" => "Withdrawn by what prepared it.",
        reason => reason,
    };
    let taken = Proposals::new(caller.store.clone(), tenant_id)
        .withdraw(caller.user_id, &caller.source(), proposal_id, reason)
        .await;
    match taken {
        Ok(()) => Ok(json!({
            "proposal_id": proposal_id,
            "status": "withdrawn",
            "note": "Withdrawn: it no longer waits for anyone.",
        })),
        Err(ProposalError::NotFound) => Err(Refused::Tool("No such proposal.".to_owned())),
        Err(ProposalError::NotPreparer) => Err(Refused::Tool(
            "Not withdrawn: only the key that prepared a proposal takes it back. A member who may answer it refuses it on the dashboard."
                .to_owned(),
        )),
        Err(ProposalError::NotWaiting) => Err(Refused::Tool(
            "Not withdrawn: it was answered already.".to_owned(),
        )),
        Err(err) => Err(Refused::Fault(err.into())),
    }
}

/// What preparing `draft` does to what the key prepared before about the
/// same product or category.
#[derive(Debug, Default)]
pub struct Earlier {
    /// The waiting proposals the new one stands in place of, by id: every
    /// field each changes, the new one changes too.
    pub replaced: Vec<String>,
}

/// Reads what the key prepared before about the subject of `draft` that
/// still waits and changes a field `draft` changes too. One that changes
/// nothing else is to be replaced; one that changes more refuses the new
/// proposal, with why. Only a product's or a category's changes, what a
/// product or a sale costs in a country, a translation's, and the
/// replacements for an order's goods are looked at: the other kinds say
/// themselves what a second one means (a country's rule names all it
/// holds, so a second one is not told from a correction).
pub async fn earlier(
    caller: &Caller<'_>,
    tenant_id: &str,
    draft: &Draft,
) -> Result<Earlier, String> {
    let mut found = Earlier::default();
    if draft.kind != KIND_PRODUCT
        && draft.kind != KIND_CATEGORY
        && draft.kind != KIND_COUNTRY_PRICE
        && draft.kind != KIND_COUNTRY_COSTS
        && !crate::translating::is_kind(&draft.kind)
        && !crate::wording::is_kind(&draft.kind)
        && !crate::replacements::proposed::is_kind(&draft.kind)
    {
        return Ok(found);
    }
    let source = caller.source();
    // One prepared a moment ago is among what waits.
    caller.read_models_shown().await;
    let rows = waiting_about_subject(caller.db, tenant_id, &draft.subject_id, LISTED)
        .await
        .map_err(|err| format!("the waiting proposals could not be read ({err})"))?;
    let changes = |field: &str| draft.values.iter().any(|(given, _)| given == field);
    for row in rows {
        if row.kind != draft.kind || row.prepared_by != caller.user_id || row.source != source {
            continue;
        }
        let (again, alone): (Vec<&str>, Vec<&str>) = row
            .changes
            .0
            .iter()
            .map(|change| change.field.as_str())
            .partition(|field| changes(field));
        if again.is_empty() {
            continue;
        }
        if !alone.is_empty() {
            return Err(format!(
                "your proposal {} still waits about it and changes {} too, besides {}. Withdraw it (withdraw_proposal) and prepare one proposal with everything, or give those fields here as well",
                row.id,
                alone.join(", "),
                again.join(", "),
            ));
        }
        found.replaced.push(row.id);
    }
    Ok(found)
}

/// Withdraws what `new_id` stands in place of. A proposal answered in
/// between is left as it was answered.
pub async fn replace(
    caller: &Caller<'_>,
    tenant_id: &str,
    earlier: &Earlier,
    new_id: &str,
) -> anyhow::Result<Vec<String>> {
    let proposals = Proposals::new(caller.store.clone(), tenant_id);
    let source = caller.source();
    let mut replaced = Vec::with_capacity(earlier.replaced.len());
    for id in &earlier.replaced {
        let reason = format!("Replaced by the proposal {new_id}.");
        match proposals
            .withdraw(caller.user_id, &source, id, &reason)
            .await
        {
            Ok(()) => replaced.push(id.clone()),
            Err(ProposalError::NotWaiting | ProposalError::NotFound) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(replaced)
}
