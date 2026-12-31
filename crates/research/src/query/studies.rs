//! Queries over `research_studies`, for the list of a user's studies, the
//! studies narrowed from one and the studies of one niche, country by
//! country.

use anyhow::Result;
use timada_core::db::{Db, FromRow};

/// One row of `research_studies`.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct StudyRow {
    pub id: String,
    pub owner_id: String,
    pub name: String,
    pub country: String,
    pub language: String,
    pub seed_count: i64,
    /// How many keywords its seeds' last fetches gave together.
    pub keyword_count: i64,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
    /// `go`, `no_go` or `incomplete`, as the study was last scored.
    pub verdict: String,
    /// How many distinct keywords were scored.
    pub scored_keywords: i64,
    pub main_count: i64,
    pub long_tail_count: i64,
    /// Searches a month over the kept keywords.
    pub kept_volume: i64,
    /// The kept keywords' cost per click averaged by volume, in thousandths
    /// of a cent of `currency`.
    pub avg_cpc_millis: Option<i64>,
    /// The currency of the sale; empty until the owner said one.
    pub currency: String,
    /// The return on ad spend at which an ad pays for itself, in
    /// hundredths; `None` without a sale, or when it leaves nothing.
    pub break_even_roas: Option<i64>,
    /// The sale's price over the average cost per click, in hundredths.
    pub price_per_click: Option<i64>,
    /// What that ratio must reach for an ad to pay, in hundredths.
    pub needed_price_per_click: Option<i64>,
    /// Where the competition test stood when it was last worked out:
    /// `passed`, `failed` or `not_checked`.
    pub competition: String,
    /// How many of its main keywords have their first results.
    pub searched_count: i64,
    /// How many are still without.
    pub owed_count: i64,
    /// The shop its categories are created in; empty until it has one.
    pub tenant_id: String,
    /// How many categories it created there.
    pub created_count: i64,
    /// The study it was narrowed from; empty for one started on its own.
    pub narrowed_from: String,
    /// How many of the scored keywords came with a difficulty, and with
    /// what the searcher is after; `None` on a row scored before these were
    /// counted.
    pub with_difficulty: Option<i64>,
    pub with_intent: Option<i64>,
    /// The searches a month of its most searched keyword.
    pub top_volume: Option<i64>,
    /// The study it was made from for another country; empty for a study
    /// that is nobody's country.
    pub country_of: String,
    /// The study its niche was first studied in, which every study made
    /// from one another names alike; empty for a study that is nobody's
    /// country, the first one included.
    pub family: String,
    /// Unix milliseconds of the link to its shop; 0 without a shop, and on a row
    /// written before the time was kept.
    pub linked_at: i64,
}

impl StudyRow {
    /// What its keywords came to when it was last scored.
    pub fn tally(&self) -> crate::Tally {
        crate::Tally {
            keywords: self.scored_keywords as u64,
            main: self.main_count as u32,
            long_tail: self.long_tail_count as u32,
            kept_volume: self.kept_volume as u64,
            avg_cpc_millis: self.avg_cpc_millis.map(|millis| millis as u64),
            // A row scored before these were counted is of a country whose
            // keywords came with every figure: no other was fetched then.
            with_difficulty: self.with_difficulty.unwrap_or(self.scored_keywords) as u64,
            with_intent: self.with_intent.unwrap_or(self.scored_keywords) as u64,
            top_volume: self.top_volume.unwrap_or(0) as u64,
        }
    }
}

const STUDY_COLUMNS: &str =
    "SELECT id, owner_id, name, country, language, seed_count, keyword_count, created_at,
        updated_at, verdict, scored_keywords, main_count, long_tail_count, kept_volume,
        avg_cpc_millis, currency, break_even_roas, price_per_click, needed_price_per_click,
        competition, searched_count, owed_count, tenant_id, created_count, narrowed_from,
        with_difficulty, with_intent, top_volume, country_of, family, linked_at
     FROM research_studies";

/// The statement of [`studies_of_user`].
pub(super) fn studies_of_user_statement() -> String {
    format!(
        "{STUDY_COLUMNS} INDEXED BY research_studies_owner
         WHERE owner_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2"
    )
}

/// The studies a user owns, the most recent first, `limit` at most.
pub async fn studies_of_user(db: &Db, user_id: &str, limit: i64) -> Result<Vec<StudyRow>> {
    db.fetch_all(&studies_of_user_statement(), (user_id, limit))
        .await
}

/// The statement of [`studies_narrowed_from`].
pub(super) fn studies_narrowed_from_statement() -> String {
    format!(
        "{STUDY_COLUMNS} INDEXED BY research_studies_narrowed
         WHERE narrowed_from = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2"
    )
}

