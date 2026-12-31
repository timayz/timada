use timada_core::db::params_from_iter;

use super::*;
use timada_orders::ChannelKind;

const SHOP: &str = "tenant-shop";
const ACCOUNT: &str = "1234567890";
const EVER: Period = Period {
    from: 0,
    to: i64::MAX,
};
const DAYS: (&str, &str) = ("2026-11-01", "2026-11-30");

/// The read models, empty, with a product sold in two variants filed under
/// a category, and one in none.
async fn shop() -> Db {
    let turso = evento::Turso::in_memory_concurrent().await.unwrap();
    crate::db::migrate_store_read_models(&turso).await.unwrap();
    let db = Db::from(turso);
    for (id, name) in [("01TREE", "Cat tree"), ("01POST", "Scratching post")] {
        db.execute(
            "INSERT INTO catalog_products (tenant_id, id, slug, name, status, created_by,
                created_at, updated_at, image_count, variant_count, tax_category,
                slug_search, name_search)
             VALUES (?1, ?2, ?2, ?3, 'published', 'alice', 0, 0, 0, 0, 'standard', ?2, ?3)",
            (SHOP, id, name),
        )
        .await
        .unwrap();
    }
    db.execute(
        "INSERT INTO catalog_variants (tenant_id, product_id, id, position, amount_cents,
            currency, on_sale)
         VALUES (?1, '01TREE', '01TREEBIG', 0, 9900, 'EUR', 1)",
        (SHOP,),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO catalog_categories (tenant_id, id, slug, name, description, position,
            archived, in_menu, created_by, created_at, updated_at)
         VALUES (?1, 'cat-trees', 'trees', 'Cat trees', '', 0, 0, 1, 'alice', 0, 0)",
        (SHOP,),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO catalog_product_categories (tenant_id, product_id, category_id)
         VALUES (?1, '01TREE', 'cat-trees')",
        (SHOP,),
    )
    .await
    .unwrap();
    db
}

/// An order of one line, as the orders' read model keeps it.
async fn order(
    db: &Db,
    id: &str,
    source: Option<&str>,
    product: (&str, &str),
    total_cents: i64,
    profit_cents: Option<i64>,
) {
    db.execute(
        "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
            total_cents, refunded_cents, item_count, profit_cents, source)
         VALUES (?1, ?2, 100, 'EUR', 1, ?3, 0, 1, ?4, ?5)",
        (SHOP, id, total_cents, profit_cents, source),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO orders_sale_lines (tenant_id, order_id, line, placed_at, currency,
            counted, product_id, name, quantity, amount_cents, profit_cents)
         VALUES (?1, ?2, 0, 100, 'EUR', 1, ?3, ?4, 1, ?5, ?6)",
        (SHOP, id, product.0, product.1, total_cents, profit_cents),
    )
    .await
    .unwrap();
}

/// The shop's Google Ads account, with one day of spend: `total` in all,
/// of which what `items` say went to each item of the feed.
async fn spend(db: &Db, currency: &str, total_micros: i64, items: &[(&str, i64)]) {
    db.execute(
        "INSERT INTO google_ads_accounts (tenant_id, customer_id, lapsed) VALUES (?1, ?2, 0)",
        (SHOP, ACCOUNT),
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO google_ads_days (tenant_id, customer_id, day, currency, cost_micros,
            impressions, clicks, conversions_milli, value_micros)
         VALUES (?1, ?2, '2026-11-20', ?3, ?4, 1000, 50, 0, 0)",
        (SHOP, ACCOUNT, currency, total_micros),
    )
    .await
    .unwrap();
    for (item, micros) in items {
        db.execute(
            "INSERT INTO google_ads_products (tenant_id, customer_id, day, item_id,
                ad_group_id, campaign_id, cost_micros, impressions, clicks,
                conversions_milli, value_micros)
             VALUES (?1, ?2, '2026-11-20', ?3, '21', '11', ?4, 100, 5, 0, 0)",
            params_from_iter([
                timada_core::db::Value::from(SHOP),
                timada_core::db::Value::from(ACCOUNT),
                timada_core::db::Value::from(*item),
                timada_core::db::Value::from(*micros),
            ]),
        )
        .await
        .unwrap();
    }
}

#[test]
fn a_click_is_paid_when_its_campaign_says_so() {
    assert_eq!(paid_of(Some("google / cpc")), Paid::GoogleAds);
    assert_eq!(paid_of(Some("google / ppc")), Paid::GoogleAds);
    assert_eq!(paid_of(Some("facebook / paid_social")), Paid::Other);
    assert_eq!(paid_of(Some("bing / cpc")), Paid::Other);
    // A search, a mail, a link, a click Meta tagged without saying what
    // it is, and nothing said.
    for free in [
        "google / organic",
        "newsletter / email",
        "blog.example / referral",
        "facebook / fbclid",
        "(not set)",
    ] {
        assert_eq!(paid_of(Some(free)), Paid::Free, "{free}");
    }
    assert_eq!(paid_of(None), Paid::Free);
}

