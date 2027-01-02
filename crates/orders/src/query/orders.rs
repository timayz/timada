//! Queries over `orders_orders`, for the orders pages of a tenant.

use timada_core::MailStatus;
use timada_core::db::{Db, FromRow, Tally, tenant_fts_query};
use timada_core::page::{Cursor, Page, PageFrom, Side, read_page};

use crate::command::{
    GoodsKey, OrderRefund, OrderState, OrderStatus, OutsideSettlement, UnfilledLine, Unsent,
};
use crate::query::Period;
use crate::value_object::OrderCosts;
use timada_catalog::format_money;

/// An order as its row keeps it: the whole [`OrderState`], with the facts
/// that are the shop's alone and left out of what the store API answers a
/// storefront (`#[serde(skip)]` on the state) carried beside it, so the
/// back-office page reads the order as the write model has it.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct OrderRecord {
    #[serde(flatten)]
    pub order: OrderState,
    pub settled_outside: Option<OutsideSettlement>,
    pub hold_reminded_at: Option<u64>,
    pub supplier_uncertain: bool,
    pub supplier_uncertain_at: Option<u64>,
    pub supplier_attempt_open: bool,
    pub fulfilled_by: Option<String>,
    #[serde(default)]
    pub invoicing_failure: Option<String>,
    #[serde(default)]
    pub refunds: Vec<OrderRefund>,
    #[serde(default)]
    pub costs: Option<OrderCosts>,
    #[serde(default)]
    pub unfilled: Vec<UnfilledLine>,
    #[serde(default)]
    pub missed: Vec<GoodsKey>,
    #[serde(default)]
    pub offered: Vec<GoodsKey>,
    #[serde(default)]
    pub supplier_none_at: Option<u64>,
    #[serde(default)]
    pub supplier_refused_at: Option<u64>,
    #[serde(default)]
    pub unsent_told_at: Option<u64>,
}

impl OrderRecord {
    pub fn of(order: &OrderState) -> Self {
        Self {
            order: order.clone(),
            settled_outside: order.settled_outside.clone(),
            hold_reminded_at: order.hold_reminded_at,
            supplier_uncertain: order.supplier_uncertain,
            supplier_uncertain_at: order.supplier_uncertain_at,
            supplier_attempt_open: order.supplier_attempt_open,
            fulfilled_by: order.fulfilled_by.clone(),
            invoicing_failure: order.invoicing_failure.clone(),
            refunds: order.refunds.clone(),
            costs: order.costs.clone(),
            unfilled: order.unfilled.clone(),
            missed: order.missed.clone(),
            offered: order.offered.clone(),
            supplier_none_at: order.supplier_none_at,
            supplier_refused_at: order.supplier_refused_at,
            unsent_told_at: order.unsent_told_at,
        }
    }

    pub fn to_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// The order whole again.
    pub fn into_state(self) -> OrderState {
        OrderState {
            settled_outside: self.settled_outside,
            hold_reminded_at: self.hold_reminded_at,
            supplier_uncertain: self.supplier_uncertain,
            supplier_uncertain_at: self.supplier_uncertain_at,
            supplier_attempt_open: self.supplier_attempt_open,
            fulfilled_by: self.fulfilled_by,
            invoicing_failure: self.invoicing_failure,
            refunds: self.refunds,
            costs: self.costs,
            unfilled: self.unfilled,
            missed: self.missed,
            offered: self.offered,
            supplier_none_at: self.supplier_none_at,
            supplier_refused_at: self.supplier_refused_at,
            unsent_told_at: self.unsent_told_at,
            ..self.order
        }
    }
}

/// An order as the read model has it, whole, or `None` for one the tenant
/// has not. A moment behind its stream: a page that follows an action on
/// the order shows the action once the row caught up.
pub async fn order_state(db: &Db, tenant_id: &str, id: &str) -> anyhow::Result<Option<OrderState>> {
    let state: Option<(String,)> = db
        .fetch_optional(
            "SELECT state FROM orders_orders WHERE tenant_id = ?1 AND id = ?2",
            (tenant_id, id),
        )
        .await?;
    state
        .map(|(state,)| {
            serde_json::from_str::<OrderRecord>(&state)
                .map(OrderRecord::into_state)
                .map_err(anyhow::Error::from)
        })
        .transpose()
}

