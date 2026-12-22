//! Write side: the command gateway and the strict write model it loads.
//!
//! The write model folds *all* events of a study (`strict()`), so the
//! version it observes, and `write()` sends as `original_version`, never
//! goes stale. It keeps where each seed's fetch stands and how many rows it
//! gave, never the rows themselves: those are the read model's. The same
//! goes for the main keywords whose first results were asked for. It is not
//! snapshotted: a study is a handful of seeds and of fetches.
//!
//! A study's stream is written by its owner and by the host's saga at the
//! same time (a rename while keywords arrive, two seeds fetched by two
//! nodes), so a write that lost to another is no verdict: every command
//! loads the study again and decides again ([`WRITE_ATTEMPTS`] times).

mod checks;
mod creation;
mod fetch;
mod inputs;
mod looks;
mod marks;
mod results;
mod spend;
mod study;
mod tree;

use evento::{
    Executor, Projection, ProjectionAggregate, WriteBuilder, WriteError, metadata::Event,
};

pub use checks::*;
pub use creation::*;
pub use fetch::Reusable;
pub use inputs::*;
pub use marks::*;
pub use spend::*;
pub use study::*;

use crate::aggregator::{
    CategoryCreated, CategoryNotCreated, CreationFailed, CreationRequested, ShopLinked,
    ShopUnlinked,
};
use crate::aggregator::{
    CategoryParked, CategoryPlaced, CategoryPriced, CategoryRefused, CategoryRemoved,
    ChecksDismissed, ChecksSuggested, ChecksTaken, CountryOf, Created, Deleted, FetchFailed,
    FetchRequested, FetchStarted, InputsSet, KeywordDropped, KeywordRestored, KeywordsFetched,
    KeywordsReused, LookFailed, LookFetched, LookForgotten, LookRequested, LookReused, LookStarted,
    NarrowedFrom, NicheWordsSet, Renamed, ResultsFailed, ResultsFetched, ResultsRequested,
    ResultsStarted, SeedAdded, Study, SuggestedSite,
};
use crate::error::ResearchError;
use crate::score::{Sale, StudyInputs};
use crate::tree::{CreatedCategory, Creation, Tree, TreeCategory};
use crate::value_object::{FETCH_STALE_SECS, FetchStatus};

/// The command gateway over the platform's streams. Cheap to clone when `E`
/// is (the dashboard's executor is an `Arc` wrapper).
pub struct Command<E: Executor>(pub E);

/// How many times a command decides again when another write to the study
/// came in between its load and its write.
const WRITE_ATTEMPTS: usize = 5;

/// One seed of a study, and where its fetch stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedState {
    pub seed: String,
    pub status: FetchStatus,
    /// Unix seconds of the last `FetchRequested`; 0 when never asked for.
    pub requested_at: u64,
    /// Unix seconds of the fetch its rows come from: its last one, or the
    /// earlier one that answered in its place.
    pub fetched_at: Option<u64>,
    /// How many rows that fetch gave.
    pub keywords: u32,
    /// Why the last fetch gave nothing; cleared by the next request.
    pub last_error: Option<String>,
}

impl SeedState {
    /// Whether a fetch of the seed is on its way at `now` (unix seconds):
    /// asked for or taken on, and not so long ago that the node which took
    /// it on must have stopped.
    pub fn is_fetching(&self, now: u64) -> bool {
        matches!(self.status, FetchStatus::Requested | FetchStatus::Fetching)
            && now.saturating_sub(self.requested_at) < FETCH_STALE_SECS
    }

    /// Whether the seed still wants its keywords at `now`: never fetched,
    /// or its last fetch failed or stalled.
    pub fn is_owed(&self, now: u64) -> bool {
        self.status != FetchStatus::Fetched && !self.is_fetching(now)
    }
}

