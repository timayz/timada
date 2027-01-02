//! Makes the changes a member approved. `Approved` is the intent; this
//! subscription sees it on every node of the work group and makes each
//! change through the command the product or category page uses, under
//! the name of the member who approved, then says on the proposal how it
//! went.
//!
//! Each step is made once whoever makes it and however often: a field that
//! holds the approved value already is passed over, so a proposal seen by
//! two nodes, or by one that stopped half-way, ends on the same values, and
//! a category to create goes by an id made of the proposal's. A field that
//! holds neither what the proposal was prepared against nor the approved
//! value was changed in between: nothing is written over it and the
//! proposal ends as out of date.
//!
//! Several of them are made outside, where no step can be passed over
//! for being made already while another node is still making it: a
//! campaign at Google Ads takes a second or more to create, and the nodes
//! hear the approval within the same one. So one node makes the changes
//! of an approval: the one that writes the claim on it first
//! (`Applying::ApplyClaimed`). The others wait for its word on the
//! proposal, and take the changes over should its claim lapse with
//! nothing said, which is when the steps above being made once matters.
//!
//! A campaign to create is made at Google Ads, which knows it by its name:
//! one found there under the approved name is recorded in place of making
//! a second ([`crate::campaigns::create`]).
//!
//! Where a product is filed is changed a category at a time, the ones it
//! leaves first: a pass that stopped half-way is finished by the next. A
//! product or a category to retire is retired last, after every other
//! field of the same proposal was written, as nothing retired takes an
//! edit.
//!
//! The products offered in place of an order's goods are offered as the
//! order's page offers them: each is checked where it is sold and where it
//! is bought, and the shopper is mailed only once the offer is written
//! ([`crate::replacements::proposed`]).
//!
//! A refusal of the shop's (a product archived meanwhile, a slug taken) is
//! the proposal's outcome, recorded with its reason. Only the store
//! failing fails the pass.

use evento::{
    metadata::Event,
    subscription::{Context, SubscriptionBuilder},
};
use timada_catalog::{
    CatalogError, DraftCategory, FALLBACK_CATEGORY_SLUG, parse_amount, slugify_or,
};
use timada_proposals::aggregator::{Approved, Change};
use timada_proposals::{
    ADS_SHOWN, FIELD_ADS, FIELD_BODY, FIELD_CATEGORIES, FIELD_DESCRIPTION, FIELD_META_DESCRIPTION,
    FIELD_META_TITLE, FIELD_NAME, FIELD_PARENT, FIELD_PRICE, FIELD_QUESTIONS, FIELD_REMOVED,
    KIND_ADS_BID, KIND_ADS_CAMPAIGN, KIND_ADS_EXCLUSION, KIND_ADS_NEGATIVE_TERM, KIND_NEW_CATEGORY,
    KIND_PRODUCT, PROPOSALS_ACTOR, ProposalState, ProposalStatus, YES, attributed,
    described_picture, placed_variant, priced_variant, proposed_category_id,
};

use std::sync::Arc;

use super::{
    Catalog, Proposals, REMOVED, Standing, Subject, listed_ids, permissions_of, standing, subject,
};
use crate::aliexpress::Aliexpress;
use crate::cluster::Executor;
use crate::google::Google;
use crate::media::Media;
use crate::ui::translations::parse_questions;

/// The cursor identity of the subscription, in the store.
pub const SUBSCRIPTION: &str = "timada-dashboard/proposal-changes";

/// What the member reads when the shop was suspended before the change
/// was made.
const SUSPENDED: &str = "The shop is suspended.";

/// How long a node waits between two looks at an approval another node is
/// making the changes of.
const CLAIM_LOOK: std::time::Duration = std::time::Duration::from_millis(250);

/// What the member reads of a kind nothing applies yet.
const NO_APPLIER: &str = "Nothing applies this kind of change yet.";

/// The store, to write with, Google, where a campaign is created,
/// AliExpress, where what replaces an order's goods is checked before it
/// is offered, and the node's name, which its claims are made under.
#[derive(Clone)]
struct Store(
    Executor,
    Google,
    Option<Arc<Aliexpress>>,
    Option<Arc<Media>>,
    String,
);

/// `aliexpress` is the node's AliExpress app; without one, an approved
/// offer of replacements fails the pass and waits for a node that has it.
/// `media` is where the node keeps the shops' pictures: a Demand Gen
/// campaign's ad is signed with the shop's logo, read from there. `node`
/// names this node among the ones that hear the same approvals
/// ([`crate::cluster::node_name`]).
pub fn subscription<E: evento::Executor>(
    store: Executor,
    google: Google,
    aliexpress: Option<Arc<Aliexpress>>,
    media: Option<Arc<Media>>,
    node: String,
) -> SubscriptionBuilder<E> {
    SubscriptionBuilder::new(SUBSCRIPTION)
        .data(Store(store, google, aliexpress, media, node))
        .handler(on_approved())
        // A saga: it follows the node's own work group (the executor's
        // default routing key).
        .retry(5)
}

/// The changes of `proposal` the subject does not hold yet.
fn left<'a>(held: &Subject, changes: &'a [Change]) -> Vec<&'a Change> {
    changes
        .iter()
        .filter(|change| held.value(&change.field) != Some(change.after.as_str()))
        .collect()
}

/// The value `field` ends at: the approved one when the proposal changes
/// it, what the subject holds otherwise.
fn ends_at<'a>(held: &'a Subject, changes: &'a [Change], field: &str) -> &'a str {
    changes
        .iter()
        .find(|change| change.field == field)
        .map(|change| change.after.as_str())
        .or_else(|| held.value(field))
        .unwrap_or_default()
}