/// One row of `orders_order_mails`: where a mail to the shopper about an
/// order stands, once a node took its sending.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct OrderMailRow {
    /// The mail's kind key (`order_confirmation`).
    pub mail: String,
    /// Where it stands ([`MailStatus::as_str`]).
    pub status: String,
    /// How many sends were tried.
    pub attempts: i64,
    /// What the last failure said, or `""`.
    pub reason: String,
    /// Unix seconds: when it was handed to the mail server.
    pub sent_at: Option<i64>,
    /// Unix seconds.
    pub updated_at: i64,
}

impl OrderMailRow {
    pub fn status(&self) -> MailStatus {
        MailStatus::parse(&self.status)
    }
}

/// The mails to the shopper about an order, by kind.
pub async fn order_mails(
    db: &Db,
    tenant_id: &str,
    order_id: &str,
) -> anyhow::Result<Vec<OrderMailRow>> {
    db.fetch_all(
        "SELECT mail, status, attempts, reason, sent_at, updated_at FROM orders_order_mails
         WHERE tenant_id = ?1 AND order_id = ?2 ORDER BY updated_at, mail",
        (tenant_id, order_id),
    )
    .await
}

/// One row of `orders_orders`.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct OrderRow {
    pub tenant_id: String,
    pub id: String,
    pub reference: String,
    pub cart_id: String,
    pub status: String,
    pub email: String,
    /// Who it ships to.
    pub name: String,
    pub country: String,
    pub item_count: i64,
    pub total_cents: i64,
    pub currency: String,
    /// Unix seconds.
    pub placed_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
    /// The provider's id of the payment.
    pub payment_id: String,
    pub refunded_cents: i64,
    /// The discount it was paid with, if any.
    pub discount_id: Option<String>,
    pub discount_code: Option<String>,
    /// What the discount took off; `0` without one.
    pub discount_cents: i64,
    /// Who supplies some of the goods once placed (`aliexpress`).
    pub supplier: Option<String>,
    /// `held`, `capturing`, `capture_failed`, `paid`, `settled_outside` or
    /// `released` ([`OrderState::payment_state`](crate::OrderState::payment_state)).
    pub payment_state: String,
    /// Unix seconds the hold on the shopper's card lapses at, when known.
    pub capture_before: Option<i64>,
    /// Unix seconds the money was taken at.
    pub paid_at: Option<i64>,
    /// What it waits for with nothing on its way, its money taken (`goods`
    /// or `order`, [`OrderState::unsent`](crate::OrderState::unsent)).
    pub unsent: Option<String>,
    /// Unix seconds it waits so since.
    pub unsent_since: Option<i64>,
}

impl OrderRow {
    /// What it waits for with nothing on its way, its money taken.
    pub fn unsent(&self) -> Option<Unsent> {
        self.unsent.as_deref().and_then(Unsent::parse)
    }

    pub fn status(&self) -> OrderStatus {
        OrderStatus::parse(&self.status).unwrap_or_default()
    }

    /// The total as a person reads it (`24.00 €`).
    pub fn total_label(&self) -> String {
        format_money(self.total_cents as u64, &self.currency)
    }
}

/// Which orders a page lists: one status, a search over the reference,
/// the e-mail address and the name it ships to, and only those whose money
/// was taken and that wait with goods nobody will send. Each is optional;
/// the default matches every order of the tenant.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrderFilter<'a> {
    pub status: Option<OrderStatus>,
    pub q: Option<&'a str>,
    pub unsent: bool,
}

impl<'a> OrderFilter<'a> {
    pub fn unsent(mut self, unsent: bool) -> Self {
        self.unsent = unsent;
        self
    }

    pub fn status(mut self, status: Option<OrderStatus>) -> Self {
        self.status = status;
        self
    }

    pub fn search(mut self, q: Option<&'a str>) -> Self {
        self.q = q.map(str::trim).filter(|q| !q.is_empty());
        self
    }
}

use timada_core::like_contains as contains;

/// How `?2` searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Search {
    None,
    /// A `LIKE` pattern, for a search too short for the index.
    Pattern,
    /// A phrase for the full-text index, with the tenant's token.
    Phrase,
}

/// What `?2` is and how the statements read it.
fn search_of(tenant_id: &str, filter: &OrderFilter<'_>) -> (Option<String>, Search) {
    match (
        filter.q,
        filter.q.and_then(|q| tenant_fts_query(tenant_id, q)),
    ) {
        (_, Some(phrase)) => (Some(phrase), Search::Phrase),
        (Some(q), None) => (Some(contains(q)), Search::Pattern),
        (None, None) => (None, Search::None),
    }
}