/// One keyword whose first results were asked for, and where the search
/// stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckState {
    pub keyword: String,
    pub status: FetchStatus,
    /// Unix seconds of the last `ResultsRequested`.
    pub requested_at: u64,
    /// Unix seconds of the last search that gave its results.
    pub fetched_at: Option<u64>,
    /// How many results that search gave.
    pub results: u32,
    /// Why the last search gave nothing; cleared by the next request.
    pub last_error: Option<String>,
}

impl CheckState {
    /// Whether a search is on its way at `now` (unix seconds): asked for
    /// or taken on, and not so long ago that the node which took it on
    /// must have stopped.
    pub fn is_fetching(&self, now: u64) -> bool {
        matches!(self.status, FetchStatus::Requested | FetchStatus::Fetching)
            && now.saturating_sub(self.requested_at) < FETCH_STALE_SECS
    }

    /// Whether the keyword still wants its first results at `now`: its
    /// last search failed or stalled.
    pub fn is_owed(&self, now: u64) -> bool {
        self.status != FetchStatus::Fetched && !self.is_fetching(now)
    }
}

/// One keyword the owner looked around, apart from the seeds, and where
/// the fetch of the look stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LookState {
    pub keyword: String,
    pub status: FetchStatus,
    /// Unix seconds of the last `LookRequested`.
    pub requested_at: u64,
    /// Unix seconds of the fetch its rows come from: its last one, or the
    /// earlier one that answered in its place.
    pub fetched_at: Option<u64>,
    /// How many rows that fetch gave.
    pub keywords: u32,
    /// Why the last fetch gave nothing; cleared by the next request.
    pub last_error: Option<String>,
}

impl LookState {
    /// Whether a fetch of the look is on its way at `now` (unix seconds):
    /// asked for or taken on, and not so long ago that the node which took
    /// it on must have stopped.
    pub fn is_fetching(&self, now: u64) -> bool {
        matches!(self.status, FetchStatus::Requested | FetchStatus::Fetching)
            && now.saturating_sub(self.requested_at) < FETCH_STALE_SECS
    }
}

/// The write model of a study.
#[evento::projection(id = id, name = "timada-research/StudyState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct StudyState {
    pub id: String,
    /// The user who made it, and the only one who opens it.
    pub owner: String,
    pub name: String,
    pub country: String,
    pub language: String,
    /// The study it was narrowed from: the one whose main keywords it
    /// started from. `None` for a study started on its own.
    pub narrowed_from: Option<String>,
    /// The study it was made from for another country, and how its seeds
    /// stand for that one's. `None` for a study that is nobody's country.
    pub country_of: Option<MadeFrom>,
    /// In the order they were added.
    pub seeds: Vec<SeedState>,
    /// The keywords whose first results were asked for, in the order they
    /// first were.
    pub checks: Vec<CheckState>,
    /// The keywords looked around apart from the seeds, in the order they
    /// first were: none of them is the score's.
    pub looks: Vec<LookState>,
    /// What its fetches and its searches cost in all, in millionths of a US
    /// dollar.
    pub cost_usd_micros: u64,
    /// What the owner said of the niche, and the keywords they dropped or
    /// brought back by hand: what the study is scored from, with its rows.
    pub inputs: StudyInputs,
    /// Unix seconds of the last `InputsSet`: the day of the rate it
    /// carries. `None` until the owner said anything.
    pub inputs_set_at: Option<u64>,
    /// The category tree the owner built from the kept keywords.
    pub tree: Tree,
    /// The shop its categories are created in, once it has one.
    pub shop: Option<String>,
    /// Unix milliseconds of the `ShopLinked` that gave it that shop: the last
    /// linked of a country and language is the one a shop goes by there.
    pub shop_linked_at: Option<u64>,
    /// The categories of the tree that exist in that shop, in the order
    /// they were created.
    pub created: Vec<CreatedCategory>,
    /// The last time the owner asked for the tree to be created.
    pub creation: Option<Creation>,
    /// Unix seconds of `Created`.
    pub created_at: u64,
    /// Unix seconds of the last event.
    pub updated_at: u64,
    pub deleted: bool,
    /// What an agent suggests for the hand checks, while the owner has not
    /// answered it.
    pub suggested: Option<SuggestedChecks>,
    /// The sale an agent suggests, while the owner has not answered it.
    pub suggested_sale: Option<SuggestedSale>,
}