/// Makes the changes of `proposal` its subject does not hold yet, as
/// `actor`. `held` is the subject as [`subject`] just read it, every
/// change [`Standing::Current`] against it.
pub async fn apply(
    catalog: &Catalog,
    actor: &str,
    proposal: &ProposalState,
    held: &Subject,
) -> Result<(), CatalogError> {
    let id = proposal.subject_id.as_str();
    let changes = proposal.changes.as_slice();
    let left = left(held, changes);
    let changes_field = |field: &str| left.iter().any(|change| change.field == field);
    if proposal.kind == KIND_NEW_CATEGORY {
        if left.is_empty() {
            return Ok(());
        }
        let name = ends_at(held, changes, FIELD_NAME);
        catalog
            .create_draft_category(
                actor,
                DraftCategory {
                    id: proposed_category_id(&proposal.id),
                    name: name.to_owned(),
                    slug: slugify_or(name, FALLBACK_CATEGORY_SLUG),
                    parent_id: (!id.is_empty()).then(|| id.to_owned()),
                    meta_title: ends_at(held, changes, FIELD_META_TITLE).to_owned(),
                    out_of_ads: false,
                    position: 0,
                },
            )
            .await?;
        return Ok(());
    }
    let product = proposal.kind == KIND_PRODUCT;
    // A reduction the shop would refuse refuses the whole: the price that
    // comes with it is not put on sale without it.
    if product {
        Box::pin(super::compared(catalog, id, changes)).await?;
    }
    for change in &left {
        let after = change.after.as_str();
        match (change.field.as_str(), product) {
            (FIELD_NAME, true) => catalog.rename_product(actor, id, after).await?,
            (FIELD_NAME, false) => catalog.rename_category(actor, id, after).await?,
            (FIELD_DESCRIPTION, true) => catalog.describe_product(actor, id, after).await?,
            (FIELD_DESCRIPTION, false) => catalog.describe_category(actor, id, after).await?,
            (FIELD_BODY, false) => catalog.write_category_body(actor, id, after).await?,
            (FIELD_PRICE, true) => {
                let currency = held
                    .currency
                    .as_deref()
                    .ok_or(CatalogError::InvalidCurrency)?;
                catalog
                    .price_product(actor, id, parse_amount(after)?, currency)
                    .await?
            }
            (field, true) if priced_variant(field).is_some() => {
                let variant_id = priced_variant(field).unwrap_or_default();
                let currency = held
                    .currency
                    .as_deref()
                    .ok_or(CatalogError::InvalidCurrency)?;
                catalog
                    .price_variant(actor, id, variant_id, parse_amount(after)?, currency)
                    .await?
            }
            (FIELD_CATEGORIES, true) => {
                let held = listed_ids(held.value(FIELD_CATEGORIES).unwrap_or_default());
                let wanted = listed_ids(after);
                // Nothing is taken out of a category before every one it
                // goes in is known to take it.
                for category_id in wanted.iter().filter(|id| !held.contains(id)) {
                    match catalog.load_category(category_id).await? {
                        None => return Err(CatalogError::CategoryNotFound),
                        Some(category) if category.archived => {
                            return Err(CatalogError::CategoryArchived);
                        }
                        Some(_) => {}
                    }
                }
                for category_id in held.iter().filter(|id| !wanted.contains(id)) {
                    catalog.uncategorize_product(actor, id, category_id).await?;
                }
                for category_id in wanted.iter().filter(|id| !held.contains(id)) {
                    catalog.categorize_product(actor, id, category_id).await?;
                }
            }
            (field, true) if placed_variant(field).is_some() => {
                if after == REMOVED {
                    let variant_id = placed_variant(field).unwrap_or_default();
                    catalog.remove_variant(actor, id, variant_id).await?;
                }
            }
            // Facts taken off first, so a table that is full takes the
            // ones that replace them: those are set below.
            (field, true) if attributed(field).is_some() => {
                if after.is_empty() {
                    let name = attributed(field).unwrap_or_default();
                    catalog.remove_attribute(actor, id, name).await?;
                }
            }
            (field, true) if described_picture(field).is_some() => {
                let image_id = described_picture(field).unwrap_or_default();
                catalog.change_image_alt(actor, id, image_id, after).await?
            }
            (FIELD_PARENT, false) => {
                let parent = (!after.is_empty()).then_some(after);
                catalog.move_category(actor, id, parent).await?
            }
            (FIELD_ADS, false) => {
                catalog
                    .set_category_in_ads(actor, id, after == ADS_SHOWN)
                    .await?
            }
            (FIELD_QUESTIONS, false) => {
                catalog
                    .set_category_questions(actor, id, &parse_questions(after))
                    .await?
            }
            // Written together, or last, below.
            (FIELD_META_TITLE | FIELD_META_DESCRIPTION | FIELD_REMOVED, _) => {}
            // No such field on this kind: the proposal would not hold it.
            _ => {}
        }
    }
    // Once the prices are written: a reduction is shown against a price
    // above the one the thing ends at.
    if product {
        for change in &left {
            if timada_proposals::is_compare_at(&change.field) {
                let amount = match change.after.as_str() {
                    "" => None,
                    typed => Some(parse_amount(typed)?),
                };
                catalog
                    .set_compare_at(
                        actor,
                        id,
                        timada_proposals::compared_variant(&change.field),
                        amount,
                    )
                    .await?;
            }
        }
    }
    if product {
        for change in &left {
            if let Some(name) = attributed(&change.field)
                && !change.after.is_empty()
            {
                catalog
                    .set_attribute(actor, id, name, &change.after)
                    .await?;
            }
        }
    }
    if changes_field(FIELD_META_TITLE) || changes_field(FIELD_META_DESCRIPTION) {
        let title = ends_at(held, changes, FIELD_META_TITLE);
        let description = ends_at(held, changes, FIELD_META_DESCRIPTION);
        if product {
            catalog
                .set_product_seo(actor, id, title, description)
                .await?;
        } else {
            catalog
                .set_category_seo(actor, id, title, description)
                .await?;
        }
    }
    // A name or a description the writer drafted, or an agent wrote, is
    // declared as written by a machine, so the shopping feed says so, as
    // Merchant Center asks.
    let by_a_machine = timada_writer::is_writer_source(&proposal.source)
        || crate::mcp::is_agent_source(&proposal.source);
    if product && by_a_machine {
        let names = changes.iter().any(|change| change.field == FIELD_NAME);
        let describes = changes
            .iter()
            .any(|change| change.field == FIELD_DESCRIPTION);
        if (names || describes)
            && let Some(now) = catalog.load_product(id).await?
        {
            catalog
                .declare_ai_writing(
                    actor,
                    id,
                    now.ai_title || names,
                    now.ai_description || describes,
                )
                .await?;
        }
    }
    // Last: nothing retired takes an edit.
    if left
        .iter()
        .any(|change| change.field == FIELD_REMOVED && change.after == YES)
    {
        if product {
            catalog.archive_product(actor, id).await?;
        } else {
            catalog.archive_category(actor, id).await?;
        }
    }
    Ok(())
}

#[evento::subscription]
async fn on_approved<E: evento::Executor>(
    context: &Context<'_, E>,
    event: Event<Approved>,
) -> anyhow::Result<()> {
    let store: Store = context.extract();
    settle_as(
        &store.0,
        &store.1,
        (store.2.as_deref(), store.3.as_deref()),
        &store.4,
        &event.tenant,
        &event.aggregate_id,
    )
    .await
}

/// [`settle_with`] on a node that reaches no AliExpress app: every kind
/// but an offer of replacements.
#[cfg(test)]
pub(crate) async fn settle(
    store: &Executor,
    google: &Google,
    tenant_id: &str,
    proposal_id: &str,
) -> anyhow::Result<()> {
    Box::pin(settle_with(
        store,
        google,
        (None, None),
        tenant_id,
        proposal_id,
    ))
    .await
}

/// [`settle_as`] on the one node of a test.
#[cfg(test)]
pub(crate) async fn settle_with(
    store: &Executor,
    google: &Google,
    parts: (Option<&Aliexpress>, Option<&Media>),
    tenant_id: &str,
    proposal_id: &str,
) -> anyhow::Result<()> {
    Box::pin(settle_as(
        store,
        google,
        parts,
        "node-0",
        tenant_id,
        proposal_id,
    ))
    .await
}

