use evento::{Evento, Turso};
use timada_google::aggregator::{AdsCampaignRow, AdsNumbers, CampaignAdGroup};
use timada_google::{AdsDayReport, CreatedCampaign};
use timada_launch::{FIX, GO_ON};
use timada_tenancy::CreateTenant;
use topcoat::mail::{Mailbox, MemoryTransport};

use super::*;
use crate::google::tests::{StandIn, connected};
use crate::mailroom::tests::{BASE_URL, room, rows, store};

const ACCOUNT: &str = "1234567890";
const ALICE: &str = "user-alice";
const DAY: u64 = 86_400;

/// A shop whose owner has an address, connected to Google, its first
/// campaign live since now, which brought 85.00 for 100.00 over 640
/// clicks on its first day. The shop's id, and when the campaign started.
async fn shop(turso: &Turso) -> (String, u64) {
    let store = Evento::new(turso.clone());
    evento::append(ALICE)
        .original_version(0)
        .event(&timada_identity::aggregator::EmailRegistered {
            email: "alice@example.org".to_owned(),
            label: "Alice".to_owned(),
            password_hash: String::new(),
        })
        .commit(&store)
        .await
        .unwrap();
    let shop = timada_tenancy::Command(store.clone())
        .create_tenant(CreateTenant {
            name: "Acme Tea".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap()
        .id;
    timada_identity::read_model_subscription::<Turso>(Db::from(turso.clone()))
        .ephemeral()
        .run_once(turso)
        .await
        .unwrap();
    let google = StandIn::start(|_| (200, "{}".into())).await.google();
    connected(turso, &google, &shop, "refresh-1").await;
    let connections = timada_google::Command(store.clone());
    connections
        .choose_ads_account(
            ALICE,
            &shop,
            AdsAccount {
                customer_id: ACCOUNT.to_owned(),
                login_customer_id: None,
                name: "Acme".to_owned(),
                currency: "EUR".to_owned(),
                time_zone: "UTC".to_owned(),
            },
        )
        .await
        .unwrap();
    let settings = [
        ("name", "Shopping · Acme"),
        ("daily_budget", "10"),
        ("bid", "0.30"),
        ("country", "FR"),
        ("feed_label", "FR"),
        ("start", "live"),
        ("ad_groups", "01CAT Arbres"),
    ];
    connections
        .record_campaign(
            ALICE,
            &shop,
            CreatedCampaign {
                kind: CAMPAIGN_SHOPPING.to_owned(),
                customer_id: ACCOUNT.to_owned(),
                campaign_id: "501".to_owned(),
                settings: settings
                    .into_iter()
                    .map(|(field, value)| (field.to_owned(), value.to_owned()))
                    .collect(),
                ad_groups: vec![CampaignAdGroup {
                    ad_group_id: "601".into(),
                    category_id: "01CAT".into(),
                    name: "Arbres".into(),
                }],
                proposal_id: "proposal-0".to_owned(),
                final_url: String::new(),
            },
        )
        .await
        .unwrap();
    let started = held_first(&store, &shop, CAMPAIGN_SHOPPING)
        .await
        .unwrap()
        .unwrap()
        .live_at
        .unwrap();
    connections
        .record_ads_day(
            "reader",
            &shop,
            ACCOUNT,
            AdsDayReport {
                day: day_after(started, 0),
                currency: "EUR".into(),
                campaigns: vec![AdsCampaignRow {
                    campaign_id: "501".into(),
                    name: "Shopping · Acme".into(),
                    device: "mobile".into(),
                    numbers: AdsNumbers {
                        cost_micros: 100_000_000,
                        impressions: 20_000,
                        clicks: 640,
                        conversions_milli: 3_000,
                        value_micros: 85_000_000,
                    },
                }],
                ..AdsDayReport::default()
            },
        )
        .await
        .unwrap();
    timada_google::read_model_subscription::<Evento>(Db::from(turso.clone()))
        .run_once(&store)
        .await
        .unwrap();
    (shop, started)
}

async fn launch(store: &Evento, shop: &str) -> LaunchState {
    Launches::new(store.clone(), shop)
        .load_launch()
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn each_checkpoint_is_read_once_when_its_day_has_come() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let (shop, started) = shop(&turso).await;
    let read = async |days: u64| {
        read_due(
            &store,
            (&db, &timada_invoicing::rates::RateTable::default()),
            &shop,
            started + days * DAY,
        )
        .await
        .unwrap()
    };

    assert_eq!(read(20).await, None);
    assert_eq!(read(21).await, Some(21));
    // Read by another node, or by tomorrow's pass: once.
    assert_eq!(read(21).await, None);
    assert_eq!(read(44).await, None);
    let reached = launch(&store, &shop).await.reached(21).cloned().unwrap();
    assert_eq!(reached.advice, GO_ON);
    assert_eq!(reached.started_at, started);
    assert_eq!(
        reached.figures,
        vec![
            (
                "Return on ad spend, as Google Ads counts it".to_owned(),
                "0.85".to_owned()
            ),
            ("Clicks".to_owned(), "640".to_owned()),
        ]
    );
    assert_eq!(
        reached.why,
        "A return of 0.85 is at or above 0.70: on course for a first campaign."
    );

    // No order came from an ad: nothing to hold against a break-even.
    assert_eq!(read(45).await, Some(45));
    let reached = launch(&store, &shop).await.reached(45).cloned().unwrap();
    assert_eq!(reached.advice, FIX);
    assert_eq!(
        reached.figures[2],
        ("Tuning round".to_owned(), "None yet".to_owned())
    );

    // A node that was away a long while reads what is owed, one a pass.
    assert_eq!(read(200).await, Some(90));
    assert_eq!(read(200).await, Some(120));
    assert_eq!(read(200).await, None);
    let launch = launch(&store, &shop).await;
    // Search Console is not connected: that is said, not judged.
    assert_eq!(launch.reached(90).unwrap().advice, FIX);
    assert_eq!(
        launch.reached(90).unwrap().figures,
        vec![("Search Console".to_owned(), "Not read".to_owned())]
    );
    assert_eq!(launch.reached(120).unwrap().advice, FIX);
}

#[tokio::test]
async fn a_shop_with_no_campaign_running_has_no_checkpoint() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let shop = timada_tenancy::Command(store.clone())
        .create_tenant(CreateTenant {
            name: "Quiet".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap()
        .id;
    assert_eq!(
        read_due(
            &store,
            (&db, &timada_invoicing::rates::RateTable::default()),
            &shop,
            crate::auth::now() + 400 * DAY
        )
        .await
        .unwrap(),
        None
    );
    let standing = standing(
        &store,
        (&db, &timada_invoicing::rates::RateTable::default()),
        &shop,
        crate::auth::now(),
    )
    .await
    .unwrap();
    assert_eq!(standing, Standing::default());
}

#[tokio::test]
async fn the_owners_are_told_once_with_the_numbers() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let transport = MemoryTransport::new();
    let node_a = room(&turso, transport.clone(), "node-a");
    let node_b = room(&turso, transport.clone(), "node-b");
    let (shop, started) = shop(&turso).await;
    read_due(
        &store,
        (&db, &timada_invoicing::rates::RateTable::default()),
        &shop,
        started + 21 * DAY,
    )
    .await
    .unwrap();
    let run = async |room: &Arc<Mailroom>| {
        notices_subscription::<Turso>(room.clone())
            .ephemeral()
            .no_retry()
            .run_once(&turso)
            .await
            .expect("a pass never fails for a mail");
        room.sweep(crate::auth::now()).await.unwrap()
    };
    assert_eq!(run(&node_a).await, 1);
    assert_eq!(run(&node_b).await, 0);
    let mails = transport.sent();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to(), [Mailbox::new("alice@example.org").unwrap()]);
    assert_eq!(mails[0].subject(), "Day 21 of Acme Tea: Go on");
    let wire = String::from_utf8(mails[0].formatted())
        .unwrap()
        .replace("=\r\n", "");
    assert!(wire.contains("0.85"), "{wire}");
    assert!(wire.contains("Clicks: 640"), "{wire}");
    assert!(
        wire.contains(&checkpoints_link(BASE_URL, "acme-tea", "")),
        "{wire}"
    );
    run(&node_a).await;
    assert!(rows(&turso).await.is_empty());
    assert_eq!(transport.sent().len(), 1);
}

#[tokio::test]
async fn the_last_thirty_days_are_held_against_the_target() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let (shop, started) = shop(&turso).await;
    let now = started + DAY;
    // Two orders that say what they left: 400.00 sold, 150.00 of profit.
    for (id, total, profit) in [("o1", 30_000, 12_000), ("o2", 10_000, 3_000)] {
        db.execute(
            "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
                total_cents, refunded_cents, item_count, profit_cents, source)
             VALUES (?1, ?2, ?3, 'EUR', 1, ?4, 0, 1, ?5, NULL)",
            (shop.as_str(), id, started as i64, total, profit),
        )
        .await
        .unwrap();
    }
    let standing = standing(
        &store,
        (&db, &timada_invoicing::rates::RateTable::default()),
        &shop,
        now,
    )
    .await
    .unwrap();
    assert_eq!(standing.started_at, Some(started));
    assert_eq!(standing.ahead, Some((21, started + 21 * DAY)));
    // 150.00 of profit less the 100.00 the ads cost.
    assert_eq!(standing.month_cents, Some(5_000));
    assert_eq!(standing.currency, "EUR");
    assert_eq!(standing.progress_percent(20_000), Some(25));
    assert_eq!(standing.progress_percent(0), None);
    // A month in the red is no progress, not a negative one.
    let red = Standing {
        month_cents: Some(-5_000),
        ..standing.clone()
    };
    assert_eq!(red.progress_percent(20_000), Some(0));
    // One sale that does not say what it left: the margin is not known.
    db.execute(
        "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
            total_cents, refunded_cents, item_count, profit_cents, source)
         VALUES (?1, 'o3', ?2, 'EUR', 1, 5000, 0, 1, NULL, NULL)",
        (shop.as_str(), started as i64),
    )
    .await
    .unwrap();
    let unknown = super::standing(
        &store,
        (&db, &timada_invoicing::rates::RateTable::default()),
        &shop,
        now,
    )
    .await
    .unwrap();
    assert_eq!(unknown.month_cents, None);
}