/// A statement over the orders of a tenant (`?1`) the filter matches,
/// naming only the conditions it sets (`?2` the search, `?3` the status;
/// one left out is `?N IS NULL`, so the numbering holds), as the products
/// list does: `?N IS NULL OR …` hid the indexes from the planner. `index`
/// is named outright when given.
fn orders_statement(
    select: &str,
    index: Option<&str>,
    search: Search,
    filter: &OrderFilter<'_>,
    tail: &str,
) -> String {
    let index = index
        .map(|index| format!("INDEXED BY {index}"))
        .unwrap_or_default();
    let search = match search {
        Search::None => "?2 IS NULL",
        Search::Pattern => {
            "(reference LIKE ?2 ESCAPE '\\' OR email LIKE ?2 ESCAPE '\\'
                OR name LIKE ?2 ESCAPE '\\')"
        }
        Search::Phrase => "fts_match(search_text, ?2)",
    };
    let status = match filter.status {
        Some(_) => "status = ?3",
        None => "?3 IS NULL",
    };
    // The condition of the partial index that lists them.
    let unsent = if filter.unsent {
        "AND unsent_since IS NOT NULL"
    } else {
        ""
    };
    format!(
        "{select} FROM orders_orders {index}
         WHERE tenant_id = ?1 AND {search} AND {status} {unsent} {tail}"
    )
}

/// Where a row stands in the list: when it was placed and its id.
fn cursor_of(row: &OrderRow) -> Cursor {
    Cursor {
        at: row.placed_at,
        id: row.id.clone(),
    }
}

/// A page of the orders of a tenant the filter matches, newest first,
/// `limit` rows at most (see [`timada_core::page`]). Without a phrase the
/// page is read off `orders_orders_placed` or `orders_orders_status` from
/// the cursor (the bound on `placed_at` alone lets it start there rather
/// than walk down to it); a phrase is left to the full-text index, which
/// answers with this tenant's matches only.
pub async fn orders_of_tenant(
    db: &Db,
    tenant_id: &str,
    filter: &OrderFilter<'_>,
    from: PageFrom<'_>,
    limit: i64,
) -> anyhow::Result<Page<OrderRow>> {
    let (search, how) = search_of(tenant_id, filter);
    let index = match (how, filter.status) {
        (Search::Phrase, _) => None,
        // Few of a shop's orders wait so: its own index holds them alone,
        // in the list's order, whatever else is asked.
        _ if filter.unsent => Some("orders_orders_unsent"),
        (_, Some(_)) => Some("orders_orders_status"),
        (_, None) => Some("orders_orders_placed"),
    };
    let statement = |tail: &str| orders_statement(ORDER_COLUMNS, index, how, filter, tail);
    let older = statement(
        "AND placed_at <= ?4 AND (placed_at < ?4 OR id < ?5)
         ORDER BY placed_at DESC, id DESC LIMIT ?6",
    );
    let newer = statement(
        "AND placed_at >= ?4 AND (placed_at > ?4 OR id > ?5)
         ORDER BY placed_at ASC, id ASC LIMIT ?6",
    );
    let read = |side: Side, cursor: Option<Cursor>, n: i64| {
        let statement = match side {
            Side::Older => older.as_str(),
            Side::Newer => newer.as_str(),
        };
        let (at, id) = cursor
            .map(|cursor| (cursor.at, cursor.id))
            .unwrap_or((i64::MAX, String::new()));
        db.fetch_all::<OrderRow>(
            statement,
            (
                tenant_id.to_owned(),
                search.clone(),
                filter.status.map(OrderStatus::as_str),
                at,
                id,
                n,
            ),
        )
    };
    read_page(from, limit, read, cursor_of).await
}

/// The columns of [`OrderRow`].
const ORDER_COLUMNS: &str = "SELECT tenant_id, id, reference, cart_id, status, email, name,
    country, item_count, total_cents, currency, placed_at, updated_at, payment_id,
    refunded_cents, discount_id, discount_code, discount_cents, supplier, payment_state,
    capture_before, paid_at, unsent, unsent_since";