/// The proposal `proposal_id` once its changes are this node's to make:
/// approved, not settled, and claimed by `node`. `None` once it is
/// settled, by this node before or by another. While another node holds
/// the claim, its word on the proposal is waited for; a claim that lapses
/// with nothing said is taken over.
async fn claimed(
    proposals: &Proposals,
    node: &str,
    proposal_id: &str,
) -> anyhow::Result<Option<ProposalState>> {
    loop {
        let Some(proposal) = proposals.load_proposal(proposal_id).await? else {
            return Ok(None);
        };
        if proposal.status != ProposalStatus::Approved {
            return Ok(None);
        }
        let claimant = timada_core::Claimant {
            node,
            now: crate::auth::now(),
        };
        if proposals.claim_apply(proposal_id, claimant).await? {
            // Read again: the node whose claim lapsed may have said how
            // it went between the read above and this claim.
            return Ok(proposals
                .load_proposal(proposal_id)
                .await?
                .filter(|proposal| proposal.status == ProposalStatus::Approved));
        }
        tokio::time::sleep(CLAIM_LOOK).await;
    }
}

/// Applies the proposal `proposal_id` of the shop `tenant_id` if it is
/// approved and not settled yet, and records how it went. `node` is this
/// node's name: the changes are made by the node that claims them first.
pub(crate) async fn settle_as(
    store: &Executor,
    google: &Google,
    (aliexpress, media): (Option<&Aliexpress>, Option<&Media>),
    node: &str,
    tenant_id: &str,
    proposal_id: &str,
) -> anyhow::Result<()> {
    let proposals = Proposals::new(store.clone(), tenant_id);
    // Settled already, or another node's to make.
    let Some(proposal) = claimed(&proposals, node, proposal_id).await? else {
        return Ok(());
    };
    let fail = async |reason: &str| -> anyhow::Result<()> {
        tracing::info!(tenant = %tenant_id, proposal = %proposal_id, %reason, "an approved change was not made");
        proposals
            .record_apply_failure(PROPOSALS_ACTOR, proposal_id, reason)
            .await?;
        Ok(())
    };
    if permissions_of(&proposal.kind).is_none() {
        return fail(NO_APPLIER).await;
    }
    let shop = timada_tenancy::Command(store.clone())
        .load_tenant(tenant_id)
        .await?;
    if shop.is_none_or(|shop| shop.is_offline()) {
        return fail(SUSPENDED).await;
    }
    let catalog = Catalog::new(store.clone(), tenant_id);
    let held = subject(
        store,
        tenant_id,
        &proposal.kind,
        &proposal.subject_id,
        Some(proposal_id),
    )
    .await?;
    let stale = match &held {
        None => Some((proposal.changes[0].field.clone(), REMOVED.to_owned())),
        Some(held) => match standing(held, &proposal.changes) {
            // Nothing is out of date of what this approval made already.
            Standing::Current if left(held, &proposal.changes).is_empty() => None,
            Standing::Current => {
                crate::market_proposals::currency_moved(&proposal, held, &proposal.changes)
                    .map(|found| (crate::shop_setup::SHIPPING_CURRENCY.to_owned(), found))
            }
            Standing::OutOfDate { field, found } => Some((field, found)),
        },
    };
    if let Some((field, found)) = stale {
        tracing::info!(tenant = %tenant_id, proposal = %proposal_id, %field, "an approved change is out of date");
        proposals
            .record_out_of_date(PROPOSALS_ACTOR, proposal_id, &field, &found)
            .await?;
        return Ok(());
    }
    let held = held.expect("a subject that is there");
    if proposal.kind == KIND_ADS_CAMPAIGN {
        // Created already, by this approval seen twice: nothing is left.
        if left(&held, &proposal.changes).is_empty() {
            proposals
                .record_applied(PROPOSALS_ACTOR, proposal_id)
                .await?;
            return Ok(());
        }
        return match Box::pin(crate::campaigns::create(
            store,
            (google, media),
            tenant_id,
            &proposal,
        ))
        .await?
        {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if proposal.kind == timada_proposals::KIND_ADS_ADDRESS {
        // Made already, by this approval seen twice: nothing is left.
        if left(&held, &proposal.changes).is_empty() {
            proposals
                .record_applied(PROPOSALS_ACTOR, proposal_id)
                .await?;
            return Ok(());
        }
        return match Box::pin(crate::campaigns::address::apply(
            store, google, tenant_id, &proposal,
        ))
        .await?
        {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if matches!(
        proposal.kind.as_str(),
        KIND_ADS_BID | KIND_ADS_EXCLUSION | KIND_ADS_NEGATIVE_TERM
    ) {
        // One field a proposal: made, or made already.
        for change in left(&held, &proposal.changes) {
            match Box::pin(crate::tuning::apply(
                store, google, tenant_id, &proposal, change,
            ))
            .await?
            {
                crate::campaigns::Made::Done => {}
                crate::campaigns::Made::Refused(reason) => return fail(&reason).await,
            }
        }
        proposals
            .record_applied(PROPOSALS_ACTOR, proposal_id)
            .await?;
        return Ok(());
    }
    if proposal.kind == timada_proposals::KIND_STUDY_LINK {
        // A study is its user's: only one of whoever prepared the
        // proposal is linked, and a link is never taken off this way.
        let links = proposal
            .change(timada_proposals::FIELD_LINK)
            .is_some_and(|change| change.after == timada_proposals::LINKED);
        if !links {
            return fail("Nothing applies this change.").await;
        }
        let research = timada_research::Command(store.clone());
        let owned = research
            .load_study(&proposal.subject_id)
            .await?
            .is_some_and(|study| !study.deleted && study.is_owner(&proposal.prepared_by));
        if !owned {
            return fail("The study is not one of whoever prepared this.").await;
        }
        research
            .link_shop(&proposal.answered_by, &proposal.subject_id, tenant_id)
            .await?;
        proposals
            .record_applied(PROPOSALS_ACTOR, proposal_id)
            .await?;
        return Ok(());
    }
    if crate::aliexpress::proposed::is_kind(&proposal.kind) {
        return match crate::aliexpress::proposed::apply(store, tenant_id, &proposal, &held).await? {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if crate::shop_setup::is_kind(&proposal.kind) {
        // Made already, by this approval seen twice: nothing is left.
        if left(&held, &proposal.changes).is_empty() {
            proposals
                .record_applied(PROPOSALS_ACTOR, proposal_id)
                .await?;
            return Ok(());
        }
        return match Box::pin(crate::shop_setup::apply(store, tenant_id, &proposal, &held)).await? {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if crate::market_proposals::is_kind(&proposal.kind) {
        // Made already, by this approval seen twice: nothing is left.
        if left(&held, &proposal.changes).is_empty() {
            proposals
                .record_applied(PROPOSALS_ACTOR, proposal_id)
                .await?;
            return Ok(());
        }
        return match Box::pin(crate::market_proposals::apply(
            store, tenant_id, &proposal, &held,
        ))
        .await?
        {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if crate::wording::is_kind(&proposal.kind) {
        return match Box::pin(crate::wording::apply(store, tenant_id, &proposal, &held)).await? {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if crate::translating::is_kind(&proposal.kind) {
        // Written already, by this approval seen twice: nothing is left.
        if left(&held, &proposal.changes).is_empty() {
            proposals
                .record_applied(PROPOSALS_ACTOR, proposal_id)
                .await?;
            return Ok(());
        }
        return match Box::pin(crate::translating::apply(
            store, tenant_id, &proposal, &held,
        ))
        .await?
        {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if crate::replacements::proposed::is_kind(&proposal.kind) {
        // Offered already, by this approval seen twice: the shopper is
        // not mailed again.
        if left(&held, &proposal.changes).is_empty() {
            proposals
                .record_applied(PROPOSALS_ACTOR, proposal_id)
                .await?;
            return Ok(());
        }
        let Some(aliexpress) = aliexpress else {
            anyhow::bail!("no AliExpress app to check a replacement with");
        };
        // Kept off the stack: asking AliExpress about each choice makes
        // this the largest of the changes a pass may make.
        let offered = Box::pin(crate::replacements::proposed::apply(
            aliexpress,
            store,
            tenant_id,
            &proposal,
            &held,
            crate::auth::now(),
        ))
        .await?;
        return match offered {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    if crate::promotions::is_kind(&proposal.kind) {
        return match crate::promotions::apply(store, tenant_id, &proposal, &held).await? {
            crate::campaigns::Made::Done => {
                proposals
                    .record_applied(PROPOSALS_ACTOR, proposal_id)
                    .await?;
                Ok(())
            }
            crate::campaigns::Made::Refused(reason) => fail(&reason).await,
        };
    }
    match apply(&catalog, &proposal.answered_by, &proposal, &held).await {
        Ok(()) => {
            proposals
                .record_applied(PROPOSALS_ACTOR, proposal_id)
                .await?;
            tracing::info!(tenant = %tenant_id, proposal = %proposal_id, kind = %proposal.kind, "an approved change was made");
            Ok(())
        }
        Err(err) if err.is_store_fault() => Err(err.into()),
        Err(err) => fail(&format!("The shop refused it: {err}.")).await,
    }
}

#[cfg(test)]
mod tests {
    use evento::{Evento, Turso};
    use timada_catalog::CreateProduct;
    use timada_proposals::{KIND_PRODUCT, Prepare, ProposalError, SOURCE_PERSON};
    use timada_tenancy::CreateTenant;

    use super::*;
    use crate::auth::now;
    use crate::proposals::{Draft, Refusal, approve, prepare};

    const ALICE: &str = "user-alice";
    const BOB: &str = "user-bob";

    async fn store() -> Evento {
        Evento::new(Turso::in_memory_concurrent().await.unwrap())
    }

    /// A shop of Alice's; its id.
    async fn shop(store: &Evento) -> String {
        timada_tenancy::Command(store.clone())
            .create_tenant(CreateTenant {
                name: "Acme Moto".to_owned(),
                owner_user_id: ALICE.to_owned(),
            })
            .await
            .unwrap()
            .id
    }

    /// A product of the shop named "Gants", at 19.90 EUR; its id.
    async fn product(store: &Evento, shop: &str) -> String {
        let catalog = Catalog::new(store.clone(), shop);
        let product = catalog
            .create_product(
                ALICE,
                CreateProduct {
                    name: "Gants".to_owned(),
                    slug: None,
                },
            )
            .await
            .unwrap();
        catalog
            .price_product(ALICE, &product.id, 1990, "EUR")
            .await
            .unwrap();
        product.id
    }

    fn draft(kind: &str, subject_id: &str, values: &[(&str, &str)]) -> Draft {
        Draft {
            kind: kind.to_owned(),
            subject_id: subject_id.to_owned(),
            values: values
                .iter()
                .map(|(field, after)| ((*field).to_owned(), (*after).to_owned()))
                .collect(),
            reason: "Wording for the keyword.".to_owned(),
            source: SOURCE_PERSON.to_owned(),
            valid_until: None,
            ..Draft::default()
        }
    }

    async fn pass(store: &Evento) {
        subscription::<Evento>(
            store.clone(),
            Google::new(None, &Default::default()),
            None,
            None,
            "node-0".to_owned(),
        )
        .retry(0)
        .run_once(store)
        .await
        .unwrap();
    }

    async fn proposal(store: &Evento, shop: &str, id: &str) -> ProposalState {
        Proposals::new(store.clone(), shop)
            .load_proposal(id)
            .await
            .unwrap()
            .unwrap()
    }

    /// Bob prepares, Alice approves, with what she changed.
    async fn approved(store: &Evento, shop: &str, draft: Draft, edits: &[(&str, &str)]) -> String {
        let id = prepare(store, shop, BOB, draft, now()).await.unwrap();
        let waiting = proposal(store, shop, &id).await;
        let edits = edits
            .iter()
            .map(|(field, after)| ((*field).to_owned(), (*after).to_owned()))
            .collect();
        approve(store, shop, ALICE, &waiting, edits, now())
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn approved_values_are_written_and_nothing_before() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let catalog = Catalog::new(store.clone(), &shop);
        let id = prepare(
            &store,
            &shop,
            BOB,
            draft(
                KIND_PRODUCT,
                &product_id,
                &[
                    (FIELD_NAME, "  Gants moto été "),
                    (FIELD_DESCRIPTION, "Des gants légers."),
                    (FIELD_META_TITLE, "Gants moto été homologués"),
                    (FIELD_META_DESCRIPTION, ""),
                    (FIELD_PRICE, "24,5"),
                ],
            ),
            now(),
        )
        .await
        .unwrap();
        let waiting = proposal(&store, &shop, &id).await;
        // Recorded as the shop would keep them, against what it holds; the
        // field that would not change is left out.
        assert_eq!(waiting.subject_name, "Gants");
        assert_eq!(waiting.changes.len(), 4);
        assert_eq!(waiting.change(FIELD_NAME).unwrap().after, "Gants moto été");
        assert_eq!(waiting.change(FIELD_PRICE).unwrap().before, "19.90");
        assert_eq!(waiting.change(FIELD_PRICE).unwrap().after, "24.50");

        // Prepared is not applied: a pass finds nothing to do.
        pass(&store).await;
        let untouched = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(untouched.name, "Gants");
        assert_eq!(untouched.price.unwrap().amount_cents, 1990);

        approve(
            &store,
            &shop,
            ALICE,
            &waiting,
            vec![(FIELD_NAME.to_owned(), "Gants moto d'été".to_owned())],
            now(),
        )
        .await
        .unwrap();
        pass(&store).await;
        let changed = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(changed.name, "Gants moto d'été");
        assert_eq!(changed.slug, "gants-moto-d-ete");
        assert_eq!(changed.description, "Des gants légers.");
        assert_eq!(changed.meta_title, "Gants moto été homologués");
        assert_eq!(changed.price.unwrap().amount_cents, 2450);
        let applied = proposal(&store, &shop, &id).await;
        assert_eq!(applied.status, ProposalStatus::Applied);
        assert_eq!(applied.answered_by, ALICE);
        assert!(applied.edited);

        // Delivered again: nothing moves.
        let version = changed.aggregate_version;
        settle(&store, &Google::new(None, &Default::default()), &shop, &id)
            .await
            .unwrap();
        let again = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(again.aggregate_version, version);
    }

    /// A top-level category of the shop; its id.
    async fn category(store: &Evento, shop: &str, name: &str) -> String {
        Catalog::new(store.clone(), shop)
            .create_category(
                ALICE,
                timada_catalog::CreateCategory {
                    name: name.to_owned(),
                    slug: None,
                    parent_id: None,
                },
            )
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn a_product_moves_loses_variants_and_is_retired_once_approved() {
        use timada_catalog::{DefineVariant, OptionSelection};
        use timada_proposals::{VARIANT_REMOVED, variant_field};

        let store = store().await;
        let shop = shop(&store).await;
        let catalog = Catalog::new(store.clone(), &shop);
        let (gants, bottes) = (
            category(&store, &shop, "Gants").await,
            category(&store, &shop, "Bottes").await,
        );
        let product_id = catalog
            .create_product(
                ALICE,
                CreateProduct {
                    name: "Bottes cuir".to_owned(),
                    slug: None,
                },
            )
            .await
            .unwrap()
            .id;
        catalog
            .categorize_product(ALICE, &product_id, &gants)
            .await
            .unwrap();
        let size = catalog
            .define_option(
                ALICE,
                &product_id,
                "Taille",
                vec!["42".to_owned(), "47".to_owned()],
            )
            .await
            .unwrap();
        let mut variants = Vec::new();
        for (value, cents) in [("42", 6_290), ("47", 18_090)] {
            let id = catalog
                .define_variant(
                    ALICE,
                    &product_id,
                    DefineVariant {
                        selections: vec![OptionSelection {
                            option_id: size.clone(),
                            value: value.to_owned(),
                        }],
                        sku: None,
                        amount_cents: cents,
                        currency: "EUR".to_owned(),
                        image_id: None,
                    },
                )
                .await
                .unwrap();
            variants.push(id);
        }

        // Misfiled: it moves, and the dear variant goes, in one proposal.
        let costly = variant_field(&variants[1]);
        let id = approved(
            &store,
            &shop,
            draft(
                KIND_PRODUCT,
                &product_id,
                &[(FIELD_CATEGORIES, &bottes), (&costly, "removed")],
            ),
            &[],
        )
        .await;
        let waiting = proposal(&store, &shop, &id).await;
        assert_eq!(waiting.change(FIELD_CATEGORIES).unwrap().before, gants);
        assert_eq!(waiting.change(&costly).unwrap().after, VARIANT_REMOVED);
        pass(&store).await;
        let moved = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(moved.filed, vec![bottes.clone()]);
        assert_eq!(moved.variants.len(), 1);
        assert_eq!(moved.variants[0].id, variants[0]);
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );
        // Seen again by another node: nothing moves, and it stays applied.
        let version = moved.aggregate_version;
        settle(&store, &Google::new(None, &Default::default()), &shop, &id)
            .await
            .unwrap();
        let again = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(again.aggregate_version, version);

        // A category that is not the shop's, or a variant it does not
        // have, is refused when prepared.
        for values in [
            vec![(FIELD_CATEGORIES, "01NOSUCHCATEGORY")],
            vec![("variant:01NOSUCHVARIANT", "removed")],
            vec![(FIELD_REMOVED, "maybe")],
        ] {
            let refused = prepare(
                &store,
                &shop,
                BOB,
                draft(KIND_PRODUCT, &product_id, &values),
                now(),
            )
            .await;
            assert!(refused.is_err(), "{values:?}");
        }

        // Retired with its name changed: the name is written first.
        let id = approved(
            &store,
            &shop,
            draft(
                KIND_PRODUCT,
                &product_id,
                &[(FIELD_REMOVED, "Yes"), (FIELD_NAME, "Bottes (retirées)")],
            ),
            &[],
        )
        .await;
        pass(&store).await;
        let retired = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert!(retired.is_archived());
        assert_eq!(retired.name, "Bottes (retirées)");
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );
        // Nothing brings it back.
        let back = prepare(
            &store,
            &shop,
            BOB,
            draft(KIND_PRODUCT, &product_id, &[(FIELD_REMOVED, "no")]),
            now(),
        )
        .await;
        assert!(matches!(
            back,
            Err(Refusal::Catalog(CatalogError::Archived))
        ));
    }

    #[tokio::test]
    async fn a_category_moves_takes_questions_leaves_ads_and_is_retired_once_approved() {
        use timada_proposals::{ADS_KEPT_OUT, KIND_CATEGORY};

        let store = store().await;
        let shop = shop(&store).await;
        let catalog = Catalog::new(store.clone(), &shop);
        let (chaussures, bottes) = (
            category(&store, &shop, "Chaussures").await,
            category(&store, &shop, "Bottes").await,
        );
        let id = approved(
            &store,
            &shop,
            draft(
                KIND_CATEGORY,
                &bottes,
                &[
                    (FIELD_PARENT, &chaussures),
                    (FIELD_ADS, "Kept out"),
                    (
                        FIELD_QUESTIONS,
                        "Quelle  pointure ?\nPrenez votre taille.\n\n\nCuir ou synthétique ?\nLes deux.\nSelon le modèle.",
                    ),
                ],
            ),
            &[],
        )
        .await;
        let waiting = proposal(&store, &shop, &id).await;
        assert_eq!(waiting.change(FIELD_ADS).unwrap().after, ADS_KEPT_OUT);
        // Kept as the category's own form would write them.
        assert_eq!(
            waiting.change(FIELD_QUESTIONS).unwrap().after,
            "Quelle pointure ?\nPrenez votre taille.\n\nCuir ou synthétique ?\nLes deux.\nSelon le modèle."
        );
        pass(&store).await;
        let moved = catalog.load_category(&bottes).await.unwrap().unwrap();
        assert_eq!(moved.parent_id.as_deref(), Some(chaussures.as_str()));
        assert!(moved.out_of_ads);
        assert_eq!(moved.questions.len(), 2);
        assert_eq!(moved.questions[1].answer, "Les deux.\nSelon le modèle.");
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );

        // Under itself, or under what sits below it: refused when prepared.
        for parent in [&chaussures, &bottes] {
            let refused = prepare(
                &store,
                &shop,
                BOB,
                draft(KIND_CATEGORY, &chaussures, &[(FIELD_PARENT, parent)]),
                now(),
            )
            .await;
            assert!(
                matches!(refused, Err(Refusal::Catalog(CatalogError::CategoryCycle))),
                "{refused:?}"
            );
        }

        // Back to the top level, then retired.
        let id = approved(
            &store,
            &shop,
            draft(
                KIND_CATEGORY,
                &bottes,
                &[(FIELD_PARENT, ""), (FIELD_REMOVED, "yes")],
            ),
            &[],
        )
        .await;
        pass(&store).await;
        let retired = catalog.load_category(&bottes).await.unwrap().unwrap();
        assert!(retired.archived);
        assert_eq!(retired.parent_id, None);
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );
    }

    #[tokio::test]
    async fn what_an_agent_wrote_is_declared_as_written_by_a_machine() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let catalog = Catalog::new(store.clone(), &shop);
        // A member's own words are theirs.
        approved(
            &store,
            &shop,
            draft(KIND_PRODUCT, &product_id, &[(FIELD_NAME, "Gants moto")]),
            &[],
        )
        .await;
        pass(&store).await;
        let own = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert!(!own.ai_title && !own.ai_description);

        let mut written = draft(
            KIND_PRODUCT,
            &product_id,
            &[(FIELD_DESCRIPTION, "Des gants légers pour l'été.")],
        );
        written.source = "agent Claude".to_owned();
        approved(&store, &shop, written, &[]).await;
        pass(&store).await;
        let marked = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert!(marked.ai_description);
        assert!(!marked.ai_title);

        // A price says nothing of who wrote the texts.
        let mut priced = draft(KIND_PRODUCT, &product_id, &[(FIELD_PRICE, "21.90")]);
        priced.source = "agent Claude".to_owned();
        approved(&store, &shop, priced, &[]).await;
        pass(&store).await;
        let after = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert!(!after.ai_title);
    }

    #[tokio::test]
    async fn a_value_the_shop_would_refuse_is_refused_when_prepared() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let refused = |values: &'static [(&'static str, &'static str)]| {
            let store = store.clone();
            let shop = shop.clone();
            let product_id = product_id.clone();
            async move {
                prepare(
                    &store,
                    &shop,
                    BOB,
                    draft(KIND_PRODUCT, &product_id, values),
                    now(),
                )
                .await
                .unwrap_err()
                .code()
            }
        };
        assert_eq!(
            refused(&[(FIELD_NAME, " ")]).await,
            Some("invalid_product_name")
        );
        assert_eq!(
            refused(&[(FIELD_PRICE, "cheap")]).await,
            Some("invalid_amount")
        );
        assert_eq!(
            refused(&[(FIELD_NAME, "Gants")]).await,
            Some("proposal_nothing_to_change")
        );
        // A product has no text below its products, and a variant it does
        // not have has no price.
        assert_eq!(
            refused(&[(FIELD_BODY, "Texte")]).await,
            Some("proposal_invalid_changes")
        );
        assert_eq!(
            refused(&[("price:nope", "12")]).await,
            Some("proposal_invalid_changes")
        );
        let missing = prepare(
            &store,
            &shop,
            BOB,
            draft(KIND_PRODUCT, "nope", &[(FIELD_NAME, "Gants moto")]),
            now(),
        )
        .await;
        assert!(matches!(missing, Err(Refusal::SubjectMissing)));
        let ads = prepare(
            &store,
            &shop,
            BOB,
            draft(
                timada_proposals::KIND_ADS_BID,
                "campaign-1",
                &[("max_cpc", "0.40")],
            ),
            now(),
        )
        .await;
        // A bid of a campaign the shop does not have.
        assert!(matches!(ads, Err(Refusal::SubjectMissing)));
    }

    /// #1207: the price a reduction is shown against is proposed as the
    /// product's page sets it, and refused as it refuses it.
    #[tokio::test]
    async fn a_reduction_is_proposed_against_a_price_shoppers_had() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let catalog = Catalog::new(store.clone(), &shop);
        let compare_at = timada_proposals::FIELD_COMPARE_AT;
        let refused = async |values: &[(&str, &str)]| {
            prepare(
                &store,
                &shop,
                BOB,
                draft(KIND_PRODUCT, &product_id, values),
                now(),
            )
            .await
            .unwrap_err()
            .code()
        };
        // A draft was on sale at nothing: no reduction to announce.
        assert_eq!(
            refused(&[(compare_at, "24.90")]).await,
            Some("no_earlier_price")
        );
        catalog.publish_product(ALICE, &product_id).await.unwrap();
        // On sale at 19.90 alone, then lowered to 14.90.
        catalog
            .price_product(ALICE, &product_id, 1490, "EUR")
            .await
            .unwrap();
        // Not above the price, above what it was on sale at, no amount.
        assert_eq!(
            refused(&[(compare_at, "14.90")]).await,
            Some("compare_at_not_above")
        );
        assert_eq!(
            refused(&[(compare_at, "24.90")]).await,
            Some("compare_at_above_earlier")
        );
        assert_eq!(
            refused(&[(compare_at, "dear")]).await,
            Some("invalid_amount")
        );
        // With a new price, both are read as they will stand.
        assert_eq!(
            refused(&[(FIELD_PRICE, "12.90"), (compare_at, "12.00")]).await,
            Some("compare_at_not_above")
        );
        assert_eq!(
            refused(&[(FIELD_PRICE, "12.90"), (compare_at, "19.90")]).await,
            Some("compare_at_above_earlier"),
            "14.90 is the lowest of the days before it"
        );
        // Restating the price it has hides nothing of the limit.
        assert_eq!(
            refused(&[(FIELD_PRICE, "14.90"), (compare_at, "24.90")]).await,
            Some("compare_at_above_earlier")
        );

        let id = approved(
            &store,
            &shop,
            draft(KIND_PRODUCT, &product_id, &[(compare_at, "19,9")]),
            &[],
        )
        .await;
        let waiting = proposal(&store, &shop, &id).await;
        let change = waiting.change(compare_at).unwrap();
        assert_eq!(
            (change.before.as_str(), change.after.as_str()),
            ("", "19.90")
        );
        pass(&store).await;
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );
        let reduced = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(reduced.compare_at(None), Some(1990));
        assert_eq!(reduced.price.unwrap().amount_cents, 1490);

        // A price and the reduction in one proposal: the price is written
        // first, and the reduction measured from what it was on sale at.
        let id = approved(
            &store,
            &shop,
            draft(
                KIND_PRODUCT,
                &product_id,
                &[(FIELD_PRICE, "11.90"), (compare_at, "14.90")],
            ),
            &[],
        )
        .await;
        pass(&store).await;
        let settled = proposal(&store, &shop, &id).await;
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        let lower = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(lower.price.as_ref().unwrap().amount_cents, 1190);
        assert_eq!(lower.compare_at(None), Some(1490));

        // Empty announces none.
        let id = approved(
            &store,
            &shop,
            draft(KIND_PRODUCT, &product_id, &[(compare_at, "")]),
            &[],
        )
        .await;
        pass(&store).await;
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );
        let plain = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(plain.compare_at(None), None);
    }

    /// A new price and a reduction the shop refuses: refused when it is
    /// prepared and when it is approved, and nothing of it is written were
    /// it found at the last moment only.
    #[tokio::test]
    async fn a_reduction_the_shop_refuses_leaves_the_price_as_it_was() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let catalog = Catalog::new(store.clone(), &shop);
        let compare_at = timada_proposals::FIELD_COMPARE_AT;
        catalog.publish_product(ALICE, &product_id).await.unwrap();
        // Always on sale at 19.90.
        let asked = |price: &str, from: &str| {
            draft(
                KIND_PRODUCT,
                &product_id,
                &[
                    (FIELD_PRICE, price),
                    (compare_at, from),
                    (FIELD_META_TITLE, "Gants moto cuir"),
                ],
            )
        };
        // A price raised has no reduction to show either.
        for (price, from) in [("14.90", "24.90"), ("24.90", "29.90")] {
            let refused = prepare(&store, &shop, BOB, asked(price, from), now())
                .await
                .unwrap_err();
            assert_eq!(
                refused.code(),
                Some("compare_at_above_earlier"),
                "{price} {from}"
            );
        }

        // What the member types is held to the same.
        let id = prepare(&store, &shop, BOB, asked("14.90", "19.90"), now())
            .await
            .unwrap();
        let waiting = proposal(&store, &shop, &id).await;
        let edits = vec![(compare_at.to_owned(), "24.90".to_owned())];
        let refused = approve(&store, &shop, ALICE, &waiting, edits, now())
            .await
            .unwrap_err();
        assert_eq!(refused.code(), Some("compare_at_above_earlier"));
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Waiting
        );

        // Found at the last moment only: a proposal as one recorded before
        // the limit was read with the new price.
        let held = crate::proposals::subject(&store, &shop, KIND_PRODUCT, &product_id, None)
            .await
            .unwrap()
            .unwrap();
        let mut late = waiting.clone();
        for change in &mut late.changes {
            if change.field == compare_at {
                change.after = "24.90".to_owned();
            }
        }
        let refused = apply(&catalog, ALICE, &late, &held).await.unwrap_err();
        assert!(
            matches!(refused, CatalogError::CompareAtAboveEarlier),
            "{refused:?}"
        );
        let kept = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(kept.price.as_ref().unwrap().amount_cents, 1990);
        assert_eq!(kept.compare_at(None), None);
        assert_eq!(kept.meta_title, "");

        // As it was prepared, it goes through whole.
        approve(&store, &shop, ALICE, &waiting, Vec::new(), now())
            .await
            .unwrap();
        pass(&store).await;
        let settled = proposal(&store, &shop, &id).await;
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        let reduced = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(reduced.price.as_ref().unwrap().amount_cents, 1490);
        assert_eq!(reduced.compare_at(None), Some(1990));
        assert_eq!(reduced.meta_title, "Gants moto cuir");
    }

    #[tokio::test]
    async fn a_target_changed_meanwhile_is_not_written_over() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let catalog = Catalog::new(store.clone(), &shop);

        // Changed between the approval and the pass.
        let late = approved(
            &store,
            &shop,
            draft(KIND_PRODUCT, &product_id, &[(FIELD_NAME, "Gants moto")]),
            &[],
        )
        .await;
        catalog
            .rename_product(ALICE, &product_id, "Gants cuir")
            .await
            .unwrap();
        pass(&store).await;
        let ended = proposal(&store, &shop, &late).await;
        assert_eq!(ended.status, ProposalStatus::OutOfDate);
        assert_eq!(ended.note, "name: Gants cuir");
        let product = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(product.name, "Gants cuir");

        // Changed before the member answers: they are told, and it ends.
        let id = prepare(
            &store,
            &shop,
            BOB,
            draft(
                KIND_PRODUCT,
                &product_id,
                &[(FIELD_NAME, "Gants cuir noir")],
            ),
            now(),
        )
        .await
        .unwrap();
        catalog
            .rename_product(ALICE, &product_id, "Gants cuir marron")
            .await
            .unwrap();
        let waiting = proposal(&store, &shop, &id).await;
        let answered = approve(&store, &shop, ALICE, &waiting, vec![], now()).await;
        assert!(matches!(answered, Err(Refusal::OutOfDate)));
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::OutOfDate
        );
        // Answered: not approved a second time.
        let again = approve(&store, &shop, ALICE, &waiting, vec![], now()).await;
        assert!(matches!(
            again,
            Err(Refusal::Proposal(ProposalError::NotWaiting)) | Err(Refusal::OutOfDate)
        ));
        pass(&store).await;
        let product = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(product.name, "Gants cuir marron");
    }

    /// A node stopped after one of two fields: the next pass makes the
    /// other and says so.
    #[tokio::test]
    async fn a_change_made_in_part_is_finished() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let catalog = Catalog::new(store.clone(), &shop);
        let id = approved(
            &store,
            &shop,
            draft(
                KIND_PRODUCT,
                &product_id,
                &[
                    (FIELD_NAME, "Gants moto"),
                    (FIELD_DESCRIPTION, "Des gants."),
                ],
            ),
            &[],
        )
        .await;
        catalog
            .describe_product(ALICE, &product_id, "Des gants.")
            .await
            .unwrap();
        pass(&store).await;
        let product = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(product.name, "Gants moto");
        assert_eq!(product.description, "Des gants.");
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );
    }

    /// What the writer drafted is declared as machine-written once it is
    /// applied; what a member wrote is not.
    #[tokio::test]
    async fn a_text_the_writer_drafted_is_declared_as_such() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let catalog = Catalog::new(store.clone(), &shop);
        approved(
            &store,
            &shop,
            draft(
                KIND_PRODUCT,
                &product_id,
                &[(FIELD_META_TITLE, "Gants moto")],
            ),
            &[],
        )
        .await;
        pass(&store).await;
        let product = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert!(!product.ai_title && !product.ai_description);

        let mut drafted = draft(KIND_PRODUCT, &product_id, &[(FIELD_NAME, "Gants moto été")]);
        drafted.source = timada_writer::WRITER_SOURCE.to_owned();
        approved(&store, &shop, drafted, &[]).await;
        pass(&store).await;
        let product = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert_eq!(product.name, "Gants moto été");
        assert!(product.ai_title);
        assert!(!product.ai_description);

        // A drafted description joins the name.
        let mut drafted = draft(
            KIND_PRODUCT,
            &product_id,
            &[(FIELD_DESCRIPTION, "Des gants légers.")],
        );
        drafted.source = timada_writer::WRITER_SOURCE.to_owned();
        approved(&store, &shop, drafted, &[]).await;
        pass(&store).await;
        let product = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert!(product.ai_title && product.ai_description);
    }

    /// A translation the writer drafted, or an agent proposed, is declared
    /// as machine-written in its language, text by text; what a member
    /// proposes there keeps the marks as they are, and the product's own
    /// are never touched.
    #[tokio::test]
    async fn a_translation_a_machine_wrote_is_declared_in_its_language() {
        use timada_catalog::TranslationKind;
        use timada_proposals::{KIND_PRODUCT_TRANSLATION, translation_subject};

        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        timada_pages::Command::new(store.clone(), &shop)
            .set_languages(ALICE, "fr", &["de".to_owned()])
            .await
            .unwrap();
        let catalog = Catalog::new(store.clone(), &shop);
        let subject = translation_subject(&product_id, "de");
        let german = async || {
            catalog
                .load_translation(TranslationKind::Product, &product_id, "de")
                .await
                .unwrap()
                .unwrap()
        };

        // A member names it in German: nothing is declared.
        approved(
            &store,
            &shop,
            draft(
                KIND_PRODUCT_TRANSLATION,
                &subject,
                &[(FIELD_NAME, "Handschuhe")],
            ),
            &[],
        )
        .await;
        pass(&store).await;
        let said = german().await;
        assert_eq!(said.name, "Handschuhe");
        assert!(!said.ai_name && !said.ai_description);

        // The writer drafts its description: that text alone is marked.
        let mut drafted = draft(
            KIND_PRODUCT_TRANSLATION,
            &subject,
            &[(FIELD_DESCRIPTION, "Leichte Handschuhe.")],
        );
        drafted.source = timada_writer::WRITER_SOURCE.to_owned();
        let id = approved(&store, &shop, drafted, &[]).await;
        pass(&store).await;
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );
        let said = german().await;
        assert_eq!(said.description, "Leichte Handschuhe.");
        assert!(!said.ai_name && said.ai_description);

        // A member's change to another text keeps what is said.
        approved(
            &store,
            &shop,
            draft(
                KIND_PRODUCT_TRANSLATION,
                &subject,
                &[(FIELD_META_TITLE, "Handschuhe kaufen")],
            ),
            &[],
        )
        .await;
        pass(&store).await;
        let said = german().await;
        assert_eq!(said.meta_title, "Handschuhe kaufen");
        assert!(!said.ai_name && said.ai_description);

        // A drafted name joins the description.
        let mut drafted = draft(
            KIND_PRODUCT_TRANSLATION,
            &subject,
            &[(FIELD_NAME, "Motorradhandschuhe")],
        );
        drafted.source = timada_writer::WRITER_SOURCE.to_owned();
        approved(&store, &shop, drafted, &[]).await;
        pass(&store).await;
        let said = german().await;
        assert!(said.ai_name && said.ai_description);

        // The product itself, which a person wrote, says nothing.
        let product = catalog.load_product(&product_id).await.unwrap().unwrap();
        assert!(!product.ai_title && !product.ai_description);
    }

    #[tokio::test]
    async fn a_category_is_created_once_as_a_draft() {
        let store = store().await;
        let shop = shop(&store).await;
        let catalog = Catalog::new(store.clone(), &shop);
        let new = || {
            draft(
                KIND_NEW_CATEGORY,
                "",
                &[
                    (FIELD_NAME, "Gants moto"),
                    (FIELD_META_TITLE, "Gants moto homologués"),
                ],
            )
        };
        let id = approved(&store, &shop, new(), &[]).await;
        assert_eq!(proposal(&store, &shop, &id).await.subject_name, "Top level");
        pass(&store).await;
        settle(&store, &Google::new(None, &Default::default()), &shop, &id)
            .await
            .unwrap();
        let category = catalog
            .load_category(&proposed_category_id(&id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(category.name, "Gants moto");
        assert_eq!(category.slug, "gants-moto");
        assert_eq!(category.meta_title, "Gants moto homologués");
        assert!(category.draft);
        assert_eq!(category.parent_id, None);
        assert_eq!(
            proposal(&store, &shop, &id).await.status,
            ProposalStatus::Applied
        );

        // A child under it; and the same name again, whose address is
        // taken: the shop's refusal is the proposal's outcome.
        let child = approved(
            &store,
            &shop,
            draft(
                KIND_NEW_CATEGORY,
                &category.id,
                &[(FIELD_NAME, "Gants été")],
            ),
            &[],
        )
        .await;
        let twin = approved(&store, &shop, new(), &[]).await;
        pass(&store).await;
        let under = catalog
            .load_category(&proposed_category_id(&child))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(under.parent_id.as_deref(), Some(category.id.as_str()));
        assert_eq!(
            proposal(&store, &shop, &child).await.subject_name,
            "Gants moto"
        );
        let failed = proposal(&store, &shop, &twin).await;
        assert_eq!(failed.status, ProposalStatus::Failed);
        assert!(
            failed.note.starts_with("The shop refused it:"),
            "{}",
            failed.note
        );
    }

    #[tokio::test]
    async fn a_suspended_shop_fails_the_change_and_a_bid_with_no_campaign_ends() {
        let store = store().await;
        let shop = shop(&store).await;
        let product_id = product(&store, &shop).await;
        let id = approved(
            &store,
            &shop,
            draft(KIND_PRODUCT, &product_id, &[(FIELD_NAME, "Gants moto")]),
            &[],
        )
        .await;
        timada_tenancy::Command(store.clone())
            .suspend_tenant(&shop, "unpaid")
            .await
            .unwrap();
        pass(&store).await;
        let failed = proposal(&store, &shop, &id).await;
        assert_eq!(failed.status, ProposalStatus::Failed);
        assert_eq!(failed.note, SUSPENDED);
        let product = Catalog::new(store.clone(), &shop)
            .load_product(&product_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(product.name, "Gants");

        // A bid of a campaign the shop does not have: the member who
        // approves is told, and it ends.
        let proposals = Proposals::new(store.clone(), &shop);
        let bid = proposals
            .prepare(
                "rule:bids",
                Prepare {
                    kind: timada_proposals::KIND_ADS_BID.to_owned(),
                    subject_id: "campaign-1".to_owned(),
                    subject_name: "Campaign".to_owned(),
                    changes: vec![Change {
                        field: "max_cpc".to_owned(),
                        before: "0.30".to_owned(),
                        after: "0.40".to_owned(),
                    }],
                    reason: "ROAS 4.1 over 30 days.".to_owned(),
                    source: "bid rule".to_owned(),
                    valid_until: None,
                    ..Prepare::default()
                },
                now(),
            )
            .await
            .unwrap();
        let waiting = proposal(&store, &shop, &bid).await;
        let ended = approve(&store, &shop, ALICE, &waiting, vec![], now()).await;
        assert!(matches!(ended, Err(Refusal::OutOfDate)));
        assert_eq!(
            proposal(&store, &shop, &bid).await.status,
            ProposalStatus::OutOfDate
        );
        // Approved on the stream by a node that read it before: the saga
        // finds it answered and asks Google nothing.
        settle(&store, &Google::new(None, &Default::default()), &shop, &bid)
            .await
            .unwrap();
    }
}