/// Where a study made for another country comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MadeFrom {
    /// The study it was made from.
    pub source: String,
    /// The study the niche was first studied in: what every study of the
    /// niche, whatever its country, names alike.
    pub origin: String,
    /// The seeds that stand for a seed of `source`: that seed, then this
    /// study's.
    pub pairs: Vec<(String, String)>,
}

impl MadeFrom {
    /// The seed of the source that `seed`, one of this study's, stands for.
    pub fn stands_for(&self, seed: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(_, own)| own == seed)
            .map(|(from, _)| from.as_str())
    }
}

/// A sale an agent suggests for a study, which waits for its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuggestedSale {
    pub sale: crate::score::Sale,
    pub reason: String,
    pub source: String,
    /// Unix seconds.
    pub suggested_at: u64,
}

/// A suggestion for a study's hand checks that waits for its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuggestedChecks {
    pub brands: Vec<String>,
    pub supplier_products: Option<u32>,
    pub sites: Vec<SuggestedSite>,
    pub reason: String,
    pub source: String,
    /// Unix seconds.
    pub suggested_at: u64,
}

impl StudyState {
    pub fn is_owner(&self, user_id: &str) -> bool {
        self.owner == user_id
    }

    pub fn seed(&self, seed: &str) -> Option<&SeedState> {
        self.seeds.iter().find(|state| state.seed == seed)
    }

    fn seed_mut(&mut self, seed: &str) -> Option<&mut SeedState> {
        self.seeds.iter_mut().find(|state| state.seed == seed)
    }

    /// Where the search for the first results of `keyword` stands; `None`
    /// when they were never asked for.
    pub fn check(&self, keyword: &str) -> Option<&CheckState> {
        self.checks.iter().find(|state| state.keyword == keyword)
    }

    fn check_mut(&mut self, keyword: &str) -> Option<&mut CheckState> {
        self.checks
            .iter_mut()
            .find(|state| state.keyword == keyword)
    }

    /// Where the look at `keyword` stands; `None` when the study holds
    /// none.
    pub fn look(&self, keyword: &str) -> Option<&LookState> {
        self.looks.iter().find(|state| state.keyword == keyword)
    }

    fn look_mut(&mut self, keyword: &str) -> Option<&mut LookState> {
        self.looks.iter_mut().find(|state| state.keyword == keyword)
    }

    /// The category of the tree's `keyword` in the study's shop, once it
    /// is created there.
    pub fn created_category(&self, keyword: &str) -> Option<&CreatedCategory> {
        self.created
            .iter()
            .find(|created| created.keyword == keyword)
    }

    pub fn is_created(&self, keyword: &str) -> bool {
        self.created_category(keyword).is_some()
    }

    /// The study its niche was first studied in: its own id for a study
    /// that is nobody's country. The studies of one niche share it.
    pub fn origin(&self) -> &str {
        self.country_of
            .as_ref()
            .map_or(self.id.as_str(), |made| made.origin.as_str())
    }

    /// How many rows its seeds' last fetches gave together.
    pub fn keywords(&self) -> u64 {
        self.seeds.iter().map(|seed| u64::from(seed.keywords)).sum()
    }
}

