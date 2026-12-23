//! The short texts a shop words once for a whole language, proposed: the
//! words its products share (the names of their options, the values these
//! take, the labels and the values of the facts of their tables) and the
//! names of its shipping methods.
//!
//! The subject of such a proposal is the language. A proposal of words
//! names each word in a field of its own ([`timada_proposals::word_field`]):
//! a word is worded once for every product that carries it, and need not be
//! on a product yet. Which words a proposal is about is only known from
//! the proposal, so its subject is read from the words it names
//! ([`words_subject`]).
//!
//! Each is applied through the command its own page uses (`word`,
//! `name_shipping_method`), under the name of the member who approved.

use std::collections::BTreeMap;

use timada_core::languages::language_name;
use timada_proposals::aggregator::Change;
use timada_proposals::{
    KIND_SHIPPING_NAMES, KIND_WORDS, ProposalState, method_field, named_method, word_field, worded,
};
use timada_tenancy::{
    PERMISSION_PRODUCTS_MANAGE, PERMISSION_PRODUCTS_READ, PERMISSION_SHIPPING_MANAGE,
};

use crate::campaigns::{Made, refused};
use crate::cluster::Executor;
use crate::proposals::Subject;
use crate::shop_setup::NotTaken;
use crate::translating::is_other_language;

/// Whether `kind` is one this module reads and applies.
pub fn is_kind(kind: &str) -> bool {
    matches!(kind, KIND_WORDS | KIND_SHIPPING_NAMES)
}

/// What a change of `kind` needs: to see its subject, and to make it. What
/// the pages that word them ask.
pub fn permissions(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        KIND_WORDS => (PERMISSION_PRODUCTS_READ, PERMISSION_PRODUCTS_MANAGE),
        KIND_SHIPPING_NAMES => (PERMISSION_SHIPPING_MANAGE, PERMISSION_SHIPPING_MANAGE),
        _ => return None,
    })
}

pub fn kind_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        KIND_WORDS => "Words of options and facts",
        KIND_SHIPPING_NAMES => "Shipping method names",
        _ => return None,
    })
}

/// A field of these proposals, for a person: the word itself, as the main
/// language writes it.
pub fn field_label(field: &str) -> Option<String> {
    if let Some(term) = worded(field) {
        return Some(format!("« {term} » in this language"));
    }
    named_method(field).map(|_| "What a shipping method is called in this language".to_owned())
}

/// `value` as a proposal of `kind` keeps it: as the command that writes it
/// would keep it.
pub fn normalized(kind: &str, value: &str) -> Result<String, NotTaken> {
    let value = value.trim();
    match kind {
        KIND_WORDS => {
            timada_catalog::normalize_word(value).map_err(|err| NotTaken(err.to_string()))
        }
        _ if value.chars().count() > timada_orders::MAX_SHIPPING_NAME_LEN => {
            Err(NotTaken(format!(
                "a shipping method's name is {} characters at most",
                timada_orders::MAX_SHIPPING_NAME_LEN
            )))
        }
        _ => Ok(value.to_owned()),
    }
}

/// What the list calls a proposal of `what` for `language`.
fn named(what: &str, language: &str) -> String {
    format!("{what} ({})", language_name(language).unwrap_or(language))
}

/// What `language` reads for each of `terms`, as the subject of a proposal
/// that words them: nothing for a word the shop has not worded there.
/// `None` when the shop's storefront is not read in the language.
pub async fn words_subject(
    store: &Executor,
    tenant_id: &str,
    language: &str,
    terms: &[String],
) -> anyhow::Result<Option<Subject>> {
    if !is_other_language(store, tenant_id, language).await? {
        return Ok(None);
    }
    let held = timada_catalog::Command::new(store.clone(), tenant_id)
        .load_words(language, terms)
        .await?;
    let values: BTreeMap<String, String> = terms
        .iter()
        .map(|term| {
            let wording = held
                .get(&timada_catalog::word_key(term))
                .cloned()
                .unwrap_or_default();
            (word_field(term), wording)
        })
        .collect();
    Ok(Some(Subject {
        name: named("Words of options and facts", language),
        values,
        currency: None,
    }))
}

/// The words the fields of `changes` name.
pub fn terms_of<'a>(fields: impl Iterator<Item = &'a str>) -> Vec<String> {
    fields.filter_map(worded).map(str::to_owned).collect()
}

/// What a proposal of `kind` for the language `subject_id` is about, as
/// the shop holds it now. A proposal of words is about the words the
/// proposal `proposal_id` names: none before it is prepared.
pub async fn subject(
    store: &Executor,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
    proposal_id: Option<&str>,
) -> anyhow::Result<Option<Subject>> {
    let language = subject_id;
    if kind == KIND_WORDS {
        let terms = match proposal_id {
            Some(proposal_id) => timada_proposals::Command::new(store.clone(), tenant_id)
                .load_proposal(proposal_id)
                .await?
                .map(|proposal| {
                    terms_of(proposal.changes.iter().map(|change| change.field.as_str()))
                })
                .unwrap_or_default(),
            None => Vec::new(),
        };
        return words_subject(store, tenant_id, language, &terms).await;
    }
    if kind != KIND_SHIPPING_NAMES || !is_other_language(store, tenant_id, language).await? {
        return Ok(None);
    }
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    let names = orders.shipping_names(language).await?;
    let values = orders
        .shipping_methods()
        .await?
        .into_iter()
        .map(|method| {
            let name = names.get(&method.id).cloned().unwrap_or_default();
            (method_field(&method.id), name)
        })
        .collect();
    Ok(Some(Subject {
        name: named("Shipping method names", language),
        values,
        currency: None,
    }))
}

/// Writes what the approved `proposal` words, as the member who approved:
/// each field the language does not hold yet. `held` is its subject as
/// just read. `Err` only when the store failed.
pub async fn apply(
    store: &Executor,
    tenant_id: &str,
    proposal: &ProposalState,
    held: &Subject,
) -> anyhow::Result<Made> {
    let actor = proposal.answered_by.as_str();
    let language = proposal.subject_id.as_str();
    let left = |change: &&Change| held.value(&change.field) != Some(change.after.as_str());
    let said = |err: &dyn std::fmt::Display| refused(format!("The shop refused it: {err}."));
    if proposal.kind == KIND_WORDS {
        let catalog = timada_catalog::Command::new(store.clone(), tenant_id);
        for change in proposal.changes.iter().filter(left) {
            let Some(term) = worded(&change.field) else {
                continue;
            };
            match catalog.word(actor, language, term, &change.after).await {
                Ok(()) => {}
                Err(err) if err.is_store_fault() => return Err(err.into()),
                Err(err) => return said(&err),
            }
        }
        return Ok(Made::Done);
    }
    let orders = timada_orders::Command::new(store.clone(), tenant_id);
    for change in proposal.changes.iter().filter(left) {
        let Some(method_id) = named_method(&change.field) else {
            continue;
        };
        match orders
            .name_shipping_method(actor, language, method_id, &change.after)
            .await
        {
            Ok(()) => {}
            Err(err) if !err.is_user_facing() => return Err(err.into()),
            Err(err) => return said(&err),
        }
    }
    Ok(Made::Done)
}