/// Germany's own campaign, created `after` seconds past the shop's first:
/// live at once, it brought 30.00 for 100.00 over 1,200 clicks on its
/// first day. When it started.
async fn germany(turso: &Turso, shop: &str) -> u64 {
    let store = Evento::new(turso.clone());
    let connections = timada_google::Command(store.clone());
    let settings = [
        ("name", "Shopping · Acme · DE"),
        ("daily_budget", "10"),
        ("bid", "0.30"),
        ("country", "DE"),
        ("feed_label", "DE"),
        ("start", "live"),
        ("ad_groups", "01CAT Arbres"),
    ];
    connections
        .record_campaign(
            ALICE,
            shop,
            CreatedCampaign {
                kind: CAMPAIGN_SHOPPING.to_owned(),
                customer_id: ACCOUNT.to_owned(),
                campaign_id: "502".to_owned(),
                settings: settings
                    .into_iter()
                    .map(|(field, value)| (field.to_owned(), value.to_owned()))
                    .collect(),
                ad_groups: vec![CampaignAdGroup {
                    ad_group_id: "602".into(),
                    category_id: "01CAT".into(),
                    name: "Arbres".into(),
                }],
                proposal_id: "proposal-1".to_owned(),
                final_url: String::new(),
            },
        )
        .await
        .unwrap();
    let started = held(&store, shop, CAMPAIGN_SHOPPING, "DE")
        .await
        .unwrap()
        .unwrap()
        .live_at
        .unwrap();
    connections
        .record_ads_day(
            "reader",
            shop,
            ACCOUNT,
            AdsDayReport {
                day: day_after(started, 1),
                currency: "EUR".into(),
                campaigns: vec![AdsCampaignRow {
                    campaign_id: "502".into(),
                    name: "Shopping · Acme · DE".into(),
                    device: "mobile".into(),
                    numbers: AdsNumbers {
                        cost_micros: 100_000_000,
                        impressions: 30_000,
                        clicks: 1_200,
                        conversions_milli: 1_000,
                        value_micros: 30_000_000,
                    },
                }],
                ..AdsDayReport::default()
            },
        )
        .await
        .unwrap();
    timada_google::read_model_subscription::<Evento>(Db::from(turso.clone()))
        .run_once(&store)
        .await
        .unwrap();
    started
}

