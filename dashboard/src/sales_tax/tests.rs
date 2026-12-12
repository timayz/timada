use evento::{Evento, Turso};
use timada_core::Sending;
use timada_invoicing::rates::RateTable;
use timada_orders::load_sales_tax_notice;
use timada_tenancy::CreateTenant;
use topcoat::mail::{Mailbox, MemoryTransport};

use super::*;
use crate::config::UsThresholdConfig;
use crate::mailroom::tests::{BASE_URL, room, rows, store};

/// 2026-06-15T12:00:00Z.
const NOW: u64 = 1_781_524_800;
const DAY: &str = "2026-06-15";

fn thresholds() -> Thresholds {
    Thresholds::of(&UsSalesTaxConfig::default())
}

/// 1.25 dollars a euro, 0.80 pounds a euro, as published on the day of
/// `now`.
fn rates(now: u64) -> RateTable {
    RateTable::from_ecb_xml(&format!(
        "<Envelope><Cube>
        <Cube time='{}'><Cube currency='USD' rate='1.2500'/><Cube currency='GBP' rate='0.80'/></Cube>
        </Cube></Envelope>",
        timada_core::civil::format_date(now)
    ))
    .unwrap()
}

/// A shop whose owner has an address; the shop's id and slug.
async fn shop(store: &Turso) -> (String, String) {
    let evento = Evento::new(store.clone());
    evento::append("user-alice")
        .original_version(0)
        .event(&timada_identity::aggregator::EmailRegistered {
            email: "alice@example.org".to_owned(),
            label: "Alice".to_owned(),
            password_hash: String::new(),
        })
        .commit(&evento)
        .await
        .unwrap();
    let shop = timada_tenancy::Command(evento)
        .create_tenant(CreateTenant {
            name: "Acme Tea".to_owned(),
            owner_user_id: "user-alice".to_owned(),
        })
        .await
        .unwrap();
    timada_identity::read_model_subscription::<Turso>(Db::from(store.clone()))
        .ephemeral()
        .run_once(store)
        .await
        .unwrap();
    (shop.id, shop.slug)
}

/// `orders` sales of `total_cents` each delivered in `state`, as the
/// orders' read model keeps them, placed at `placed_at`.
async fn sold_at(
    store: &Turso,
    shop: &str,
    (state, currency): (Option<&str>, &str),
    (orders, total_cents): (u32, i64),
    placed_at: u64,
) {
    let db = Db::from(store.clone());
    for n in 0..orders {
        let id = format!("{}-{currency}-{total_cents}-{n}", state.unwrap_or("none"));
        db.execute(
            "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
                total_cents, refunded_cents, item_count, country, region)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, 0, 1, 'US', ?6)",
            (
                shop,
                id.as_str(),
                placed_at as i64,
                currency,
                total_cents,
                state,
            ),
        )
        .await
        .unwrap();
    }
}

/// The same, placed a day before [`NOW`].
async fn sold(
    store: &Turso,
    shop: &str,
    place: (Option<&str>, &str),
    orders: u32,
    total_cents: i64,
) {
    sold_at(store, shop, place, (orders, total_cents), NOW - 86_400).await;
}

fn passes(store: &Turso, rates: RateTable, share: Share) -> Arc<SalesTaxPasses> {
    SalesTaxPasses::new(
        Db::from(store.clone()),
        Evento::new(store.clone()),
        Arc::new(move || share),
        Arc::new(rates),
        Arc::new(thresholds()),
    )
}

const ALONE: Share = Share { index: 0, of: 1 };

async fn mailed(store: &Turso, room: &Arc<Mailroom>) -> usize {
    subscription::<Turso>(room.clone())
        .ephemeral()
        .no_retry()
        .run_once(store)
        .await
        .expect("a pass never fails for a mail");
    room.sweep(crate::auth::now()).await.unwrap()
}

#[test]
fn the_operator_s_thresholds_stand_over_timada_s() {
    let own = thresholds();
    assert_eq!(own.read_on, US_THRESHOLDS_READ_ON);
    assert_eq!(own.near_percent, 80);
    assert_eq!(threshold_label(&own.threshold("CA").unwrap()), "500,000 $");
    assert_eq!(
        threshold_label(&own.threshold("NJ").unwrap()),
        "100,000 $ or 200 sales"
    );
    assert_eq!(
        threshold_label(&own.threshold("NY").unwrap()),
        "500,000 $ and 100 sales"
    );
    assert_eq!(own.threshold("OR"), None);
    assert_eq!(own.threshold("ZZ"), None);

    let mut config = UsSalesTaxConfig {
        read_on: Some("2027-02-01".to_owned()),
        near_percent: 50,
        ..Default::default()
    };
    // New Jersey drops its count, Oregon gets a tax, Texas is taken out,
    // and a count alone cannot be asked "both".
    for (state, threshold) in [
        (
            "NJ",
            UsThresholdConfig {
                amount_usd: 100_000,
                ..Default::default()
            },
        ),
        (
            "OR",
            UsThresholdConfig {
                amount_usd: 1_250_000,
                sales: Some(300),
                both: true,
            },
        ),
        ("TX", UsThresholdConfig::default()),
        (
            "VT",
            UsThresholdConfig {
                amount_usd: 0,
                sales: Some(150),
                both: true,
            },
        ),
    ] {
        config.thresholds.insert(state.to_owned(), threshold);
    }
    let kept = Thresholds::of(&config);
    assert_eq!(kept.read_on, "2027-02-01");
    assert_eq!(kept.near_percent, 50);
    assert_eq!(threshold_label(&kept.threshold("NJ").unwrap()), "100,000 $");
    assert_eq!(
        threshold_label(&kept.threshold("OR").unwrap()),
        "1,250,000 $ and 300 sales"
    );
    assert_eq!(kept.threshold("TX"), None);
    assert_eq!(threshold_label(&kept.threshold("VT").unwrap()), "150 sales");
    assert_eq!(kept.threshold("CA"), own.threshold("CA"));
}

