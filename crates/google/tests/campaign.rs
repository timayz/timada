mod common;

use common::*;
use timada_google::aggregator::{CampaignAdGroup, CampaignCreated, CampaignSetting};
use timada_google::{
    CAMPAIGN_AD_GROUPS, CAMPAIGN_BID, CAMPAIGN_BRAND, CAMPAIGN_COUNTRIES, CAMPAIGN_COUNTRY,
    CAMPAIGN_DAILY_BUDGET, CAMPAIGN_FEED_LABEL, CAMPAIGN_NAME, CAMPAIGN_PHONE, CAMPAIGN_SHOPPING,
    CAMPAIGN_START, CAMPAIGN_TABLET, CreatedCampaign, GOOGLE_ACTOR, GoogleError, SETTLE_DAYS,
    START_LIVE, START_PAUSED, campaign_stream_id, country_campaign_id,
};

const ACCOUNT: &str = "1234567890";

/// The stream of the shop's Shopping campaign in France.
fn france() -> String {
    country_campaign_id(SHOP, CAMPAIGN_SHOPPING, "FR")
}

fn settings(start: &str) -> Vec<(String, String)> {
    [
        (CAMPAIGN_NAME, " Shopping · Acme "),
        (CAMPAIGN_DAILY_BUDGET, "10"),
        (CAMPAIGN_BID, "0,3"),
        (CAMPAIGN_COUNTRY, "fr"),
        (CAMPAIGN_FEED_LABEL, "fr"),
        (CAMPAIGN_PHONE, "-55%"),
        (CAMPAIGN_TABLET, ""),
        (CAMPAIGN_START, start),
        (CAMPAIGN_AD_GROUPS, "01CAT Arbres à chat\n01TOY Jouets"),
    ]
    .into_iter()
    .map(|(field, value)| (field.to_owned(), value.to_owned()))
    .collect()
}

fn created(campaign_id: &str, start: &str) -> CreatedCampaign {
    CreatedCampaign {
        kind: CAMPAIGN_SHOPPING.to_owned(),
        customer_id: "123-456-7890".to_owned(),
        campaign_id: campaign_id.to_owned(),
        settings: settings(start),
        ad_groups: vec![
            CampaignAdGroup {
                ad_group_id: "21".into(),
                category_id: "01CAT".into(),
                name: "Arbres à chat".into(),
            },
            CampaignAdGroup {
                ad_group_id: "22".into(),
                category_id: "01TOY".into(),
                name: "Jouets".into(),
            },
        ],
        proposal_id: "proposal-1".to_owned(),
        final_url: String::new(),
    }
}

