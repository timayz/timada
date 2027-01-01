//! Schema of the read models, applied by the composition root
//! in the store's database next to evento's own.

use evento::turso::migrate::{Migration, Migrations};

/// The app name under which these migrations are recorded.
pub const MIGRATION_APP: &str = "catalog";

/// The catalog read models: products with what a search finds them by and
/// what a cart is priced with (their combinations, the shop's delivery
/// time), the categories with their counts, which product is in which
/// category, the stock of each thing sold, and how many products each
/// tenant has (`catalog_tallies`, one row per count, see `PRODUCTS`).
pub const MIGRATIONS: Migrations<'static> = Migrations::new(
    MIGRATION_APP,
    &[
        Migration::up(
            "0001_products",
            // One row per product of a tenant. `thumbnail` is the first picture's
            // file name, for a listing's thumbnail. When a product varies,
            // `min_amount_cents` and `max_amount_cents` are the cheapest and the
            // dearest a shopper may pay. `stock_state` is worked out from the
            // stock rows after the row is written, hence its default.
            // `slug_search` and `name_search` are what a search finds a product
            // by: the slug and the name lowercased and stripped of accents, under
            // an index cut in runs of three characters so a search matches
            // anywhere in a word. `slug_search` starts with the tenant's token
            // (`timada_core::db::tenant_search_key`), which every search must
            // match too: the index then answers with the tenant's own products
            // only, not with every shop's. There is no description: no page
            // reads it from here, and a list sorting rows carried it along.
            // `tax_category` and the two `delivery_*_days` (`NULL`: the shop's
            // default) are what a cart is priced with, with `catalog_variants`:
            // one row per combination, `on_sale` for those a shopper can buy,
            // `label` the values as the shop shows them (`Sable / Large`).
            // `catalog_delivery_default` is the shop's delivery time, one row per
            // tenant that set one. `catalog_feed_products` is what a shopping
            // feed says of each product it carries (published, priced, not
            // taken out of the feed), as JSON a feed is written from a page of
            // rows at a time; `catalog_feeds` is which tenant's feed answers at
            // an address, one row per open feed. `catalog_product_costs` is
            // what the shop pays for the things a product sells, one row per
            // product it said something of, as JSON: a feed grades its margins
            // from it, and no page shown to a shopper reads it.
            "CREATE TABLE catalog_products (
            tenant_id TEXT NOT NULL,
            id TEXT NOT NULL,
            slug TEXT NOT NULL,
            name TEXT NOT NULL,
            amount_cents INTEGER,
            currency TEXT,
            status TEXT NOT NULL,
            created_by TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            thumbnail TEXT,
            image_count INTEGER NOT NULL,
            min_amount_cents INTEGER,
            max_amount_cents INTEGER,
            variant_count INTEGER NOT NULL,
            tax_category TEXT NOT NULL,
            delivery_min_days INTEGER,
            delivery_max_days INTEGER,
            stock_state TEXT NOT NULL DEFAULT 'untracked',
            -- The ids of the categories it is filed under, its main one
            -- first: what its address on the storefront is made of.
            filed_json TEXT NOT NULL DEFAULT '[]',
            slug_search TEXT NOT NULL,
            name_search TEXT NOT NULL,
            PRIMARY KEY (tenant_id, id)
        );
        CREATE TABLE catalog_variants (
            tenant_id TEXT NOT NULL,
            product_id TEXT NOT NULL,
            id TEXT NOT NULL,
            position INTEGER NOT NULL,
            sku TEXT,
            label TEXT,
            amount_cents INTEGER NOT NULL,
            currency TEXT NOT NULL,
            on_sale INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, product_id, id)
        );
        CREATE TABLE catalog_feed_products (
            tenant_id TEXT NOT NULL,
            id TEXT NOT NULL,
            item_json TEXT NOT NULL,
            PRIMARY KEY (tenant_id, id)
        );
        -- What a product or a category (`kind`) says in one more language
        -- of the shop, for what is written outside a request (a feed in
        -- that language): its name, the slug its address goes by there
        -- and its description, empty where the main language's stands.
        CREATE TABLE catalog_translations (
            tenant_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            subject_id TEXT NOT NULL,
            language TEXT NOT NULL,
            name TEXT NOT NULL,
            slug TEXT NOT NULL,
            description TEXT NOT NULL,
            PRIMARY KEY (tenant_id, kind, subject_id, language)
        );
        CREATE INDEX catalog_translations_language
            ON catalog_translations (tenant_id, language, kind);
        -- What a language reads for a word the shop's products share, by
        -- the word without case.
        CREATE TABLE catalog_words (
            tenant_id TEXT NOT NULL,
            language TEXT NOT NULL,
            key TEXT NOT NULL,
            wording TEXT NOT NULL,
            PRIMARY KEY (tenant_id, language, key)
        );
        CREATE TABLE catalog_product_costs (
            tenant_id TEXT NOT NULL,
            product_id TEXT NOT NULL,
            costs_json TEXT NOT NULL,
            PRIMARY KEY (tenant_id, product_id)
        );
        CREATE TABLE catalog_feeds (
            token TEXT PRIMARY KEY,
            tenant_id TEXT NOT NULL
        );
        CREATE UNIQUE INDEX catalog_feeds_tenant ON catalog_feeds (tenant_id);
        CREATE TABLE catalog_delivery_default (
            tenant_id TEXT NOT NULL,
            min_days INTEGER,
            max_days INTEGER,
            PRIMARY KEY (tenant_id)
        );
        CREATE UNIQUE INDEX catalog_products_slug ON catalog_products (tenant_id, slug)
            WHERE status <> 'archived';
        CREATE INDEX catalog_products_changed
            ON catalog_products (tenant_id, updated_at, id);
        CREATE INDEX catalog_products_status_changed
            ON catalog_products (tenant_id, status, updated_at, id);
        CREATE INDEX catalog_products_fts ON catalog_products
            USING fts(slug_search, name_search)
            WITH (tokenizer = 'ngram', min_gram = 3, max_gram = 3);
        CREATE TABLE catalog_categories (
            tenant_id TEXT NOT NULL,
            id TEXT NOT NULL,
            slug TEXT NOT NULL,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            parent_id TEXT,
            position INTEGER NOT NULL,
            archived INTEGER NOT NULL,
            in_menu INTEGER NOT NULL,
            created_by TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            product_count INTEGER NOT NULL DEFAULT 0,
            subtree_count INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (tenant_id, id)
        );
        CREATE UNIQUE INDEX catalog_categories_slug ON catalog_categories (tenant_id, slug)
            WHERE archived = 0;
        CREATE INDEX catalog_categories_parent
            ON catalog_categories (tenant_id, parent_id, position, name);
        CREATE TABLE catalog_product_categories (
            tenant_id TEXT NOT NULL,
            product_id TEXT NOT NULL,
            category_id TEXT NOT NULL,
            PRIMARY KEY (tenant_id, product_id, category_id)
        );
        CREATE INDEX catalog_product_categories_category
            ON catalog_product_categories (tenant_id, category_id);
        CREATE TABLE catalog_stock (
            tenant_id TEXT NOT NULL,
            product_id TEXT NOT NULL,
            variant_id TEXT NOT NULL DEFAULT '',
            tracked INTEGER NOT NULL,
            on_hand INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, product_id, variant_id)
        );
        CREATE TABLE catalog_tallies (
            tenant_id TEXT NOT NULL,
            name TEXT NOT NULL,
            n INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, name)
        );",
        ),
        // A category kept back from shoppers, and one campaigns leave out.
        Migration::up(
            "0002_category_drafts",
            "ALTER TABLE catalog_categories ADD COLUMN draft INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE catalog_categories ADD COLUMN out_of_ads INTEGER NOT NULL DEFAULT 0;",
        ),
        // Whether a machine wrote a translation's name and its description,
        // for a feed in that language to say so.
        Migration::up(
            "0003_translation_ai_writing",
            "ALTER TABLE catalog_translations ADD COLUMN ai_name INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE catalog_translations ADD COLUMN ai_description INTEGER NOT NULL DEFAULT 0;",
        ),
        // The countries a shop prices apart, a row a country, and what each
        // product costs there, a row a product and a country: the amount of
        // every thing it sells, a typed price before the one worked out, as
        // JSON. A cart shown to a shopper of the country and its feed are
        // priced from them.
        Migration::up(
            "0004_markets",
            "CREATE TABLE catalog_markets (
            tenant_id TEXT NOT NULL,
            country TEXT NOT NULL,
            currency TEXT NOT NULL,
            multiplier_bps INTEGER NOT NULL,
            ending TEXT NOT NULL,
            position INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, country)
        );
        CREATE TABLE catalog_country_prices (
            tenant_id TEXT NOT NULL,
            product_id TEXT NOT NULL,
            country TEXT NOT NULL,
            currency TEXT NOT NULL,
            amounts_json TEXT NOT NULL,
            PRIMARY KEY (tenant_id, product_id, country)
        );",
        ),
        // What a supplier asks for a product delivered to a country, a row
        // a product and a country a read said something of, as JSON: what
        // the feed of that country grades its margins with (#970).
        Migration::up(
            "0005_country_costs",
            "CREATE TABLE catalog_country_costs (
            tenant_id TEXT NOT NULL,
            product_id TEXT NOT NULL,
            country TEXT NOT NULL,
            costs_json TEXT NOT NULL,
            PRIMARY KEY (tenant_id, product_id, country)
        );",
        ),
        // How long delivery takes to a country: of a product, a row a
        // product and a country something was said of, and of the shop, a
        // row a country that has a time of its own. What a cart shown to a
        // shopper of the country and its feed say (#970).
        Migration::up(
            "0006_country_delivery",
            "CREATE TABLE catalog_country_delivery (
            tenant_id TEXT NOT NULL,
            product_id TEXT NOT NULL,
            country TEXT NOT NULL,
            min_days INTEGER NOT NULL,
            max_days INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, product_id, country)
        );
        CREATE TABLE catalog_country_delivery_defaults (
            tenant_id TEXT NOT NULL,
            country TEXT NOT NULL,
            min_days INTEGER NOT NULL,
            max_days INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, country)
        );",
        ),
        // The countries a product is kept out of the ads of, a row a
        // country and a product: what the feed of that country marks on
        // its label for campaigns (#1218). Keyed by the country first, as
        // a feed reads it; the index is for a product's own page.
        Migration::up(
            "0007_country_ads",
            "CREATE TABLE catalog_country_ads (
            tenant_id TEXT NOT NULL,
            country TEXT NOT NULL,
            product_id TEXT NOT NULL,
            PRIMARY KEY (tenant_id, country, product_id)
        );
        CREATE INDEX catalog_country_ads_product
            ON catalog_country_ads (tenant_id, product_id);",
        ),
    ],
);

/// The tables the migration creates: what a node empties before copying its
/// store from a peer, so the subscription fills them again.
pub const TABLES: &[&str] = &[
    "catalog_products",
    "catalog_variants",
    "catalog_feed_products",
    "catalog_translations",
    "catalog_words",
    "catalog_product_costs",
    "catalog_feeds",
    "catalog_delivery_default",
    "catalog_categories",
    "catalog_product_categories",
    "catalog_stock",
    "catalog_tallies",
    "catalog_markets",
    "catalog_country_prices",
    "catalog_country_costs",
    "catalog_country_delivery",
    "catalog_country_delivery_defaults",
    "catalog_country_ads",
];