/// The sales of every currency count together in dollars, each state set
/// against its own threshold, the furthest along first.
#[tokio::test]
async fn a_shop_s_states_stand_against_their_thresholds_in_dollars() {
    let store = store().await;
    let db = Db::from(store.clone());
    // New Jersey: 160 sales of 30 USD, near by the number alone.
    sold(&store, "acme", (Some("NJ"), "USD"), 160, 3_000).await;
    // California: 300,000 USD and 200,000 EUR at 1.25: 550,000 USD.
    sold(&store, "acme", (Some("CA"), "USD"), 1, 30_000_000).await;
    sold(&store, "acme", (Some("CA"), "EUR"), 1, 20_000_000).await;
    // Oregon has no sales tax; Florida in a currency no rate is read for.
    sold(&store, "acme", (Some("OR"), "USD"), 2, 5_000).await;
    sold(&store, "acme", (Some("FL"), "USD"), 1, 1_000_000).await;
    sold(&store, "acme", (Some("FL"), "CHF"), 1, 9_000_000).await;
    sold(&store, "acme", (None, "GBP"), 1, 8_000).await;
    sold(&store, "other", (Some("TX"), "USD"), 1, 90_000_000).await;

    let (_, period, day) = year_so_far(&TimeZone::UTC, NOW);
    assert_eq!(day, DAY);
    let states = standings(&db, &rates(NOW), &thresholds(), "acme", period, &day)
        .await
        .unwrap();
    let told: Vec<(Option<&str>, u64, u64, Standing, u64)> = states
        .iter()
        .map(|row| {
            (
                row.state.as_deref(),
                row.sales,
                row.amount_usd_cents,
                row.standing,
                row.reached_percent,
            )
        })
        .collect();
    assert_eq!(
        told,
        vec![
            (Some("CA"), 2, 55_000_000, Standing::Passed, 110),
            (Some("NJ"), 160, 480_000, Standing::Near, 80),
            (Some("FL"), 2, 1_000_000, Standing::Under, 10),
            // 80.00 GBP at 1.25 over 0.80: 125.00 USD.
            (None, 1, 12_500, Standing::Under, 0),
            (Some("OR"), 2, 10_000, Standing::Under, 0),
        ]
    );
    let florida = &states[2];
    assert_eq!(florida.left_out, vec!["CHF".to_owned()]);
    assert_eq!(states[4].threshold, None);
    assert!(states[0].left_out.is_empty());

    // Without rates, the dollars alone count, and the page says so.
    let alone = standings(
        &db,
        &RateTable::default(),
        &thresholds(),
        "acme",
        period,
        &day,
    )
    .await
    .unwrap();
    let california = alone
        .iter()
        .find(|row| row.state.as_deref() == Some("CA"))
        .unwrap();
    assert_eq!(california.amount_usd_cents, 30_000_000);
    assert_eq!(california.standing, Standing::Under);
    assert_eq!(california.left_out, vec!["EUR".to_owned()]);
}