/// How many orders a tenant has, whatever their status: what its home
/// shows. Kept by the read model as it writes the rows.
pub const ORDERS: Tally = Tally {
    table: "orders_tallies",
    name: "orders",
    counted: "SELECT count(*) FROM orders_orders WHERE tenant_id = ?1 AND id = ?2",
};

/// How many orders a tenant has, read from [`ORDERS`].
pub async fn order_count(db: &Db, tenant_id: &str) -> anyhow::Result<i64> {
    ORDERS.read(db, tenant_id).await
}

/// How many orders [`orders_of_tenant`] lists over all its pages.
pub async fn count_orders(
    db: &Db,
    tenant_id: &str,
    filter: &OrderFilter<'_>,
) -> anyhow::Result<i64> {
    let (search, how) = search_of(tenant_id, filter);
    db.fetch_scalar(
        &orders_statement(
            "SELECT count(*)",
            (filter.unsent && how != Search::Phrase).then_some("orders_orders_unsent"),
            how,
            filter,
            "",
        ),
        (tenant_id, search, filter.status.map(OrderStatus::as_str)),
    )
    .await
}

/// How many orders a channel brought.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SourceCount {
    /// `source / medium` ([`OrderSource::channel`](crate::OrderSource::channel));
    /// `None` gathers the orders whose storefront did not say (the shopper
    /// did not allow it, or it keeps no source).
    pub source: Option<String>,
    pub orders: i64,
}

/// The orders of a tenant placed since `since` (Unix seconds), counted by
/// the channel that brought them, the busiest first. Read off
/// `orders_orders_source` alone, which holds the three columns it needs.
pub async fn orders_by_source(
    db: &Db,
    tenant_id: &str,
    since: u64,
) -> anyhow::Result<Vec<SourceCount>> {
    db.fetch_all(ORDERS_BY_SOURCE, (tenant_id, since as i64))
        .await
}

/// See [`orders_by_source`].
pub const ORDERS_BY_SOURCE: &str = "SELECT source, count(*) AS orders
     FROM orders_orders INDEXED BY orders_orders_source
     WHERE tenant_id = ?1 AND placed_at >= ?2
     GROUP BY source ORDER BY orders DESC, source";

/// The latest orders of a tenant placed with a normalized address, newest
/// first: what a signed-in shopper sees as their history.
pub async fn orders_of_email(
    db: &Db,
    tenant_id: &str,
    email: &str,
    limit: i64,
) -> anyhow::Result<Vec<OrderRow>> {
    db.fetch_all(
        "SELECT tenant_id, id, reference, cart_id, status, email, name, country, item_count,
            total_cents, currency, placed_at, updated_at, payment_id, refunded_cents,
            discount_id, discount_code, discount_cents, supplier, payment_state, capture_before,
            paid_at, unsent, unsent_since
         FROM orders_orders WHERE tenant_id = ?1 AND email = ?2
         ORDER BY placed_at DESC, id DESC LIMIT ?3",
        (tenant_id, email, limit),
    )
    .await
}

/// An order whose money needs looking after, across every tenant.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct PaymentDue {
    pub tenant_id: String,
    pub id: String,
}

/// The orders of every tenant whose money needs looking after at `now`
/// (Unix seconds): a capture, a cancellation or a refund asked before
/// `asked_before` and still unanswered, a hold whose time ran out, or an
/// order of goods the shop holds itself, placed before `asked_before` and
/// still only held. Grouped by tenant, oldest first. An order whose hold
/// went back and that stays open (its supplier may have it) waits for the
/// merchant: nothing is left to settle with the provider until they ask to
/// cancel it, or a refund is asked.
pub async fn payments_due(
    db: &Db,
    now: i64,
    asked_before: i64,
    limit: i64,
) -> anyhow::Result<Vec<PaymentDue>> {
    db.fetch_all(
        "SELECT tenant_id, id FROM orders_orders
         WHERE (status = 'authorized' OR cancel_requested_at IS NOT NULL
                OR refund_requested_at IS NOT NULL)
           AND (payment_state <> 'released' OR cancel_requested_at IS NOT NULL
                OR refund_requested_at IS NOT NULL)
           AND (capture_requested_at < ?2 OR cancel_requested_at < ?2
                OR refund_requested_at < ?2 OR capture_before < ?1
                OR (supplier IS NULL AND payment_state = 'held' AND placed_at < ?2))
         ORDER BY tenant_id, placed_at, id LIMIT ?3",
        (now, asked_before, limit),
    )
    .await
}

