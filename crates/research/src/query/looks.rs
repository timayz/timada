//! Queries over `research_look_keywords`, for the page of a look.

use timada_core::db::{Db, FromRow};
use timada_core::page::{Cursor, Page, PageFrom, Side, read_page};

/// One row of `research_look_keywords`: a keyword as the last fetch of its
/// look gave it.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct LookRecord {
    pub id: String,
    pub keyword: String,
    /// Searches a month; `None` when the source has none.
    pub volume: Option<i64>,
    /// In US cents.
    pub cpc_usd_cents: Option<i64>,
    /// 0 (easy) to 100.
    pub difficulty: Option<i64>,
    pub intent: Option<String>,
    /// The volume, 0 without one: what the list is read by.
    pub sort_volume: i64,
}

/// The statement of a page of a look's keywords: the rows of the look
/// (`?2`) on one side of a cursor (`?3`, `?4`), down for the less searched
/// ones, as the list reads, or up, nearest first.
pub(super) fn look_statement(down: bool) -> String {
    let tail = if down {
        "sort_volume <= ?3 AND (sort_volume < ?3 OR id < ?4)
         ORDER BY sort_volume DESC, id DESC LIMIT ?5"
    } else {
        "sort_volume >= ?3 AND (sort_volume > ?3 OR id > ?4)
         ORDER BY sort_volume ASC, id ASC LIMIT ?5"
    };
    format!(
        "SELECT id, keyword, volume, cpc_usd_cents, difficulty, intent, sort_volume
         FROM research_look_keywords INDEXED BY research_look_keywords_volume
         WHERE study_id = ?1 AND look = ?2 AND {tail}"
    )
}

/// A page of the keywords the look at `look` gave on a study, the most
/// searched first, `limit` rows at most (see [`timada_core::page`]: its
/// "older" side is the less searched).
pub async fn keywords_of_look(
    db: &Db,
    study_id: &str,
    look: &str,
    from: PageFrom<'_>,
    limit: i64,
) -> anyhow::Result<Page<LookRecord>> {
    let down = look_statement(true);
    let up = look_statement(false);
    let read = |side: Side, cursor: Option<Cursor>, n: i64| {
        let statement = match side {
            Side::Older => down.as_str(),
            Side::Newer => up.as_str(),
        };
        let (at, id) = cursor
            .map(|cursor| (cursor.at, cursor.id))
            .unwrap_or((i64::MAX, String::new()));
        db.fetch_all::<LookRecord>(statement, (study_id.to_owned(), look.to_owned(), at, id, n))
    };
    read_page(from, limit, read, |row| Cursor {
        at: row.sort_volume,
        id: row.id.clone(),
    })
    .await
}
