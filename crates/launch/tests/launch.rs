use timada_launch::{
    Command, D21_GO, FIX, GO_ON, LAUNCH_ACTOR, LaunchError, Reading, STOP, checkpoint_ahead,
    checkpoint_at, checkpoint_due,
};

const ALICE: &str = "user-alice";
const SHOP: &str = "tenant-shop";
const DAY: u64 = 86_400;
/// 2026-11-25.
const NOW: u64 = 1_795_564_800;

async fn command() -> Command<evento::Turso> {
    Command::new(evento::Turso::in_memory_concurrent().await.unwrap(), SHOP)
}

#[tokio::test]
async fn a_target_is_set_and_a_change_is_kept_beside_the_one_before() {
    let launches = command().await;
    assert!(launches.load_launch().await.unwrap().is_none());
    launches
        .set_target(ALICE, 300_000, "eur", "2027-06-30", NOW)
        .await
        .unwrap();
    let launch = launches.load_launch().await.unwrap().unwrap();
    let target = launch.target().unwrap();
    assert_eq!(
        (
            target.monthly_profit_cents,
            target.currency.as_str(),
            target.by_day.as_str()
        ),
        (300_000, "EUR", "2027-06-30")
    );
    assert_eq!(target.set_by, ALICE);
    // The same again writes nothing.
    launches
        .set_target(ALICE, 300_000, "EUR", "2027-06-30", NOW)
        .await
        .unwrap();
    let again = launches.load_launch().await.unwrap().unwrap();
    assert_eq!(again.aggregate_version, launch.aggregate_version);

    launches
        .set_target("user-bob", 200_000, "EUR", "2027-09-30", NOW)
        .await
        .unwrap();
    let changed = launches.load_launch().await.unwrap().unwrap();
    assert_eq!(changed.targets.len(), 2);
    assert_eq!(changed.targets[0].monthly_profit_cents, 300_000);
    assert_eq!(changed.target().unwrap().monthly_profit_cents, 200_000);
    assert_eq!(changed.target().unwrap().set_by, "user-bob");

    for (cents, currency, day) in [(0, "EUR", "2027-06-30"), (300_000, "euros", "2027-06-30")] {
        assert!(matches!(
            launches.set_target(ALICE, cents, currency, day, NOW).await,
            Err(LaunchError::InvalidTarget)
        ));
    }
    for day in ["soon", "2026-11-25", "2020-01-01", "2027-6-30"] {
        assert!(
            matches!(
                launches.set_target(ALICE, 300_000, "EUR", day, NOW).await,
                Err(LaunchError::InvalidTargetDay)
            ),
            "{day}"
        );
    }
}