/// Germany said that a verdict takes more clicks there than the shop asks
/// at home: the same three weeks say to fix, not to stop (#1219).
#[tokio::test]
async fn a_country_is_judged_on_the_thresholds_it_said_for_itself() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let (shop, _) = shop(&turso).await;
    let started = germany(&turso, &shop).await;
    let launches = Launches::new(store.clone(), &shop);
    launches
        .set_country_thresholds(
            "user-alice",
            "DE",
            vec![(timada_launch::D21_STOP_CLICKS.to_owned(), "1500".to_owned())],
        )
        .await
        .unwrap();
    let read = read_due_abroad(
        &store,
        (&db, &timada_invoicing::rates::RateTable::default()),
        &shop,
        started + 21 * DAY,
    )
    .await
    .unwrap();
    assert_eq!(read, vec![("DE".to_owned(), 21)]);
    let german = launches.load_country_launch("DE").await.unwrap().unwrap();
    let reached = german.reached(21).unwrap();
    // 0.30 on 1,200 clicks: a verdict on the shop's 1,000, not on
    // Germany's 1,500.
    assert_eq!(reached.advice, FIX, "{}", reached.why);
    assert!(
        reached.why.contains("on 1200 clicks only"),
        "{}",
        reached.why
    );
}

#[tokio::test]
async fn a_country_opened_beside_the_first_is_read_on_its_own_campaigns_days() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let transport = MemoryTransport::new();
    let room = room(&turso, transport.clone(), "node-a");
    let (shop, _) = shop(&turso).await;
    // The shop's first campaign alone: no country to read.
    let far = crate::auth::now() + 400 * DAY;
    assert!(
        read_due_abroad(
            &store,
            (&db, &timada_invoicing::rates::RateTable::default()),
            &shop,
            far
        )
        .await
        .unwrap()
        .is_empty()
    );
    let started = germany(&turso, &shop).await;
    let read = async |days: u64| {
        read_due_abroad(
            &store,
            (&db, &timada_invoicing::rates::RateTable::default()),
            &shop,
            started + days * DAY,
        )
        .await
        .unwrap()
    };
    assert!(read(20).await.is_empty());
    assert_eq!(read(21).await, vec![("DE".to_owned(), 21)]);
    assert!(read(21).await.is_empty());
    let launches = Launches::new(store.clone(), &shop);
    let german = launches.load_country_launch("DE").await.unwrap().unwrap();
    let reached = german.reached(21).unwrap();
    // Germany's own campaign, not the shop's first: 0.30 on 1,200 clicks.
    assert_eq!(reached.advice, timada_launch::STOP);
    assert_eq!(
        reached.figures,
        vec![
            (
                "Return on ad spend, as Google Ads counts it".to_owned(),
                "0.30".to_owned()
            ),
            ("Clicks".to_owned(), "1200".to_owned()),
        ]
    );
    // The shop's own launch holds nothing of it.
    assert!(launches.load_launch().await.unwrap().is_none());

    // The owners are told which country it is of, with a link to its page.
    notices_subscription::<Turso>(room.clone())
        .ephemeral()
        .no_retry()
        .run_once(&turso)
        .await
        .unwrap();
    assert_eq!(room.sweep(crate::auth::now()).await.unwrap(), 1);
    let mails = transport.sent();
    assert_eq!(mails.len(), 1);
    assert_eq!(
        mails[0].subject(),
        "Day 21 in Germany of Acme Tea: Stop or change niche"
    );
    let wire = String::from_utf8(mails[0].formatted())
        .unwrap()
        .replace("=\r\n", "");
    assert!(
        wire.contains(&checkpoints_link(BASE_URL, "acme-tea", "DE").replace('=', "=3D")),
        "{wire}"
    );

    // The rest, one a pass; day 120 is the shop's alone.
    assert_eq!(read(200).await, vec![("DE".to_owned(), 45)]);
    assert_eq!(read(200).await, vec![("DE".to_owned(), 90)]);
    assert!(read(200).await.is_empty());
    let german = launches.load_country_launch("DE").await.unwrap().unwrap();
    // No order delivered there came from an ad yet.
    assert_eq!(german.reached(45).unwrap().advice, FIX);
    assert_eq!(german.reached(90).unwrap().advice, FIX);
    let standing = standing_in(&store, &shop, "DE", started + DAY)
        .await
        .unwrap();
    assert_eq!(standing.started_at, Some(started));
    assert_eq!(standing.ahead, Some((21, started + 21 * DAY)));
    assert_eq!(notice_of("DE:45"), Some(("DE", 45)));
    assert_eq!(notice_of("21"), Some(("", 21)));
    assert_eq!(notice_of("soon"), None);
}

