mod common;

use common::*;
use timada_google::aggregator::CampaignAdGroup;
use timada_google::{
    CAMPAIGN_SHOPPING, CreatedCampaign, GOOGLE_ACTOR, GoogleError, PreparedRound, TUNING_ACTOR,
    TUNING_EVERY_DAYS, TUNING_MIN_CLICKS, TUNING_REST_DAYS, TUNING_STEP, TUNING_TARGET_RETURN,
    TuningSettings, country_campaign_id, country_tuning_id, tuning_id, tuning_id_of,
};

/// The stream that tunes the shop's Shopping campaign in France.
fn tid() -> String {
    country_tuning_id(SHOP, "FR")
}

/// A moment long after any event of a test.
const NOW: u64 = 4_000_000_000;

/// The stream of the shop's Shopping campaign in France.
fn france() -> String {
    country_campaign_id(SHOP, CAMPAIGN_SHOPPING, "FR")
}

async fn campaign(google: &Google) {
    let settings = [
        ("name", "Shopping · Acme"),
        ("daily_budget", "10"),
        ("bid", "0.30"),
        ("country", "FR"),
        ("feed_label", "FR"),
        ("phone_adjustment", "-55"),
        ("start", "live"),
        ("ad_groups", "01CAT Arbres"),
    ];
    google
        .record_campaign(
            ALICE,
            SHOP,
            CreatedCampaign {
                kind: CAMPAIGN_SHOPPING.to_owned(),
                customer_id: "1234567890".to_owned(),
                campaign_id: "11".to_owned(),
                settings: settings
                    .into_iter()
                    .map(|(field, value)| (field.to_owned(), value.to_owned()))
                    .collect(),
                ad_groups: vec![CampaignAdGroup {
                    ad_group_id: "21".into(),
                    category_id: "01CAT".into(),
                    name: "Arbres".into(),
                }],
                proposal_id: "proposal-1".to_owned(),
                final_url: String::new(),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn the_thresholds_are_the_defaults_until_a_shop_sets_its_own() {
    let google = command().await;
    assert!(google.load_tuning(&tid()).await.unwrap().is_none());
    let defaults = TuningSettings::default();
    assert_eq!(
        (defaults.days, defaults.min_clicks, defaults.drain_clicks),
        (21, 100, 150)
    );
    assert_eq!((defaults.step_cents, defaults.target_return), (2, 300));
    assert_eq!((defaults.rest_days, defaults.every_days), (14, 0));

    let set = |field: &str, value: &str| vec![(field.to_owned(), value.to_owned())];
    google
        .set_tuning(ALICE, &tid(), SHOP, set(TUNING_MIN_CLICKS, " 60 "), NOW)
        .await
        .unwrap();
    let tuning = google.load_tuning(&tid()).await.unwrap().unwrap();
    assert_eq!(tuning.tenant_id, SHOP);
    assert_eq!(tuning.thresholds().min_clicks, 60);
    // The ones left out keep their default.
    assert_eq!(tuning.thresholds().drain_clicks, 150);
    // The same again writes nothing.
    google
        .set_tuning(ALICE, &tid(), SHOP, set(TUNING_MIN_CLICKS, "60"), NOW)
        .await
        .unwrap();
    let again = google.load_tuning(&tid()).await.unwrap().unwrap();
    assert_eq!(again.aggregate_version, tuning.aggregate_version);

    for (field, value) in [
        (TUNING_MIN_CLICKS, "0"),
        (TUNING_MIN_CLICKS, "many"),
        (TUNING_STEP, "0"),
        (TUNING_STEP, "1.50"),
        // By itself, a round comes a week apart at least.
        (TUNING_EVERY_DAYS, "3"),
    ] {
        assert!(
            matches!(
                google
                    .set_tuning(ALICE, &tid(), SHOP, set(field, value), NOW)
                    .await,
                Err(GoogleError::InvalidTuning)
            ),
            "{field} {value}"
        );
    }
}

#[tokio::test]
async fn a_round_is_asked_for_once_and_says_what_it_prepared() {
    let google = command().await;
    assert!(google.request_round(ALICE, &tid(), SHOP).await.unwrap());
    assert!(
        !google
            .request_round(TUNING_ACTOR, &tid(), SHOP)
            .await
            .unwrap()
    );
    let asked = google.load_tuning(&tid()).await.unwrap().unwrap();
    assert!(asked.round_requested);
    assert_eq!(asked.round_requested_by, ALICE);
    assert!(!asked.round_due(u64::MAX));

    let round = PreparedRound {
        first: "2026-11-01".into(),
        last: "2026-11-21".into(),
        proposals: vec!["p1".into(), "p2".into()],
        notes: vec![
            " Jouets: 12 clicks of the 100 a decision takes. ".into(),
            " ".into(),
        ],
        flags: vec![],
    };
    assert!(
        google
            .record_round(GOOGLE_ACTOR, &tid(), SHOP, round.clone())
            .await
            .unwrap()
    );
    // Prepared by another node too: recorded once.
    assert!(
        !google
            .record_round(GOOGLE_ACTOR, &tid(), SHOP, round)
            .await
            .unwrap()
    );
    assert!(
        !google
            .record_round_failure(GOOGLE_ACTOR, &tid(), SHOP, "late")
            .await
            .unwrap()
    );
    let tuning = google.load_tuning(&tid()).await.unwrap().unwrap();
    assert!(!tuning.round_requested);
    let last = tuning.last_round.clone().unwrap();
    assert_eq!(last.proposals, vec!["p1", "p2"]);
    assert_eq!(
        last.notes,
        vec!["Jouets: 12 clicks of the 100 a decision takes."]
    );
    assert_eq!(last.error, None);
    // Only when asked, until the shop says every how many days.
    assert!(!tuning.round_due(last.at + 365 * 86_400));
    google
        .set_tuning(
            ALICE,
            &tid(),
            SHOP,
            vec![(TUNING_EVERY_DAYS.to_owned(), "14".to_owned())],
            NOW,
        )
        .await
        .unwrap();
    let tuning = google.load_tuning(&tid()).await.unwrap().unwrap();
    assert!(!tuning.round_due(last.at + 14 * 86_400 - 1));
    assert!(tuning.round_due(last.at + 14 * 86_400));

    google.request_round(ALICE, &tid(), SHOP).await.unwrap();
    google
        .record_round_failure(GOOGLE_ACTOR, &tid(), SHOP, "Google Ads was not read yet.")
        .await
        .unwrap();
    let failed = google.load_tuning(&tid()).await.unwrap().unwrap();
    assert!(!failed.round_requested);
    assert_eq!(
        failed.last_round.unwrap().error.as_deref(),
        Some("Google Ads was not read yet.")
    );
}

#[tokio::test]
async fn what_was_changed_at_google_ads_is_what_the_campaign_holds() {
    let google = command().await;
    assert!(matches!(
        google
            .record_bid(ALICE, &france(), "21", "0.32", "p1")
            .await,
        Err(GoogleError::NoCampaign)
    ));
    campaign(&google).await;
    let load = async || {
        google
            .load_campaign_by_id(&france())
            .await
            .unwrap()
            .unwrap()
    };
    // As created: the starting bid everywhere, phones as approved.
    let created = load().await;
    assert_eq!(created.bid_of("21"), "0.30");
    assert_eq!(created.adjustment_of("mobile"), "-55");
    assert_eq!(created.adjustment_of("tablet"), "");
    assert_eq!(created.changed_at("21"), None);

    assert!(
        google
            .record_bid(ALICE, &france(), "21", "0,34", "p1")
            .await
            .unwrap()
    );
    assert!(
        !google
            .record_bid(ALICE, &france(), "21", "0.34", "p1")
            .await
            .unwrap()
    );
    assert!(matches!(
        google
            .record_bid(ALICE, &france(), "99", "0.34", "p1")
            .await,
        Err(GoogleError::InvalidTuned)
    ));
    assert!(
        google
            .record_adjustment(ALICE, &france(), "mobile", "-65", "p2")
            .await
            .unwrap()
    );
    // Back to none is no adjustment at all.
    google
        .record_adjustment(ALICE, &france(), "desktop", "10", "p3")
        .await
        .unwrap();
    google
        .record_adjustment(ALICE, &france(), "desktop", "0", "p4")
        .await
        .unwrap();
    assert!(matches!(
        google
            .record_adjustment(ALICE, &france(), "tv", "10", "p3")
            .await,
        Err(GoogleError::InvalidTuned)
    ));
    assert!(
        google
            .record_excluded_term(ALICE, &france(), " niche chien ", "p5")
            .await
            .unwrap()
    );
    assert!(
        !google
            .record_excluded_term(ALICE, &france(), "niche chien", "p5")
            .await
            .unwrap()
    );
    let tuned = load().await;
    assert_eq!(tuned.bid_of("21"), "0.34");
    assert!(tuned.changed_at("21").is_some());
    assert_eq!(tuned.adjustment_of("mobile"), "-65");
    assert_eq!(tuned.adjustment_of("desktop"), "");
    assert!(tuned.changed_at("mobile").is_some());
    assert!(tuned.excludes("niche chien"));
    assert!(!tuned.excludes("niche"));
    // What was approved at creation stays what it was.
    assert_eq!(tuned.setting("bid"), "0.30");
}

/// Each country's campaign is tuned on a stream of its own; the campaign
/// made before each country had its own keeps the shop's.
#[tokio::test]
async fn each_countrys_campaign_has_its_own_thresholds_and_rounds() {
    let google = command().await;
    campaign(&google).await;
    let france = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tuning_id_of(&france), tid());
    assert_ne!(tid(), country_tuning_id(SHOP, "DE"));
    assert_ne!(tid(), tuning_id(SHOP));

    let germany = country_tuning_id(SHOP, "DE");
    let set = |field: &str, value: &str| vec![(field.to_owned(), value.to_owned())];
    google
        .set_tuning(
            ALICE,
            &germany,
            SHOP,
            set(TUNING_TARGET_RETURN, "4.50"),
            NOW,
        )
        .await
        .unwrap();
    assert!(google.request_round(ALICE, &germany, SHOP).await.unwrap());
    // France's is as it was: the defaults, and no round asked for.
    assert!(google.load_tuning(&tid()).await.unwrap().is_none());
    let there = google.load_tuning(&germany).await.unwrap().unwrap();
    assert_eq!(there.thresholds().target_return, 450);
    assert!(there.round_requested);
}

/// Once a round decided on the target return, it moves by 0.10 at most at
/// a time, and not again before the last move had its days to show.
#[tokio::test]
async fn the_target_return_moves_in_small_steps_with_days_between() {
    let google = command().await;
    let target = |value: &str| {
        vec![
            (TUNING_TARGET_RETURN.to_owned(), value.to_owned()),
            (TUNING_REST_DAYS.to_owned(), "5".to_owned()),
        ]
    };
    // Before any round read it, it is set freely: a typing mistake too.
    google
        .set_tuning(ALICE, &tid(), SHOP, target("30"), NOW)
        .await
        .unwrap();
    google
        .set_tuning(ALICE, &tid(), SHOP, target("3.00"), NOW)
        .await
        .unwrap();
    google
        .set_tuning(ALICE, &tid(), SHOP, target("4.00"), NOW)
        .await
        .unwrap();
    let set_at = google
        .load_tuning(&tid())
        .await
        .unwrap()
        .unwrap()
        .target_set_at;
    assert!(set_at > 0);

    // A round decides on 4.00.
    google.request_round(ALICE, &tid(), SHOP).await.unwrap();
    google
        .record_round(GOOGLE_ACTOR, &tid(), SHOP, PreparedRound::default())
        .await
        .unwrap();
    assert!(
        google
            .load_tuning(&tid())
            .await
            .unwrap()
            .unwrap()
            .target_was_used()
    );
    // A round that failed since read nothing: the target is still the one
    // a round decided on.
    google.request_round(ALICE, &tid(), SHOP).await.unwrap();
    google
        .record_round_failure(GOOGLE_ACTOR, &tid(), SHOP, "Google Ads did not answer.")
        .await
        .unwrap();
    assert!(
        google
            .load_tuning(&tid())
            .await
            .unwrap()
            .unwrap()
            .target_was_used()
    );
    let days = |n: u64| set_at + n * 86_400;
    // Too far at once, whenever.
    for far in ["4.11", "3.80", "5"] {
        assert!(
            matches!(
                google
                    .set_tuning(ALICE, &tid(), SHOP, target(far), days(30))
                    .await,
                Err(GoogleError::TargetMove)
            ),
            "{far}"
        );
    }
    // A small step, too soon.
    assert!(matches!(
        google
            .set_tuning(ALICE, &tid(), SHOP, target("4.10"), days(5) - 1)
            .await,
        Err(GoogleError::TargetResting)
    ));
    // Another threshold is changed whenever.
    google
        .set_tuning(
            ALICE,
            &tid(),
            SHOP,
            vec![
                (TUNING_TARGET_RETURN.to_owned(), "4.00".to_owned()),
                (TUNING_REST_DAYS.to_owned(), "5".to_owned()),
                (TUNING_MIN_CLICKS.to_owned(), "80".to_owned()),
            ],
            days(1),
        )
        .await
        .unwrap();
    // A small step, its days passed.
    google
        .set_tuning(ALICE, &tid(), SHOP, target("4.10"), days(5))
        .await
        .unwrap();
    let moved = google.load_tuning(&tid()).await.unwrap().unwrap();
    assert_eq!(moved.thresholds().target_return, 410);
    // No round read 4.10 yet: it is corrected freely.
    assert!(!moved.target_was_used());
    google
        .set_tuning(ALICE, &tid(), SHOP, target("3.90"), days(5))
        .await
        .unwrap();
}