#[tokio::test]
async fn a_checkpoint_is_read_once_judged_on_the_shops_thresholds_and_decided() {
    let launches = command().await;
    let started = NOW;
    // Nothing is due before day 21, then each in its turn.
    assert_eq!(checkpoint_due(None, started, started + 20 * DAY), None);
    assert_eq!(checkpoint_due(None, started, started + 21 * DAY), Some(21));
    assert_eq!(
        checkpoint_ahead(started, started),
        Some((21, checkpoint_at(started, 21)))
    );
    assert_eq!(
        checkpoint_ahead(started, started + 50 * DAY),
        Some((90, checkpoint_at(started, 90)))
    );
    assert_eq!(checkpoint_ahead(started, started + 120 * DAY), None);
    // A decision waits for the checkpoint.
    assert!(matches!(
        launches.record_decision(ALICE, 21, GO_ON, "").await,
        Err(LaunchError::NotReached)
    ));

    let reading = Reading::Day21 {
        return_hundredths: Some(85),
        clicks: 640,
    };
    assert!(
        launches
            .record_checkpoint(LAUNCH_ACTOR, started, reading)
            .await
            .unwrap()
    );
    // Read by another node too: once.
    assert!(
        !launches
            .record_checkpoint(LAUNCH_ACTOR, started, reading)
            .await
            .unwrap()
    );
    let launch = launches.load_launch().await.unwrap().unwrap();
    let reached = launch.reached(21).unwrap();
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
    assert_eq!(reached.decision, None);
    // The next one due is day 45, whenever the look comes.
    assert_eq!(
        checkpoint_due(Some(&launch), started, started + 200 * DAY),
        Some(45)
    );

    // The merchant's own word, and why; said again, the last stands.
    launches
        .record_decision(ALICE, 21, FIX, " The prices are too high. ")
        .await
        .unwrap();
    launches
        .record_decision(ALICE, 21, GO_ON, "")
        .await
        .unwrap();
    let decided = launches.load_launch().await.unwrap().unwrap();
    let decision = decided.reached(21).unwrap().decision.clone().unwrap();
    assert_eq!(
        (decision.decision.as_str(), decision.note.as_str()),
        (GO_ON, "")
    );
    assert_eq!(decision.decided_by, ALICE);
    assert!(matches!(
        launches.record_decision(ALICE, 21, "pause", "").await,
        Err(LaunchError::InvalidDecision)
    ));
    assert!(matches!(
        launches.record_decision(ALICE, 30, GO_ON, "").await,
        Err(LaunchError::UnknownCheckpoint)
    ));

    // A shop that raised its bar reads the next one against it; what was
    // read stays as it was read.
    launches
        .set_thresholds(ALICE, vec![(D21_GO.to_owned(), "0.90".to_owned())])
        .await
        .unwrap();
    assert!(matches!(
        launches
            .set_thresholds(ALICE, vec![(D21_GO.to_owned(), "0.10".to_owned())])
            .await,
        Err(LaunchError::InvalidThreshold)
    ));
    let launch = launches.load_launch().await.unwrap().unwrap();
    assert_eq!(launch.thresholds().d21_go, 90);
    assert_eq!(launch.reached(21).unwrap().advice, GO_ON);

    // The campaign started again elsewhere: its checkpoints are read
    // again, in place of the old ones.
    let restarted = started + 30 * DAY;
    assert_eq!(
        checkpoint_due(Some(&launch), restarted, restarted + 21 * DAY),
        Some(21)
    );
    launches
        .record_checkpoint(LAUNCH_ACTOR, restarted, reading)
        .await
        .unwrap();
    let launch = launches.load_launch().await.unwrap().unwrap();
    assert_eq!(launch.reached.len(), 1);
    let again = launch.reached(21).unwrap();
    // 0.85 is under the bar the shop set since.
    assert_eq!(again.advice, FIX);
    assert_eq!(again.decision, None);
    let poor = Reading::Day120 {
        margin_bps: Some(100),
        margin_before_bps: Some(300),
        left_out: false,
    };
    launches
        .record_checkpoint(LAUNCH_ACTOR, restarted, poor)
        .await
        .unwrap();
    let launch = launches.load_launch().await.unwrap().unwrap();
    assert_eq!(launch.reached(120).unwrap().advice, STOP);
}

#[tokio::test]
async fn a_member_says_a_step_holds_and_takes_it_back() {
    let launches = command().await;
    assert!(matches!(
        launches.confirm_step(ALICE, "feed", true).await,
        Err(LaunchError::UnknownStep)
    ));
    // Nothing to take back.
    launches
        .confirm_step(ALICE, timada_launch::STEP_SPEED, false)
        .await
        .unwrap();
    assert!(launches.load_launch().await.unwrap().is_none());
    launches
        .confirm_step(ALICE, timada_launch::STEP_SPEED, true)
        .await
        .unwrap();
    launches
        .confirm_step("user-bob", timada_launch::STEP_SPEED, true)
        .await
        .unwrap();
    let launch = launches.load_launch().await.unwrap().unwrap();
    // The first word stands until it is taken back.
    assert_eq!(
        launch.confirmed(timada_launch::STEP_SPEED).unwrap().0,
        ALICE
    );
    assert_eq!(launch.confirmed(timada_launch::STEP_LEGAL), None);
    launches
        .confirm_step("user-bob", timada_launch::STEP_SPEED, false)
        .await
        .unwrap();
    let launch = launches.load_launch().await.unwrap().unwrap();
    assert_eq!(launch.confirmed(timada_launch::STEP_SPEED), None);

    assert_eq!(launch.path_targets(), (10, 200));
    launches.set_path_targets(ALICE, 5, 60).await.unwrap();
    let launch = launches.load_launch().await.unwrap().unwrap();
    assert_eq!(launch.path_targets(), (5, 60));
    assert!(matches!(
        launches.set_path_targets(ALICE, 0, 60).await,
        Err(LaunchError::InvalidPathTarget)
    ));
}