/// Sixty orders delivered in `country`, 30.00 pounds each of which 10.00
/// are left, from an ad of Google Ads on day 30 of a campaign started at
/// `started`; and 400.00 euros of ads for the campaign `campaign_id` that
/// day.
async fn sold_in_pounds(
    turso: &Turso,
    shop: &str,
    started: u64,
    (country, campaign_id): (&str, &str),
) {
    let db = Db::from(turso.clone());
    let store = Evento::new(turso.clone());
    for n in 0..60 {
        db.execute(
            "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
                total_cents, refunded_cents, item_count, profit_cents, source, country)
             VALUES (?1, ?2, ?3, 'GBP', 1, 3000, 0, 1, 1000, 'google / cpc', ?4)",
            (
                shop,
                format!("pounds-{n}"),
                (started + 30 * DAY) as i64,
                country,
            ),
        )
        .await
        .unwrap();
    }
    timada_google::Command(store.clone())
        .record_ads_day(
            "reader",
            shop,
            ACCOUNT,
            AdsDayReport {
                day: day_after(started, 30),
                currency: "EUR".into(),
                campaigns: vec![AdsCampaignRow {
                    campaign_id: campaign_id.into(),
                    name: "Shopping".into(),
                    device: "mobile".into(),
                    numbers: AdsNumbers {
                        cost_micros: 400_000_000,
                        impressions: 30_000,
                        clicks: 1_200,
                        conversions_milli: 60_000,
                        value_micros: 1_800_000_000,
                    },
                }],
                ..AdsDayReport::default()
            },
        )
        .await
        .unwrap();
    timada_google::read_model_subscription::<Evento>(db)
        .run_once(&store)
        .await
        .unwrap();
}