/// The orders of every tenant that wait for the provider to make a refund
/// it holds (`RefundAwaited`): what the sweep asks the provider about
/// again, were its word never to come. The longest waiting first.
pub async fn refunds_awaited(db: &Db, limit: i64) -> anyhow::Result<Vec<PaymentDue>> {
    db.fetch_all(
        "SELECT tenant_id, id FROM orders_orders INDEXED BY orders_orders_refund_awaited
         WHERE refund_awaited_at IS NOT NULL
         ORDER BY refund_awaited_at, tenant_id, id LIMIT ?1",
        (limit,),
    )
    .await
}

/// An order whose merchant is to be reminded that its hold lapses soon.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct HoldReminderDue {
    pub tenant_id: String,
    pub id: String,
}

/// The orders of every tenant whose merchant is due a reminder at `now`
/// (unix seconds): their money still only held while the supplier may have
/// them, the reminder not sent, and its time
/// ([`hold_reminder_due_at`](crate::OrderState::hold_reminder_due_at))
/// come. Grouped by tenant, the soonest to lapse first; the write model
/// decides.
pub async fn hold_reminders_due(
    db: &Db,
    now: i64,
    limit: i64,
) -> anyhow::Result<Vec<HoldReminderDue>> {
    db.fetch_all(
        "SELECT tenant_id, id FROM orders_orders
         WHERE hold_reminder_at IS NOT NULL AND hold_reminder_at <= ?1
         ORDER BY tenant_id, hold_reminder_at, id LIMIT ?2",
        (now, limit),
    )
    .await
}

/// An order whose money was taken and that waits with goods nobody will
/// send.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct UnsentOrder {
    pub tenant_id: String,
    pub id: String,
    /// Unix seconds it waits so since; from [`unsent_notices_due`], the
    /// unix seconds its merchants are to be told at.
    pub unsent_since: i64,
}

/// The orders of every tenant whose money was taken and that have waited
/// with goods nobody will send since `since` (unix seconds) or before
/// ([`unsent`](crate::OrderState::unsent)): the longest waiting first, read
/// off their index alone. How long a shop lets them wait is the shop's to say, so
/// the caller asks for those past the shortest time any shop gives and
/// reads each shop's own off the rows; the write model decides.
pub async fn unsent_since(db: &Db, since: i64, limit: i64) -> anyhow::Result<Vec<UnsentOrder>> {
    db.fetch_all(UNSENT_SINCE, (since, limit)).await
}

/// See [`unsent_since`]. The partial index is read only when named, its
/// condition repeated.
pub const UNSENT_SINCE: &str = "SELECT tenant_id, id, unsent_since
     FROM orders_orders INDEXED BY orders_orders_unsent_since
     WHERE unsent_since IS NOT NULL AND unsent_since <= ?1
     ORDER BY unsent_since, tenant_id, id LIMIT ?2";

/// The orders of every tenant whose merchants are to be told at `now`
/// (unix seconds) that they wait with goods nobody will send
/// ([`unsent_notice_due_at`](crate::OrderState::unsent_notice_due_at)):
/// grouped by tenant, the longest due first; the write model decides.
pub async fn unsent_notices_due(db: &Db, now: i64, limit: i64) -> anyhow::Result<Vec<UnsentOrder>> {
    db.fetch_all(UNSENT_NOTICES_DUE, (now, limit)).await
}

/// See [`unsent_notices_due`].
pub const UNSENT_NOTICES_DUE: &str = "SELECT tenant_id, id, unsent_notice_at AS unsent_since
     FROM orders_orders INDEXED BY orders_orders_unsent_notice
     WHERE unsent_notice_at IS NOT NULL AND unsent_notice_at <= ?1
     ORDER BY tenant_id, unsent_notice_at, id LIMIT ?2";

/// How many orders of a tenant wait so: what the list of orders says above
/// its rows.
pub async fn unsent_count(db: &Db, tenant_id: &str) -> anyhow::Result<i64> {
    db.fetch_scalar(UNSENT_COUNT, (tenant_id,)).await
}

/// See [`unsent_count`].
pub const UNSENT_COUNT: &str = "SELECT count(*)
     FROM orders_orders INDEXED BY orders_orders_unsent
     WHERE tenant_id = ?1 AND unsent_since IS NOT NULL";