#[tokio::test]
async fn a_campaign_is_recorded_once_with_what_was_approved() {
    let google = command().await;
    assert!(
        google
            .load_campaign_by_id(&france())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        google
            .record_campaign(ALICE, SHOP, created("11", START_PAUSED))
            .await
            .unwrap()
    );
    let campaign = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(campaign.tenant_id, SHOP);
    assert_eq!(campaign.customer_id, ACCOUNT);
    assert_eq!(campaign.campaign_id, "11");
    assert_eq!(campaign.name, "Shopping · Acme");
    // Kept as a proposal keeps them.
    assert_eq!(campaign.setting(CAMPAIGN_BID), "0.30");
    assert_eq!(campaign.country(), "FR");
    assert_eq!(campaign.countries(), vec!["FR"]);
    assert_eq!(campaign.setting(CAMPAIGN_FEED_LABEL), "FR");
    // Whatever the shop's home country, it is France's.
    assert_eq!(campaign.stands_for("DE"), "FR");
    assert_eq!(campaign.setting(CAMPAIGN_PHONE), "-55");
    assert_eq!(campaign.setting(CAMPAIGN_TABLET), "");
    assert_eq!(campaign.ad_groups.len(), 2);
    assert_eq!(campaign.proposal_id, "proposal-1");
    assert_eq!(campaign.live_at, None);
    assert_eq!(campaign.settles_at(), None);

    // The same approval seen by another node: nothing more.
    assert!(
        !google
            .record_campaign(ALICE, SHOP, created("11", START_PAUSED))
            .await
            .unwrap()
    );
    let again = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.aggregate_version, campaign.aggregate_version);
    // The other kind has a stream of its own.
    assert!(
        google
            .load_campaign_by_id(&country_campaign_id(SHOP, CAMPAIGN_BRAND, "FR"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn what_google_ads_would_not_call_a_campaign_is_refused() {
    let google = command().await;
    let mut unnamed = created("11", START_PAUSED);
    unnamed.campaign_id = "customers/1/campaigns/11".into();
    assert!(matches!(
        google.record_campaign(ALICE, SHOP, unnamed).await,
        Err(GoogleError::InvalidCampaign)
    ));
    let mut bid = created("11", START_PAUSED);
    bid.settings[2].1 = "12".into();
    assert!(matches!(
        google.record_campaign(ALICE, SHOP, bid).await,
        Err(GoogleError::BidOverBudget)
    ));
    let mut kind = created("11", START_PAUSED);
    kind.kind = "display".into();
    assert!(matches!(
        google.record_campaign(ALICE, SHOP, kind).await,
        Err(GoogleError::InvalidCampaign)
    ));
}

#[tokio::test]
async fn a_campaign_created_live_runs_from_the_start() {
    let google = command().await;
    google
        .record_campaign(ALICE, SHOP, created("11", START_LIVE))
        .await
        .unwrap();
    let campaign = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(campaign.live_at, Some(campaign.created_at));
    assert_eq!(
        campaign.settles_at(),
        Some(campaign.created_at + SETTLE_DAYS * 86_400)
    );
    assert!(matches!(
        google.request_live(ALICE, &france()).await,
        Err(GoogleError::CampaignLive)
    ));
    // Seen showing ads by the daily read: it runs already.
    assert!(
        !google
            .record_live(GOOGLE_ACTOR, &france(), "11", 1)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_paused_campaign_is_asked_to_run_then_runs_or_says_why_not() {
    let google = command().await;
    assert!(matches!(
        google.request_live(ALICE, &france()).await,
        Err(GoogleError::NoCampaign)
    ));
    google
        .record_campaign(ALICE, SHOP, created("11", START_PAUSED))
        .await
        .unwrap();
    let load = async || {
        google
            .load_campaign_by_id(&france())
            .await
            .unwrap()
            .unwrap()
    };
    // Nobody asked: a failure has nothing to answer.
    google
        .record_live_failure(GOOGLE_ACTOR, &france(), "late")
        .await
        .unwrap();
    assert_eq!(load().await.live_error, None);

    google.request_live(ALICE, &france()).await.unwrap();
    let asked = load().await;
    assert!(asked.live_requested);
    assert_eq!(asked.live_requested_by, ALICE);
    // Asked twice: once.
    google.request_live(ALICE, &france()).await.unwrap();
    assert_eq!(load().await.aggregate_version, asked.aggregate_version);

    google
        .record_live_failure(GOOGLE_ACTOR, &france(), " Billing is not set up. ")
        .await
        .unwrap();
    let failed = load().await;
    assert!(!failed.live_requested);
    assert_eq!(failed.live_error.as_deref(), Some("Billing is not set up."));

    google.request_live(ALICE, &france()).await.unwrap();
    assert_eq!(load().await.live_error, None);
    // Another campaign's number is not this one.
    assert!(!google.record_live(ALICE, &france(), "99", 1).await.unwrap());
    let at = asked.created_at + 3_600;
    assert!(
        google
            .record_live(ALICE, &france(), "11", at)
            .await
            .unwrap()
    );
    let live = load().await;
    assert!(!live.live_requested);
    assert_eq!(live.live_at, Some(at));
    assert!(
        !google
            .record_live(ALICE, &france(), "11", at + 1)
            .await
            .unwrap()
    );
}

/// A day read by the daily pass may start before the campaign was made
/// (the account's midnight): it did not run before it existed.
#[tokio::test]
async fn a_campaign_never_ran_before_it_was_created() {
    let google = command().await;
    google
        .record_campaign(ALICE, SHOP, created("11", START_PAUSED))
        .await
        .unwrap();
    google
        .record_live(GOOGLE_ACTOR, &france(), "11", 1_000)
        .await
        .unwrap();
    let campaign = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(campaign.live_at, Some(campaign.created_at));
}

/// A shop that moved to another Google Ads account has its next campaign
/// stand in place of the first.
#[tokio::test]
async fn another_accounts_campaign_replaces_the_one_before() {
    let google = command().await;
    google
        .record_campaign(ALICE, SHOP, created("11", START_LIVE))
        .await
        .unwrap();
    let mut other = created("77", START_PAUSED);
    other.customer_id = "9876543210".into();
    assert!(google.record_campaign(ALICE, SHOP, other).await.unwrap());
    let campaign = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(campaign.customer_id, "9876543210");
    assert_eq!(campaign.campaign_id, "77");
    assert_eq!(campaign.live_at, None);
}

#[tokio::test]
async fn a_campaign_the_host_paused_runs_again_when_a_member_asks() {
    let google = command().await;
    google
        .record_campaign(ALICE, SHOP, created("11", START_LIVE))
        .await
        .unwrap();
    // Another campaign than the one recorded is not this one.
    assert!(
        !google
            .record_paused(GOOGLE_ACTOR, &france(), "12", "why")
            .await
            .unwrap()
    );
    // Google Ads did not take the pause: it still runs, and says why once.
    for written in [true, false] {
        assert_eq!(
            google
                .record_pause_failure(GOOGLE_ACTOR, &france(), "11", "No answer.")
                .await
                .unwrap(),
            written
        );
    }
    let campaign = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert!(campaign.live_at.is_some());
    assert_eq!(campaign.pause_error.as_deref(), Some("No answer."));
    assert!(!campaign.is_held_paused());

    for written in [true, false] {
        assert_eq!(
            google
                .record_paused(
                    GOOGLE_ACTOR,
                    &france(),
                    "11",
                    "The shop was asked to be deleted."
                )
                .await
                .unwrap(),
            written
        );
    }
    let campaign = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert!(campaign.is_held_paused());
    assert_eq!(campaign.live_at, None);
    assert_eq!(campaign.settles_at(), None);
    assert_eq!(campaign.pause_error, None);
    assert_eq!(
        campaign.paused.as_ref().map(|(_, why)| why.as_str()),
        Some("The shop was asked to be deleted.")
    );
    // Held paused: a later failure says nothing new.
    assert!(
        !google
            .record_pause_failure(GOOGLE_ACTOR, &france(), "11", "Late.")
            .await
            .unwrap()
    );

    // The shop was taken back: a member sets it running again.
    google.request_live(ALICE, &france()).await.unwrap();
    let campaign = google
        .load_campaign_by_id(&france())
        .await
        .unwrap()
        .unwrap();
    assert!(!campaign.is_held_paused());
    assert_eq!(campaign.paused, None);
    assert!(
        google
            .record_live(GOOGLE_ACTOR, &france(), "11", u64::MAX)
            .await
            .unwrap()
    );
}

/// The settings of a Shopping campaign for `country`.
fn in_country(campaign_id: &str, country: &str, start: &str) -> CreatedCampaign {
    let mut created = created(campaign_id, start);
    for (field, value) in &mut created.settings {
        if field == CAMPAIGN_COUNTRY || field == CAMPAIGN_FEED_LABEL {
            *value = country.to_owned();
        }
    }
    created
}

/// Writes the campaign a shop was given before each country had its own:
/// one for all its `countries`, on the stream of the shop and the kind.
async fn first_campaign(google: &Google, countries: &str) -> String {
    let id = campaign_stream_id(SHOP, CAMPAIGN_SHOPPING);
    let settings = [
        (CAMPAIGN_NAME, "Shopping · Acme"),
        (CAMPAIGN_DAILY_BUDGET, "10.00"),
        (CAMPAIGN_BID, "0.30"),
        (CAMPAIGN_COUNTRIES, countries),
        (CAMPAIGN_PHONE, "-55"),
        (CAMPAIGN_TABLET, ""),
        (CAMPAIGN_START, START_LIVE),
        (CAMPAIGN_AD_GROUPS, "01CAT Arbres à chat"),
    ];
    let mut write = evento::append(&id);
    write.original_version(0);
    write.event(&CampaignCreated {
        tenant_id: SHOP.to_owned(),
        customer_id: ACCOUNT.to_owned(),
        kind: CAMPAIGN_SHOPPING.to_owned(),
        campaign_id: "5".to_owned(),
        name: "Shopping · Acme".to_owned(),
        settings: settings
            .into_iter()
            .map(|(field, value)| CampaignSetting {
                field: field.to_owned(),
                value: value.to_owned(),
            })
            .collect(),
        ad_groups: vec![CampaignAdGroup {
            ad_group_id: "20".into(),
            category_id: "01CAT".into(),
            name: "Arbres à chat".into(),
        }],
        live: true,
        proposal_id: "proposal-0".to_owned(),
        created_by: ALICE.to_owned(),
    });
    write.commit(&google.0).await.unwrap();
    id
}

#[tokio::test]
async fn each_country_has_a_campaign_of_its_own() {
    let google = command().await;
    google
        .record_campaign(ALICE, SHOP, in_country("11", "FR", START_LIVE))
        .await
        .unwrap();
    google
        .record_campaign(ALICE, SHOP, in_country("12", "DE", START_PAUSED))
        .await
        .unwrap();
    let load = async |country: &str| {
        google
            .load_campaign(SHOP, CAMPAIGN_SHOPPING, country, "FR")
            .await
            .unwrap()
    };
    let (france, germany) = (load("FR").await.unwrap(), load("DE").await.unwrap());
    assert_eq!(france.campaign_id, "11");
    assert_eq!(germany.campaign_id, "12");
    assert_ne!(france.id, germany.id);
    assert_eq!(germany.setting(CAMPAIGN_FEED_LABEL), "DE");
    assert!(load("BE").await.is_none());

    // Germany's is paused or set running alone.
    assert!(france.live_at.is_some());
    assert_eq!(germany.live_at, None);
    google.request_live(ALICE, &germany.id).await.unwrap();
    assert!(load("DE").await.unwrap().live_requested);
    assert!(!load("FR").await.unwrap().live_requested);

    // Both are found again, whatever the shop sells in now.
    let mut found: Vec<String> = google
        .load_campaigns(SHOP)
        .await
        .unwrap()
        .into_iter()
        .map(|campaign| campaign.campaign_id)
        .collect();
    found.sort();
    assert_eq!(found, vec!["11", "12"]);
    assert!(
        google
            .load_campaigns("another-shop")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_running_campaign_is_asked_to_pause_then_is_paused_or_says_why_not() {
    let google = command().await;
    google
        .record_campaign(ALICE, SHOP, created("11", START_PAUSED))
        .await
        .unwrap();
    let load = async || {
        google
            .load_campaign_by_id(&france())
            .await
            .unwrap()
            .unwrap()
    };
    // One that does not run has nothing to pause.
    assert!(matches!(
        google.request_pause(ALICE, &france()).await,
        Err(GoogleError::CampaignNotLive)
    ));
    google
        .record_live(ALICE, &france(), "11", u64::MAX)
        .await
        .unwrap();
    google.request_pause(ALICE, &france()).await.unwrap();
    let asked = load().await;
    assert!(asked.pause_requested);
    assert_eq!(asked.pause_requested_by, ALICE);
    // Asked twice: once.
    google.request_pause(ALICE, &france()).await.unwrap();
    assert_eq!(load().await.aggregate_version, asked.aggregate_version);

    google
        .record_pause_failure(GOOGLE_ACTOR, &france(), "11", "No answer.")
        .await
        .unwrap();
    let failed = load().await;
    assert!(!failed.pause_requested);
    assert!(failed.live_at.is_some());
    assert_eq!(failed.pause_error.as_deref(), Some("No answer."));

    google.request_pause(ALICE, &france()).await.unwrap();
    assert_eq!(load().await.pause_error, None);
    google
        .record_paused(ALICE, &france(), "11", "Paused from the campaigns page.")
        .await
        .unwrap();
    let paused = load().await;
    assert!(!paused.pause_requested);
    assert!(paused.is_held_paused());
    assert_eq!(paused.live_at, None);
}

/// A shop's first campaign was made for all its countries at once: it
/// keeps its stream and its history, and stands as its home country's.
#[tokio::test]
async fn the_campaign_made_for_every_country_stands_as_the_home_countrys() {
    let google = command().await;
    let id = first_campaign(&google, "BE, FR, DE").await;
    let first = google.load_campaign_by_id(&id).await.unwrap().unwrap();
    assert_eq!(first.country(), "");
    assert_eq!(first.countries(), vec!["BE", "FR", "DE"]);
    assert_eq!(first.stands_for("FR"), "FR");
    // A shop whose home it does not show in: the first country it names.
    assert_eq!(first.stands_for("IT"), "BE");

    let load = async |country: &str| {
        google
            .load_campaign(SHOP, CAMPAIGN_SHOPPING, country, "FR")
            .await
            .unwrap()
    };
    // It is France's, with what it did so far, and nobody else's.
    let france = load("FR").await.unwrap();
    assert_eq!(france.id, id);
    assert_eq!(france.campaign_id, "5");
    assert_eq!(france.live_at, Some(france.created_at));
    assert!(load("DE").await.is_none());
    assert_eq!(google.load_campaigns(SHOP).await.unwrap().len(), 1);

    // What is recorded on it is recorded on its own stream.
    assert!(
        google
            .record_bid(ALICE, &france.id, "20", "0.34", "p1")
            .await
            .unwrap()
    );

    // Germany gets its own: the first is asked to stop showing there.
    google
        .record_campaign(ALICE, SHOP, in_country("12", "DE", START_PAUSED))
        .await
        .unwrap();
    assert_eq!(load("DE").await.unwrap().campaign_id, "12");
    assert_eq!(load("FR").await.unwrap().campaign_id, "5");
    for written in [true, false] {
        assert_eq!(
            google.request_leave(ALICE, &id, "DE").await.unwrap(),
            written
        );
    }
    let leaving = google.load_campaign_by_id(&id).await.unwrap().unwrap();
    assert!(leaving.is_leaving("DE"));
    assert_eq!(leaving.countries(), vec!["BE", "FR", "DE"]);

    // Google Ads did not take it: it still shows there, and says why.
    assert!(
        google
            .record_leave_failure(GOOGLE_ACTOR, &id, "DE", " No answer. ")
            .await
            .unwrap()
    );
    let failed = google.load_campaign_by_id(&id).await.unwrap().unwrap();
    assert!(!failed.is_leaving("DE"));
    assert_eq!(
        failed.leave_errors,
        vec![("DE".to_owned(), "No answer.".to_owned())]
    );
    // Nobody asks any more: nothing to answer.
    assert!(!google.record_left(ALICE, &id, "DE").await.unwrap());

    assert!(google.request_leave(ALICE, &id, "DE").await.unwrap());
    assert!(google.record_left(ALICE, &id, "DE").await.unwrap());
    let left = google.load_campaign_by_id(&id).await.unwrap().unwrap();
    assert!(left.has_left("DE"));
    assert!(left.leave_errors.is_empty());
    assert_eq!(left.countries(), vec!["BE", "FR"]);
    assert_eq!(left.bid_of("20"), "0.34");
    assert_eq!(left.stands_for("FR"), "FR");
    // Left once.
    assert!(!google.request_leave(ALICE, &id, "DE").await.unwrap());
}

#[tokio::test]
async fn a_campaign_leaves_only_a_country_it_shows_in_and_never_its_last() {
    let google = command().await;
    let id = first_campaign(&google, "FR, DE").await;
    for country in ["IT", "Mars"] {
        assert!(matches!(
            google.request_leave(ALICE, &id, country).await,
            Err(GoogleError::InvalidLeft)
        ));
    }
    assert!(google.request_leave(ALICE, &id, "DE").await.unwrap());
    assert!(google.record_left(ALICE, &id, "DE").await.unwrap());
    assert!(matches!(
        google.request_leave(ALICE, &id, "FR").await,
        Err(GoogleError::InvalidLeft)
    ));
    // A country's own campaign shows in that country and stays there.
    google
        .record_campaign(ALICE, SHOP, in_country("12", "DE", START_PAUSED))
        .await
        .unwrap();
    assert!(matches!(
        google
            .request_leave(
                ALICE,
                &country_campaign_id(SHOP, CAMPAIGN_SHOPPING, "DE"),
                "DE"
            )
            .await,
        Err(GoogleError::InvalidLeft)
    ));
}