/// A euro bought 0.80 pound on day 30 of a campaign started at `started`.
fn pounds(started: u64) -> timada_invoicing::rates::RateTable {
    let mut rates = timada_invoicing::rates::RateTable::default();
    rates.insert(&day_after(started, 30), "GBP", "0.8000");
    rates
}

/// A country paid in its own currency while the ads are paid in the
/// account's: day 45 counts its sales at their day's rate.
#[tokio::test]
async fn day_45_of_a_country_reads_the_sales_paid_in_its_currency() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let (shop, _) = shop(&turso).await;
    let started = germany(&turso, &shop).await;
    sold_in_pounds(&turso, &shop, started, ("DE", "502")).await;
    let rates = pounds(started);
    // Day 21, then day 45: one a pass.
    for _ in 0..2 {
        read_due_abroad(&store, (&db, &rates), &shop, started + 45 * DAY)
            .await
            .unwrap();
    }
    let german = Launches::new(store.clone(), &shop)
        .load_country_launch("DE")
        .await
        .unwrap()
        .unwrap();
    let reached = german.reached(45).unwrap();
    // 60 × 30.00 £ at 0.80 are 2,250.00 € for 400.00 € of ads; 750.00 €
    // of them are left, so 3.00 have to be sold for 1 left.
    assert_eq!(
        (reached.figures[0].1.as_str(), reached.figures[1].1.as_str()),
        ("5.63", "3.00"),
        "{:?}",
        reached.figures
    );
    assert_eq!(reached.advice, GO_ON, "{}", reached.why);
}

/// No rate says what the pounds were worth: day 45 gives no return, and
/// says that sales were left out rather than that nothing was sold.
#[tokio::test]
async fn day_45_without_a_rate_says_sales_were_left_out() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let (shop, _) = shop(&turso).await;
    let started = germany(&turso, &shop).await;
    sold_in_pounds(&turso, &shop, started, ("DE", "502")).await;
    let none = timada_invoicing::rates::RateTable::default();
    for _ in 0..2 {
        read_due_abroad(&store, (&db, &none), &shop, started + 45 * DAY)
            .await
            .unwrap();
    }
    let german = Launches::new(store.clone(), &shop)
        .load_country_launch("DE")
        .await
        .unwrap()
        .unwrap();
    let reached = german.reached(45).unwrap();
    assert_eq!(reached.figures[0].1, "Not known");
    assert_eq!(reached.figures[3].0, "Sales in another currency");
    assert_eq!(reached.advice, FIX);
    assert!(reached.why.contains("no exchange rate"), "{}", reached.why);
}

/// The shop's own day 45 counts the sales of every currency against what
/// every campaign cost.
#[tokio::test]
async fn the_shops_day_45_counts_the_sales_of_every_currency() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let (shop, started) = shop(&turso).await;
    sold_in_pounds(&turso, &shop, started, ("GB", "501")).await;
    let rates = pounds(started);
    for _ in 0..2 {
        read_due(&store, (&db, &rates), &shop, started + 45 * DAY)
            .await
            .unwrap();
    }
    let reached = launch(&store, &shop).await.reached(45).unwrap().clone();
    assert_eq!(reached.figures[0].1, "5.63", "{:?}", reached.figures);
}

/// The last thirty days count the profit of every currency against what
/// the ads cost; without a rate they are not told, and say which currency
/// was left out.
#[tokio::test]
async fn the_last_thirty_days_count_the_sales_of_every_currency() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let (shop, started) = shop(&turso).await;
    let now = started + DAY;
    // 120.00 € left in euros, 40.00 £ left in pounds.
    for (id, currency, total, profit) in
        [("o1", "EUR", 30_000, 12_000), ("o2", "GBP", 8_000, 4_000)]
    {
        db.execute(
            "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
                total_cents, refunded_cents, item_count, profit_cents, source)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, 0, 1, ?6, NULL)",
            (shop.as_str(), id, started as i64, currency, total, profit),
        )
        .await
        .unwrap();
    }
    let mut rates = timada_invoicing::rates::RateTable::default();
    rates.insert(&day_after(started, 0), "GBP", "0.8000");
    let standing = super::standing(&store, (&db, &rates), &shop, now)
        .await
        .unwrap();
    // 120.00 and 50.00 of profit less the 100.00 the ads cost.
    assert_eq!(standing.month_cents, Some(7_000));
    assert!(standing.left_out.is_empty());

    let none = timada_invoicing::rates::RateTable::default();
    let unknown = super::standing(&store, (&db, &none), &shop, now)
        .await
        .unwrap();
    assert_eq!(unknown.month_cents, None);
    assert_eq!(unknown.left_out, ["GBP"]);
}