#[tokio::test]
async fn sales_are_set_against_what_the_ads_that_brought_them_cost() {
    let db = shop().await;
    // Google Ads brought two orders of the tree (60.00 left of 198.00) and
    // one of the post, which does not say what it left.
    order(
        &db,
        "o1",
        Some("google / cpc"),
        ("01TREE", "Cat tree"),
        9_900,
        Some(3_000),
    )
    .await;
    order(
        &db,
        "o2",
        Some("google / cpc"),
        ("01TREE", "Cat tree"),
        9_900,
        Some(3_000),
    )
    .await;
    order(
        &db,
        "o3",
        Some("google / cpc"),
        ("01POST", "Scratching post"),
        2_000,
        None,
    )
    .await;
    // A search, a mail and another network's ad brought the rest.
    order(
        &db,
        "o4",
        Some("google / organic"),
        ("01TREE", "Cat tree"),
        9_900,
        Some(3_000),
    )
    .await;
    order(
        &db,
        "o5",
        None,
        ("01POST", "Scratching post"),
        2_000,
        Some(500),
    )
    .await;
    order(
        &db,
        "o6",
        Some("facebook / paid_social"),
        ("01POST", "Scratching post"),
        2_000,
        Some(500),
    )
    .await;
    // 100.00 spent: 40.00 on the tree's two items, 30.00 on the post,
    // 10.00 on an item the catalog no longer has, the rest on no product.
    spend(
        &db,
        "EUR",
        100_000_000,
        &[
            ("01tree", 15_000_000),
            ("01treebig", 25_000_000),
            ("01post", 30_000_000),
            ("01old", 10_000_000),
        ],
    )
    .await;

    let report = ad_report(&db, None, SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert!(report.connected);
    assert_eq!(report.currency, "EUR");
    assert_eq!((report.spend_cents, report.spend_days), (10_000, 1));

    // By kind of click, the paid ones first.
    let keys: Vec<&str> = report.channels.iter().map(ChannelRow::key).collect();
    assert_eq!(keys, vec!["google-ads", "other-paid", "free"]);
    let google = report.channel(Paid::GoogleAds).unwrap();
    assert_eq!((google.orders, google.revenue_cents), (3, 21_800));
    assert_eq!(google.spend_cents, Some(10_000));
    assert_eq!(google.return_hundredths(), Some(218));
    // One of its orders does not say what it left.
    assert_eq!(google.after_ads_cents(), None);
    let other = report.channel(Paid::Other).unwrap();
    assert_eq!((other.orders, other.spend_cents), (1, None));
    assert_eq!(other.return_hundredths(), None);
    let free = report.channel(Paid::Free).unwrap();
    assert_eq!((free.orders, free.revenue_cents), (2, 11_900));
    assert_eq!(free.after_ads_cents(), None);
    // 119.00 of 357.00.
    assert_eq!(report.free_share_bps(), Some(3_333));

    // By product, the one that cost the most first: a product's variants
    // are one product.
    let keys: Vec<&str> = report.products.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(keys, vec!["01TREE", "01POST", "01old"]);
    let tree = &report.products[0];
    assert_eq!(tree.name, "Cat tree");
    assert_eq!(
        (tree.spend_cents, tree.quantity, tree.sales_cents),
        (4_000, 2, 19_800)
    );
    assert_eq!(tree.return_hundredths(), Some(495));
    // 198.00 sold for 60.00 left.
    assert_eq!(tree.break_even_hundredths(), Some(330));
    assert_eq!(tree.gap_hundredths(), Some(165));
    assert_eq!(tree.verdict(), Some(Verdict::Earns));
    assert_eq!(tree.after_ads_cents(), Some(2_000));
    let post = &report.products[1];
    assert_eq!((post.spend_cents, post.sales_cents), (3_000, 2_000));
    assert_eq!(post.return_hundredths(), Some(67));
    assert_eq!(post.break_even_hundredths(), None);
    assert_eq!(post.verdict(), Some(Verdict::NotKnown));
    let gone = &report.products[2];
    assert_eq!(
        (gone.product_id.as_deref(), gone.spend_cents),
        (None, 1_000)
    );
    assert_eq!(gone.verdict(), Some(Verdict::Costs));

    // By category, as the catalog files the products today.
    let read: Vec<(&str, &str, i64)> = report
        .categories
        .iter()
        .map(|row| (row.key.as_str(), row.name.as_str(), row.spend_cents))
        .collect();
    assert_eq!(
        read,
        vec![
            ("cat-trees", "Cat trees", 4_000),
            ("none", "In no category", 3_000),
            ("gone", "No longer in the catalog", 1_000),
        ]
    );
    assert_eq!(report.categories[0].verdict(), Some(Verdict::Earns));

    // Days with no spend read: the same sales, nothing to set them against.
    let before = ad_report(&db, None, SHOP, EVER, "2026-10-01", "2026-10-31")
        .await
        .unwrap();
    assert_eq!((before.spend_cents, before.spend_days), (0, 0));
    assert_eq!(before.currency, "EUR");
    assert_eq!(
        before.channel(Paid::GoogleAds).unwrap().spend_cents,
        Some(0)
    );
    assert_eq!(before.products[0].verdict(), None);

    // The file says the same, a section a kind of row.
    let file = sales_lines(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let lines: Vec<&str> = file.lines().collect();
    assert_eq!(lines[0], "total,,,EUR,6,6,357.00,0.00,,100.00,3.57,,,,,,");
    assert!(
        lines.contains(&"source,google / cpc,,EUR,3,,218.00,0.00,,,,,,,,paid-search,"),
        "{file}"
    );
    assert!(
        lines.contains(&"channel,google-ads,Google Ads,EUR,3,,218.00,0.00,,100.00,2.18,,,,,,"),
        "{file}"
    );
    assert!(
        lines.contains(&"channel,free,Without a paid click,EUR,2,,119.00,0.00,35.00,,,,,,,,"),
        "{file}"
    );
    assert!(
        lines.contains(&"product,01TREE,Cat tree,EUR,,2,198.00,,60.00,40.00,4.95,3.30,20.00,,,,"),
        "{file}"
    );
    assert!(
        lines.contains(&"product,01old,01old,EUR,,0,0.00,,,10.00,0.00,,-10.00,,,,"),
        "{file}"
    );
    assert!(
        lines.contains(
            &"category,cat-trees,Cat trees,EUR,,2,198.00,,60.00,40.00,4.95,3.30,20.00,,,,"
        ),
        "{file}"
    );
}

#[tokio::test]
async fn a_shop_without_an_ads_account_still_tells_paid_from_free() {
    let db = shop().await;
    order(
        &db,
        "o1",
        Some("google / cpc"),
        ("01TREE", "Cat tree"),
        9_900,
        Some(3_000),
    )
    .await;
    order(
        &db,
        "o2",
        None,
        ("01POST", "Scratching post"),
        2_000,
        Some(500),
    )
    .await;
    let report = ad_report(&db, None, SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert!(!report.connected);
    assert_eq!(report.currency, "EUR");
    let google = report.channel(Paid::GoogleAds).unwrap();
    // Nothing read: no spend to tell, no return.
    assert_eq!((google.orders, google.spend_cents), (1, None));
    assert_eq!(google.after_ads_cents(), None);
    assert_eq!(report.free_share_bps(), Some(1_681));
    // The product Google Ads sold is listed, with no ad to pay.
    assert_eq!(report.products.len(), 1);
    assert_eq!(report.products[0].verdict(), None);

    // Nothing sold, nothing spent.
    let empty = ad_report(&db, None, "tenant-other", EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert_eq!(empty, AdReport::default());
}

/// Without rates to count them by (a tuning round, a checkpoint), the
/// sales in another currency than the account's are left out, and named.
#[tokio::test]
async fn without_rates_sales_in_another_currency_are_left_out() {
    let db = shop().await;
    order(
        &db,
        "o1",
        Some("google / cpc"),
        ("01TREE", "Cat tree"),
        9_900,
        Some(3_000),
    )
    .await;
    spend(&db, "USD", 50_000_000, &[("01tree", 50_000_000)]).await;
    let report = ad_report(&db, None, SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert_eq!(report.currency, "USD");
    let google = report.channel(Paid::GoogleAds).unwrap();
    assert_eq!((google.orders, google.spend_cents), (0, Some(5_000)));
    assert_eq!(google.after_ads_cents(), Some(-5_000));
    let tree = &report.products[0];
    assert_eq!((tree.spend_cents, tree.sales_cents), (5_000, 0));
    assert_eq!(tree.verdict(), Some(Verdict::Costs));
    assert_eq!(report.left_out, vec!["EUR".to_owned()]);
    assert!(report.converted.is_empty());
    // The file's total, in euros, carries no spend.
    let file = sales_lines(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert_eq!(
        file.lines().next(),
        Some("total,,,EUR,1,1,99.00,0.00,30.00,,,,,,,,")
    );
}

/// The file names each state of the United States something was delivered
/// in, and none for a shop that delivered nothing there.
#[tokio::test]
async fn the_file_tells_the_sales_by_state_of_the_united_states() {
    let db = shop().await;
    order(&db, "o1", None, ("01TREE", "Cat tree"), 9_900, None).await;
    let file = sales_lines(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert!(!file.contains("us_state"), "{file}");

    for (id, region, total_cents, refunded_cents) in [
        ("o2", Some("CA"), 3_000, 500),
        ("o3", Some("CA"), 4_500, 0),
        ("o4", Some("NY"), 2_000, 0),
        ("o5", None, 1_000, 0),
    ] {
        db.execute(
            "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
                total_cents, refunded_cents, item_count, country, region)
             VALUES (?1, ?2, 100, 'USD', 1, ?3, ?4, 1, 'US', ?5)",
            (SHOP, id, total_cents, refunded_cents, region),
        )
        .await
        .unwrap();
    }
    let file = sales_lines(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let states: Vec<&str> = file
        .lines()
        .filter(|line| line.starts_with("us_state,"))
        .collect();
    assert_eq!(
        states,
        vec![
            "us_state,CA,California,USD,2,,75.00,5.00,,,,,,,,,",
            "us_state,NY,New York,USD,1,,20.00,0.00,,,,,,,,,",
            "us_state,,,USD,1,,10.00,0.00,,,,,,,,,",
        ]
    );
}

/// An order delivered in `country`, as the orders' read model keeps it.
async fn delivered(
    db: &Db,
    id: &str,
    country: &str,
    source: Option<&str>,
    (currency, total_cents, refunded_cents): (&str, i64, i64),
    profit_cents: Option<i64>,
) {
    db.execute(
        "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
            total_cents, refunded_cents, item_count, profit_cents, source, country)
         VALUES (?1, ?2, 100, ?3, 1, ?4, ?5, 2, ?6, ?7, ?8)",
        params_from_iter([
            timada_core::db::Value::from(SHOP),
            timada_core::db::Value::from(id),
            timada_core::db::Value::from(currency),
            timada_core::db::Value::from(total_cents),
            timada_core::db::Value::from(refunded_cents),
            timada_core::db::Value::from(profit_cents),
            timada_core::db::Value::from(source),
            timada_core::db::Value::from(country),
        ]),
    )
    .await
    .unwrap();
}

/// A day of one campaign, on computers.
async fn campaign_day(db: &Db, campaign_id: &str, day: &str, cost_micros: i64) {
    db.execute(
        "INSERT INTO google_ads_campaigns (tenant_id, customer_id, day, campaign_id, device,
            name, cost_micros, impressions, clicks, conversions_milli, value_micros)
         VALUES (?1, ?2, ?3, ?4, 'desktop', 'Campaign', ?5, 100, 10, 1000, 50000000)",
        (SHOP, ACCOUNT, day, campaign_id, cost_micros),
    )
    .await
    .unwrap();
}

/// The campaigns timada holds: France's two and Germany's one.
fn campaigns() -> BTreeMap<String, String> {
    [("11", "FR"), ("12", "FR"), ("21", "DE")]
        .into_iter()
        .map(|(campaign, country)| (campaign.to_owned(), country.to_owned()))
        .collect()
}

#[tokio::test]
async fn each_country_s_sales_are_set_against_what_its_own_campaigns_cost() {
    use countries::{ads_by_country, country_report};

    let db = shop().await;
    spend(&db, "EUR", 100_000_000, &[]).await;
    // France: its Shopping and its brand campaign, 40.00 and 10.00.
    campaign_day(&db, "11", "2026-11-20", 40_000_000).await;
    campaign_day(&db, "12", "2026-11-21", 10_000_000).await;
    // Germany: 30.00, of which 5.00 on a day outside the period.
    campaign_day(&db, "21", "2026-11-20", 25_000_000).await;
    campaign_day(&db, "21", "2026-10-20", 5_000_000).await;
    // A campaign made at Google Ads itself: no country.
    campaign_day(&db, "99", "2026-11-20", 20_000_000).await;

    let ad = Some("google / cpc");
    // France: an ad's order and a free one, both costed.
    delivered(&db, "fr-1", "FR", ad, ("EUR", 20000, 0), Some(6000)).await;
    delivered(&db, "fr-2", "FR", None, ("EUR", 10000, 1000), Some(3000)).await;
    // Germany: one ad's order that left less than the ads cost.
    delivered(&db, "de-1", "DE", ad, ("EUR", 5000, 0), Some(1500)).await;
    // Belgium: sold with no campaign of its own, one order not costed.
    delivered(&db, "be-1", "BE", ad, ("EUR", 4000, 0), Some(1000)).await;
    delivered(&db, "be-2", "BE", None, ("EUR", 3000, 0), None).await;
    // In dollars: left out of a report in euros.
    delivered(&db, "us-1", "US", None, ("USD", 9000, 0), Some(2000)).await;

    let report = country_report(&db, None, &campaigns(), SHOP, EVER, DAYS)
        .await
        .unwrap();
    assert_eq!(report.currency, "EUR");
    assert!(report.connected);
    assert_eq!(report.other_spend_cents, 2000);
    assert_eq!(report.left_out, vec!["USD".to_owned()]);
    let keys: Vec<&str> = report.rows.iter().map(|row| row.key()).collect();
    assert_eq!(keys, vec!["FR", "BE", "DE"]);

    let france = report.row("FR").unwrap();
    assert_eq!(france.name(), "France");
    assert_eq!((france.orders, france.items), (2, 4));
    assert_eq!((france.revenue_cents, france.refunded_cents), (30000, 1000));
    // 60.00 and 30.00 less the 10.00 given back.
    assert_eq!(france.profit_cents, 8000);
    assert_eq!((france.ad_orders, france.ad_revenue_cents), (1, 20000));
    assert_eq!(france.spend_cents, Some(5000));
    // 200.00 an ad brought for 50.00 spent.
    assert_eq!(france.return_hundredths(), Some(400));
    assert_eq!(france.after_ads_cents(), Some(3000));

    // Germany costs more than it leaves.
    let germany = report.row("DE").unwrap();
    assert_eq!(germany.spend_cents, Some(2500));
    assert_eq!(germany.return_hundredths(), Some(200));
    assert_eq!(germany.after_ads_cents(), Some(-1000));

    // Belgium has no campaign: no spend, no return, and nothing left told.
    let belgium = report.row("BE").unwrap();
    assert_eq!((belgium.orders, belgium.costed_orders), (2, 1));
    assert_eq!(belgium.spend_cents, None);
    assert_eq!(belgium.return_hundredths(), None);
    assert_eq!(belgium.after_ads_cents(), None);

    // A country whose campaign cost nothing over the days still has one.
    let quiet = country_report(
        &db,
        None,
        &campaigns(),
        SHOP,
        EVER,
        ("2026-09-01", "2026-09-30"),
    )
    .await
    .unwrap();
    assert_eq!(quiet.row("DE").unwrap().spend_cents, Some(0));
    assert_eq!(quiet.other_spend_cents, 0);

    // What Google Ads counted, by country.
    let (spent, other) = ads_by_country(&db, &campaigns(), SHOP, ACCOUNT, DAYS)
        .await
        .unwrap();
    let rows: Vec<(&str, i64, i64, usize)> = spent
        .iter()
        .map(|row| {
            (
                row.country.as_str(),
                row.figures.cost_cents(),
                row.figures.clicks,
                row.campaigns.len(),
            )
        })
        .collect();
    assert_eq!(rows, vec![("FR", 5000, 20, 2), ("DE", 2500, 10, 1)]);
    assert_eq!(other.cost_cents(), 2000);

    // The file has a line a country, with what its campaigns cost.
    let file = sales_lines(&db, None, &campaigns(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let lines: Vec<&str> = file
        .lines()
        .filter(|line| line.starts_with("country,"))
        .collect();
    assert_eq!(
        lines,
        vec![
            "country,FR,France,EUR,2,4,300.00,10.00,80.00,50.00,4.00,3.75,30.00,,,,",
            "country,BE,Belgium,EUR,2,4,70.00,0.00,,,,,,,,,",
            "country,DE,Germany,EUR,1,2,50.00,0.00,15.00,25.00,2.00,3.33,-10.00,,,,",
        ]
    );
}

#[tokio::test]
async fn a_shop_without_an_ads_account_still_reads_its_sales_by_country() {
    use countries::country_report;

    let db = shop().await;
    delivered(&db, "de-1", "DE", None, ("EUR", 5000, 0), Some(1500)).await;
    delivered(&db, "fr-1", "FR", None, ("EUR", 2000, 0), None).await;
    let report = country_report(&db, None, &campaigns(), SHOP, EVER, DAYS)
        .await
        .unwrap();
    assert!(!report.connected);
    assert_eq!(report.currency, "EUR");
    let rows: Vec<(&str, i64, Option<i64>)> = report
        .rows
        .iter()
        .map(|row| (row.key(), row.revenue_cents, row.spend_cents))
        .collect();
    assert_eq!(rows, vec![("DE", 5000, None), ("FR", 2000, None)]);
    // What has to be sold there for 1 left before ads, to hold a return
    // against (#1114): told by the country whose orders all know what
    // they left.
    assert_eq!(report.row("DE").unwrap().break_even_hundredths(), Some(333));
    assert_eq!(report.row("FR").unwrap().break_even_hundredths(), None);
}

/// The euro's rates on the day the tests' orders are placed (the first of
/// 1970): a euro buys 1.10 dollars.
fn rates() -> timada_invoicing::rates::RateTable {
    let mut rates = timada_invoicing::rates::RateTable::default();
    rates.insert("1970-01-01", "USD", "1.1000");
    rates
}

/// A shop that sells in euros and pays its ads in dollars: its sales are
/// set against the spend, each counted at the rate of its day.
#[tokio::test]
async fn sales_in_another_currency_are_counted_at_their_day_s_rate() {
    let db = shop().await;
    order(
        &db,
        "o1",
        Some("google / cpc"),
        ("01TREE", "Cat tree"),
        9_900,
        Some(3_000),
    )
    .await;
    spend(&db, "USD", 50_000_000, &[("01tree", 50_000_000)]).await;
    let rates = rates();
    let report = ad_report(&db, Some(&rates), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert_eq!(report.currency, "USD");
    assert_eq!(report.converted, vec!["EUR".to_owned()]);
    assert!(report.left_out.is_empty());
    // 99.00 euros are 108.90 dollars, and the 30.00 they left 33.00.
    let google = report.channel(Paid::GoogleAds).unwrap();
    assert_eq!((google.orders, google.revenue_cents), (1, 10_890));
    assert_eq!(google.profit_cents, 3_300);
    assert_eq!(google.return_hundredths(), Some(218));
    assert_eq!(google.after_ads_cents(), Some(-1_700));
    let tree = &report.products[0];
    assert_eq!((tree.spend_cents, tree.sales_cents), (5_000, 10_890));
    assert_eq!(tree.break_even_hundredths(), Some(330));
    assert_eq!(tree.verdict(), Some(Verdict::Costs));

    // The file's lines by kind of click and by product are in dollars; its
    // total stays in the currency sold in.
    let file = sales_lines(
        &db,
        Some(&rates),
        &BTreeMap::new(),
        SHOP,
        EVER,
        DAYS.0,
        DAYS.1,
    )
    .await
    .unwrap();
    let lines: Vec<&str> = file.lines().collect();
    assert_eq!(lines[0], "total,,,EUR,1,1,99.00,0.00,30.00,,,,,,,,");
    assert!(
        lines.contains(
            &"channel,google-ads,Google Ads,USD,1,,108.90,0.00,33.00,50.00,2.18,,-17.00,,,,"
        ),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"product,01TREE,Cat tree,USD,,1,108.90,,33.00,50.00,2.18,3.30,-17.00,,,,"),
        "{lines:?}"
    );
}

/// By country too, and a currency no rate is published for is left out.
#[tokio::test]
async fn each_country_s_sales_are_counted_in_the_report_s_currency() {
    use countries::country_report;

    let db = shop().await;
    spend(&db, "USD", 50_000_000, &[]).await;
    delivered(&db, "us-1", "US", None, ("USD", 9000, 0), Some(2000)).await;
    delivered(&db, "de-1", "DE", None, ("EUR", 5000, 1000), Some(1500)).await;
    delivered(&db, "ae-1", "AE", None, ("AED", 1000, 0), None).await;
    let rates = rates();
    let report = country_report(&db, Some(&rates), &campaigns(), SHOP, EVER, DAYS)
        .await
        .unwrap();
    assert_eq!(report.currency, "USD");
    assert_eq!(report.converted, vec!["EUR".to_owned()]);
    assert_eq!(report.left_out, vec!["AED".to_owned()]);
    let rows: Vec<(&str, i64, i64, i64)> = report
        .rows
        .iter()
        .filter(|row| row.orders > 0)
        .map(|row| {
            (
                row.key(),
                row.revenue_cents,
                row.refunded_cents,
                row.profit_cents,
            )
        })
        .collect();
    // Germany's 15.00 less the 10.00 given back, in dollars.
    assert_eq!(rows, vec![("US", 9000, 0, 2000), ("DE", 5500, 1100, 550)]);

    // Without rates, the euros are left out with the dirhams.
    let report = country_report(&db, None, &campaigns(), SHOP, EVER, DAYS)
        .await
        .unwrap();
    assert_eq!(report.left_out, vec!["AED".to_owned(), "EUR".to_owned()]);
    assert!(report.row("DE").is_none_or(|row| row.orders == 0));
}

/// 2026-11-01, in days since 1970-01-01.
const NOV_1: i64 = 20_758;

/// An order delivered in `country` on the day `day`, in the morning.
async fn delivered_on(
    db: &Db,
    id: &str,
    (country, day): (&str, i64),
    (currency, total_cents): (&str, i64),
    profit_cents: Option<i64>,
) {
    db.execute(
        "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
            total_cents, refunded_cents, item_count, profit_cents, source, country)
         VALUES (?1, ?2, ?3, ?4, 1, ?5, 0, 1, ?6, NULL, ?7)",
        params_from_iter([
            timada_core::db::Value::from(SHOP),
            timada_core::db::Value::from(id),
            timada_core::db::Value::from(day * 86_400 + 9 * 3_600),
            timada_core::db::Value::from(currency),
            timada_core::db::Value::from(total_cents),
            timada_core::db::Value::from(profit_cents),
            timada_core::db::Value::from(country),
        ]),
    )
    .await
    .unwrap();
}

/// Each country since the first day its own campaigns cost something: what
/// they cost and what its orders left since, and the day the two crossed.
#[tokio::test]
async fn a_country_is_read_since_the_day_it_was_opened() {
    use opening::openings;

    let db = shop().await;
    spend(&db, "EUR", 100_000_000, &[]).await;
    // France opened on the first: 30.00 that day, 10.00 the next on its
    // brand campaign. Germany on the tenth: 20.00 a day for three days.
    campaign_day(&db, "11", "2026-11-01", 30_000_000).await;
    campaign_day(&db, "12", "2026-11-02", 10_000_000).await;
    for day in ["2026-11-10", "2026-11-11", "2026-11-12"] {
        campaign_day(&db, "21", day, 20_000_000).await;
    }
    // A campaign made at Google Ads itself opens no country.
    campaign_day(&db, "99", "2026-10-01", 50_000_000).await;

    // France: 30.00 left the day it opened.
    delivered_on(&db, "fr-1", ("FR", NOV_1), ("EUR", 9_000), Some(3_000)).await;
    // Germany: sold before it opened (not counted), 25.00 left on the
    // eleventh, and 44.00 dollars on the twelfth, 40.00 euros that day.
    delivered_on(&db, "de-0", ("DE", NOV_1 + 8), ("EUR", 9_000), Some(5_000)).await;
    delivered_on(
        &db,
        "de-1",
        ("DE", NOV_1 + 10),
        ("EUR", 10_000),
        Some(2_500),
    )
    .await;
    delivered_on(
        &db,
        "de-2",
        ("DE", NOV_1 + 11),
        ("USD", 11_000),
        Some(4_400),
    )
    .await;
    // Belgium has no campaign: it was never opened.
    delivered_on(&db, "be-1", ("BE", NOV_1 + 3), ("EUR", 4_000), Some(1_000)).await;
    let mut rates = timada_invoicing::rates::RateTable::default();
    rates.insert("2026-11-12", "USD", "1.1000");

    let report = openings(&db, Some(&rates), &campaigns(), SHOP, "2026-11-30")
        .await
        .unwrap();
    assert_eq!(report.currency, "EUR");
    assert_eq!(report.converted, vec!["USD".to_owned()]);
    assert!(report.left_out.is_empty());
    // The country opened last first.
    let keys: Vec<&str> = report.rows.iter().map(|row| row.country.as_str()).collect();
    assert_eq!(keys, vec!["DE", "FR"]);

    let germany = &report.rows[0];
    assert_eq!(germany.opened_on, "2026-11-10");
    assert!(!germany.or_earlier);
    assert_eq!(germany.days, 21);
    assert_eq!((germany.orders, germany.costed_orders), (2, 2));
    assert_eq!(germany.revenue_cents, 20_000);
    assert_eq!((germany.spend_cents, germany.margin_cents), (6_000, 6_500));
    assert_eq!(germany.ahead_cents(), 500);
    // 20.00 behind the first day, 15.00 the second, ahead the third.
    assert_eq!(germany.deepest_cents, 2_000);
    assert_eq!(germany.paid_back_on.as_deref(), Some("2026-11-12"));
    assert_eq!(germany.paid_back_after_days, Some(2));

    // France paid for itself the day it opened, and fell behind since.
    let france = &report.rows[1];
    assert_eq!(france.opened_on, "2026-11-01");
    assert_eq!(france.days, 30);
    assert_eq!((france.spend_cents, france.margin_cents), (4_000, 3_000));
    assert_eq!(france.ahead_cents(), -1_000);
    assert_eq!(france.deepest_cents, 1_000);
    assert_eq!(france.paid_back_on.as_deref(), Some("2026-11-01"));
    assert_eq!(france.paid_back_after_days, Some(0));

    // Up to the eleventh, Germany had not caught up.
    let earlier = openings(&db, Some(&rates), &campaigns(), SHOP, "2026-11-11")
        .await
        .unwrap();
    let germany = &earlier.rows[0];
    assert_eq!(germany.days, 2);
    assert_eq!((germany.spend_cents, germany.margin_cents), (4_000, 2_500));
    assert_eq!(germany.paid_back_on, None);
    // Before any country cost anything: none was open.
    let before = openings(&db, Some(&rates), &campaigns(), SHOP, "2026-10-31")
        .await
        .unwrap();
    assert!(before.rows.is_empty());

    // Without rates, the dollars are left out: Germany stays behind.
    let bare = openings(&db, None, &campaigns(), SHOP, "2026-11-30")
        .await
        .unwrap();
    assert_eq!(bare.left_out, vec!["USD".to_owned()]);
    assert_eq!(bare.rows[0].margin_cents, 2_500);
    assert_eq!(bare.rows[0].paid_back_on, None);

    // A shop with no Google Ads account has opened none.
    let none = openings(
        &db,
        Some(&rates),
        &campaigns(),
        "tenant-other",
        "2026-11-30",
    )
    .await
    .unwrap();
    assert_eq!(none, opening::Openings::default());

    // The file has a line a country, with the two days.
    let file = sales_lines(&db, Some(&rates), &campaigns(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let lines: Vec<&str> = file
        .lines()
        .filter(|line| line.starts_with("since_opened,"))
        .collect();
    assert_eq!(
        lines,
        vec![
            "since_opened,DE,Germany,EUR,2,,200.00,,65.00,60.00,,,5.00,2026-11-10,2026-11-12,,",
            "since_opened,FR,France,EUR,1,,90.00,,30.00,40.00,,,-10.00,2026-11-01,2026-11-01,,",
        ]
    );
    // Every line has the file's seventeen columns.
    assert!(
        file.lines()
            .all(|line| line.split(',').count() == SALES_COLUMNS.len()),
        "{file}"
    );

    // An order that kept no costs counts in no profit: the file says how
    // many a country has, as the page and the tool do (#1116).
    assert!(!file.contains("since_opened_without_costs"), "{file}");
    delivered_on(&db, "de-3", ("DE", NOV_1 + 12), ("EUR", 1_000), None).await;
    let file = sales_lines(&db, Some(&rates), &campaigns(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let without: Vec<&str> = file
        .lines()
        .filter(|line| line.starts_with("since_opened_without_costs,"))
        .collect();
    assert_eq!(
        without,
        vec![
            "since_opened_without_costs,DE,Orders of the country since it was opened that did not keep their costs: the profit of its line counts none of them,EUR,1,,,,,,,,,,,,"
        ]
    );
    assert!(
        file.lines()
            .all(|line| line.split(',').count() == SALES_COLUMNS.len()),
        "{file}"
    );
}

#[tokio::test]
async fn sales_are_read_by_kind_of_channel_and_assistant_by_assistant() {
    let db = shop().await;
    let tree = ("01TREE", "Cat tree");
    let post = ("01POST", "Scratching post");
    // ChatGPT tags its links; Perplexity only leaves its host.
    order(
        &db,
        "a1",
        Some("chatgpt.com / (not set)"),
        tree,
        9_900,
        Some(3_000),
    )
    .await;
    order(
        &db,
        "a2",
        Some("chatgpt.com / referral"),
        post,
        2_000,
        Some(500),
    )
    .await;
    order(
        &db,
        "a3",
        Some("perplexity.ai / referral"),
        tree,
        9_900,
        None,
    )
    .await;
    order(&db, "g1", Some("google / cpc"), tree, 9_900, Some(3_000)).await;
    order(
        &db,
        "g2",
        Some("google.fr / referral"),
        post,
        2_000,
        Some(500),
    )
    .await;
    order(&db, "n1", None, post, 2_000, Some(500)).await;
    for (id, landing) in [("a1", "/p/cat-tree"), ("a2", "/p/cat-tree"), ("a3", "/")] {
        db.execute(
            "UPDATE orders_sales SET landing = ?3 WHERE tenant_id = ?1 AND order_id = ?2",
            (SHOP, id, landing),
        )
        .await
        .unwrap();
    }

    let report = ad_report(&db, None, SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let kinds = &report.kinds;
    let read: Vec<(&str, i64, i64, Option<i64>)> = kinds
        .rows
        .iter()
        .map(|row| {
            (
                row.kind.key(),
                row.sums.orders,
                row.sums.revenue_cents,
                row.sums.whole_profit_cents(),
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            ("paid-search", 1, 9_900, Some(3_000)),
            ("organic-search", 1, 2_000, Some(500)),
            // One of the three does not say what it left.
            ("ai-assistants", 3, 21_800, None),
            ("direct", 1, 2_000, Some(500)),
        ]
    );
    assert_eq!(kinds.share_bps(ChannelKind::Assistant), Some(6_106));
    assert_eq!(kinds.share_bps(ChannelKind::Mail), Some(0));

    // The two spellings of ChatGPT are one assistant.
    let read: Vec<(&str, i64, i64, Option<i64>)> = kinds
        .assistants
        .iter()
        .map(|row| {
            (
                row.name,
                row.sums.orders,
                row.sums.revenue_cents,
                row.sums.whole_profit_cents(),
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            ("ChatGPT", 2, 11_900, Some(3_500)),
            ("Perplexity", 1, 9_900, None),
        ]
    );

    // What the assistants' orders bought, and where they landed.
    let bought: Vec<(Option<&str>, &str, i64, i64)> = kinds
        .products_of(ChannelKind::Assistant)
        .map(|row| {
            (
                row.channel.assistant,
                row.product_id.as_str(),
                row.quantity,
                row.sales_cents,
            )
        })
        .collect();
    assert_eq!(
        bought,
        vec![
            (Some("ChatGPT"), "01TREE", 1, 9_900),
            (Some("ChatGPT"), "01POST", 1, 2_000),
            (Some("Perplexity"), "01TREE", 1, 9_900),
        ]
    );
    let landed: Vec<(Option<&str>, Option<&str>, i64, i64)> = kinds
        .landings_of(ChannelKind::Assistant)
        .map(|row| {
            (
                row.channel.assistant,
                row.landing.as_deref(),
                row.orders,
                row.revenue_cents,
            )
        })
        .collect();
    assert_eq!(
        landed,
        vec![
            (Some("ChatGPT"), Some("/p/cat-tree"), 2, 11_900),
            (Some("Perplexity"), Some("/"), 1, 9_900),
        ]
    );
    assert_eq!(kinds.landings_of(ChannelKind::Direct).count(), 1);

    // The file names each source's kind, then says the same.
    let file = sales_lines(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let lines: Vec<&str> = file.lines().collect();
    for line in [
        "source,chatgpt.com / (not set),,EUR,1,,99.00,0.00,30.00,,,,,,,ai-assistants,ChatGPT",
        "source,,,EUR,1,,20.00,0.00,5.00,,,,,,,direct,",
        "channel_kind,ai-assistants,AI assistants,EUR,3,,218.00,0.00,,,,,,,,ai-assistants,",
        "channel_kind,paid-search,Paid search,EUR,1,,99.00,0.00,30.00,,,,,,,paid-search,",
        "assistant,ChatGPT,ChatGPT,EUR,2,,119.00,0.00,35.00,,,,,,,ai-assistants,ChatGPT",
        "channel_product,01TREE,Cat tree,EUR,,1,99.00,,30.00,,,,,,,ai-assistants,ChatGPT",
        "channel_landing,/p/cat-tree,,EUR,2,,119.00,,,,,,,,,ai-assistants,ChatGPT",
        "channel_landing,,,EUR,1,,20.00,,,,,,,,,direct,",
    ] {
        assert!(lines.contains(&line), "{line}\n{file}");
    }
    // As many cells on every line as the file has columns.
    for line in &lines {
        assert_eq!(line.matches(',').count() + 1, SALES_COLUMNS.len(), "{line}");
    }
}

/// The days the shop's passes read of its Google Ads account, as the read
/// model keeps them.
async fn read_days(db: &Db, first: &str, last: &str) {
    db.execute(
        "INSERT INTO google_ads_watch (tenant_id, customer_id, next_at, read_from, read_to)
         VALUES (?1, ?2, 0, ?3, ?4)
         ON CONFLICT (tenant_id) DO UPDATE SET
            read_from = excluded.read_from, read_to = excluded.read_to",
        (SHOP, ACCOUNT, first, last),
    )
    .await
    .unwrap();
}

/// An order of one cat tree a Google ad brought, placed on `day` (days
/// since 1970-01-01): 100.00, of which 40.00 are left.
async fn tree_sold_on(db: &Db, id: &str, day: i64) {
    for (table, columns, values) in [
        (
            "orders_sales",
            "total_cents, refunded_cents, item_count, profit_cents, source",
            "10000, 0, 1, 4000, 'google / cpc'",
        ),
        (
            "orders_sale_lines",
            "line, product_id, name, quantity, amount_cents, profit_cents",
            "0, '01TREE', 'Cat tree', 1, 10000, 4000",
        ),
    ] {
        db.execute(
            &format!(
                "INSERT INTO {table} (tenant_id, order_id, placed_at, currency, counted, {columns})
                 VALUES (?1, ?2, ?3, 'EUR', 1, {values})"
            ),
            (SHOP, id, day * 86_400 + 9 * 3_600),
        )
        .await
        .unwrap();
    }
}

/// « Last 12 months »: what Google Ads was paid for each product is kept
/// 92 days. A product that sells 100.00 a month through ads that cost
/// 50.00 a month returns 2.00, not twelve months of sales over three of
/// spend (#1100).
#[tokio::test]
async fn ads_by_product_set_the_sales_against_the_spend_of_the_same_days() {
    let db = shop().await;
    // 50.00 of spend on 20 November, the one day of spend kept by
    // product; the account read from January to 30 November.
    spend(&db, "EUR", 50_000_000, &[("01tree", 50_000_000)]).await;
    read_days(&db, "2026-01-01", "2026-11-30").await;
    // A tree a month, from January to November.
    let months = [
        20_454, 20_485, 20_513, 20_544, 20_574, 20_605, 20_635, 20_666, 20_697, 20_727,
    ];
    for (n, day) in months.iter().enumerate() {
        tree_sold_on(&db, &format!("old-{n}"), *day).await;
    }
    tree_sold_on(&db, "november", NOV_1 + 19).await;
    let year = Period {
        from: 20_454 * 86_400,
        to: (NOV_1 + 30) * 86_400,
    };
    let report = ad_report(&db, None, SHOP, year, "2026-01-01", "2026-11-30")
        .await
        .unwrap();
    // Every sale of the year in the totals of the channel.
    let ads = report.channel(Paid::GoogleAds).unwrap();
    assert_eq!((ads.orders, ads.revenue_cents), (11, 110_000));
    assert_eq!(ads.spend_cents, Some(5_000));
    // By product: from 30 August on, the 92 days before the last read.
    assert_eq!(report.products_from.as_deref(), Some("2026-08-30"));
    let tree = &report.products[0];
    assert_eq!((tree.quantity, tree.sales_cents), (3, 30_000));
    assert_eq!(tree.spend_cents, 5_000);
    assert_eq!(report.categories[0].sales_cents, 30_000);
    // The account read through the period: nothing else to say.
    assert_eq!(report.spend_from, None);
    assert_eq!(report.spend_read_to, None);
    assert!(!report.spend_unread);
    let file = sales_lines(
        &db,
        None,
        &BTreeMap::new(),
        SHOP,
        year,
        "2026-01-01",
        "2026-11-30",
    )
    .await
    .unwrap();
    let said: Vec<&str> = file
        .lines()
        .filter(|line| line.contains("ad_spend"))
        .collect();
    assert_eq!(
        said,
        vec![
            "product_ad_spend_from,2026-08-30,The product and category lines count the sales and the ad spend from this day: spend by product is not kept further back,,,,,,,,,,,,,,"
        ]
    );

    // Within the days kept, the period is counted whole.
    let month = Period {
        from: NOV_1 * 86_400,
        to: (NOV_1 + 30) * 86_400,
    };
    let report = ad_report(&db, None, SHOP, month, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert_eq!(report.products_from, None);
    assert_eq!(report.products[0].sales_cents, 10_000);

    // An account connected in October, its days read back from the 1st:
    // the year's sales before it are set against no spend, and that is
    // said.
    read_days(&db, "2026-10-01", "2026-11-30").await;
    let report = ad_report(&db, None, SHOP, year, "2026-01-01", "2026-11-30")
        .await
        .unwrap();
    assert_eq!(report.spend_from.as_deref(), Some("2026-10-01"));
    assert_eq!(report.products_from.as_deref(), Some("2026-10-01"));
    assert_eq!(report.products[0].quantity, 2);
}

/// The file posted every day goes out an hour after the day ended, before
/// Google Ads is read for it: its ad columns are left empty and a line
/// says up to which day the spend is read, where they said 0.00 and a
/// profit after ads that no ad had cost (#1100).
#[tokio::test]
async fn a_file_says_the_days_whose_ad_spend_is_not_read_yet() {
    let db = shop().await;
    spend(&db, "EUR", 50_000_000, &[("01tree", 50_000_000)]).await;
    read_days(&db, "2026-10-01", "2026-11-20").await;
    tree_sold_on(&db, "a", NOV_1 + 20).await;
    let day = Period {
        from: (NOV_1 + 20) * 86_400,
        to: (NOV_1 + 21) * 86_400,
    };
    // 21 November alone: not read yet.
    let report = ad_report(&db, None, SHOP, day, "2026-11-21", "2026-11-21")
        .await
        .unwrap();
    assert!(report.spend_unread);
    assert_eq!(report.spend_read_to.as_deref(), Some("2026-11-20"));
    assert_eq!(report.channel(Paid::GoogleAds).unwrap().spend_cents, None);
    assert_eq!(
        report.channel(Paid::GoogleAds).unwrap().after_ads_cents(),
        None
    );
    let file = sales_lines(
        &db,
        None,
        &BTreeMap::new(),
        SHOP,
        day,
        "2026-11-21",
        "2026-11-21",
    )
    .await
    .unwrap();
    let lines: Vec<&str> = file.lines().collect();
    assert_eq!(
        lines[0],
        "ad_spend_to,2026-11-20,Google Ads' spend is read up to this day: the days after it count no spend yet,,,,,,,,,,,,,,"
    );
    // No spend, no return, nothing after ads: not known.
    assert_eq!(lines[1], "total,,,EUR,1,1,100.00,0.00,40.00,,,,,,,,");
    let channel = lines
        .iter()
        .find(|line| line.starts_with("channel,google-ads,"))
        .unwrap();
    assert!(
        channel.ends_with(",EUR,1,,100.00,0.00,40.00,,,,,,,,"),
        "{channel}"
    );

    // A week that ends on that day: six of its days are read, their spend
    // is told, and the line says which day is missing.
    let week = Period {
        from: (NOV_1 + 14) * 86_400,
        to: (NOV_1 + 21) * 86_400,
    };
    let file = sales_lines(
        &db,
        None,
        &BTreeMap::new(),
        SHOP,
        week,
        "2026-11-15",
        "2026-11-21",
    )
    .await
    .unwrap();
    let lines: Vec<&str> = file.lines().collect();
    assert!(
        lines[0].starts_with("ad_spend_to,2026-11-20,"),
        "{}",
        lines[0]
    );
    assert_eq!(
        lines[1],
        "total,,,EUR,1,1,100.00,0.00,40.00,50.00,2.00,,-10.00,,,,"
    );

    // Read since: nothing is said, the day's spend is nothing.
    read_days(&db, "2026-10-01", "2026-11-21").await;
    let file = sales_lines(
        &db,
        None,
        &BTreeMap::new(),
        SHOP,
        day,
        "2026-11-21",
        "2026-11-21",
    )
    .await
    .unwrap();
    assert_eq!(
        file.lines().next().unwrap(),
        "total,,,EUR,1,1,100.00,0.00,40.00,0.00,,,40.00,,,,"
    );
}

/// What a supplier could not fill, and what the replacements kept of it,
/// is in the file as on the page (#1111).
#[tokio::test]
async fn the_file_says_what_a_supplier_could_not_fill() {
    let db = shop().await;
    order(&db, "o1", None, ("01TREE", "Cat tree"), 9900, None).await;
    let file = sales_lines(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert!(!file.contains("goods_unfilled"), "{file}");
    assert!(!file.contains("replacements"), "{file}");

    db.execute(
        "UPDATE orders_sales SET unfilled = 3, replacements_offered = 2,
            replacements_accepted = 1, replacements_refunded = 1
         WHERE tenant_id = ?1 AND order_id = 'o1'",
        (SHOP,),
    )
    .await
    .unwrap();
    let file = sales_lines(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    let lines: Vec<&str> = file.lines().collect();
    for line in [
        "goods_unfilled,,Goods a supplier could not fill in the orders placed over the period,EUR,,3,,,,,,,,,,,",
        "replacements,offered,Of those goods the ones replacements were offered for,EUR,,2,,,,,,,,,,,",
        "replacements,taken,The ones the shopper took another product for,EUR,,1,,,,,,,,,,,",
        "replacements,refunded,The ones the shopper took their money back for,EUR,,1,,,,,,,,,,,",
    ] {
        assert!(lines.contains(&line), "{file}");
    }
}

/// With no Google Ads account to say it, a report is told in the currency
/// most orders were paid in: amounts of two currencies do not compare
/// (#1116).
#[tokio::test]
async fn a_report_without_an_ads_account_is_told_in_the_currency_most_orders_paid_in() {
    assert_eq!(
        most_ordered_in([("SEK", 1), ("EUR", 2), ("EUR", 1)].into_iter()),
        "EUR"
    );
    // Level: the first by its letters.
    assert_eq!(most_ordered_in([("SEK", 2), ("EUR", 2)].into_iter()), "EUR");
    assert_eq!(most_ordered_in(std::iter::empty()), "");

    // 45,000 kronor from one source, 9,000 euros from three.
    let db = shop().await;
    delivered(
        &db,
        "se-1",
        "SE",
        Some("google / organic"),
        ("SEK", 4_500_000, 0),
        None,
    )
    .await;
    for (id, source) in [
        ("fr-1", "google / organic"),
        ("fr-2", "newsletter / email"),
        ("fr-3", "blog.example / referral"),
    ] {
        delivered(&db, id, "FR", Some(source), ("EUR", 300_000, 0), None).await;
    }
    let report = ad_report(&db, None, SHOP, EVER, DAYS.0, DAYS.1)
        .await
        .unwrap();
    assert_eq!(report.currency, "EUR");
    assert_eq!(report.left_out, vec!["SEK".to_owned()]);
    let countries = countries::country_report(&db, None, &BTreeMap::new(), SHOP, EVER, DAYS)
        .await
        .unwrap();
    assert_eq!(countries.currency, "EUR");
}
