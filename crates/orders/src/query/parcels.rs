//! Queries over `orders_parcels`: the parcels a merchant should look at.
//! A row keeps how far its parcel was the last time its carrier had news,
//! read from the wording as [`ParcelStatus`] reads it then: a wording
//! taught to the code later shows on the rows written from then on, and on
//! all of them once the read models are rebuilt.

use timada_core::db::{Db, FromRow};

use crate::parcel::ParcelStatus;

const DAY_SECS: i64 = 24 * 60 * 60;

/// A parcel with no news for this many days is stuck.
pub const STUCK_AFTER_DAYS: i64 = 7;

/// A parcel with no news for this many days is not listed any more: its
/// carrier will say nothing else, and the merchant has seen it.
pub const FORGOTTEN_AFTER_DAYS: i64 = 90;

/// One row of `orders_parcels` that is not delivered.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct ParcelRow {
    pub order_id: String,
    /// The order's reference.
    pub reference: String,
    pub number: String,
    /// [`ParcelStatus::key`].
    pub status: String,
    pub trouble: i64,
    /// Unix seconds of its last step, or of the read that found it when
    /// the carrier gave the step no time.
    pub last_news_at: i64,
    /// Unix seconds within the last day the shop promised the order for.
    pub promised_by: Option<i64>,
}

impl ParcelRow {
    pub fn status(&self) -> ParcelStatus {
        ParcelStatus::ALL
            .into_iter()
            .find(|status| status.key() == self.status)
            .unwrap_or_default()
    }

    /// Its delivery failed, or it is going back, held or lost.
    pub fn is_in_trouble(&self) -> bool {
        self.trouble != 0
    }

    /// The last day it was promised for is over at `now` (UTC days).
    pub fn is_late(&self, now: i64) -> bool {
        self.promised_by.is_some_and(|by| by < day_start(now))
    }

    /// Its carrier has said nothing for [`STUCK_AFTER_DAYS`].
    pub fn is_stuck(&self, now: i64) -> bool {
        self.last_news_at < now - STUCK_AFTER_DAYS * DAY_SECS
    }
}

fn day_start(at: i64) -> i64 {
    at.div_euclid(DAY_SECS) * DAY_SECS
}

/// The tenant's parcels to look at, at `now`: not delivered, and in
/// trouble, late or stuck; the longest silent first, `limit` at most.
pub async fn parcels_to_watch(
    db: &Db,
    tenant_id: &str,
    now: i64,
    limit: i64,
) -> anyhow::Result<Vec<ParcelRow>> {
    db.fetch_all(PARCELS_TO_WATCH, watch_params(tenant_id, now, limit))
        .await
}

fn watch_params(tenant_id: &str, now: i64, limit: i64) -> (&str, i64, i64, i64, i64) {
    (
        tenant_id,
        now - FORGOTTEN_AFTER_DAYS * DAY_SECS,
        now - STUCK_AFTER_DAYS * DAY_SECS,
        day_start(now),
        limit,
    )
}

/// How many of the tenant's parcels are on their way at `now`: not
/// delivered, and heard of within [`FORGOTTEN_AFTER_DAYS`]. What keeps a
/// shop from being deleted.
pub async fn parcels_on_the_way(db: &Db, tenant_id: &str, now: i64) -> anyhow::Result<i64> {
    db.fetch_scalar(
        "SELECT count(*) FROM orders_parcels INDEXED BY orders_parcels_open
         WHERE tenant_id = ?1 AND delivered = 0 AND last_news_at >= ?2",
        (tenant_id, now - FORGOTTEN_AFTER_DAYS * DAY_SECS),
    )
    .await
}

/// See [`parcels_to_watch`]. The partial index is read only when named,
/// its condition repeated.
pub const PARCELS_TO_WATCH: &str =
    "SELECT order_id, reference, number, status, trouble, last_news_at, promised_by
     FROM orders_parcels INDEXED BY orders_parcels_open
     WHERE tenant_id = ?1 AND delivered = 0 AND last_news_at >= ?2
       AND (trouble = 1 OR last_news_at < ?3 OR promised_by < ?4)
     ORDER BY last_news_at
     LIMIT ?5";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parcel_is_late_after_its_last_day_and_stuck_after_a_week() {
        let row = ParcelRow {
            order_id: "o".into(),
            reference: "R".into(),
            number: "LP1".into(),
            status: "failed_attempt".into(),
            trouble: 1,
            last_news_at: 20 * DAY_SECS,
            promised_by: Some(25 * DAY_SECS + 5),
        };
        assert_eq!(row.status(), ParcelStatus::FailedAttempt);
        assert!(row.is_in_trouble());
        assert!(!row.is_late(26 * DAY_SECS - 1));
        assert!(row.is_late(26 * DAY_SECS));
        assert!(!row.is_stuck(27 * DAY_SECS));
        assert!(row.is_stuck(27 * DAY_SECS + 1));
        let unknown = ParcelRow {
            status: "held_by_a_dragon".into(),
            promised_by: None,
            ..row
        };
        assert_eq!(unknown.status(), ParcelStatus::InTransit);
        assert!(!unknown.is_late(400 * DAY_SECS));
    }
}