/// A shop connected to Google, its Google Ads account chosen, without a
/// campaign.
async fn connected_shop(turso: &Turso) -> String {
    let store = Evento::new(turso.clone());
    let shop = timada_tenancy::Command(store.clone())
        .create_tenant(CreateTenant {
            name: "Acme Tea".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap()
        .id;
    let google = StandIn::start(|_| (200, "{}".into())).await.google();
    connected(turso, &google, &shop, "refresh-1").await;
    timada_google::Command(store.clone())
        .choose_ads_account(
            ALICE,
            &shop,
            AdsAccount {
                customer_id: ACCOUNT.to_owned(),
                login_customer_id: None,
                name: "Acme".to_owned(),
                currency: "EUR".to_owned(),
                time_zone: "UTC".to_owned(),
            },
        )
        .await
        .unwrap();
    shop
}

/// Gives `shop` the campaign a release before each country had its own
/// wrote, for `countries` together, live since now, with a first day at
/// Google Ads. When it started.
async fn campaign_of_before(turso: &Turso, shop: &str, countries: &str) -> u64 {
    let store = Evento::new(turso.clone());
    let id = timada_google::campaign_stream_id(shop, CAMPAIGN_SHOPPING);
    let settings = [
        ("name", "Shopping · Acme"),
        ("daily_budget", "10.00"),
        ("bid", "0.30"),
        ("countries", countries),
        ("start", "live"),
        ("ad_groups", "01CAT Arbres"),
    ];
    evento::append(&id)
        .original_version(0)
        .event(&timada_google::aggregator::CampaignCreated {
            tenant_id: shop.to_owned(),
            customer_id: ACCOUNT.to_owned(),
            kind: CAMPAIGN_SHOPPING.to_owned(),
            campaign_id: "501".to_owned(),
            name: "Shopping · Acme".to_owned(),
            settings: settings
                .into_iter()
                .map(
                    |(field, value)| timada_google::aggregator::CampaignSetting {
                        field: field.to_owned(),
                        value: value.to_owned(),
                    },
                )
                .collect(),
            ad_groups: vec![CampaignAdGroup {
                ad_group_id: "601".into(),
                category_id: "01CAT".into(),
                name: "Arbres".into(),
            }],
            live: true,
            proposal_id: "proposal-0".to_owned(),
            created_by: ALICE.to_owned(),
        })
        .commit(&store)
        .await
        .unwrap();
    let connections = timada_google::Command(store.clone());
    let started = connections.load_campaigns(shop).await.unwrap()[0]
        .live_at
        .unwrap();
    connections
        .record_ads_day(
            "reader",
            shop,
            ACCOUNT,
            AdsDayReport {
                day: day_after(started, 0),
                currency: "EUR".into(),
                campaigns: vec![AdsCampaignRow {
                    campaign_id: "501".into(),
                    name: "Shopping · Acme".into(),
                    device: "mobile".into(),
                    numbers: AdsNumbers {
                        cost_micros: 100_000_000,
                        impressions: 20_000,
                        clicks: 640,
                        conversions_milli: 3_000,
                        value_micros: 85_000_000,
                    },
                }],
                ..AdsDayReport::default()
            },
        )
        .await
        .unwrap();
    timada_google::read_model_subscription::<Evento>(Db::from(turso.clone()))
        .run_once(&store)
        .await
        .unwrap();
    started
}

/// The campaign a shop was given before each country had its own is the
/// shop's first wherever it shows: its checkpoints are read, and its
/// page is not empty, for a French company whose campaign shows in
/// Germany alone as for one whose campaign shows at home.
#[tokio::test]
async fn the_first_campaign_is_read_wherever_it_shows() {
    let none = timada_invoicing::rates::RateTable::default();
    for countries in ["FR, DE", "DE"] {
        let turso = store().await;
        let store = Evento::new(turso.clone());
        let db = Db::from(turso.clone());
        let shop = connected_shop(&turso).await;
        let started = campaign_of_before(&turso, &shop, countries).await;
        let now = started + 21 * DAY;
        assert_eq!(
            read_due(&store, (&db, &none), &shop, now).await.unwrap(),
            Some(21),
            "{countries}"
        );
        // It is the shop's: no country reads it a second time.
        assert!(
            read_due_abroad(&store, (&db, &none), &shop, now)
                .await
                .unwrap()
                .is_empty(),
            "{countries}"
        );
        let standing = standing(&store, (&db, &none), &shop, now).await.unwrap();
        assert_eq!(standing.started_at, Some(started), "{countries}");
        assert_eq!(standing.ahead, Some((45, started + 45 * DAY)));
        let reached = launch(&store, &shop).await.reached(21).unwrap().clone();
        assert_eq!(reached.figures[0].1, "0.85");

        // A device or a search filed under no country is that campaign's,
        // as a round files it and as a proposal waiting from before does.
        let first = held_first(&store, &shop, CAMPAIGN_SHOPPING)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            crate::tuning::subject_in("device:mobile", &first),
            "device:mobile"
        );
        let (about, what, country) = crate::tuning::campaign_about(&store, &shop, "device:mobile")
            .await
            .unwrap()
            .expect("the first campaign");
        assert_eq!(about.campaign_id, "501");
        assert_eq!(what, "device:mobile");
        assert_eq!(country, if countries == "DE" { "DE" } else { "FR" });
        // The tuning page, asked no country, is on it.
        let (on, tuned, _) = crate::tuning::tuned_in(&store, &shop, None).await.unwrap();
        assert_eq!(on, country);
        assert_eq!(tuned.unwrap().campaign_id, "501");
    }
}

/// A shop that delivers nowhere at home: the first campaign it has, in
/// whichever country, is its first. The shop's checkpoints read it, and
/// the country does not read it a second time.
#[tokio::test]
async fn a_shop_that_does_not_deliver_at_home_has_a_first_campaign() {
    let none = timada_invoicing::rates::RateTable::default();
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let db = Db::from(turso.clone());
    let shop = connected_shop(&turso).await;
    // No shipping method names France, and Germany has a campaign.
    let started = germany(&turso, &shop).await;
    let first = held_first(&store, &shop, CAMPAIGN_SHOPPING)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.country(), "DE");
    let now = started + 21 * DAY;
    assert_eq!(
        read_due(&store, (&db, &none), &shop, now).await.unwrap(),
        Some(21)
    );
    assert!(
        read_due_abroad(&store, (&db, &none), &shop, now)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        standing(&store, (&db, &none), &shop, now)
            .await
            .unwrap()
            .started_at,
        Some(started)
    );
    assert_eq!(
        standing_in(&store, &shop, "DE", now)
            .await
            .unwrap()
            .started_at,
        None
    );
}