/// The studies narrowed from `study_id`, the most recent first, `limit` at
/// most. They are its owner's: only they narrow a study. One deleted is
/// gone from them.
pub async fn studies_narrowed_from(db: &Db, study_id: &str, limit: i64) -> Result<Vec<StudyRow>> {
    if study_id.is_empty() {
        return Ok(Vec::new());
    }
    db.fetch_all(&studies_narrowed_from_statement(), (study_id, limit))
        .await
}

/// The statement of [`studies_of_family`].
pub(super) fn studies_of_family_statement() -> String {
    format!(
        "{STUDY_COLUMNS} INDEXED BY research_studies_family
         WHERE family = ?1 ORDER BY created_at, id LIMIT ?2"
    )
}

/// The studies of one niche, country by country: the one it was first
/// studied in (`origin`), then every study made from it or from one
/// another, the oldest first, `limit` of those at most. They are one
/// owner's: only they make a study again. One deleted is gone from them,
/// the first included, and the others still stand together.
pub async fn studies_of_family(db: &Db, origin: &str, limit: i64) -> Result<Vec<StudyRow>> {
    if origin.is_empty() {
        return Ok(Vec::new());
    }
    let mut studies: Vec<StudyRow> = study_row(db, origin).await?.into_iter().collect();
    studies.extend(
        db.fetch_all::<StudyRow>(&studies_of_family_statement(), (origin, limit))
            .await?,
    );
    Ok(studies)
}

impl StudyRow {
    /// The study its niche was first studied in: its own id for a study
    /// that is nobody's country.
    pub fn origin(&self) -> &str {
        if self.family.is_empty() {
            &self.id
        } else {
            &self.family
        }
    }
}

/// The row of one study, as the read model last wrote it; `None` before
/// its first event got there, and once it is deleted.
pub async fn study_row(db: &Db, study_id: &str) -> Result<Option<StudyRow>> {
    Ok(db
        .fetch_all(&format!("{STUDY_COLUMNS} WHERE id = ?1"), (study_id,))
        .await?
        .into_iter()
        .next())
}

/// The statement of [`studies_of_shop`].
pub(super) fn studies_of_shop_statement() -> String {
    format!(
        "{STUDY_COLUMNS} INDEXED BY research_studies_shop_linked
         WHERE tenant_id = ?1 ORDER BY linked_at, created_at, id LIMIT ?2"
    )
}

/// How many studies of a shop are read to tell which it goes by: a shop is
/// linked a study a country, and a few that were replaced.
const SHOP_STUDIES_READ: i64 = 200;

/// The studies linked to a shop, in the order they were linked, `limit` at
/// most: every country's, the ones a later link replaced included.
pub async fn studies_of_shop(db: &Db, tenant_id: &str, limit: i64) -> Result<Vec<StudyRow>> {
    if tenant_id.is_empty() {
        return Ok(Vec::new());
    }
    db.fetch_all(&studies_of_shop_statement(), (tenant_id, limit))
        .await
}

/// The study a shop goes by in each country and language it has one for:
/// the last linked there, in the order the shop first had a study for the
/// place. The first is the niche the shop started with.
///
/// « Last linked » is read from `linked_at`, which a row written before
/// the column existed holds as 0 until the study's next event, or until
/// the read model is rebuilt: on a store that linked studies before, the
/// order is only right after `timada-dashboard rebuild research` (the
/// README's *Upgrading* says so). Until then a study replaced by another
/// could sort last again once one of the two got an event (#1115).
pub async fn shop_studies(db: &Db, tenant_id: &str) -> Result<Vec<StudyRow>> {
    let mut by_place: Vec<StudyRow> = Vec::new();
    for row in studies_of_shop(db, tenant_id, SHOP_STUDIES_READ).await? {
        match by_place
            .iter_mut()
            .find(|kept| kept.country == row.country && kept.language == row.language)
        {
            Some(kept) => *kept = row,
            None => by_place.push(row),
        }
    }
    Ok(by_place)
}

/// The study a shop started with: the one it goes by in the country and
/// language it first had a study for, the last linked there. A study
/// linked for another country never takes its place. `None` for a shop
/// made by hand.
pub async fn study_of_shop(db: &Db, tenant_id: &str) -> Result<Option<StudyRow>> {
    Ok(shop_studies(db, tenant_id).await?.into_iter().next())
}

/// The study a shop goes by in `country` and `language`, `None` when the
/// shop has none there. Read by the study's own page, to say which study a
/// link replaced. The launch path of a country and the drafts of a
/// language read [`shop_studies`] themselves; no campaign reads a study.
pub async fn study_of_shop_in(
    db: &Db,
    tenant_id: &str,
    country: &str,
    language: &str,
) -> Result<Option<StudyRow>> {
    Ok(shop_studies(db, tenant_id)
        .await?
        .into_iter()
        .find(|row| row.country == country && row.language == language))
}
