use std::sync::{Arc, Mutex};

use evento::Evento;
use serde_json::Value;
use timada_google::aggregator::CampaignAdGroup;
use timada_google::{
    AdsAccount, CAMPAIGN_AD_GROUPS, CAMPAIGN_BID, CAMPAIGN_COUNTRY, CAMPAIGN_DAILY_BUDGET,
    CAMPAIGN_FEED_LABEL, CAMPAIGN_NAME, CAMPAIGN_PHONE, CAMPAIGN_SHOPPING, CAMPAIGN_START,
    CAMPAIGN_TABLET, CreatedCampaign, START_LIVE,
};
use timada_tenancy::{CreateTenant, DELETION_DELAY_SECS, DeletionOutcome};

use super::*;
use crate::auth::now;
use crate::google::tests::{Request, StandIn, connected, token_answer};

const ACCOUNT: &str = "1234567890";
const ALICE: &str = "user-alice";

/// What the stand-in's Google was asked and how it answers.
#[derive(Default)]
struct Held {
    /// The campaigns' statuses it was asked to set: number, status.
    statuses: Vec<(String, String)>,
    /// The bodies sent to the address that withdraws a grant.
    revocations: Vec<String>,
    /// What that address answers, in place of taking it.
    revocation_answer: Option<(u16, String)>,
    /// What Google Ads answers a change with, in place of taking it.
    mutate_answer: Option<(u16, String)>,
}