/// A French shop with two categories, each named in English, whose site
/// was searched over two periods of four weeks. The last one, at each
/// set of addresses: French (`/chats`, far down), the United Kingdom's
/// own (`/en-gb/…`, two categories well placed) and English for every
/// other country (`/en/cats`). The shop's id.
async fn searched_shop(turso: &Turso) -> String {
    use timada_catalog::{CreateCategory, TranslationKind, TranslationText};
    use timada_google::SearchNumbers;
    use timada_google::aggregator::SearchRow;

    let store = Evento::new(turso.clone());
    let shop = timada_tenancy::Command(store.clone())
        .create_tenant(CreateTenant {
            name: "Acme Tea".to_owned(),
            owner_user_id: ALICE.to_owned(),
        })
        .await
        .unwrap()
        .id;
    let catalog = timada_catalog::Command::new(store.clone(), &shop);
    for (name, english) in [("Chats", "Cats"), ("Chiens", "Dogs")] {
        let category = catalog
            .create_category(
                ALICE,
                CreateCategory {
                    name: name.to_owned(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        catalog
            .translate(
                ALICE,
                TranslationKind::Category,
                &category.id,
                "en",
                TranslationText {
                    name: english.to_owned(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    timada_catalog::read_model_subscription::<Turso>(Db::from(turso.clone()))
        .run_once(turso)
        .await
        .unwrap();
    let row = |path: &str, impressions: u64, position_milli: u32| SearchRow {
        key: format!("https://shop.example{path}"),
        clicks: 1,
        impressions,
        position_milli,
    };
    let google = timada_google::Command(store.clone());
    for (day, impressions, pages) in [
        (
            "2026-11-28",
            640,
            vec![
                row("/en-gb/cats", 300, 5_000),
                row("/en-gb/dogs", 200, 8_000),
                row("/chats", 100, 30_000),
                row("/en/cats", 40, 3_000),
            ],
        ),
        ("2026-10-25", 50, vec![row("/en-gb/cats", 50, 40_000)]),
    ] {
        google
            .record_search_day(
                timada_google::GOOGLE_ACTOR,
                &shop,
                SITE,
                timada_google::DayReport {
                    day: day.to_owned(),
                    numbers: SearchNumbers {
                        clicks: 4,
                        impressions,
                        position_milli: 9_000,
                    },
                    queries: Vec::new(),
                    pages,
                    page_queries: Vec::new(),
                },
            )
            .await
            .unwrap();
    }
    timada_google::read_model_subscription::<Evento>(Db::from(turso.clone()))
        .run_once(&store)
        .await
        .unwrap();
    shop
}

const SITE: &str = "sc-domain:shop.example";

/// Day 90 as it is read on 28 November for `country`, or for the shop:
/// the categories placed, the impressions of the four weeks and of the
/// four before.
async fn day_90_of(turso: &Turso, shop: &str, country: Option<&str>) -> (u64, u64, u64) {
    let reading = day_90(
        &Evento::new(turso.clone()),
        &Db::from(turso.clone()),
        (shop, country),
        (SITE, "2026-11-28"),
        &Thresholds::default(),
    )
    .await
    .unwrap();
    match reading {
        Reading::Day90 {
            read: true,
            placed,
            impressions,
            impressions_before,
        } => (placed, impressions, impressions_before),
        other => panic!("{other:?}"),
    }
}

/// The addresses of a country are the ones its feed and its ads lead to.
#[test]
fn a_countrys_pages_are_at_its_own_wording_then_at_its_language() {
    let shop = |others: &[&str], countries: &[&str]| timada_pages::ShopLanguages {
        main: "fr".to_owned(),
        others: others.iter().map(|code| (*code).to_owned()).collect(),
        countries: countries.iter().map(|code| (*code).to_owned()).collect(),
    };
    // Worded apart: its own addresses, with or without the language alone.
    assert_eq!(pages_of("GB", &shop(&[], &["en-gb"])), "en-gb");
    assert_eq!(pages_of("GB", &shop(&["en"], &["en-gb"])), "en-gb");
    // Another country of that language: the language's, when it has them.
    assert_eq!(pages_of("US", &shop(&["en"], &["en-gb"])), "en");
    assert_eq!(pages_of("US", &shop(&[], &["en-gb"])), "");
    // The main language's pages have no prefix, unless the country is
    // worded apart in it.
    assert_eq!(pages_of("BE", &shop(&[], &[])), "");
    assert_eq!(pages_of("BE", &shop(&[], &["fr-be"])), "fr-be");
    assert_eq!(pages_of("DE", &shop(&["de"], &["de-at"])), "de");
    assert_eq!(pages_of("AT", &shop(&["de"], &["de-at"])), "de-at");
}

/// A country worded apart (#1042) has its day 90 read over its own
/// addresses, as the Search Console page tells them: a French shop with
/// `en-gb` alone read 0 categories and 0 impressions for the United
/// Kingdom, and was advised to stop (#1099).
#[tokio::test]
async fn day_90_of_a_country_worded_apart_reads_its_own_addresses() {
    let turso = store().await;
    let store = Evento::new(turso.clone());
    let shop = searched_shop(&turso).await;
    let pages = timada_pages::Command::new(store.clone(), &shop);
    pages
        .set_languages(ALICE, "fr", &["en-gb".to_owned()])
        .await
        .unwrap();

    // Two categories placed at the United Kingdom's addresses, and what
    // those addresses were shown, before and after.
    assert_eq!(day_90_of(&turso, &shop, Some("GB")).await, (2, 500, 50));
    // The shop's own day counts the categories placed under `/en-gb`,
    // and every page's impressions.
    assert_eq!(day_90_of(&turso, &shop, None).await, (2, 640, 50));
    let thresholds = Thresholds::default();
    let (advice, _) = timada_launch::judge(
        &thresholds,
        &Reading::Day90 {
            read: true,
            placed: 2,
            impressions: 500,
            impressions_before: 50,
        },
    );
    assert_eq!(advice, GO_ON);

    // With English for the other countries as well: the United Kingdom is
    // still read at its own addresses, the United States at `/en`.
    pages
        .set_languages(ALICE, "fr", &["en".to_owned(), "en-gb".to_owned()])
        .await
        .unwrap();
    assert_eq!(day_90_of(&turso, &shop, Some("GB")).await, (2, 500, 50));
    assert_eq!(day_90_of(&turso, &shop, Some("US")).await, (1, 40, 0));
    // France reads the pages with no prefix: one category, far down.
    assert_eq!(day_90_of(&turso, &shop, Some("FR")).await, (0, 100, 0));
}
