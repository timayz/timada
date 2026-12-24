//! A shop's sales day by day: what a report needs to count a sale in
//! another currency than its own at the rate of the day it was placed, and
//! to add a country's sales up from the day it was opened. Read off the
//! same rows and the same indexes as [`sales`](super::sales), and counted
//! the same way.
//!
//! A day is a UTC day, numbered from 1970-01-01: `placed_at / 86400`.

use timada_core::db::{Db, FromRow};

use super::sales::Period;

/// What was delivered in one country on one day by the orders one channel
/// brought, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct DaySales {
    /// The UTC day the orders were placed on, in days since 1970-01-01.
    pub day: i64,
    pub currency: String,
    /// The country's two letters; `None` gathers the orders written before
    /// the country was kept.
    pub country: Option<String>,
    /// `source / medium`; `None` gathers the orders whose storefront did
    /// not say.
    pub source: Option<String>,
    pub orders: i64,
    pub revenue_cents: i64,
    pub refunded_cents: i64,
    pub items: i64,
    /// How many of them know what they left.
    pub costed_orders: i64,
    /// What those left, their refunds taken off.
    pub profit_cents: i64,
}

/// The sales of a tenant over `period`, a row a day, a country and a
/// channel, the oldest day first, without the sales in the currency `but`
/// (`""` leaves none out): the ones a report in `but` has to convert, each
/// at its day's rate.
pub async fn sales_by_day(
    db: &Db,
    tenant_id: &str,
    period: Period,
    but: &str,
) -> anyhow::Result<Vec<DaySales>> {
    db.fetch_all(SALES_BY_DAY, (tenant_id, period.from, period.to, but))
        .await
}

/// See [`sales_by_day`]. One range of the index on when a sale was placed.
pub const SALES_BY_DAY: &str = "SELECT placed_at / 86400 AS day, currency, country, source,
        count(*) AS orders,
        sum(total_cents) AS revenue_cents,
        sum(refunded_cents) AS refunded_cents,
        sum(item_count) AS items,
        sum(CASE WHEN profit_cents IS NOT NULL THEN 1 ELSE 0 END) AS costed_orders,
        sum(CASE WHEN profit_cents IS NOT NULL THEN profit_cents - refunded_cents ELSE 0 END)
            AS profit_cents
     FROM orders_sales INDEXED BY orders_sales_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND placed_at < ?3 AND counted = 1
        AND currency <> ?4
     GROUP BY placed_at / 86400, currency, country, source
     ORDER BY day, currency, country, source";

/// What one product sold on one day in the orders one channel brought, in
/// one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct DayProductSales {
    /// The UTC day the orders were placed on, in days since 1970-01-01.
    pub day: i64,
    pub currency: String,
    pub product_id: String,
    /// Its name on the last line sold.
    pub name: String,
    pub source: Option<String>,
    pub quantity: i64,
    pub sales_cents: i64,
    pub costed_quantity: i64,
    pub costed_sales_cents: i64,
    pub profit_cents: i64,
}

/// What each product of a tenant sold over `period`, a row a day and a
/// channel, the oldest day first, without the sales in the currency `but`:
/// see [`sales_by_day`].
pub async fn product_sales_by_day(
    db: &Db,
    tenant_id: &str,
    period: Period,
    but: &str,
) -> anyhow::Result<Vec<DayProductSales>> {
    db.fetch_all(
        PRODUCT_SALES_BY_DAY,
        (tenant_id, period.from, period.to, but),
    )
    .await
}

/// See [`product_sales_by_day`]. Each line finds its order by the order's
/// whole key.
pub const PRODUCT_SALES_BY_DAY: &str = "SELECT l.placed_at / 86400 AS day,
        l.currency AS currency, l.product_id AS product_id, max(l.name) AS name,
        s.source AS source,
        sum(l.quantity) AS quantity,
        sum(l.amount_cents) AS sales_cents,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.quantity ELSE 0 END) AS costed_quantity,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.amount_cents ELSE 0 END)
            AS costed_sales_cents,
        sum(coalesce(l.profit_cents, 0)) AS profit_cents
     FROM orders_sale_lines l INDEXED BY orders_sale_lines_placed
     JOIN orders_sales s INDEXED BY sqlite_autoindex_orders_sales_1
        ON s.tenant_id = l.tenant_id AND s.order_id = l.order_id
     WHERE l.tenant_id = ?1 AND l.placed_at >= ?2 AND l.placed_at < ?3 AND l.counted = 1
        AND l.currency <> ?4
     GROUP BY l.placed_at / 86400, l.currency, l.product_id, s.source
     ORDER BY day, l.currency, l.product_id, s.source";