pub fn study_projection<E: Executor>() -> Projection<E, StudyState> {
    Projection::new::<Study>()
        .handler(on_created())
        .handler(on_renamed())
        .handler(on_seed_added())
        .handler(on_fetch_requested())
        .handler(on_fetch_started())
        .handler(on_keywords_fetched())
        .handler(on_keywords_reused())
        .handler(on_fetch_failed())
        .handler(on_inputs_set())
        .handler(on_keyword_dropped())
        .handler(on_keyword_restored())
        .handler(on_results_requested())
        .handler(on_results_started())
        .handler(on_results_fetched())
        .handler(on_results_failed())
        .handler(on_category_placed())
        .handler(on_category_parked())
        .handler(on_category_refused())
        .handler(on_category_removed())
        .handler(on_category_priced())
        .handler(on_niche_words_set())
        .handler(on_creation_requested())
        .handler(on_shop_linked())
        .handler(on_shop_unlinked())
        .handler(on_category_created())
        .handler(on_category_not_created())
        .handler(on_creation_failed())
        .handler(on_deleted())
        .handler(on_checks_suggested())
        .handler(on_checks_taken())
        .handler(on_checks_dismissed())
        .handler(on_sale_suggested())
        .handler(on_sale_taken())
        .handler(on_sale_dismissed())
        .handler(on_look_requested())
        .handler(on_look_started())
        .handler(on_look_fetched())
        .handler(on_look_reused())
        .handler(on_look_failed())
        .handler(on_look_forgotten())
        .handler(on_narrowed_from())
        .handler(on_country_of())
        .strict()
}

