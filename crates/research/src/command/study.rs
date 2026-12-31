//! What the owner does to a study itself: start it, on its own, from the
//! main keywords of another or as another made again for a country, rename
//! it, give it one more seed, delete it.

use evento::Executor;

use crate::aggregator::{
    CountryOf, Created, Deleted, InputsSet, NarrowedFrom, Renamed, SeedAdded, SeedPair,
};
use crate::error::ResearchError;
use crate::value_object::{
    MAX_SEEDS, new_study_id, normalize_country, normalize_language, normalize_name, normalize_seed,
    normalize_seeds, normalize_words,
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

/// A study to make again for another country: the same niche, searched
/// elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountryStudy {
    pub name: String,
    /// Two letters (`DE`).
    pub country: String,
    /// `de`.
    pub language: String,
    /// What the country searches: one seed at least; blank ones are passed
    /// over. A word-for-word rendering of the source's seeds is not what a
    /// country types, so they are the caller's to give, never worked out
    /// here.
    pub seeds: Vec<CountrySeed>,
    /// The words that drop a keyword, in the country's language; `None`
    /// keeps the source's as they are. They go with what the source said
    /// of its sale: a source nothing was said of gives a bare study, which
    /// can keep none, and words given for it are refused
    /// (`WordsWithoutSale`) rather than dropped.
    pub excluded_words: Option<Vec<String>>,
    /// The VAT rate in a price there, in basis points; `None` keeps the
    /// source's.
    pub vat_bps: Option<u32>,
}

/// One seed of a study made for another country.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountrySeed {
    /// What the country searches.
    pub seed: String,
    /// The seed of the source it stands for; `None` for one the country
    /// has of its own. One the source does not hold counts as none.
    pub from: Option<String>,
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

    /// Makes `source_id`, a study of the actor's, again for another country
    /// or another language: the seeds the caller gives, each naming the
    /// seed of the source it stands for, and what the source said of its
    /// sale, its brands and its count of products at the supplier as a
    /// starting point (the supplier is the same one, where a narrower niche
    /// has its own count). The new study names the source and the study the
    /// niche was first studied in, so the countries of one niche are read
    /// side by side. Nothing is fetched yet, as for a study started on its
    /// own, and no search of first results is taken over: another country
    /// has other first results.
    pub async fn study_for_country(
        &self,
        actor_user_id: &str,
        source_id: &str,
        input: CountryStudy,
        routing_key: Option<String>,
    ) -> Result<StudyState, ResearchError> {
        let name = normalize_name(&input.name)?;
        let country = normalize_country(&input.country)?;
        let language = normalize_language(&input.language)?;
        let excluded_words = input
            .excluded_words
            .as_deref()
            .map(normalize_words)
            .transpose()?;
        if input.vat_bps.is_some_and(|bps| bps > 10_000) {
            return Err(ResearchError::InvalidRate);
        }
        let source = self.require_owned(source_id, actor_user_id).await?;
        if source.country == country && source.language == language {
            return Err(ResearchError::SamePlace);
        }
        // Said rather than dropped: the words would be gone from the new
        // study with nothing to tell its caller (#1115).
        if source.inputs_set_at.is_none()
            && excluded_words
                .as_ref()
                .is_some_and(|words| !words.is_empty())
        {
            return Err(ResearchError::WordsWithoutSale);
        }
        // Each seed once, in the order given, with the first seed of the
        // source said to stand behind it.
        let mut seeds: Vec<String> = Vec::new();
        let mut pairs: Vec<SeedPair> = Vec::new();
        for given in &input.seeds {
            if given.seed.trim().is_empty() {
                continue;
            }
            let seed = normalize_seed(&given.seed)?;
            if seeds.contains(&seed) {
                continue;
            }
            let from = given
                .from
                .as_deref()
                .and_then(|from| normalize_seed(from).ok())
                .filter(|from| source.seed(from).is_some());
            if let Some(from) = from {
                pairs.push(SeedPair {
                    from,
                    seed: seed.clone(),
                });
            }
            seeds.push(seed);
        }
        if seeds.is_empty() {
            return Err(ResearchError::NoSeed);
        }
        if seeds.len() > MAX_SEEDS {
            return Err(ResearchError::TooManySeeds);
        }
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
            })
            .event(&CountryOf {
                source: source.id.clone(),
                origin: source.origin().to_owned(),
                pairs,
                made_by: actor_user_id.to_owned(),
            });
        for seed in seeds {
            write.event(&SeedAdded {
                seed,
                added_by: actor_user_id.to_owned(),
            });
        }
        // A source nothing was said of leaves the new study as bare.
        if source.inputs_set_at.is_some() {
            let said = &source.inputs;
            write.event(&InputsSet {
                currency: said.sale.currency.clone(),
                price_cents: said.sale.price_cents,
                cost_cents: said.sale.cost_cents,
                shipping_cents: said.sale.shipping_cents,
                import_cents: said.sale.import_cents,
                import_bps: said.sale.import_bps,
                vat_bps: input.vat_bps.unwrap_or(said.sale.vat_bps),
                fixed_cents: said.sale.fixed_cents,
                payment_fee_bps: said.sale.payment_fee_bps,
                payment_fee_cents: said.sale.payment_fee_cents,
                brands: said.brands.clone(),
                excluded_words: excluded_words.unwrap_or_else(|| said.excluded_words.clone()),
                supplier_products: said.supplier_products,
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
