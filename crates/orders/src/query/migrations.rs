//! Schema of the read models: one migration, applied by the composition root
//! in the store's database next to evento's own.

use evento::turso::migrate::{Migration, Migrations};

/// The app name under which these migrations are recorded.
pub const MIGRATION_APP: &str = "orders";

/// The read models of this context, one table each (see the columns). An
/// order's row carries the whole order as its page shows it (`state`, the
/// [`OrderRecord`](crate::OrderRecord) JSON); a cart's row, the payments of
/// it the provider would not give back (`refused_returns`); and
/// `orders_order_mails` where each mail to the shopper about an order stands.
/// `orders_failed_returns` holds the payments given back from a cart whose
/// refund failed at the provider, with who is owed the money: its rows stay
/// when the cart is dropped, and a cart's `refund_awaited_at` says since
/// when it waits for the provider to make such a refund.
/// An order's `search_text` is its reference, e-mail address and name as a
/// search finds them (`timada_core::db::tenant_search_key`), written once:
/// none of the three changes after the order is placed. Its `source` is
/// the channel that brought the shopper
/// ([`OrderSource::channel`](crate::OrderSource::channel)), `NULL` when the
/// storefront did not say, for [`orders_by_source`](crate::orders_by_source)
/// to count by. `orders_tallies`
/// holds how many orders and open carts each tenant has, for its
/// home (see `ORDERS` and `OPEN_CARTS`). `orders_sales` is what each order
/// counts for in a sales report, and `orders_sale_lines` what each of its
/// lines does: narrow rows a period is summed from, read off their
/// `placed_at` indexes. `counted` is 0 once the order is cancelled;
/// `profit_cents` is `NULL` for an order sold before the shop said what
/// every one of its goods cost. A line's `offer_id` is the checkout offer
/// that priced it, `NULL` for a line at the shop's price:
/// [`offer_take_counts`](crate::offer_take_counts) counts by it, off an
/// index that holds those lines only, with whether each counts. A sale's
/// `country` is where it was delivered, and its `region` the state of one
/// delivered in the United States ([`us_state`](crate::us_state)), `NULL`
/// when the address does not tell: [`sales_by_us_state`](crate::sales_by_us_state)
/// sums a country's sales by it. Both are `NULL` on a row written before
/// they were kept, until the read model is rebuilt. Its `landing` is the
/// path of the shop its shopper last arrived on, `NULL` when the storefront
/// did not say, or on a row written before it was kept:
/// [`sales_by_landing`](crate::sales_by_landing) sums a channel's sales by it.
/// An order's `unsent`, `unsent_since` and `unsent_notice_at` say what it
/// waits for with nothing on its way (`goods` or `order`,
/// [`OrderState::unsent`](crate::OrderState::unsent)), since when, and when
/// its merchants are to be told:
/// the list of orders, the notice and the payments sweep find it by them. They
/// are `NULL` on a row written before they were kept, so an order that was
/// already waiting is not ended until the read model is rebuilt (the README,
/// *Upgrading*).
pub const MIGRATIONS: Migrations<'static> = Migrations::new(
    MIGRATION_APP,
    &[
        Migration::up(
            "0001_orders_and_carts",
            "CREATE TABLE orders_orders (
                tenant_id TEXT NOT NULL,
                id TEXT NOT NULL,
                reference TEXT NOT NULL,
                cart_id TEXT NOT NULL,
                status TEXT NOT NULL,
                email TEXT NOT NULL,
                name TEXT NOT NULL,
                country TEXT NOT NULL,
                item_count INTEGER NOT NULL,
                total_cents INTEGER NOT NULL,
                currency TEXT NOT NULL,
                payment_id TEXT NOT NULL,
                refunded_cents INTEGER NOT NULL,
                placed_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                discount_id TEXT,
                discount_code TEXT,
                discount_cents INTEGER NOT NULL,
                supplier TEXT,
                payment_state TEXT NOT NULL,
                capture_before INTEGER,
                capture_requested_at INTEGER,
                cancel_requested_at INTEGER,
                refund_requested_at INTEGER,
                paid_at INTEGER,
                hold_reminder_at INTEGER,
                state TEXT NOT NULL,
                search_text TEXT NOT NULL,
                source TEXT,
                PRIMARY KEY (tenant_id, id)
            );
        CREATE INDEX orders_orders_source ON orders_orders (tenant_id, source, placed_at);
        CREATE INDEX orders_orders_placed ON orders_orders (tenant_id, placed_at, id);
        CREATE INDEX orders_orders_hold_reminder ON orders_orders (hold_reminder_at)
                WHERE hold_reminder_at IS NOT NULL;
        CREATE INDEX orders_orders_payment_due ON orders_orders (tenant_id, placed_at)
                WHERE status = 'authorized' OR cancel_requested_at IS NOT NULL
                    OR refund_requested_at IS NOT NULL;
        CREATE INDEX orders_orders_status ON orders_orders (tenant_id, status, placed_at, id);
        CREATE INDEX orders_orders_search ON orders_orders USING fts(search_text)
                WITH (tokenizer = 'ngram', min_gram = 3, max_gram = 3);
        CREATE INDEX orders_orders_discount ON orders_orders (tenant_id, discount_id)
                WHERE discount_id IS NOT NULL;
        CREATE INDEX orders_orders_email ON orders_orders (tenant_id, email, placed_at);
        CREATE TABLE orders_carts (
                tenant_id TEXT NOT NULL,
                id TEXT NOT NULL,
                order_id TEXT,
                status TEXT NOT NULL,
                line_count INTEGER NOT NULL,
                item_count INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                return_requested_at INTEGER,
                unanswered_since INTEGER,
                refused_returns TEXT NOT NULL,
                PRIMARY KEY (tenant_id, id)
            );
        CREATE INDEX orders_carts_open ON orders_carts (tenant_id, updated_at)
                WHERE order_id IS NULL;
        CREATE INDEX orders_carts_paying ON orders_carts (tenant_id, updated_at, id)
                WHERE status = 'paying';
        CREATE INDEX orders_carts_idle ON orders_carts (updated_at, id)
                WHERE status = 'open';
        CREATE INDEX orders_carts_returning ON orders_carts (return_requested_at)
                WHERE return_requested_at IS NOT NULL;
        CREATE INDEX orders_carts_unanswered ON orders_carts (unanswered_since)
                WHERE unanswered_since IS NOT NULL;
        CREATE TABLE orders_order_products (
                tenant_id TEXT NOT NULL,
                product_id TEXT NOT NULL,
                order_id TEXT NOT NULL,
                PRIMARY KEY (tenant_id, product_id, order_id)
            );
        CREATE TABLE orders_sales (
                tenant_id TEXT NOT NULL,
                order_id TEXT NOT NULL,
                placed_at INTEGER NOT NULL,
                currency TEXT NOT NULL,
                counted INTEGER NOT NULL,
                total_cents INTEGER NOT NULL,
                refunded_cents INTEGER NOT NULL,
                item_count INTEGER NOT NULL,
                profit_cents INTEGER,
                source TEXT,
                PRIMARY KEY (tenant_id, order_id)
            );
        CREATE INDEX orders_sales_placed ON orders_sales (tenant_id, placed_at);
        CREATE TABLE orders_sale_lines (
                tenant_id TEXT NOT NULL,
                order_id TEXT NOT NULL,
                line INTEGER NOT NULL,
                placed_at INTEGER NOT NULL,
                currency TEXT NOT NULL,
                counted INTEGER NOT NULL,
                product_id TEXT NOT NULL,
                name TEXT NOT NULL,
                quantity INTEGER NOT NULL,
                amount_cents INTEGER NOT NULL,
                profit_cents INTEGER,
                PRIMARY KEY (tenant_id, order_id, line)
            );
        CREATE INDEX orders_sale_lines_placed ON orders_sale_lines (tenant_id, placed_at);
        CREATE TABLE orders_order_mails (
                tenant_id TEXT NOT NULL,
                order_id TEXT NOT NULL,
                mail TEXT NOT NULL,
                status TEXT NOT NULL,
                attempts INTEGER NOT NULL,
                reason TEXT NOT NULL,
                sent_at INTEGER,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, order_id, mail)
            );
        CREATE TABLE orders_tallies (
                tenant_id TEXT NOT NULL,
                name TEXT NOT NULL,
                n INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, name)
            );
        CREATE TABLE orders_export_schedules (
                tenant_id TEXT NOT NULL,
                what TEXT NOT NULL,
                due_at INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, what)
            );
        CREATE INDEX orders_export_schedules_due
                ON orders_export_schedules (due_at, tenant_id, what);",
        ),
        // The checkout offer that priced a line.
        Migration::up(
            "0002_sale_line_offers",
            "ALTER TABLE orders_sale_lines ADD COLUMN offer_id TEXT;
        CREATE INDEX orders_sale_lines_offer
                ON orders_sale_lines (tenant_id, offer_id, counted)
                WHERE offer_id IS NOT NULL;",
        ),
        // Where each parcel stands, for the list of those to look at.
        Migration::up(
            "0003_parcels",
            "CREATE TABLE orders_parcels (
                tenant_id TEXT NOT NULL,
                order_id TEXT NOT NULL,
                number TEXT NOT NULL,
                reference TEXT NOT NULL,
                status TEXT NOT NULL,
                trouble INTEGER NOT NULL,
                delivered INTEGER NOT NULL,
                last_news_at INTEGER NOT NULL,
                promised_by INTEGER,
                PRIMARY KEY (tenant_id, order_id, number)
            );
        CREATE INDEX orders_parcels_open
                ON orders_parcels (tenant_id, last_news_at)
                WHERE delivered = 0;",
        ),
        // Where each sale was delivered.
        Migration::up(
            "0004_sale_places",
            "ALTER TABLE orders_sales ADD COLUMN country TEXT;
        ALTER TABLE orders_sales ADD COLUMN region TEXT;
        CREATE INDEX orders_sales_country
                ON orders_sales (country, tenant_id, placed_at);",
        ),
        // When the shopper's answer to an offer of replacements is due.
        Migration::up(
            "0005_replacement_due",
            "ALTER TABLE orders_orders ADD COLUMN replacement_due_at INTEGER;
        CREATE INDEX orders_orders_replacement_due ON orders_orders (replacement_due_at)
                WHERE replacement_due_at IS NOT NULL;",
        ),
        // What each sale counts for of what its supplier could not fill.
        Migration::up(
            "0006_sale_replacements",
            "ALTER TABLE orders_sales ADD COLUMN unfilled INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE orders_sales ADD COLUMN replacements_offered INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE orders_sales ADD COLUMN replacements_accepted INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE orders_sales ADD COLUMN replacements_refunded INTEGER NOT NULL DEFAULT 0;",
        ),
        // How many goods of each order still want replacements proposed.
        Migration::up(
            "0007_replacements_wanted",
            "ALTER TABLE orders_orders ADD COLUMN replacements_wanted INTEGER NOT NULL DEFAULT 0;
        CREATE INDEX orders_orders_replacements_wanted
                ON orders_orders (tenant_id, placed_at, id)
                WHERE replacements_wanted > 0;",
        ),
        // The page of the shop each sale's shopper landed on.
        Migration::up(
            "0008_sale_landing",
            "ALTER TABLE orders_sales ADD COLUMN landing TEXT;",
        ),
        // The orders whose money was taken and that wait with goods nobody
        // will send: what for and since when, and when their merchants are
        // to be told.
        Migration::up(
            "0009_unsent",
            "ALTER TABLE orders_orders ADD COLUMN unsent TEXT;
        ALTER TABLE orders_orders ADD COLUMN unsent_since INTEGER;
        ALTER TABLE orders_orders ADD COLUMN unsent_notice_at INTEGER;
        CREATE INDEX orders_orders_unsent ON orders_orders (tenant_id, placed_at, id)
                WHERE unsent_since IS NOT NULL;
        CREATE INDEX orders_orders_unsent_since ON orders_orders (unsent_since, tenant_id, id)
                WHERE unsent_since IS NOT NULL;
        CREATE INDEX orders_orders_unsent_notice ON orders_orders (unsent_notice_at)
                WHERE unsent_notice_at IS NOT NULL;",
        ),
        // The orders that wait for the provider to make a refund it holds.
        Migration::up(
            "0010_refund_awaited",
            "ALTER TABLE orders_orders ADD COLUMN refund_awaited_at INTEGER;
        CREATE INDEX orders_orders_refund_awaited
                ON orders_orders (refund_awaited_at, tenant_id, id)
                WHERE refund_awaited_at IS NOT NULL;",
        ),
        // The carts that wait for the provider to make the refund a payment
        // went back by, and the payments given back that never arrived.
        Migration::up(
            "0011_failed_returns",
            "ALTER TABLE orders_carts ADD COLUMN refund_awaited_at INTEGER;
        CREATE INDEX orders_carts_refund_awaited
                ON orders_carts (refund_awaited_at, tenant_id, id)
                WHERE refund_awaited_at IS NOT NULL;
        CREATE TABLE orders_failed_returns (
                tenant_id TEXT NOT NULL,
                cart_id TEXT NOT NULL,
                payment_id TEXT NOT NULL,
                refund_id TEXT NOT NULL,
                order_id TEXT,
                email TEXT NOT NULL,
                amount_cents INTEGER NOT NULL,
                currency TEXT NOT NULL,
                reason TEXT,
                failed_at INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, cart_id, payment_id)
            );
        CREATE INDEX orders_failed_returns_failed
                ON orders_failed_returns (tenant_id, failed_at);",
        ),
    ],
);

/// The tables the migration creates: what a node empties before copying its
/// store from a peer, so the subscriptions fill them again.
pub const TABLES: &[&str] = &[
    "orders_orders",
    "orders_carts",
    "orders_order_products",
    "orders_sales",
    "orders_sale_lines",
    "orders_order_mails",
    "orders_tallies",
    "orders_export_schedules",
    "orders_parcels",
    "orders_failed_returns",
];