fn answer(held: &Mutex<Held>, request: &Request) -> (u16, String) {
    let mut held = held.lock().unwrap();
    if request.line.starts_with("POST /token") {
        return token_answer("access-1");
    }
    if request.line.starts_with("POST /revoke") {
        held.revocations.push(request.body.clone());
        return held
            .revocation_answer
            .clone()
            .unwrap_or((200, "{}".to_owned()));
    }
    assert_eq!(
        request.line,
        format!("POST /ads/v26/customers/{ACCOUNT}/googleAds:mutate HTTP/1.1")
    );
    if let Some(refusal) = held.mutate_answer.clone() {
        return refusal;
    }
    let body: Value = serde_json::from_str(&request.body).unwrap();
    for operation in body["mutateOperations"].as_array().unwrap() {
        let update = &operation["campaignOperation"]["update"];
        let number = update["resourceName"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        held.statuses.push((
            number.to_owned(),
            update["status"].as_str().unwrap().to_owned(),
        ));
    }
    (200, r#"{"mutateOperationResponses":[{}]}"#.to_owned())
}

struct Rig {
    turso: evento::Turso,
    store: Evento,
    db: Db,
    held: Arc<Mutex<Held>>,
    google: Google,
    _stand_in: StandIn,
}

impl Rig {
    async fn new() -> Self {
        let turso = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&turso).await.unwrap();
        let held = Arc::new(Mutex::new(Held::default()));
        let stand_in = StandIn::start({
            let held = held.clone();
            move |request| answer(&held, request)
        })
        .await;
        Self {
            store: Evento::new(turso.clone()),
            db: Db::from(turso.clone()),
            turso,
            held,
            google: stand_in.google(),
            _stand_in: stand_in,
        }
    }

    fn tenancy(&self) -> timada_tenancy::Command<Evento> {
        timada_tenancy::Command(self.store.clone())
    }

    fn connections(&self) -> Connections<Evento> {
        Connections(self.store.clone())
    }

    /// A shop of Alice's called `name`, connected to Alice's Google account
    /// under the grant `refresh_token`, its Google Ads account chosen.
    async fn shop(&self, name: &str, refresh_token: &str) -> String {
        let shop = self
            .tenancy()
            .create_tenant(CreateTenant {
                name: name.to_owned(),
                owner_user_id: ALICE.to_owned(),
            })
            .await
            .unwrap()
            .id;
        connected(&self.turso, &self.google, &shop, refresh_token).await;
        self.connections()
            .choose_ads_account(
                ALICE,
                &shop,
                AdsAccount {
                    customer_id: ACCOUNT.to_owned(),
                    login_customer_id: None,
                    name: name.to_owned(),
                    currency: "EUR".to_owned(),
                    time_zone: "Europe/Paris".to_owned(),
                },
            )
            .await
            .unwrap();
        shop
    }

    /// A Shopping campaign of the shop, running, number `campaign_id` at
    /// Google Ads.
    async fn campaign(&self, shop: &str, campaign_id: &str) {
        let settings = [
            (CAMPAIGN_NAME, "Shopping · Acme"),
            (CAMPAIGN_DAILY_BUDGET, "10"),
            (CAMPAIGN_BID, "0.30"),
            (CAMPAIGN_COUNTRY, "FR"),
            (CAMPAIGN_FEED_LABEL, "FR"),
            (CAMPAIGN_PHONE, ""),
            (CAMPAIGN_TABLET, ""),
            (CAMPAIGN_START, START_LIVE),
            (CAMPAIGN_AD_GROUPS, "01CAT Arbres à chat"),
        ]
        .into_iter()
        .map(|(field, value)| (field.to_owned(), value.to_owned()))
        .collect();
        self.connections()
            .record_campaign(
                ALICE,
                shop,
                CreatedCampaign {
                    kind: CAMPAIGN_SHOPPING.to_owned(),
                    customer_id: ACCOUNT.to_owned(),
                    campaign_id: campaign_id.to_owned(),
                    settings,
                    ad_groups: vec![CampaignAdGroup {
                        ad_group_id: "21".into(),
                        category_id: "01CAT".into(),
                        name: "Arbres à chat".into(),
                    }],
                    proposal_id: "proposal-1".to_owned(),
                    final_url: String::new(),
                },
            )
            .await
            .unwrap();
    }

    /// The read model that says who holds which account, then the saga.
    async fn pass(&self) {
        timada_google::read_model_subscription::<Evento>(self.db.clone())
            .run_once(&self.store)
            .await
            .unwrap();
        subscription::<Evento>(self.store.clone(), self.db.clone(), self.google.clone())
            .run_once(&self.store)
            .await
            .unwrap();
    }

    async fn delete_at_once(&self, shop: &str, name: &str) {
        let outcome = self
            .tenancy()
            .request_tenant_deletion(ALICE, shop, name, true, now())
            .await
            .unwrap();
        assert_eq!(outcome, DeletionOutcome::Deleted);
    }

    /// What the saga gave up on, as the cluster page lists it.
    async fn given_up(&self) -> Vec<String> {
        let (_, letters) = crate::saga_fault::dead_letters(&self.store, &self.db, 50)
            .await
            .unwrap();
        letters.into_iter().map(|letter| letter.error).collect()
    }

    fn revocations(&self) -> Vec<String> {
        self.held.lock().unwrap().revocations.clone()
    }
}

/// Asked to be deleted, the shop's campaign is paused and its grant is
/// left alone; deleted thirty days later, the grant is withdrawn.
#[tokio::test]
async fn campaigns_pause_at_the_request_and_the_grant_goes_at_the_deletion() {
    let rig = Rig::new().await;
    let shop = rig.shop("Acme", "refresh-1").await;
    rig.campaign(&shop, "501").await;

    let asked = rig
        .tenancy()
        .request_tenant_deletion(ALICE, &shop, "Acme", false, now())
        .await
        .unwrap();
    assert!(matches!(asked, DeletionOutcome::Asked { .. }));
    rig.pass().await;

    assert_eq!(
        rig.held.lock().unwrap().statuses,
        [("501".to_owned(), "PAUSED".to_owned())]
    );
    let campaign = rig
        .connections()
        .load_campaign(&shop, CAMPAIGN_SHOPPING, "FR", "FR")
        .await
        .unwrap()
        .unwrap();
    assert!(campaign.is_held_paused());
    assert_eq!(
        paused_campaigns(&rig.store, &shop).await.unwrap(),
        [PausedCampaign {
            label: "Shopping campaign",
            name: "Shopping · Acme".to_owned(),
            error: None,
        }]
    );
    // The shop may be taken back: its connection is as it was.
    assert!(rig.revocations().is_empty());
    let connection = rig
        .connections()
        .load_connection(&shop)
        .await
        .unwrap()
        .unwrap();
    assert!(connection.connected);

    let deleted = rig
        .tenancy()
        .delete_tenant_when_due(&shop, "job", now() + DELETION_DELAY_SECS)
        .await
        .unwrap();
    assert!(deleted);
    rig.pass().await;

    // Held paused: Google Ads is not asked again.
    assert_eq!(rig.held.lock().unwrap().statuses.len(), 1);
    assert_eq!(rig.revocations(), ["token=refresh-1"]);
    let connection = rig
        .connections()
        .load_connection(&shop)
        .await
        .unwrap()
        .unwrap();
    assert!(connection.withdrawn);
    assert!(!connection.connected);
    assert!(connection.refresh_token_sealed.is_empty());
    assert!(rig.given_up().await.is_empty());

    // The event seen again (another node, a replay) asks nothing more.
    subscription::<Evento>(rig.store.clone(), rig.db.clone(), rig.google.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    assert_eq!(rig.revocations().len(), 1);
}

/// Google withdraws an account's yes whole: while another shop holds a
/// grant of the same account, a deleted shop's is forgotten and left.
#[tokio::test]
async fn a_grant_another_shop_shares_is_left_at_google() {
    let rig = Rig::new().await;
    let gone = rig.shop("Gone", "refresh-1").await;
    let kept = rig.shop("Kept", "refresh-2").await;

    rig.delete_at_once(&gone, "Gone").await;
    rig.pass().await;

    assert!(rig.revocations().is_empty());
    let connection = rig
        .connections()
        .load_connection(&gone)
        .await
        .unwrap()
        .unwrap();
    assert!(!connection.connected && !connection.withdrawn);
    assert!(connection.refresh_token_sealed.is_empty());
    assert!(
        connection
            .withdrawal_left
            .as_deref()
            .is_some_and(|why| why.contains("Another shop")),
        "{:?}",
        connection.withdrawal_left
    );
    // Chosen, not failed: nothing to report.
    assert!(rig.given_up().await.is_empty());
    let other = rig
        .connections()
        .load_connection(&kept)
        .await
        .unwrap()
        .unwrap();
    assert!(other.connected);

    // The last shop holding the account takes the grant with it.
    rig.delete_at_once(&kept, "Kept").await;
    rig.pass().await;
    assert_eq!(rig.revocations(), ["token=refresh-2"]);
    let other = rig
        .connections()
        .load_connection(&kept)
        .await
        .unwrap()
        .unwrap();
    assert!(other.withdrawn);
}

/// A grant Google no longer knows (the account withdrew it itself) is
/// withdrawn all the same.
#[tokio::test]
async fn a_grant_google_no_longer_knows_counts_as_withdrawn() {
    let rig = Rig::new().await;
    let shop = rig.shop("Acme", "refresh-1").await;
    rig.held.lock().unwrap().revocation_answer =
        Some((400, r#"{"error":"invalid_token"}"#.to_owned()));

    rig.delete_at_once(&shop, "Acme").await;
    rig.pass().await;

    let connection = rig
        .connections()
        .load_connection(&shop)
        .await
        .unwrap()
        .unwrap();
    assert!(connection.withdrawn);
    assert!(rig.given_up().await.is_empty());
}

/// What Google refuses does not hold the deletion: it is written on the
/// streams, and reported once as an event given up on.
#[tokio::test]
async fn what_google_refuses_is_recorded_and_given_up() {
    let rig = Rig::new().await;
    let shop = rig.shop("Acme", "refresh-1").await;
    rig.campaign(&shop, "501").await;
    {
        let mut held = rig.held.lock().unwrap();
        held.mutate_answer = Some((
            403,
            r#"{"error":{"message":"The caller does not have permission"}}"#.to_owned(),
        ));
        held.revocation_answer = Some((
            400,
            r#"{"error":"invalid_request","error_description":"Bad Request"}"#.to_owned(),
        ));
    }

    rig.delete_at_once(&shop, "Acme").await;
    rig.pass().await;

    assert!(rig.tenancy().load_tenant(&shop).await.unwrap().is_none());
    let campaign = rig
        .connections()
        .load_campaign(&shop, CAMPAIGN_SHOPPING, "FR", "FR")
        .await
        .unwrap()
        .unwrap();
    assert!(!campaign.is_held_paused());
    assert!(
        campaign
            .pause_error
            .as_deref()
            .is_some_and(|why| why.contains("does not have permission")),
        "{:?}",
        campaign.pause_error
    );
    let connection = rig
        .connections()
        .load_connection(&shop)
        .await
        .unwrap()
        .unwrap();
    assert!(!connection.connected && !connection.withdrawn);
    assert!(connection.refresh_token_sealed.is_empty());
    assert!(
        connection
            .withdrawal_left
            .as_deref()
            .is_some_and(|why| why.contains("Bad Request")),
        "{:?}",
        connection.withdrawal_left
    );
    // Both events of a shop deleted at once met the campaign: one letter
    // says it all, from the deletion.
    let given_up = rig.given_up().await;
    assert_eq!(given_up.len(), 1, "{given_up:#?}");
    assert!(given_up[0].contains("was not withdrawn"), "{given_up:#?}");

    // Seen again, nothing is asked or reported twice.
    let asked = rig.revocations().len();
    subscription::<Evento>(rig.store.clone(), rig.db.clone(), rig.google.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    assert_eq!(rig.revocations().len(), asked);
    assert_eq!(rig.given_up().await.len(), 1);
}

/// A `Deleted` forged in a shop's own tenant, under another shop's id, is
/// never read.
#[tokio::test]
async fn a_deletion_forged_in_a_shops_tenant_withdraws_nothing() {
    let rig = Rig::new().await;
    let shop = rig.shop("Acme", "refresh-1").await;
    evento::append(&shop)
        .event(&Deleted {
            deleted_by: "mallory".to_owned(),
        })
        .tenant("zeta")
        .commit(&rig.store)
        .await
        .unwrap();
    rig.pass().await;
    assert!(rig.revocations().is_empty());
    let connection = rig
        .connections()
        .load_connection(&shop)
        .await
        .unwrap()
        .unwrap();
    assert!(connection.connected);
}