#[tokio::test]
async fn a_word_given_for_a_country_is_kept_on_that_countrys_stream() {
    let launches = command().await;
    for (country, step) in [
        ("Germany", timada_launch::STEP_COUNTRY_VAT),
        ("D", timada_launch::STEP_COUNTRY_VAT),
    ] {
        assert!(matches!(
            launches
                .confirm_country_step(ALICE, country, step, true)
                .await,
            Err(LaunchError::InvalidCountry)
        ));
    }
    // A step of the shop's own path is not one of a country's.
    assert!(matches!(
        launches
            .confirm_country_step(ALICE, "DE", timada_launch::STEP_SPEED, true)
            .await,
        Err(LaunchError::UnknownStep)
    ));
    assert!(launches.load_country_launch("DE").await.unwrap().is_none());
    launches
        .confirm_country_step(ALICE, "de", timada_launch::STEP_COUNTRY_VAT, true)
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(
        germany
            .confirmed(timada_launch::STEP_COUNTRY_VAT)
            .unwrap()
            .0,
        ALICE
    );
    // What holds in Germany says nothing of the Netherlands, nor of the
    // shop's own path.
    assert!(launches.load_country_launch("NL").await.unwrap().is_none());
    assert!(launches.load_launch().await.unwrap().is_none());
    // The same again writes nothing; taken back, it is gone.
    launches
        .confirm_country_step("user-bob", "DE", timada_launch::STEP_COUNTRY_VAT, true)
        .await
        .unwrap();
    let again = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(again.aggregate_version, germany.aggregate_version);
    launches
        .confirm_country_step("user-bob", "DE", timada_launch::STEP_COUNTRY_VAT, false)
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(germany.confirmed(timada_launch::STEP_COUNTRY_VAT), None);
}

