//! Schema of the read model, applied by the composition root
//! in the store's database next to evento's own.

use evento::turso::migrate::{Migration, Migrations};

/// The app name under which these migrations are recorded.
pub const MIGRATION_APP: &str = "google";

/// `google_connections`: one row per shop whose connection reads Search
/// Console and has a site chosen: where the daily pass looks for shops.
/// `google_search_watch`: where each shop's pass stands, and from when the
/// next is due (`next_at`); `site` is the one it last looked at, so a shop
/// whose site changed is due at once.
/// `google_search_days`: what a site did on a day. `google_search_queries`
/// and `google_search_pages`: the most clicked queries and pages of a day.
/// `google_search_page_queries`: the queries each page showed for on a day,
/// its most shown. A position is in thousandths. The four are keyed by shop,
/// site and day, so a period is one range of the key, and a site's rows are
/// left behind, to age out, when the shop chooses another.
/// `google_ads_accounts`: one row per shop whose connection reads Google Ads
/// and has an account chosen: where the daily pass looks for shops.
/// `google_ads_watch`: where each shop's pass stands, and the days of the
/// account it has read so far (the oldest and the newest: a report says
/// which days of its period have no spend read, #1100). `google_ads_calls`:
/// how many questions each shop's passes asked Google Ads on a day (UTC),
/// which the platform's daily allowance is counted in.
/// `google_ads_days`: what an account cost and brought on a day, added up
/// from `google_ads_campaigns` (a campaign on a kind of device).
/// `google_ads_ad_groups`, `google_ads_products` and `google_ads_terms`:
/// the day's ad groups, products and searches. Money is in millionths of
/// the account's currency, conversions in thousandths.
/// `google_merchant_accounts` and `google_merchant_watch`: the same for
/// Merchant Center. `google_merchant_feeds`: when a shop's products were
/// last read there with something moved. `google_merchant_products`: where
/// each stands for Shopping ads and for the free listings, with `rank`
/// sorting the ones to look at first (0 refused, 1 pending, 2 shown with an
/// issue, 3 fine); `google_merchant_issues`: what Google holds against
/// each; `google_merchant_account_issues`: against the account.
/// `google_merchant_countries`: the countries the last read names, with
/// what the accepted products it left out count for there;
/// `google_merchant_country_products`: where each product stands in each
/// country it is listed for (`rank`: 0 refused, 1 still looked at, 3
/// fine); `google_merchant_feeds.by_country` says the read gave them.
/// `google_grants`: one row per shop that holds a grant, with the Google
/// account that gave it (its address, lower-cased): Google withdraws a
/// grant per account, so a deleted shop's is withdrawn only when no other
/// shop holds one of the same account.
pub const MIGRATIONS: Migrations<'static> = Migrations::new(
    MIGRATION_APP,
    &[
        Migration::up(
            "0001_search",
            "CREATE TABLE google_connections (
            tenant_id TEXT NOT NULL PRIMARY KEY,
            site TEXT NOT NULL,
            lapsed INTEGER NOT NULL
        );
        CREATE TABLE google_search_watch (
            tenant_id TEXT NOT NULL PRIMARY KEY,
            site TEXT NOT NULL,
            next_at INTEGER NOT NULL
        );
        CREATE TABLE google_search_days (
            tenant_id TEXT NOT NULL,
            site TEXT NOT NULL,
            day TEXT NOT NULL,
            clicks INTEGER NOT NULL,
            impressions INTEGER NOT NULL,
            position_milli INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, site, day)
        );
        CREATE TABLE google_search_queries (
            tenant_id TEXT NOT NULL,
            site TEXT NOT NULL,
            day TEXT NOT NULL,
            query TEXT NOT NULL,
            clicks INTEGER NOT NULL,
            impressions INTEGER NOT NULL,
            position_milli INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, site, day, query)
        );
        CREATE TABLE google_search_pages (
            tenant_id TEXT NOT NULL,
            site TEXT NOT NULL,
            day TEXT NOT NULL,
            page TEXT NOT NULL,
            clicks INTEGER NOT NULL,
            impressions INTEGER NOT NULL,
            position_milli INTEGER NOT NULL,
            PRIMARY KEY (tenant_id, site, day, page)
        );",
        ),
        Migration::up(
            "0002_page_queries",
            "CREATE TABLE google_search_page_queries (
                tenant_id TEXT NOT NULL,
                site TEXT NOT NULL,
                day TEXT NOT NULL,
                page TEXT NOT NULL,
                query TEXT NOT NULL,
                clicks INTEGER NOT NULL,
                impressions INTEGER NOT NULL,
                position_milli INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, site, day, page, query)
            );",
        ),
        Migration::up(
            "0003_ads",
            "CREATE TABLE google_ads_accounts (
                tenant_id TEXT NOT NULL PRIMARY KEY,
                customer_id TEXT NOT NULL,
                lapsed INTEGER NOT NULL
            );
            CREATE TABLE google_ads_watch (
                tenant_id TEXT NOT NULL PRIMARY KEY,
                customer_id TEXT NOT NULL,
                next_at INTEGER NOT NULL
            );
            CREATE TABLE google_ads_calls (
                day TEXT NOT NULL,
                tenant_id TEXT NOT NULL,
                calls INTEGER NOT NULL,
                PRIMARY KEY (day, tenant_id)
            );
            CREATE TABLE google_ads_days (
                tenant_id TEXT NOT NULL,
                customer_id TEXT NOT NULL,
                day TEXT NOT NULL,
                currency TEXT NOT NULL,
                cost_micros INTEGER NOT NULL,
                impressions INTEGER NOT NULL,
                clicks INTEGER NOT NULL,
                conversions_milli INTEGER NOT NULL,
                value_micros INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, customer_id, day)
            );
            CREATE TABLE google_ads_campaigns (
                tenant_id TEXT NOT NULL,
                customer_id TEXT NOT NULL,
                day TEXT NOT NULL,
                campaign_id TEXT NOT NULL,
                device TEXT NOT NULL,
                name TEXT NOT NULL,
                cost_micros INTEGER NOT NULL,
                impressions INTEGER NOT NULL,
                clicks INTEGER NOT NULL,
                conversions_milli INTEGER NOT NULL,
                value_micros INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, customer_id, day, campaign_id, device)
            );
            CREATE TABLE google_ads_ad_groups (
                tenant_id TEXT NOT NULL,
                customer_id TEXT NOT NULL,
                day TEXT NOT NULL,
                ad_group_id TEXT NOT NULL,
                campaign_id TEXT NOT NULL,
                name TEXT NOT NULL,
                cost_micros INTEGER NOT NULL,
                impressions INTEGER NOT NULL,
                clicks INTEGER NOT NULL,
                conversions_milli INTEGER NOT NULL,
                value_micros INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, customer_id, day, ad_group_id)
            );
            CREATE TABLE google_ads_products (
                tenant_id TEXT NOT NULL,
                customer_id TEXT NOT NULL,
                day TEXT NOT NULL,
                item_id TEXT NOT NULL,
                ad_group_id TEXT NOT NULL,
                campaign_id TEXT NOT NULL,
                cost_micros INTEGER NOT NULL,
                impressions INTEGER NOT NULL,
                clicks INTEGER NOT NULL,
                conversions_milli INTEGER NOT NULL,
                value_micros INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, customer_id, day, item_id, ad_group_id)
            );
            CREATE TABLE google_ads_terms (
                tenant_id TEXT NOT NULL,
                customer_id TEXT NOT NULL,
                day TEXT NOT NULL,
                term TEXT NOT NULL,
                ad_group_id TEXT NOT NULL,
                campaign_id TEXT NOT NULL,
                cost_micros INTEGER NOT NULL,
                impressions INTEGER NOT NULL,
                clicks INTEGER NOT NULL,
                conversions_milli INTEGER NOT NULL,
                value_micros INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, customer_id, day, term, ad_group_id)
            );",
        ),
        Migration::up(
            "0004_merchant",
            "CREATE TABLE google_merchant_accounts (
                tenant_id TEXT NOT NULL PRIMARY KEY,
                account_id TEXT NOT NULL,
                lapsed INTEGER NOT NULL
            );
            CREATE TABLE google_merchant_watch (
                tenant_id TEXT NOT NULL PRIMARY KEY,
                account_id TEXT NOT NULL,
                next_at INTEGER NOT NULL
            );
            CREATE TABLE google_merchant_feeds (
                tenant_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                read_at INTEGER NOT NULL,
                more INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, account_id)
            );
            CREATE TABLE google_merchant_products (
                tenant_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                item_id TEXT NOT NULL,
                rank INTEGER NOT NULL,
                ads TEXT NOT NULL,
                listings TEXT NOT NULL,
                PRIMARY KEY (tenant_id, account_id, item_id)
            );
            CREATE INDEX google_merchant_products_rank
                ON google_merchant_products (tenant_id, account_id, rank, item_id);
            CREATE TABLE google_merchant_issues (
                tenant_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                item_id TEXT NOT NULL,
                n INTEGER NOT NULL,
                code TEXT NOT NULL,
                severity TEXT NOT NULL,
                attribute TEXT NOT NULL,
                context TEXT NOT NULL,
                description TEXT NOT NULL,
                detail TEXT NOT NULL,
                documentation TEXT NOT NULL,
                PRIMARY KEY (tenant_id, account_id, item_id, n)
            );
            CREATE TABLE google_merchant_account_issues (
                tenant_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                n INTEGER NOT NULL,
                title TEXT NOT NULL,
                severity TEXT NOT NULL,
                detail TEXT NOT NULL,
                documentation TEXT NOT NULL,
                PRIMARY KEY (tenant_id, account_id, n)
            );",
        ),
        Migration::up(
            "0005_grants",
            "CREATE TABLE google_grants (
            tenant_id TEXT NOT NULL PRIMARY KEY,
            account TEXT NOT NULL
        );
        CREATE INDEX google_grants_account ON google_grants (account, tenant_id);",
        ),
        Migration::up(
            "0006_merchant_countries",
            "ALTER TABLE google_merchant_feeds ADD COLUMN by_country INTEGER NOT NULL DEFAULT 0;
            CREATE TABLE google_merchant_countries (
                tenant_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                country TEXT NOT NULL,
                more_ads INTEGER NOT NULL,
                more_listings INTEGER NOT NULL,
                PRIMARY KEY (tenant_id, account_id, country)
            );
            CREATE TABLE google_merchant_country_products (
                tenant_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                country TEXT NOT NULL,
                item_id TEXT NOT NULL,
                rank INTEGER NOT NULL,
                ads TEXT NOT NULL,
                listings TEXT NOT NULL,
                PRIMARY KEY (tenant_id, account_id, country, item_id)
            );
            CREATE INDEX google_merchant_country_products_rank
                ON google_merchant_country_products (tenant_id, account_id, country, rank, item_id);",
        ),
        Migration::up(
            "0007_ads_days_read",
            "ALTER TABLE google_ads_watch ADD COLUMN read_from TEXT NOT NULL DEFAULT '';
            ALTER TABLE google_ads_watch ADD COLUMN read_to TEXT NOT NULL DEFAULT '';",
        ),
    ],
);

/// The tables the migration creates: what a node empties before copying its
/// store from a peer, so the subscription fills them again.
pub const TABLES: &[&str] = &[
    "google_connections",
    "google_search_watch",
    "google_search_days",
    "google_search_queries",
    "google_search_pages",
    "google_search_page_queries",
    "google_ads_accounts",
    "google_ads_watch",
    "google_ads_calls",
    "google_ads_days",
    "google_ads_campaigns",
    "google_ads_ad_groups",
    "google_ads_products",
    "google_ads_terms",
    "google_merchant_accounts",
    "google_merchant_watch",
    "google_merchant_feeds",
    "google_merchant_products",
    "google_merchant_issues",
    "google_merchant_account_issues",
    "google_merchant_countries",
    "google_merchant_country_products",
    "google_grants",
];