/// The paid orders of a tenant nobody gave their supplier, or that it
/// refused ([`Unsent::Order`]): their ids, the longest waiting first, which
/// is the one cancelled soonest, `limit` at most. The write model decides.
pub async fn orders_not_placed(
    db: &Db,
    tenant_id: &str,
    limit: i64,
) -> anyhow::Result<Vec<String>> {
    let rows: Vec<(String,)> = db.fetch_all(ORDERS_NOT_PLACED, (tenant_id, limit)).await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// See [`orders_not_placed`]. The partial index is read only when named,
/// its condition repeated.
pub const ORDERS_NOT_PLACED: &str = "SELECT id
     FROM orders_orders INDEXED BY orders_orders_unsent
     WHERE tenant_id = ?1 AND unsent_since IS NOT NULL AND unsent = 'order'
     ORDER BY unsent_since, id LIMIT ?2";

/// An order whose shopper's answer to an offer of replacements is overdue.
#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct ReplacementDue {
    pub tenant_id: String,
    pub id: String,
}

/// The orders of every tenant whose shopper did not answer an offer of
/// replacements by `now` (unix seconds)
/// ([`replacement_due_at`](crate::OrderState::replacement_due_at)): grouped
/// by tenant, the longest overdue first; the write model decides.
pub async fn replacements_due(
    db: &Db,
    now: i64,
    limit: i64,
) -> anyhow::Result<Vec<ReplacementDue>> {
    db.fetch_all(
        "SELECT tenant_id, id FROM orders_orders
         WHERE replacement_due_at IS NOT NULL AND replacement_due_at <= ?1
         ORDER BY tenant_id, replacement_due_at, id LIMIT ?2",
        (now, limit),
    )
    .await
}

/// The orders of a tenant that hold goods their supplier cannot fill with
/// nothing offered for them, while goods may still be replaced
/// ([`replacements_wanted`](crate::OrderState::replacements_wanted)): their
/// ids, the one with the least time left first, `limit` at most: a paid order
/// has `wait_secs` (the days the shop gives) from when its goods were found
/// missing, another until its hold lapses. The write model decides.
pub async fn orders_wanting_replacements(
    db: &Db,
    tenant_id: &str,
    wait_secs: i64,
    limit: i64,
) -> anyhow::Result<Vec<String>> {
    let rows: Vec<(String,)> = db
        .fetch_all(ORDERS_WANTING_REPLACEMENTS, (tenant_id, limit, wait_secs))
        .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// See [`orders_wanting_replacements`]. The partial index is read only when
/// named, its condition repeated.
pub const ORDERS_WANTING_REPLACEMENTS: &str = "SELECT id
     FROM orders_orders INDEXED BY orders_orders_replacements_wanted
     WHERE tenant_id = ?1 AND replacements_wanted > 0
     ORDER BY COALESCE(unsent_since + ?3, capture_before, placed_at), id LIMIT ?2";

/// How many payments the tenant still holds or owes, each needing its
/// provider account to settle:
/// - orders whose money is held on the shopper's card (an authorized order
///   whose hold went back holds nothing), or asked to be taken, cancelled or
///   refunded;
/// - carts with a payment open (a card form that may still confirm), one on
///   its way back, or a request to pay being answered.
pub async fn money_owed(db: &Db, tenant_id: &str) -> anyhow::Result<i64> {
    db.fetch_scalar(
        "SELECT (
            SELECT count(*) FROM orders_orders WHERE tenant_id = ?1
              AND ((status = 'authorized' AND payment_state <> 'released')
                   OR capture_requested_at IS NOT NULL OR cancel_requested_at IS NOT NULL
                   OR refund_requested_at IS NOT NULL)
         ) + (
            SELECT count(*) FROM orders_carts WHERE tenant_id = ?1
              AND (status = 'paying' OR return_requested_at IS NOT NULL
                   OR unanswered_since IS NOT NULL)
         )",
        (tenant_id,),
    )
    .await
}

/// The provider's id of one payment the tenant's orders still hold or owe,
/// if any: what a key is asked to read to show it opens the account those
/// payments were made through.
pub async fn owed_payment_id(db: &Db, tenant_id: &str) -> anyhow::Result<Option<String>> {
    let row: Option<(String,)> = db
        .fetch_optional(
            "SELECT payment_id FROM orders_orders WHERE tenant_id = ?1
               AND ((status = 'authorized' AND payment_state <> 'released')
                    OR capture_requested_at IS NOT NULL OR cancel_requested_at IS NOT NULL
                    OR refund_requested_at IS NOT NULL)
             ORDER BY placed_at, id LIMIT 1",
            (tenant_id,),
        )
        .await?;
    Ok(row.map(|(payment_id,)| payment_id))
}