#[tokio::test]
async fn a_countrys_checkpoints_are_its_own_judged_on_the_shops_thresholds() {
    use timada_launch::{country_checkpoint_ahead, country_checkpoint_due};
    let launches = command().await;
    let started = NOW;
    assert_eq!(
        country_checkpoint_due(None, started, started + 20 * DAY),
        None
    );
    assert_eq!(
        country_checkpoint_due(None, started, started + 21 * DAY),
        Some(21)
    );
    // Day 120, every channel together, is the shop's alone.
    assert_eq!(country_checkpoint_ahead(started, started + 100 * DAY), None);
    assert!(matches!(
        launches
            .record_country_checkpoint(
                LAUNCH_ACTOR,
                "DE",
                started,
                Reading::Day120 {
                    margin_bps: Some(1_500),
                    margin_before_bps: None,
                    left_out: false,
                },
            )
            .await,
        Err(LaunchError::UnknownCheckpoint)
    ));

    // The shop asks more of a first three weeks than the default.
    launches
        .set_thresholds(ALICE, vec![(D21_GO.to_owned(), "0.90".to_owned())])
        .await
        .unwrap();
    let reading = Reading::Day21 {
        return_hundredths: Some(85),
        clicks: 640,
    };
    assert!(
        launches
            .record_country_checkpoint(LAUNCH_ACTOR, "de", started, reading)
            .await
            .unwrap()
    );
    assert!(
        !launches
            .record_country_checkpoint(LAUNCH_ACTOR, "DE", started, reading)
            .await
            .unwrap()
    );
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(germany.reached(21).unwrap().advice, FIX);
    assert_eq!(
        country_checkpoint_due(Some(&germany), started, started + 200 * DAY),
        Some(45)
    );
    // Nothing of it on the shop's own launch, nor on another country's.
    let shop = launches.load_launch().await.unwrap().unwrap();
    assert!(shop.reached.is_empty());
    assert!(launches.load_country_launch("NL").await.unwrap().is_none());

    // The decision is the country's too.
    assert!(matches!(
        launches
            .record_country_decision(ALICE, "NL", 21, GO_ON, "")
            .await,
        Err(LaunchError::NotReached)
    ));
    assert!(matches!(
        launches
            .record_country_decision(ALICE, "DE", 120, GO_ON, "")
            .await,
        Err(LaunchError::UnknownCheckpoint)
    ));
    launches
        .record_country_decision(ALICE, "DE", 21, STOP, "Too dear a click.")
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    let decision = germany.reached(21).unwrap().decision.clone().unwrap();
    assert_eq!(
        (decision.decision.as_str(), decision.note.as_str()),
        (STOP, "Too dear a click.")
    );

    // Its notice has its own stream, and says which country it is of.
    let claimant = || timada_core::Claimant {
        node: "node-a",
        now: NOW,
    };
    assert!(
        launches
            .claim_notice("DE", 21, NOW + 7 * DAY, claimant())
            .await
            .unwrap()
    );
    let notice = launches.load_notice("DE", 21).await.unwrap().unwrap();
    assert_eq!((notice.country.as_str(), notice.checkpoint), ("DE", 21));
    assert!(launches.load_notice("", 21).await.unwrap().is_none());
    launches.record_notice_sent("DE", 21).await.unwrap();
    assert!(
        !launches
            .claim_notice("DE", 21, NOW + 7 * DAY, claimant())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_countrys_market_is_checked_when_asked_and_answered_once() {
    use timada_launch::{MARKET_ADDRESSES, MARKET_FEED};
    let launches = command().await;
    let lines = |addresses: bool| {
        vec![
            // Given out of order, and with one the check does not know.
            (
                MARKET_ADDRESSES.to_owned(),
                addresses,
                "28 of 29 do not answer.".to_owned(),
            ),
            ("weather".to_owned(), true, String::new()),
            (MARKET_FEED.to_owned(), true, "29 products.".to_owned()),
        ]
    };
    // Nothing asked: nothing to answer.
    assert!(
        !launches
            .record_market_check("DE", lines(true))
            .await
            .unwrap()
    );
    launches
        .request_market_check(ALICE, "de", NOW)
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    // The asking is dated by its event.
    let (by, asked_at) = germany.market_asked.clone().unwrap();
    assert_eq!(by, ALICE);
    assert!(matches!(
        launches
            .request_market_check("user-bob", "DE", asked_at + 60)
            .await,
        Err(LaunchError::MarketCheckRunning)
    ));
    assert_eq!(germany.market, None);

    assert!(
        launches
            .record_market_check("DE", lines(false))
            .await
            .unwrap()
    );
    // Another node's answer to the same asking is left out.
    assert!(
        !launches
            .record_market_check("DE", lines(true))
            .await
            .unwrap()
    );
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(germany.market_asked, None);
    let market = germany.market.unwrap();
    assert!(!market.passed());
    assert_eq!(
        market.lines,
        vec![
            (MARKET_FEED.to_owned(), true, "29 products.".to_owned()),
            (
                MARKET_ADDRESSES.to_owned(),
                false,
                "28 of 29 do not answer.".to_owned()
            ),
        ]
    );

    // Asked again after a release: the new answer stands.
    launches
        .request_market_check(ALICE, "DE", NOW)
        .await
        .unwrap();
    assert!(
        launches
            .record_market_check("DE", lines(true))
            .await
            .unwrap()
    );
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert!(germany.market.unwrap().passed());

    // One asked for and never answered is asked again after a while.
    launches
        .request_market_check(ALICE, "DE", NOW)
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    let asked_at = germany.market_asked.unwrap().1;
    launches
        .request_market_check(ALICE, "DE", asked_at + 600)
        .await
        .unwrap();
}

/// One node takes the check of a country's market; the others leave it to
/// it while its claim holds, and take it once it lapsed. The node that
/// holds it has it for as long again each time it asks.
#[tokio::test]
async fn the_check_of_a_market_is_one_nodes_until_its_claim_lapses() {
    use timada_core::Claimant;
    use timada_launch::MARKET_CHECK_PATIENCE_SECS;

    let launches = command().await;
    let at = |node: &'static str, now: u64| Claimant { node, now };
    assert!(launches.load_market_checking("DE").await.unwrap().is_none());
    assert!(
        launches
            .claim_market_check("de", at("node-a", NOW))
            .await
            .unwrap()
    );
    assert!(
        !launches
            .claim_market_check("DE", at("node-b", NOW))
            .await
            .unwrap()
    );
    // Another country's check is its own.
    assert!(
        launches
            .claim_market_check("NL", at("node-b", NOW))
            .await
            .unwrap()
    );
    // Asked again a minute later: the node that holds it goes on, from then.
    assert!(
        launches
            .claim_market_check("DE", at("node-a", NOW + 60))
            .await
            .unwrap()
    );
    let claim = launches.load_market_checking("DE").await.unwrap().unwrap();
    assert_eq!(
        (claim.by.as_str(), claim.until),
        ("node-a", NOW + 60 + MARKET_CHECK_PATIENCE_SECS)
    );
    assert!(
        !launches
            .claim_market_check("DE", at("node-b", NOW + MARKET_CHECK_PATIENCE_SECS))
            .await
            .unwrap()
    );
    // The node died: the next that looks takes it.
    assert!(
        launches
            .claim_market_check("DE", at("node-b", NOW + 60 + MARKET_CHECK_PATIENCE_SECS))
            .await
            .unwrap()
    );
    assert!(matches!(
        launches
            .claim_market_check("germany", at("node-b", NOW))
            .await,
        Err(LaunchError::InvalidCountry)
    ));
}

#[tokio::test]
async fn a_country_says_its_own_thresholds_and_the_shops_stand_for_the_rest() {
    use timada_launch::{D21_STOP, D21_STOP_CLICKS, D45_WITHIN, D120_GO, Thresholds};
    let launches = command().await;
    let started = NOW;
    // A country that said nothing is judged as the shop is.
    assert_eq!(
        launches.country_thresholds("DE").await.unwrap(),
        Thresholds::default()
    );
    launches
        .set_thresholds(ALICE, vec![(D21_GO.to_owned(), "0.90".to_owned())])
        .await
        .unwrap();
    // Germany opened with a smaller budget: fewer clicks make a verdict,
    // and less is asked of its first three weeks.
    launches
        .set_country_thresholds(
            ALICE,
            "de",
            vec![
                (D21_GO.to_owned(), "0,6".to_owned()),
                (D21_STOP_CLICKS.to_owned(), "300".to_owned()),
                // Left empty: the shop's.
                (D45_WITHIN.to_owned(), " ".to_owned()),
                // Day 120 is the shop's alone: not a country's to say.
                (D120_GO.to_owned(), "40".to_owned()),
            ],
        )
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(
        germany.thresholds,
        vec![
            (D21_GO.to_owned(), "0.60".to_owned()),
            (D21_STOP_CLICKS.to_owned(), "300".to_owned()),
        ]
    );
    assert_eq!(germany.said(D21_GO), Some("0.60"));
    assert_eq!(germany.said(D45_WITHIN), None);
    let theirs = launches.country_thresholds("DE").await.unwrap();
    let shop = launches.load_launch().await.unwrap().unwrap().thresholds();
    assert_eq!((theirs.d21_go, theirs.d21_stop_clicks), (60, 300));
    assert_eq!(shop.d21_go, 90);
    assert_eq!(
        (theirs.d21_stop, theirs.d45_within, theirs.d120_go_bps),
        (shop.d21_stop, shop.d45_within, shop.d120_go_bps)
    );
    // The same again writes nothing.
    launches
        .set_country_thresholds(
            ALICE,
            "DE",
            vec![
                (D21_GO.to_owned(), "0.60".to_owned()),
                (D21_STOP_CLICKS.to_owned(), "300".to_owned()),
            ],
        )
        .await
        .unwrap();
    let again = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(again.aggregate_version, germany.aggregate_version);

    // The same reading says one thing in Germany and another in the
    // Netherlands, which said nothing.
    let reading = Reading::Day21 {
        return_hundredths: Some(65),
        clicks: 400,
    };
    for country in ["DE", "NL"] {
        launches
            .record_country_checkpoint(LAUNCH_ACTOR, country, started, reading)
            .await
            .unwrap();
    }
    let read = |launch: timada_launch::LaunchState| launch.reached(21).unwrap().advice.clone();
    assert_eq!(
        read(launches.load_country_launch("DE").await.unwrap().unwrap()),
        GO_ON
    );
    assert_eq!(
        read(launches.load_country_launch("NL").await.unwrap().unwrap()),
        FIX
    );

    // With the shop's for the rest, the bar to stop is never above the
    // bar to go on; and a value has to read.
    for said in [
        vec![(D21_GO.to_owned(), "0.30".to_owned())],
        vec![(D21_STOP.to_owned(), "0.95".to_owned())],
        vec![(D21_STOP_CLICKS.to_owned(), "many".to_owned())],
    ] {
        assert!(matches!(
            launches.set_country_thresholds(ALICE, "DE", said).await,
            Err(LaunchError::InvalidThreshold)
        ));
    }
    assert!(matches!(
        launches
            .set_country_thresholds(ALICE, "Germany", Vec::new())
            .await,
        Err(LaunchError::InvalidCountry)
    ));

    // The shop moves its own bar to stop above what Germany said to go on
    // at: what the country said stands, and the bar it left to the shop
    // follows it.
    launches
        .set_thresholds(
            ALICE,
            vec![
                (D21_GO.to_owned(), "0.90".to_owned()),
                (D21_STOP.to_owned(), "0.80".to_owned()),
            ],
        )
        .await
        .unwrap();
    let theirs = launches.country_thresholds("DE").await.unwrap();
    assert_eq!((theirs.d21_go, theirs.d21_stop), (60, 60));

    // Saying none gives the country back to the shop's.
    launches
        .set_country_thresholds(ALICE, "DE", Vec::new())
        .await
        .unwrap();
    assert_eq!(
        launches.country_thresholds("DE").await.unwrap(),
        launches.load_launch().await.unwrap().unwrap().thresholds()
    );
    // What was read stays as it was read.
    assert_eq!(
        read(launches.load_country_launch("DE").await.unwrap().unwrap()),
        GO_ON
    );
}

/// A storefront states its build with its calls: the first is kept, the
/// same again is nothing, and another is a deployment, which has ten minutes
/// to roll. Until then the builds it takes the place of may still call;
/// still stated after that, it settles, once (#1222).
#[tokio::test]
async fn a_storefronts_build_is_kept_when_it_changes_and_settles_once_it_rolled() {
    use timada_launch::{BUILD_ROLL_SECS, BuildHeard, Heard, MAX_BUILDS_A_DAY};
    let launches = command().await;
    assert!(launches.load_storefront().await.unwrap().is_none());
    let states =
        async |build: &str, now: u64| launches.state_storefront_build(build, now).await.unwrap();
    let stands = async || launches.load_storefront().await.unwrap().unwrap();
    // No build at all: nothing kept.
    for word in ["", "two words", &"x".repeat(81)] {
        assert_eq!(states(word, NOW).await.what, BuildHeard::Known);
    }
    assert_eq!(states(" 0.4.0+aaaa ", NOW).await.what, BuildHeard::Kept);
    let first = stands().await;
    assert_eq!(
        (first.build.as_str(), first.previous.as_str()),
        ("0.4.0+aaaa", "")
    );
    assert_eq!(first.settled_at, None);
    // The statement is dated by its event. The same again is nothing until
    // the deployment is over, and worth hearing then.
    let at = first.stated_at;
    assert_eq!(
        states("0.4.0+aaaa", at + 1).await,
        Heard {
            what: BuildHeard::Known,
            again_at: at + BUILD_ROLL_SECS,
        }
    );
    assert_eq!(
        states("0.4.0+aaaa", at + BUILD_ROLL_SECS).await.what,
        BuildHeard::Settled
    );
    assert!(stands().await.settled_at.is_some());
    assert_eq!(
        states("0.4.0+aaaa", at + 2 * BUILD_ROLL_SECS).await.what,
        BuildHeard::Known
    );

    // Two deployments, the second before the first is over: neither build
    // they take the place of is a deployment back while it rolls.
    assert_eq!(states("0.4.0+bbbb", at).await.what, BuildHeard::Kept);
    assert_eq!(states("0.4.0+cccc", at).await.what, BuildHeard::Kept);
    let third = stands().await;
    assert_eq!(third.previous, "0.4.0+bbbb");
    let over = third.stated_at + BUILD_ROLL_SECS;
    for before in ["0.4.0+aaaa", "0.4.0+bbbb"] {
        assert_eq!(
            states(before, over - 1).await,
            Heard {
                what: BuildHeard::Known,
                again_at: over,
            },
            "{before}"
        );
    }
    assert_eq!(states("0.4.0+cccc", over - 1).await.what, BuildHeard::Known);
    assert_eq!(stands().await, third);

    // Past that, a build before coming back was deployed again, whether the
    // one that took its place had settled or not.
    assert_eq!(states("0.4.0+bbbb", over).await.what, BuildHeard::Kept);
    let back = stands().await;
    assert_eq!(
        (back.build.as_str(), back.previous.as_str()),
        ("0.4.0+bbbb", "0.4.0+cccc")
    );
    let over = back.stated_at + BUILD_ROLL_SECS;
    assert_eq!(states("0.4.0+bbbb", over).await.what, BuildHeard::Settled);
    assert_eq!(states("0.4.0+bbbb", over).await.what, BuildHeard::Known);
    assert_eq!(states("0.4.0+cccc", over).await.what, BuildHeard::Kept);

    // Two replicas that state a build each, for good: the day keeps
    // twelve statements, and the next waits for it to pass.
    let mut at = stands().await.stated_at;
    for n in 6..=MAX_BUILDS_A_DAY {
        assert_eq!(
            states(&format!("build-{n}"), at).await.what,
            BuildHeard::Kept,
            "{n}"
        );
        at = stands().await.stated_at;
    }
    assert_eq!(
        states("one-more", at + 3_600).await.what,
        BuildHeard::TooMany
    );
    assert_eq!(stands().await.build, format!("build-{MAX_BUILDS_A_DAY}"));
    assert_eq!(states("one-more", at + 86_400).await.what, BuildHeard::Kept);
}

/// A new storefront asks for the check of a market that was checked
/// before, once however many nodes hear of it; the check that fails is
/// claimed for telling once, and only that one (#1222).
#[tokio::test]
async fn a_release_asks_for_a_checked_market_again_and_its_failure_is_told_once() {
    use timada_launch::{MARKET_ADDRESSES, MARKET_FEED, RELEASE_ACTOR};
    let launches = command().await;
    let said = |addresses: bool, found: &str| {
        vec![
            (MARKET_FEED.to_owned(), true, "29 products.".to_owned()),
            (MARKET_ADDRESSES.to_owned(), addresses, found.to_owned()),
        ]
    };
    let lines = |addresses: bool| said(addresses, "28 of 29 do not answer.");
    // Never checked: its path has not come to it, nothing to check again.
    assert!(
        !launches
            .request_release_check("DE", NOW * 1000, NOW)
            .await
            .unwrap()
    );
    assert!(launches.load_country_launch("DE").await.unwrap().is_none());

    // A member's check that fails is theirs to read: nothing to tell.
    launches
        .request_market_check(ALICE, "DE", NOW)
        .await
        .unwrap();
    launches
        .record_market_check("DE", said(false, "1 of 29 does not answer."))
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    let market = germany.market.clone().unwrap();
    assert_eq!(market.asked_by, ALICE);
    assert!(!market.after_release());
    assert!(
        !launches
            .claim_market_failure_notice(LAUNCH_ACTOR, "DE")
            .await
            .unwrap()
    );

    // A storefront settled after that check was asked for: checked again.
    let since = germany.market_last_asked_ms.unwrap() + 1;
    assert!(
        launches
            .request_release_check("de", since, since / 1000)
            .await
            .unwrap()
    );
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert_eq!(
        germany.market_asked.as_ref().map(|(by, _)| by.as_str()),
        Some(RELEASE_ACTOR)
    );
    // Being made: nothing to tell yet.
    assert!(
        !launches
            .claim_market_failure_notice(LAUNCH_ACTOR, "DE")
            .await
            .unwrap()
    );
    launches
        .record_market_check("DE", lines(false))
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert!(germany.market.as_ref().unwrap().after_release());
    // Another node hears of the same storefront after the answer came: a
    // check was asked for since, none is asked again.
    assert!(
        !launches
            .request_release_check("DE", since, since / 1000 + 5)
            .await
            .unwrap()
    );

    // Told once.
    assert!(
        launches
            .claim_market_failure_notice(LAUNCH_ACTOR, "DE")
            .await
            .unwrap()
    );
    assert!(
        !launches
            .claim_market_failure_notice(LAUNCH_ACTOR, "DE")
            .await
            .unwrap()
    );
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    assert!(germany.market.unwrap().failure_told_at.is_some());

    // The next one finds the same, in the same words: known already.
    let since = germany.market_last_asked_ms.unwrap() + 1;
    launches
        .request_release_check("DE", since, since / 1000)
        .await
        .unwrap();
    launches
        .record_market_check("DE", lines(false))
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    let market = germany.market.as_ref().unwrap();
    assert!(market.newly_failed().is_empty());
    assert_eq!(market.still_failed(), ["28 of 29 do not answer."]);
    assert!(
        !launches
            .claim_market_failure_notice(LAUNCH_ACTOR, "DE")
            .await
            .unwrap()
    );

    // The next storefront's check passes: nothing to tell.
    let since = germany.market_last_asked_ms.unwrap() + 1;
    assert!(
        launches
            .request_release_check("DE", since, since / 1000)
            .await
            .unwrap()
    );
    launches
        .record_market_check("DE", lines(true))
        .await
        .unwrap();
    assert!(
        !launches
            .claim_market_failure_notice(LAUNCH_ACTOR, "DE")
            .await
            .unwrap()
    );
}

/// A sentence too long to keep ends at a whole word, and says it was cut.
#[tokio::test]
async fn a_long_finding_is_cut_between_two_words() {
    use timada_launch::{MARKET_STOCK, MAX_MARKET_FOUND_LEN};
    let launches = command().await;
    launches
        .request_market_check(ALICE, "DE", NOW)
        .await
        .unwrap();
    let found = "/de/katzen/kratzbaum ".repeat(60);
    launches
        .record_market_check("DE", vec![(MARKET_STOCK.to_owned(), false, found)])
        .await
        .unwrap();
    let germany = launches.load_country_launch("DE").await.unwrap().unwrap();
    let kept = germany.market.unwrap().lines[0].2.clone();
    assert!(kept.chars().count() <= MAX_MARKET_FOUND_LEN, "{kept}");
    assert!(kept.ends_with("/de/katzen/kratzbaum …"), "{kept}");
}
