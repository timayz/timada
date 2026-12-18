//! Queries over `proposals`, for the proposals page of a tenant.

use timada_core::db::{Db, FromRow, Json};
use timada_core::page::{Cursor, Page, PageFrom, Side, read_page};

use crate::aggregator::{Change, Fact};
use crate::value_object::ProposalStatus;

/// One row of `proposals`.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct ProposalRow {
    pub tenant_id: String,
    pub id: String,
    pub kind: String,
    pub subject_id: String,
    pub subject_name: String,
    pub source: String,
    pub prepared_by: String,
    pub reason: String,
    /// As prepared while it waits, as approved after.
    pub changes: Json<Vec<Change>>,
    /// Whether the member who approved it changed a value first.
    pub edited: bool,
    pub status: String,
    /// Unix seconds after which it is no longer worth approving.
    pub valid_until: i64,
    /// Unix seconds.
    pub prepared_at: i64,
    /// Who approved or refused it; empty otherwise.
    pub answered_by: String,
    /// What ended it, in words.
    pub note: String,
    /// Unix seconds: when it was prepared while it waits, when it ended
    /// after.
    pub listed_at: i64,
    /// The batch it was prepared in; empty for one prepared alone.
    pub batch_id: String,
    /// What a person should see before approving it.
    pub warnings: Json<Vec<String>>,
    /// What it says beside its changes.
    pub facts: Json<Vec<Fact>>,
}

impl ProposalRow {
    pub fn status(&self) -> ProposalStatus {
        ProposalStatus::parse(&self.status).unwrap_or_default()
    }

    /// Whether it waited past its date at `now` (unix seconds).
    pub fn is_expired(&self, now: u64) -> bool {
        self.status() == ProposalStatus::Waiting && now as i64 > self.valid_until
    }
}

/// The columns of [`ProposalRow`].
const COLUMNS: &str = "SELECT tenant_id, id, kind, subject_id, subject_name, source,
    prepared_by, reason, changes, edited, status, valid_until, prepared_at,
    answered_by, note, listed_at, batch_id, warnings, facts";

/// A page of a tenant's proposals on either side of `(?2, ?3)`
/// (`listed_at`, `id`), `?4` rows at most: the ones that wait, or the ones
/// that ended; walking down from the cursor (`older`), as the list reads,
/// or up, nearest first. Off the index of the list, in its order.
pub(super) fn page_statement(waiting: bool, older: bool) -> String {
    let waiting = i64::from(waiting);
    let tail = if older {
        "listed_at <= ?2 AND (listed_at < ?2 OR id < ?3)
         ORDER BY listed_at DESC, id DESC LIMIT ?4"
    } else {
        "listed_at >= ?2 AND (listed_at > ?2 OR id > ?3)
         ORDER BY listed_at ASC, id ASC LIMIT ?4"
    };
    format!(
        "{COLUMNS} FROM proposals INDEXED BY proposals_listed
         WHERE tenant_id = ?1 AND waiting = {waiting} AND {tail}"
    )
}

fn cursor_of(row: &ProposalRow) -> Cursor {
    Cursor {
        at: row.listed_at,
        id: row.id.clone(),
    }
}

async fn page(
    db: &Db,
    tenant_id: &str,
    waiting: bool,
    from: PageFrom<'_>,
    limit: i64,
) -> anyhow::Result<Page<ProposalRow>> {
    let older = page_statement(waiting, true);
    let newer = page_statement(waiting, false);
    let read = |side: Side, cursor: Option<Cursor>, n: i64| {
        let (statement, top) = match side {
            Side::Older => (older.as_str(), i64::MAX),
            Side::Newer => (newer.as_str(), i64::MIN),
        };
        let (at, id) = cursor
            .map(|cursor| (cursor.at, cursor.id))
            .unwrap_or((top, String::new()));
        db.fetch_all::<ProposalRow>(statement, (tenant_id.to_owned(), at, id, n))
    };
    read_page(from, limit, read, cursor_of).await
}

/// A page of the tenant's proposals nobody answered yet, the latest
/// prepared first, those past their date included (see
/// [`timada_core::page`]).
pub async fn waiting_proposals(
    db: &Db,
    tenant_id: &str,
    from: PageFrom<'_>,
    limit: i64,
) -> anyhow::Result<Page<ProposalRow>> {
    page(db, tenant_id, true, from, limit).await
}

/// A page of the tenant's proposals that ended (approved, refused, out of
/// date), the latest ended first.
pub async fn answered_proposals(
    db: &Db,
    tenant_id: &str,
    from: PageFrom<'_>,
    limit: i64,
) -> anyhow::Result<Page<ProposalRow>> {
    page(db, tenant_id, false, from, limit).await
}

/// [`page_statement`] for the waiting list, narrowed to one kind (`?5`).
pub(super) fn kind_page_statement(older: bool) -> String {
    page_statement(true, older).replace("waiting = 1 AND", "waiting = 1 AND kind = ?5 AND")
}

/// A page of the tenant's waiting proposals of one kind, the latest
/// prepared first: the waiting list read by what it is about.
pub async fn waiting_of_kind(
    db: &Db,
    tenant_id: &str,
    kind: &str,
    from: PageFrom<'_>,
    limit: i64,
) -> anyhow::Result<Page<ProposalRow>> {
    let older = kind_page_statement(true);
    let newer = kind_page_statement(false);
    let read = |side: Side, cursor: Option<Cursor>, n: i64| {
        let (statement, top) = match side {
            Side::Older => (older.as_str(), i64::MAX),
            Side::Newer => (newer.as_str(), i64::MIN),
        };
        let (at, id) = cursor
            .map(|cursor| (cursor.at, cursor.id))
            .unwrap_or((top, String::new()));
        db.fetch_all::<ProposalRow>(
            statement,
            (tenant_id.to_owned(), at, id, n, kind.to_owned()),
        )
    };
    read_page(from, limit, read, cursor_of).await
}