/// Whether any order of the tenant ever held the product, cancelled or
/// refunded ones included: once sold, a product stays on record and may be
/// archived but not deleted.
pub async fn product_ever_ordered(
    db: &Db,
    tenant_id: &str,
    product_id: &str,
) -> anyhow::Result<bool> {
    let count: i64 = db
        .fetch_scalar(
            "SELECT count(*) FROM orders_order_products WHERE tenant_id = ?1 AND product_id = ?2",
            (tenant_id, product_id),
        )
        .await?;
    Ok(count > 0)
}

/// One order of a tenant, by id.
pub async fn order_by_id(db: &Db, tenant_id: &str, id: &str) -> anyhow::Result<Option<OrderRow>> {
    db.fetch_optional(
        "SELECT tenant_id, id, reference, cart_id, status, email, name, country, item_count,
            total_cents, currency, placed_at, updated_at, payment_id, refunded_cents,
            discount_id, discount_code, discount_cents, supplier, payment_state, capture_before,
            paid_at, unsent, unsent_since
         FROM orders_orders WHERE tenant_id = ?1 AND id = ?2",
        (tenant_id, id),
    )
    .await
}

/// How many orders each discount of the tenant was used by, by discount id:
/// cancelled ones too once paid (the use was spent), not one cancelled
/// before it was, whose use went back.
pub async fn discount_use_counts(
    db: &Db,
    tenant_id: &str,
) -> anyhow::Result<std::collections::HashMap<String, i64>> {
    let rows: Vec<(String, i64)> = db
        .fetch_all(
            "SELECT discount_id, count(*) FROM orders_orders
         WHERE tenant_id = ?1 AND discount_id IS NOT NULL AND payment_state <> 'released'
         GROUP BY discount_id",
            (tenant_id,),
        )
        .await?;
    Ok(rows.into_iter().collect())
}

/// How many orders took each checkout offer of the tenant, by offer id: the
/// orders that count, so not a cancelled one. An offer prices one unit an
/// order, so its lines are its orders; one no order ever took is absent.
/// Read off the index of the lines an offer priced, without their rows.
pub async fn offer_take_counts(
    db: &Db,
    tenant_id: &str,
) -> anyhow::Result<std::collections::HashMap<String, i64>> {
    let rows: Vec<(String, i64)> = db.fetch_all(OFFER_TAKE_COUNTS, (tenant_id,)).await?;
    Ok(rows.into_iter().collect())
}

/// See [`offer_take_counts`].
pub const OFFER_TAKE_COUNTS: &str = "SELECT offer_id, SUM(counted)
     FROM orders_sale_lines INDEXED BY orders_sale_lines_offer
     WHERE tenant_id = ?1 AND offer_id IS NOT NULL
     GROUP BY offer_id";

/// The next `limit` orders of a tenant placed over `period`, oldest first,
/// after the order at `after`; each whole, as its row keeps it. What an
/// export walks: a page at a time off `orders_orders_placed`, so a shop of
/// any size is written without being held in memory.
pub async fn orders_placed_over(
    db: &Db,
    tenant_id: &str,
    period: Period,
    after: Option<&Cursor>,
    limit: i64,
) -> anyhow::Result<Vec<OrderState>> {
    let (at, id) = after.map_or((period.from, ""), |cursor| (cursor.at, cursor.id.as_str()));
    let rows: Vec<(String,)> = db
        .fetch_all(ORDERS_PLACED_OVER, (tenant_id, at, id, period.to, limit))
        .await?;
    rows.into_iter()
        .map(|(state,)| {
            serde_json::from_str::<OrderRecord>(&state)
                .map(OrderRecord::into_state)
                .map_err(anyhow::Error::from)
        })
        .collect()
}

/// See [`orders_placed_over`].
pub const ORDERS_PLACED_OVER: &str = "SELECT state
     FROM orders_orders INDEXED BY orders_orders_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND (placed_at > ?2 OR id > ?3) AND placed_at < ?4
     ORDER BY placed_at, id LIMIT ?5";