/// Two nodes look at a shop whose sales near a threshold; its owner is
/// told once, then once more when the threshold is passed.
#[tokio::test]
async fn the_owners_are_told_once_when_a_state_nears_then_passes_its_threshold() {
    let store = store().await;
    let evento = Evento::new(store.clone());
    let transport = MemoryTransport::new();
    let node_a = room(&store, transport.clone(), "node-a");
    let node_b = room(&store, transport.clone(), "node-b");
    let (shop, slug) = shop(&store).await;
    // On the clock: the mailroom stamps its rows with it.
    let now = crate::auth::now();
    let (year, _, _) = year_so_far(&TimeZone::UTC, now);
    let sweep_a = passes(&store, rates(now), ALONE);
    let sweep_b = passes(&store, rates(now), ALONE);

    // Far under every threshold: nothing to tell.
    sold_at(&store, &shop, (Some("NJ"), "USD"), (100, 3_000), now).await;
    sold_at(&store, &shop, (Some("OR"), "USD"), (500, 100_000), now).await;
    assert_eq!(sweep_a.sweep(now).await.unwrap(), 0);
    assert_eq!(mailed(&store, &node_a).await, 0);
    assert!(rows(&store).await.is_empty());

    // 160 sales of the 200: near. Both nodes look, one notice is owed.
    sold_at(&store, &shop, (Some("NJ"), "EUR"), (60, 2_400), now).await;
    assert_eq!(sweep_a.sweep(now).await.unwrap(), 1);
    assert_eq!(sweep_b.sweep(now).await.unwrap(), 0);
    assert_eq!(mailed(&store, &node_a).await, 1);
    assert_eq!(mailed(&store, &node_b).await, 0);
    let mails = transport.sent();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to(), [Mailbox::new("alice@example.org").unwrap()]);
    assert_eq!(
        mails[0].subject(),
        "Acme Tea nears the sales tax threshold of New Jersey"
    );
    let wire = String::from_utf8(mails[0].formatted())
        .unwrap()
        .replace("=\r\n", "");
    assert!(wire.contains(&report_link(BASE_URL, &slug)), "{wire}");
    // 100 at 30.00 USD and 60 at 24.00 EUR, 30.00 USD each.
    assert!(wire.contains("4800.00 $ over 160 sales"), "{wire}");
    let near = SalesTaxMark {
        tenant_id: &shop,
        year,
        state: "NJ",
        passed: false,
    };
    let notice = load_sales_tax_notice(&evento, near).await.unwrap().unwrap();
    assert_eq!(notice.sending, Sending::Sent);
    assert_eq!((notice.amount_usd_cents, notice.sales), (480_000, 160));

    // More of the same: told already.
    sold_at(&store, &shop, (Some("NJ"), "USD"), (10, 3_100), now).await;
    assert_eq!(sweep_b.sweep(now).await.unwrap(), 0);
    assert_eq!(mailed(&store, &node_b).await, 0);

    // The 200th sale: passed, told once more.
    sold_at(&store, &shop, (Some("NJ"), "USD"), (30, 3_200), now).await;
    assert_eq!(sweep_b.sweep(now).await.unwrap(), 1);
    assert_eq!(sweep_a.sweep(now).await.unwrap(), 0);
    assert_eq!(mailed(&store, &node_b).await, 1);
    assert_eq!(mailed(&store, &node_a).await, 0);
    let mails = transport.sent();
    assert_eq!(mails.len(), 2);
    assert_eq!(
        mails[1].subject(),
        "Acme Tea passed the sales tax threshold of New Jersey"
    );
    let passed = SalesTaxMark {
        passed: true,
        ..near
    };
    assert_eq!(
        load_sales_tax_notice(&evento, passed)
            .await
            .unwrap()
            .unwrap()
            .sending,
        Sending::Sent
    );

    // The year after starts over: this year's sales count for nothing.
    assert_eq!(sweep_a.sweep(now + 366 * 86_400).await.unwrap(), 0);
}

/// A state that passes its threshold between two looks is told of once,
/// as passed; and a node looks only at its own part of the shops.
#[tokio::test]
async fn a_state_found_past_its_threshold_is_told_of_as_passed_alone() {
    let store = store().await;
    let evento = Evento::new(store.clone());
    let (shop, _) = shop(&store).await;
    sold(&store, &shop, (Some("CA"), "USD"), 1, 60_000_000).await;

    let mine = Share { index: 0, of: 2 };
    let theirs = Share { index: 1, of: 2 };
    let (owner, other) = if mine.owns(&shop) {
        (mine, theirs)
    } else {
        (theirs, mine)
    };
    assert_eq!(
        passes(&store, rates(NOW), other).sweep(NOW).await.unwrap(),
        0,
        "another node's shop"
    );
    assert_eq!(
        passes(&store, rates(NOW), owner).sweep(NOW).await.unwrap(),
        1
    );
    let mark = SalesTaxMark {
        tenant_id: &shop,
        year: 2026,
        state: "CA",
        passed: true,
    };
    assert!(
        load_sales_tax_notice(&evento, mark)
            .await
            .unwrap()
            .is_some()
    );
    let near = SalesTaxMark {
        passed: false,
        ..mark
    };
    assert!(
        load_sales_tax_notice(&evento, near)
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_row_s_key_names_its_mark() {
    let mark = SalesTaxMark {
        tenant_id: "acme",
        year: 2026,
        state: "CA",
        passed: true,
    };
    assert_eq!(row_key(mark), "2026/CA/passed");
    assert_eq!(mark_of("acme", "2026/CA/passed"), Some(mark));
    assert_eq!(
        mark_of("acme", "2026/CA/near"),
        Some(SalesTaxMark {
            passed: false,
            ..mark
        })
    );
    assert_eq!(mark_of("acme", "2026/CA"), None);
    assert_eq!(mark_of("acme", "soon/CA/near"), None);
    assert_eq!(mark_of("acme", "2026/CA/later"), None);
}