/// The waiting rows about one subject, the latest prepared first.
pub(super) const WAITING_ABOUT_SUBJECT: &str = "SELECT tenant_id, id, kind, subject_id,
    subject_name, source, prepared_by, reason, changes, edited, status, valid_until,
    prepared_at, answered_by, note, listed_at, batch_id, warnings, facts
    FROM proposals INDEXED BY proposals_subject
    WHERE tenant_id = ?1 AND waiting = 1 AND subject_id = ?2
    ORDER BY listed_at DESC, id DESC LIMIT ?3";

/// The tenant's waiting proposals about `subject_id`, of any kind, the
/// latest prepared first, `limit` at most: what waits for one product or
/// one category.
pub async fn waiting_about_subject(
    db: &Db,
    tenant_id: &str,
    subject_id: &str,
    limit: i64,
) -> anyhow::Result<Vec<ProposalRow>> {
    db.fetch_all(WAITING_ABOUT_SUBJECT, (tenant_id, subject_id, limit))
        .await
}

pub(super) const WAITING_ABOUT: &str = "SELECT id FROM proposals
    INDEXED BY proposals_listed WHERE tenant_id = ?1 AND waiting = 1
    AND kind = ?2 AND subject_id = ?3
    ORDER BY listed_at DESC, id DESC LIMIT 1";

/// The latest of the tenant's waiting proposals of `kind` about
/// `subject_id`, by id: what a page that prepares one shows in place of
/// its form.
pub async fn waiting_about(
    db: &Db,
    tenant_id: &str,
    kind: &str,
    subject_id: &str,
) -> anyhow::Result<Option<String>> {
    let row: Option<(String,)> = db
        .fetch_optional(WAITING_ABOUT, (tenant_id, kind, subject_id))
        .await?;
    Ok(row.map(|(id,)| id))
}

/// The waiting rows of one batch, in the order they were prepared.
pub(super) const WAITING_IN_BATCH: &str = "SELECT tenant_id, id, kind, subject_id,
    subject_name, source, prepared_by, reason, changes, edited, status, valid_until,
    prepared_at, answered_by, note, listed_at, batch_id, warnings, facts
    FROM proposals INDEXED BY proposals_batch
    WHERE tenant_id = ?1 AND waiting = 1 AND batch_id = ?2 ORDER BY id LIMIT ?3";

/// The tenant's proposals of the batch `batch_id` that still wait, in the
/// order they were prepared: what a person reads and answers together.
pub async fn waiting_in_batch(
    db: &Db,
    tenant_id: &str,
    batch_id: &str,
) -> anyhow::Result<Vec<ProposalRow>> {
    if batch_id.is_empty() {
        return Ok(Vec::new());
    }
    db.fetch_all(
        WAITING_IN_BATCH,
        (tenant_id, batch_id, crate::MAX_BATCH as i64),
    )
    .await
}

/// A batch with something that waits.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct BatchRow {
    pub batch_id: String,
    /// How many of its proposals still wait.
    pub waiting: i64,
    /// What prepared it, and why: said once for all of them.
    pub source: String,
    pub reason: String,
    pub prepared_by: String,
    /// Unix seconds.
    pub prepared_at: i64,
}

pub(super) const WAITING_BATCHES: &str = "SELECT batch_id, COUNT(*) AS waiting,
    MAX(source) AS source, MAX(reason) AS reason, MAX(prepared_by) AS prepared_by,
    MIN(prepared_at) AS prepared_at
    FROM proposals INDEXED BY proposals_batch
    WHERE tenant_id = ?1 AND waiting = 1 AND batch_id > ''
    GROUP BY batch_id ORDER BY batch_id DESC LIMIT ?2";

/// The tenant's batches that hold something waiting, the latest first,
/// `limit` at most.
pub async fn waiting_batches(
    db: &Db,
    tenant_id: &str,
    limit: i64,
) -> anyhow::Result<Vec<BatchRow>> {
    db.fetch_all(WAITING_BATCHES, (tenant_id, limit)).await
}

pub(super) const COUNT_WAITING: &str = "SELECT COUNT(*) FROM proposals
    INDEXED BY proposals_listed WHERE tenant_id = ?1 AND waiting = 1";

/// How many of the tenant's proposals wait for an answer.
pub async fn count_waiting(db: &Db, tenant_id: &str) -> anyhow::Result<u64> {
    let count: i64 = db.fetch_scalar(COUNT_WAITING, (tenant_id,)).await?;
    Ok(count.max(0) as u64)
}

pub(super) const WAITING_SOURCES: &str = "SELECT source, COUNT(*) FROM proposals
    INDEXED BY proposals_listed WHERE tenant_id = ?1 AND waiting = 1
    GROUP BY source ORDER BY source";

/// What prepared the tenant's waiting proposals, with how many each: what
/// the waiting list is grouped by.
pub async fn waiting_sources(db: &Db, tenant_id: &str) -> anyhow::Result<Vec<(String, u64)>> {
    let rows: Vec<(String, i64)> = db.fetch_all(WAITING_SOURCES, (tenant_id,)).await?;
    Ok(rows
        .into_iter()
        .map(|(source, count)| (source, count.max(0) as u64))
        .collect())
}