#[evento::handler]
async fn on_created(event: Event<Created>, study: &mut StudyState) -> anyhow::Result<()> {
    study.id = event.aggregate_id.to_owned();
    study.owner = event.data.created_by.to_owned();
    study.name = event.data.name.to_owned();
    study.country = event.data.country.to_owned();
    study.language = event.data.language.to_owned();
    study.created_at = event.timestamp;
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_renamed(event: Event<Renamed>, study: &mut StudyState) -> anyhow::Result<()> {
    study.name = event.data.name.to_owned();
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_seed_added(event: Event<SeedAdded>, study: &mut StudyState) -> anyhow::Result<()> {
    if study.seed(&event.data.seed).is_none() {
        study.seeds.push(SeedState {
            seed: event.data.seed.to_owned(),
            ..SeedState::default()
        });
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_fetch_requested(
    event: Event<FetchRequested>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(seed) = study.seed_mut(&event.data.seed) {
        seed.status = FetchStatus::Requested;
        seed.requested_at = event.timestamp;
        seed.last_error = None;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_fetch_started(
    event: Event<FetchStarted>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(seed) = study.seed_mut(&event.data.seed) {
        seed.status = FetchStatus::Fetching;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_keywords_fetched(
    event: Event<KeywordsFetched>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(seed) = study.seed_mut(&event.data.seed) {
        seed.status = FetchStatus::Fetched;
        seed.fetched_at = Some(event.timestamp);
        seed.keywords = event.data.rows.len() as u32;
        seed.last_error = None;
    }
    study.cost_usd_micros = study
        .cost_usd_micros
        .saturating_add(event.data.cost_usd_micros);
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_keywords_reused(
    event: Event<KeywordsReused>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(seed) = study.seed_mut(&event.data.seed) {
        seed.status = FetchStatus::Fetched;
        seed.fetched_at = Some(event.data.fetched_at);
        seed.keywords = event.data.rows.len() as u32;
        seed.last_error = None;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_fetch_failed(event: Event<FetchFailed>, study: &mut StudyState) -> anyhow::Result<()> {
    if let Some(seed) = study.seed_mut(&event.data.seed) {
        seed.status = FetchStatus::Failed;
        seed.last_error = Some(event.data.reason.to_owned());
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_inputs_set(event: Event<InputsSet>, study: &mut StudyState) -> anyhow::Result<()> {
    let data = &event.data;
    study.inputs.sale = Sale {
        currency: data.currency.to_owned(),
        price_cents: data.price_cents,
        cost_cents: data.cost_cents,
        shipping_cents: data.shipping_cents,
        import_cents: data.import_cents,
        import_bps: data.import_bps,
        vat_bps: data.vat_bps,
        fixed_cents: data.fixed_cents,
        payment_fee_bps: data.payment_fee_bps,
        payment_fee_cents: data.payment_fee_cents,
    };
    study.inputs.brands = data.brands.to_owned();
    study.inputs.excluded_words = data.excluded_words.to_owned();
    study.inputs.supplier_products = data.supplier_products;
    study.inputs.usd_micros = data.usd_micros;
    study.inputs_set_at = Some(event.timestamp);
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_keyword_dropped(
    event: Event<KeywordDropped>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.inputs.restored.remove(&event.data.keyword);
    study.inputs.dropped.insert(event.data.keyword.to_owned());
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_keyword_restored(
    event: Event<KeywordRestored>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.inputs.dropped.remove(&event.data.keyword);
    study.inputs.restored.insert(event.data.keyword.to_owned());
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_results_requested(
    event: Event<ResultsRequested>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if study.check(&event.data.keyword).is_none() {
        study.checks.push(CheckState {
            keyword: event.data.keyword.to_owned(),
            ..CheckState::default()
        });
    }
    if let Some(check) = study.check_mut(&event.data.keyword) {
        check.status = FetchStatus::Requested;
        check.requested_at = event.timestamp;
        check.last_error = None;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_results_started(
    event: Event<ResultsStarted>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(check) = study.check_mut(&event.data.keyword) {
        check.status = FetchStatus::Fetching;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_results_fetched(
    event: Event<ResultsFetched>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(check) = study.check_mut(&event.data.keyword) {
        check.status = FetchStatus::Fetched;
        check.fetched_at = Some(event.timestamp);
        check.results = event.data.results.len() as u32;
        check.last_error = None;
    }
    study.cost_usd_micros = study
        .cost_usd_micros
        .saturating_add(event.data.cost_usd_micros);
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_results_failed(
    event: Event<ResultsFailed>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(check) = study.check_mut(&event.data.keyword) {
        check.status = FetchStatus::Failed;
        check.last_error = Some(event.data.reason.to_owned());
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_placed(
    event: Event<CategoryPlaced>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    let keyword = &event.data.keyword;
    // It keeps its place among the others, and its price, when it only
    // changes parent.
    match study
        .tree
        .categories
        .iter_mut()
        .find(|category| category.keyword == *keyword)
    {
        Some(category) => category.parent = event.data.parent.to_owned(),
        None => {
            study.tree.take_out(keyword);
            study.tree.categories.push(TreeCategory {
                keyword: keyword.to_owned(),
                parent: event.data.parent.to_owned(),
                price_cents: None,
            });
        }
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_parked(
    event: Event<CategoryParked>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.tree.take_out(&event.data.keyword);
    study.tree.parked.push(event.data.keyword.to_owned());
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_refused(
    event: Event<CategoryRefused>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.tree.take_out(&event.data.keyword);
    study.tree.refused.push(event.data.keyword.to_owned());
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_removed(
    event: Event<CategoryRemoved>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.tree.take_out(&event.data.keyword);
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_priced(
    event: Event<CategoryPriced>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(category) = study
        .tree
        .categories
        .iter_mut()
        .find(|category| category.keyword == event.data.keyword)
    {
        category.price_cents = event.data.price_cents;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_niche_words_set(
    event: Event<NicheWordsSet>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.tree.niche_words = Some(event.data.words.to_owned());
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_creation_requested(
    event: Event<CreationRequested>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.creation = Some(Creation {
        request: event.data.request.to_owned(),
        tenant_id: event.data.tenant_id.to_owned(),
        shop_name: event.data.shop_name.to_owned(),
        requested_at: event.timestamp,
        planned: event.data.categories.to_owned(),
        ..Creation::default()
    });
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_shop_linked(event: Event<ShopLinked>, study: &mut StudyState) -> anyhow::Result<()> {
    study.shop = Some(event.data.tenant_id.to_owned());
    study.shop_linked_at = Some(event.timestamp * 1000 + u64::from(event.timestamp_subsec));
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_shop_unlinked(
    event: Event<ShopUnlinked>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if study.shop.as_deref() == Some(event.data.tenant_id.as_str()) {
        study.shop = None;
        study.shop_linked_at = None;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_created(
    event: Event<CategoryCreated>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    let data = &event.data;
    if !study.is_created(&data.keyword) {
        study.created.push(CreatedCategory {
            keyword: data.keyword.to_owned(),
            category_id: data.category_id.to_owned(),
            slug: data.slug.to_owned(),
        });
    }
    if let Some(creation) = &mut study.creation
        && creation.request == data.request
        && !creation.created.contains(&data.keyword)
    {
        creation.created.push(data.keyword.to_owned());
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_category_not_created(
    event: Event<CategoryNotCreated>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    let data = &event.data;
    if let Some(creation) = &mut study.creation
        && creation.request == data.request
        && !creation
            .refused
            .iter()
            .any(|(keyword, _)| *keyword == data.keyword)
    {
        creation
            .refused
            .push((data.keyword.to_owned(), data.reason.to_owned()));
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_creation_failed(
    event: Event<CreationFailed>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if let Some(creation) = &mut study.creation
        && creation.request == event.data.request
    {
        creation.failed = Some(event.data.reason.to_owned());
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_deleted(event: Event<Deleted>, study: &mut StudyState) -> anyhow::Result<()> {
    study.deleted = true;
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_checks_suggested(
    event: Event<ChecksSuggested>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.suggested = Some(SuggestedChecks {
        brands: event.data.brands.to_owned(),
        supplier_products: event.data.supplier_products,
        sites: event.data.sites.to_owned(),
        reason: event.data.reason.to_owned(),
        source: event.data.source.to_owned(),
        suggested_at: event.timestamp,
    });
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_checks_taken(event: Event<ChecksTaken>, study: &mut StudyState) -> anyhow::Result<()> {
    study.suggested = None;
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_checks_dismissed(
    event: Event<ChecksDismissed>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.suggested = None;
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_sale_suggested(
    event: Event<crate::aggregator::SaleSuggested>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    let said = &event.data;
    study.suggested_sale = Some(SuggestedSale {
        sale: crate::score::Sale {
            currency: said.currency.to_owned(),
            price_cents: said.price_cents,
            cost_cents: said.cost_cents,
            shipping_cents: said.shipping_cents,
            import_cents: said.import_cents,
            import_bps: said.import_bps,
            vat_bps: said.vat_bps,
            fixed_cents: said.fixed_cents,
            payment_fee_bps: said.payment_fee_bps,
            payment_fee_cents: said.payment_fee_cents,
        },
        reason: said.reason.to_owned(),
        source: said.source.to_owned(),
        suggested_at: event.timestamp,
    });
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_sale_taken(
    event: Event<crate::aggregator::SaleTaken>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.suggested_sale = None;
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_sale_dismissed(
    event: Event<crate::aggregator::SaleDismissed>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.suggested_sale = None;
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_look_requested(
    event: Event<LookRequested>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    if study.look(&event.data.keyword).is_none() {
        study.looks.push(LookState {
            keyword: event.data.keyword.to_owned(),
            ..LookState::default()
        });
    }
    if let Some(look) = study.look_mut(&event.data.keyword) {
        look.status = FetchStatus::Requested;
        look.requested_at = event.timestamp;
        look.last_error = None;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_look_started(event: Event<LookStarted>, study: &mut StudyState) -> anyhow::Result<()> {
    if let Some(look) = study.look_mut(&event.data.keyword) {
        look.status = FetchStatus::Fetching;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_look_fetched(event: Event<LookFetched>, study: &mut StudyState) -> anyhow::Result<()> {
    if let Some(look) = study.look_mut(&event.data.keyword) {
        look.status = FetchStatus::Fetched;
        look.fetched_at = Some(event.timestamp);
        look.keywords = event.data.rows.len() as u32;
        look.last_error = None;
    }
    study.cost_usd_micros = study
        .cost_usd_micros
        .saturating_add(event.data.cost_usd_micros);
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_look_reused(event: Event<LookReused>, study: &mut StudyState) -> anyhow::Result<()> {
    if let Some(look) = study.look_mut(&event.data.keyword) {
        look.status = FetchStatus::Fetched;
        look.fetched_at = Some(event.data.fetched_at);
        look.keywords = event.data.rows.len() as u32;
        look.last_error = None;
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_look_failed(event: Event<LookFailed>, study: &mut StudyState) -> anyhow::Result<()> {
    if let Some(look) = study.look_mut(&event.data.keyword) {
        look.status = FetchStatus::Failed;
        look.last_error = Some(event.data.reason.to_owned());
    }
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_look_forgotten(
    event: Event<LookForgotten>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study
        .looks
        .retain(|look| look.keyword != event.data.keyword);
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_narrowed_from(
    event: Event<NarrowedFrom>,
    study: &mut StudyState,
) -> anyhow::Result<()> {
    study.narrowed_from = Some(event.data.parent.to_owned());
    study.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_country_of(event: Event<CountryOf>, study: &mut StudyState) -> anyhow::Result<()> {
    study.country_of = Some(MadeFrom {
        source: event.data.source.to_owned(),
        origin: event.data.origin.to_owned(),
        pairs: event
            .data
            .pairs
            .iter()
            .map(|pair| (pair.from.to_owned(), pair.seed.to_owned()))
            .collect(),
    });
    study.updated_at = event.timestamp;
    Ok(())
}

/// What a command made of the study as it stands.
enum Step<T> {
    /// It added its events to the write, which is to commit.
    Write(T),
    /// Nothing to write: the study already is as the command wants it.
    Leave(T),
}

impl<E: Executor> Command<E> {
    /// The study, unless it was deleted.
    pub async fn load_study(&self, study_id: &str) -> anyhow::Result<Option<StudyState>> {
        Ok(study_projection()
            .load(study_id)
            .execute(&self.0)
            .await?
            .filter(|study| !study.deleted))
    }

    /// The study `user_id` owns. Another user's reads as one that does not
    /// exist: a study is nobody else's business.
    pub async fn require_owned(
        &self,
        study_id: &str,
        user_id: &str,
    ) -> Result<StudyState, ResearchError> {
        self.load_study(study_id)
            .await?
            .filter(|study| study.is_owner(user_id))
            .ok_or(ResearchError::NotFound)
    }

    /// Loads the study, lets `decide` add its events to a write of it, and
    /// commits; decided again from a fresh load when another write came in
    /// between. `None` when there is no such study (or it was deleted).
    async fn settle<T>(
        &self,
        study_id: &str,
        routing_key: Option<String>,
        mut decide: impl FnMut(&StudyState, &mut WriteBuilder) -> Result<Step<T>, ResearchError> + Send,
    ) -> Result<Option<T>, ResearchError> {
        for _ in 0..WRITE_ATTEMPTS {
            let Some(study) = self.load_study(study_id).await? else {
                return Ok(None);
            };
            let mut write = study.write()?;
            write.routing_key_opt(routing_key.clone());
            let value = match decide(&study, &mut write)? {
                Step::Leave(value) => return Ok(Some(value)),
                Step::Write(value) => value,
            };
            match write.commit(&self.0).await {
                Ok(_) => return Ok(Some(value)),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }

    /// [`settle`](Self::settle) for what the owner does: a study that is
    /// not `actor_user_id`'s is `NotFound`.
    async fn settle_owned<T>(
        &self,
        actor_user_id: &str,
        study_id: &str,
        routing_key: Option<String>,
        mut decide: impl FnMut(&StudyState, &mut WriteBuilder) -> Result<Step<T>, ResearchError> + Send,
    ) -> Result<T, ResearchError> {
        self.settle(study_id, routing_key, |study, write| {
            if !study.is_owner(actor_user_id) {
                return Err(ResearchError::NotFound);
            }
            decide(study, write)
        })
        .await?
        .ok_or(ResearchError::NotFound)
    }
}
