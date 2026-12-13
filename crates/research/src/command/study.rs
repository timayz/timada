//! What the owner does to a study itself: start it, on its own or from the
//! main keywords of another, rename it, give it one more seed, delete it.

use evento::Executor;

use crate::aggregator::{Created, Deleted, InputsSet, NarrowedFrom, Renamed, SeedAdded};
use crate::error::ResearchError;
use crate::value_object::{
    MAX_SEEDS, new_study_id, normalize_country, normalize_language, normalize_name, normalize_seed,
    normalize_seeds,
};

use super::{Command, Step, StudyState};

/// A study to start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateStudy {
    pub name: String,
    /// One at least; blank ones are passed over.
    pub seeds: Vec<String>,
    /// Two letters (`FR`).
    pub country: String,
    /// `fr`.
    pub language: String,
}

/// A study to start from main keywords of another: a narrower niche.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NarrowStudy {
    pub name: String,
    /// The keywords of the parent it starts from, its seeds: one at least;
    /// blank ones are passed over. Which of the parent's keywords they are
    /// is the caller's to say: the ones no specialist holds are worked out
    /// from the read model and the owner's marks.
    pub seeds: Vec<String>,
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Starts a study, the actor its owner. Nothing is fetched yet: the
    /// owner asks for the keywords, each seed a paid call.
    pub async fn create_study(
        &self,
        actor_user_id: &str,
        input: CreateStudy,
        routing_key: Option<String>,
    ) -> Result<StudyState, ResearchError> {
        let name = normalize_name(&input.name)?;
        let country = normalize_country(&input.country)?;
        let language = normalize_language(&input.language)?;
        let seeds = normalize_seeds(&input.seeds)?;
        let study_id = new_study_id();
        let mut write = evento::append(&study_id);
        write
            .original_version(0)
            .routing_key_opt(routing_key)
            .event(&Created {
                name,
                country,
                language,
                created_by: actor_user_id.to_owned(),
            });
        for seed in seeds {
            write.event(&SeedAdded {
                seed,
                added_by: actor_user_id.to_owned(),
            });
        }
        write.commit(&self.0).await?;
        self.require_owned(&study_id, actor_user_id).await
    }

    /// Starts a study from keywords of `parent_id`, a study of the actor's:
    /// searched in the parent's country and language, and with what the
    /// parent said of its sale, its brands and its excluded words as a
    /// starting point. How many products the supplier has is not copied: a
    /// narrower niche has its own count. It keeps where it was narrowed
    /// from. Nothing is fetched yet, as for a study started on its own.
    pub async fn narrow_study(
        &self,
        actor_user_id: &str,
        parent_id: &str,
        input: NarrowStudy,
        routing_key: Option<String>,
    ) -> Result<StudyState, ResearchError> {
        let name = normalize_name(&input.name)?;
        let seeds = normalize_seeds(&input.seeds)?;
        let parent = self.require_owned(parent_id, actor_user_id).await?;
        let study_id = new_study_id();
        let mut write = evento::append(&study_id);
        write
            .original_version(0)
            .routing_key_opt(routing_key)
            .event(&Created {
                name,
                country: parent.country.clone(),
                language: parent.language.clone(),
                created_by: actor_user_id.to_owned(),
            })
            .event(&NarrowedFrom {
                parent: parent.id.clone(),
                narrowed_by: actor_user_id.to_owned(),
            });
        for seed in seeds {
            write.event(&SeedAdded {
                seed,
                added_by: actor_user_id.to_owned(),
            });
        }
        // A parent nothing was said of leaves the new study as bare.
        if parent.inputs_set_at.is_some() {
            let said = &parent.inputs;
            write.event(&InputsSet {
                currency: said.sale.currency.clone(),
                price_cents: said.sale.price_cents,
                cost_cents: said.sale.cost_cents,
                shipping_cents: said.sale.shipping_cents,
                import_cents: said.sale.import_cents,
                import_bps: said.sale.import_bps,
                vat_bps: said.sale.vat_bps,
                fixed_cents: said.sale.fixed_cents,
                payment_fee_bps: said.sale.payment_fee_bps,
                payment_fee_cents: said.sale.payment_fee_cents,
                brands: said.brands.clone(),
                excluded_words: said.excluded_words.clone(),
                supplier_products: None,
                usd_micros: said.usd_micros,
                set_by: actor_user_id.to_owned(),
            });
        }
        write.commit(&self.0).await?;
        self.require_owned(&study_id, actor_user_id).await
    }

    /// Renames the study; the same name is a no-op.
    pub async fn rename_study(
        &self,
        actor_user_id: &str,
        study_id: &str,
        name: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        let name = normalize_name(name)?;
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            if study.name == name {
                return Ok(Step::Leave(()));
            }
            write.event(&Renamed {
                name: name.clone(),
                renamed_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }

    /// Gives the study one more seed; one it already holds is a no-op.
    /// Its keywords are fetched when the owner asks.
    pub async fn add_seed(
        &self,
        actor_user_id: &str,
        study_id: &str,
        seed: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        let seed = normalize_seed(seed)?;
        self.settle_owned(actor_user_id, study_id, routing_key, |study, write| {
            if study.seed(&seed).is_some() {
                return Ok(Step::Leave(()));
            }
            if study.seeds.len() >= MAX_SEEDS {
                return Err(ResearchError::TooManySeeds);
            }
            write.event(&SeedAdded {
                seed: seed.clone(),
                added_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }

    /// Deletes the study: it is gone for its owner, and a fetch on its way
    /// records nothing.
    pub async fn delete_study(
        &self,
        actor_user_id: &str,
        study_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), ResearchError> {
        self.settle_owned(actor_user_id, study_id, routing_key, |_, write| {
            write.event(&Deleted {
                deleted_by: actor_user_id.to_owned(),
            });
            Ok(Step::Write(()))
        })
        .await
    }
}
