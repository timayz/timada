use std::sync::{Arc, Mutex};

use evento::Evento;
use serde_json::{Value, json};
use timada_google::{
    CAMPAIGN_AD_GROUPS, CAMPAIGN_BID, CAMPAIGN_COUNTRIES, CAMPAIGN_COUNTRY, CAMPAIGN_DAILY_BUDGET,
    CAMPAIGN_FEED_LABEL, CAMPAIGN_LANGUAGE, CAMPAIGN_NAME, CAMPAIGN_PHONE, CAMPAIGN_START,
    CAMPAIGN_TABLET, GoogleError, MerchantAccount, START_LIVE, campaign_stream_id,
};
use timada_proposals::{KIND_ADS_CAMPAIGN, ProposalStatus};
use timada_tenancy::CreateTenant;

use super::*;
use crate::auth::now;
use crate::google::tests::{Request, StandIn, connected, token_answer};
use crate::proposals::apply::settle;
use crate::proposals::{Draft, Proposals, Refusal, approve, prepare};

const ACCOUNT: &str = "1234567890";
const ALICE: &str = "user-alice";
const BOB: &str = "user-bob";

/// A campaign of the stand-in's account: name, number, running, ad groups
/// (number, name).
type HeldCampaign = (String, String, bool, Vec<(String, String)>);

/// What the stand-in's Google Ads holds and how it answers.
#[derive(Default)]
struct Held {
    campaigns: Vec<HeldCampaign>,
    /// The batches of operations it was sent.
    mutations: Vec<Vec<Value>>,
    /// What the next batches are answered with, in place of taking them.
    refusals: Vec<(u16, String)>,
    /// Where each campaign shows, by its number: the place's name at
    /// Google Ads (`geoTargetConstants/2250`).
    places: Vec<(String, String)>,
    /// The ads that lead somewhere: the campaign's number, the ad's name
    /// at Google Ads, and where it leads.
    ads: Vec<(String, String, String)>,
}

fn answer(held: &Mutex<Held>, request: &Request) -> (u16, String) {
    let mut held = held.lock().unwrap();
    if request.line.starts_with("POST /token") {
        return token_answer("access-1");
    }
    assert_eq!(request.authorization, "Bearer access-1");
    let body: Value = serde_json::from_str(&request.body).unwrap();
    if request.line.contains("googleAds:searchStream") {
        let query = body["query"].as_str().unwrap();
        if query.contains("FROM campaign_criterion") {
            assert!(
                query.contains("campaign_criterion.type IN ('LOCATION')"),
                "{query}"
            );
            let results: Vec<Value> = held
                .places
                .iter()
                .filter(|(campaign, _)| query.contains(&format!("campaigns/{campaign}'")))
                .map(|(campaign, place)| {
                    json!({"campaignCriterion": {
                        "resourceName": format!(
                            "customers/{ACCOUNT}/campaignCriteria/{campaign}~{}",
                            place.trim_start_matches("geoTargetConstants/")
                        ),
                        "location": {"geoTargetConstant": place},
                        "negative": false,
                    }})
                })
                .collect();
            return (200, json!([{ "results": results }]).to_string());
        }
        if query.contains("FROM ad_group_ad") {
            assert!(query.contains("ad_group_ad.status != 'REMOVED'"), "{query}");
            assert!(query.contains("ad_group.status != 'REMOVED'"), "{query}");
            let results: Vec<Value> = held
                .ads
                .iter()
                .filter(|(campaign, ..)| query.contains(&format!("campaign.id = {campaign} ")))
                .map(|(_, ad, leads)| {
                    json!({"adGroupAd": {"ad": {"resourceName": ad, "finalUrls": [leads]}}})
                })
                .collect();
            return (200, json!([{ "results": results }]).to_string());
        }
        assert!(
            query.contains("FROM ad_group WHERE campaign.name = '"),
            "{query}"
        );
        let results: Vec<Value> = held
            .campaigns
            .iter()
            .filter(|(name, ..)| query.contains(&format!("campaign.name = '{name}'")))
            .flat_map(|(_, id, running, groups)| {
                groups.iter().map(move |(group_id, group)| {
                    json!({
                        "campaign": {"id": id, "status": if *running { "ENABLED" } else { "PAUSED" }},
                        "adGroup": {"id": group_id, "name": group},
                    })
                })
            })
            .collect();
        return (200, json!([{ "results": results }]).to_string());
    }
    assert_eq!(
        request.line,
        format!("POST /ads/v26/customers/{ACCOUNT}/googleAds:mutate HTTP/1.1")
    );
    if !held.refusals.is_empty() {
        return held.refusals.remove(0);
    }
    let operations = body["mutateOperations"].as_array().unwrap().clone();
    // A name is one campaign's: a second of the same is refused whole.
    let taken = operations.iter().any(|operation| {
        operation["campaignOperation"]["create"]["name"]
            .as_str()
            .is_some_and(|name| held.campaigns.iter().any(|(held, ..)| held == name))
    });
    if taken {
        return (
            400,
            json!({"error": {
                "code": 400,
                "message": "Request contains an invalid argument.",
                "status": "INVALID_ARGUMENT",
                "details": [{"errors": [{
                    "errorCode": {"campaignError": "DUPLICATE_CAMPAIGN_NAME"},
                    "message": "The name is already assigned to another active or paused campaign.",
                }]}],
            }})
            .to_string(),
        );
    }
    let mut answers = Vec::new();
    let mut groups = Vec::new();
    let number = format!("{}", 501 + held.campaigns.len());
    let mut created = None;
    let mut places = Vec::new();
    let mut leads = Vec::new();
    for operation in &operations {
        if let Some(update) = operation["adOperation"].get("update") {
            assert_eq!(operation["adOperation"]["updateMask"], "final_urls");
            let name = update["resourceName"].as_str().unwrap();
            for ad in &mut held.ads {
                if ad.1 == name {
                    ad.2 = update["finalUrls"][0].as_str().unwrap().to_owned();
                }
            }
            answers.push(json!({"adResult": {"resourceName": name}}));
            continue;
        }
        if let Some(url) = operation["adGroupAdOperation"]["create"]["ad"]["finalUrls"][0].as_str()
        {
            leads.push(url.to_owned());
        }
        if let Some(removed) = operation["campaignCriterionOperation"]["remove"].as_str() {
            let (campaign, place) = removed
                .rsplit('/')
                .next()
                .and_then(|name| name.split_once('~'))
                .unwrap();
            let place = format!("geoTargetConstants/{place}");
            held.places
                .retain(|held| *held != (campaign.to_owned(), place.clone()));
            answers.push(json!({"campaignCriterionResult": {"resourceName": removed}}));
            continue;
        }
        if let Some(place) =
            operation["campaignCriterionOperation"]["create"]["location"]["geoTargetConstant"]
                .as_str()
        {
            places.push(place.to_owned());
        }
        if let Some(update) = operation["campaignOperation"].get("update") {
            let name = update["resourceName"].as_str().unwrap();
            for campaign in &mut held.campaigns {
                if name.ends_with(&format!("/campaigns/{}", campaign.1)) {
                    campaign.2 = update["status"] == "ENABLED";
                }
            }
            answers.push(json!({"campaignResult": {"resourceName": name}}));
        } else if let Some(campaign) = operation["campaignOperation"].get("create") {
            created = Some((
                campaign["name"].as_str().unwrap().to_owned(),
                campaign["status"] == "ENABLED",
            ));
            answers.push(json!({"campaignResult": {
                "resourceName": format!("customers/{ACCOUNT}/campaigns/{number}"),
            }}));
        } else if let Some(group) = operation["adGroupOperation"].get("create") {
            let id = format!("{}", 601 + groups.len());
            answers.push(json!({"adGroupResult": {
                "resourceName": format!("customers/{ACCOUNT}/adGroups/{id}"),
            }}));
            groups.push((id, group["name"].as_str().unwrap().to_owned()));
        } else if operation.get("campaignBudgetOperation").is_some() {
            answers.push(json!({"campaignBudgetResult": {
                "resourceName": format!("customers/{ACCOUNT}/campaignBudgets/401"),
            }}));
        } else {
            answers.push(json!({}));
        }
    }
    if let Some((name, running)) = created {
        for place in places {
            held.places.push((number.clone(), place));
        }
        for url in leads {
            let ad = format!("customers/{ACCOUNT}/ads/{}", 9001 + held.ads.len());
            held.ads.push((number.clone(), ad, url));
        }
        held.campaigns.push((name, number, running, groups));
    }
    held.mutations.push(operations);
    (
        200,
        json!({ "mutateOperationResponses": answers }).to_string(),
    )
}

struct Rig {
    store: Evento,
    shop: String,
    held: Arc<Mutex<Held>>,
    stand_in: StandIn,
    google: Google,
}

impl Rig {
    /// A shop of Alice's connected to Google, its Google Ads and Merchant
    /// Center accounts chosen, its feed's label for campaigns set.
    async fn new() -> Self {
        let turso = evento::Turso::in_memory_concurrent().await.unwrap();
        let store = Evento::new(turso.clone());
        let shop = timada_tenancy::Command(store.clone())
            .create_tenant(CreateTenant {
                name: "Acme".to_owned(),
                owner_user_id: ALICE.to_owned(),
            })
            .await
            .unwrap()
            .id;
        let held = Arc::new(Mutex::new(Held::default()));
        let stand_in = StandIn::start({
            let held = held.clone();
            move |request| answer(&held, request)
        })
        .await;
        let google = stand_in.google();
        connected(&turso, &google, &shop, "refresh-1").await;
        let connections = connections(store.clone());
        connections
            .choose_ads_account(
                ALICE,
                &shop,
                AdsAccount {
                    customer_id: ACCOUNT.to_owned(),
                    login_customer_id: None,
                    name: "Acme".to_owned(),
                    currency: "EUR".to_owned(),
                    time_zone: "Europe/Paris".to_owned(),
                },
            )
            .await
            .unwrap();
        connections
            .choose_merchant_account(
                ALICE,
                &shop,
                MerchantAccount {
                    account_id: "5550001".to_owned(),
                    name: "Acme".to_owned(),
                },
            )
            .await
            .unwrap();
        timada_catalog::Command::new(store.clone(), &shop)
            .set_feed_ads_label(ALICE, Some(2))
            .await
            .unwrap();
        Self {
            store,
            shop,
            held,
            stand_in,
            google,
        }
    }

    fn shopping(start: &str) -> Draft {
        Self::shopping_in("FR", start)
    }

    /// The Shopping campaign of `country`, as its page prepares it.
    fn shopping_in(country: &str, start: &str) -> Draft {
        let name = match country {
            "FR" => "Shopping · Acme".to_owned(),
            country => format!("Shopping · Acme · {country}"),
        };
        Draft {
            kind: KIND_ADS_CAMPAIGN.to_owned(),
            subject_id: campaign_subject(CAMPAIGN_SHOPPING, country),
            values: [
                (CAMPAIGN_NAME, name.as_str()),
                (CAMPAIGN_DAILY_BUDGET, "10"),
                (CAMPAIGN_BID, "0.30"),
                (CAMPAIGN_COUNTRY, country),
                (CAMPAIGN_FEED_LABEL, country),
                (CAMPAIGN_PHONE, "-55"),
                (CAMPAIGN_TABLET, "-40"),
                (CAMPAIGN_START, start),
                (CAMPAIGN_AD_GROUPS, "01CAT Arbres à chat\n01TOY Jouets"),
            ]
            .into_iter()
            .map(|(field, value)| (field.to_owned(), value.to_owned()))
            .collect(),
            reason: "The shop's first campaign.".to_owned(),
            source: SOURCE.to_owned(),
            valid_until: None,
            ..Draft::default()
        }
    }

    /// Bob prepares, Alice approves with what she changed; the proposal.
    async fn approved(&self, draft: Draft, edits: &[(&str, &str)]) -> String {
        let id = prepare(&self.store, &self.shop, BOB, draft, now())
            .await
            .unwrap();
        let waiting = self.proposal(&id).await;
        let edits = edits
            .iter()
            .map(|(field, after)| ((*field).to_owned(), (*after).to_owned()))
            .collect();
        approve(&self.store, &self.shop, ALICE, &waiting, edits, now())
            .await
            .unwrap();
        id
    }

    async fn proposal(&self, id: &str) -> ProposalState {
        Proposals::new(self.store.clone(), &self.shop)
            .load_proposal(id)
            .await
            .unwrap()
            .unwrap()
    }

    async fn settle(&self, id: &str) {
        settle(&self.store, &self.google, &self.shop, id)
            .await
            .unwrap();
    }

    /// The approval as the node `node` of several hears it.
    async fn settle_as(&self, node: &str, id: &str) {
        crate::proposals::apply::settle_as(
            &self.store,
            &self.google,
            (None, None),
            node,
            &self.shop,
            id,
        )
        .await
        .unwrap();
    }

    /// The campaigns the stand-in's Google Ads holds, each as a line.
    fn at_google(&self) -> Vec<String> {
        self.held
            .lock()
            .unwrap()
            .campaigns
            .iter()
            .map(|(name, id, running, _)| format!("{name}, number {id}, running: {running}"))
            .collect()
    }

    async fn campaign(&self, kind: &str) -> Option<CampaignState> {
        self.campaign_in(kind, "FR").await
    }

    async fn campaign_in(&self, kind: &str, country: &str) -> Option<CampaignState> {
        held(&self.store, &self.shop, kind, country).await.unwrap()
    }

    fn mutations(&self) -> Vec<Vec<Value>> {
        self.held.lock().unwrap().mutations.clone()
    }
}

/// The operations of a batch that create something of `kind`.
fn creates<'a>(batch: &'a [Value], kind: &str) -> Vec<&'a Value> {
    batch
        .iter()
        .filter_map(|operation| operation[kind].get("create"))
        .collect()
}

#[tokio::test]
async fn an_approved_campaign_is_created_once_as_the_member_left_it() {
    let rig = Rig::new().await;
    // Prepared is not sent: Google Ads hears nothing before the approval.
    let id = prepare(
        &rig.store,
        &rig.shop,
        BOB,
        Rig::shopping(START_PAUSED),
        now(),
    )
    .await
    .unwrap();
    rig.settle(&id).await;
    assert!(rig.stand_in.lines().is_empty());
    let waiting = rig.proposal(&id).await;
    assert_eq!(waiting.subject_name, "Shopping campaign · FR");
    assert_eq!(waiting.changes.len(), 9);
    assert!(
        waiting
            .changes
            .iter()
            .all(|change| change.before.is_empty())
    );

    // Alice raises the bid and leaves the tablets alone.
    approve(
        &rig.store,
        &rig.shop,
        ALICE,
        &waiting,
        vec![
            (CAMPAIGN_BID.to_owned(), "0,35".to_owned()),
            (CAMPAIGN_TABLET.to_owned(), String::new()),
        ],
        now(),
    )
    .await
    .unwrap();
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let campaign = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    assert_eq!(campaign.campaign_id, "501");
    assert_eq!(campaign.customer_id, ACCOUNT);
    assert_eq!(campaign.proposal_id, id);
    assert_eq!(campaign.setting(CAMPAIGN_BID), "0.35");
    assert_eq!(campaign.setting(CAMPAIGN_TABLET), "");
    assert_eq!(campaign.live_at, None);
    assert_eq!(
        campaign
            .ad_groups
            .iter()
            .map(|group| (group.ad_group_id.as_str(), group.category_id.as_str()))
            .collect::<Vec<_>>(),
        vec![("601", "01CAT"), ("602", "01TOY")]
    );

    let mutations = rig.mutations();
    assert_eq!(mutations.len(), 1);
    let batch = &mutations[0];
    let budget = creates(batch, "campaignBudgetOperation")[0];
    assert_eq!(budget["amountMicros"], "10000000");
    assert_eq!(budget["explicitlyShared"], false);
    let created = creates(batch, "campaignOperation")[0];
    assert_eq!(created["name"], "Shopping · Acme");
    assert_eq!(created["advertisingChannelType"], "SHOPPING");
    assert_eq!(created["status"], "PAUSED");
    assert_eq!(created["shoppingSetting"]["merchantId"], "5550001");
    // France's feed, and no other country's.
    assert_eq!(created["shoppingSetting"]["feedLabel"], "FR");
    assert_eq!(
        created["containsEuPoliticalAdvertising"],
        "DOES_NOT_CONTAIN_EU_POLITICAL_ADVERTISING"
    );
    let criteria = creates(batch, "campaignCriterionOperation");
    assert_eq!(
        criteria
            .iter()
            .filter_map(|criterion| criterion["location"]["geoTargetConstant"].as_str())
            .collect::<Vec<_>>(),
        vec!["geoTargetConstants/2250"]
    );
    // No language is told: Google Ads refuses one on some campaigns.
    assert!(
        criteria
            .iter()
            .all(|criterion| criterion.get("language").is_none())
    );
    // Phones at -55 %, and no word of the tablets.
    let devices: Vec<_> = criteria
        .iter()
        .filter(|criterion| criterion.get("device").is_some())
        .collect();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["device"]["type"], "MOBILE");
    assert_eq!(devices[0]["bidModifier"], 0.45);
    let groups = creates(batch, "adGroupOperation");
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["name"], "Arbres à chat");
    assert_eq!(groups[0]["type"], "SHOPPING_PRODUCT_ADS");
    assert_eq!(groups[0]["cpcBidMicros"], "350000");
    assert_eq!(creates(batch, "adGroupAdOperation").len(), 2);
    // A tree an ad group: its root, the category's products, and the rest
    // left out.
    let listed = creates(batch, "adGroupCriterionOperation");
    assert_eq!(listed.len(), 6);
    assert_eq!(listed[0]["listingGroup"]["type"], "SUBDIVISION");
    let shown = &listed[1]["listingGroup"];
    assert_eq!(shown["parentAdGroupCriterion"], listed[0]["resourceName"]);
    assert_eq!(
        shown["caseValue"]["productCustomAttribute"],
        json!({"index": "INDEX2", "value": "01cat"})
    );
    assert_eq!(listed[1]["cpcBidMicros"], "350000");
    assert_eq!(listed[2]["negative"], true);
    assert_eq!(
        listed[2]["listingGroup"]["caseValue"]["productCustomAttribute"],
        json!({"index": "INDEX2"})
    );
    // What one operation creates is named below zero, each its own.
    let mut temporary: Vec<&str> = batch
        .iter()
        .filter_map(|operation| {
            operation
                .as_object()?
                .values()
                .next()?
                .get("create")?
                .get("resourceName")?
                .as_str()
        })
        .collect();
    let named = temporary.len();
    temporary.sort_unstable();
    temporary.dedup();
    assert_eq!(temporary.len(), named);

    // The approval seen again, by this node or another: nothing is asked.
    let asked = rig.stand_in.lines().len();
    rig.settle(&id).await;
    assert_eq!(rig.stand_in.lines().len(), asked);
    assert_eq!(rig.mutations().len(), 1);

    // A campaign is created, never changed.
    let again = prepare(&rig.store, &rig.shop, BOB, Rig::shopping(START_LIVE), now()).await;
    assert!(matches!(
        again,
        Err(Refusal::Google(GoogleError::CampaignExists))
    ));
}

/// A node stopped between Google's answer and the record: the next finds
/// the campaign by its name and records it, without a second.
#[tokio::test]
async fn a_campaign_google_ads_holds_already_is_recorded_not_made_twice() {
    let rig = Rig::new().await;
    rig.held.lock().unwrap().campaigns.push((
        "Shopping · Acme".into(),
        "777".into(),
        false,
        vec![
            ("72".into(), "Jouets".into()),
            ("71".into(), "Arbres à chat".into()),
        ],
    ));
    let id = rig.approved(Rig::shopping(START_PAUSED), &[]).await;
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    assert!(rig.mutations().is_empty());
    let campaign = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    assert_eq!(campaign.campaign_id, "777");
    assert_eq!(campaign.ad_groups[0].ad_group_id, "71");
    assert_eq!(campaign.ad_groups[0].category_id, "01CAT");
    assert_eq!(campaign.ad_groups[1].ad_group_id, "72");
}

#[tokio::test]
async fn someone_elses_campaign_of_that_name_is_left_alone() {
    let rig = Rig::new().await;
    rig.held.lock().unwrap().campaigns.push((
        "Shopping · Acme".into(),
        "777".into(),
        true,
        vec![("71".into(), "All products".into())],
    ));
    let id = rig.approved(Rig::shopping(START_PAUSED), &[]).await;
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed);
    assert!(failed.note.contains("another name"), "{}", failed.note);
    assert!(rig.mutations().is_empty());
    assert!(rig.campaign(CAMPAIGN_SHOPPING).await.is_none());
}

#[tokio::test]
async fn what_google_ads_refuses_is_the_proposals_outcome() {
    let rig = Rig::new().await;
    rig.held.lock().unwrap().refusals.push((
        400,
        r#"{"error":{"code":400,"message":"Request contains an invalid argument.","details":[{"errors":[{"errorCode":{"merchantCenterError":"MERCHANT_ID_CANNOT_BE_ACCESSED"},"message":"Merchant ID is either not found or not linked to the Google Ads customer."}]}]}}"#.into(),
    ));
    let id = rig.approved(Rig::shopping(START_PAUSED), &[]).await;
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed);
    assert_eq!(
        failed.note,
        "Google Ads refused it: Merchant ID is either not found or not linked to the Google Ads customer. (MERCHANT_ID_CANNOT_BE_ACCESSED)"
    );
    assert!(rig.campaign(CAMPAIGN_SHOPPING).await.is_none());

    // Put right at Google, it is prepared and approved again.
    let id = rig.approved(Rig::shopping(START_LIVE), &[]).await;
    // Google stumbles once: asked again a moment later.
    rig.held.lock().unwrap().refusals.push((503, "busy".into()));
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let campaign = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    // Created running: live from the start.
    assert_eq!(campaign.live_at, Some(campaign.created_at));
    assert_eq!(rig.mutations().len(), 1);
}

#[tokio::test]
async fn a_shop_with_no_account_or_no_label_fails_the_approved_campaign() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping(START_PAUSED), &[]).await;
    timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .set_feed_ads_label(ALICE, None)
        .await
        .unwrap();
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed);
    assert_eq!(failed.note, "The feed has no label for campaigns any more.");

    let id = rig.approved(Rig::shopping(START_PAUSED), &[]).await;
    connections(rig.store.clone())
        .disconnect(ALICE, &rig.shop)
        .await
        .unwrap();
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed);
    assert_eq!(
        failed.note,
        "The shop has no Google Ads account to create it in."
    );
    assert!(rig.stand_in.lines().is_empty());
}

#[tokio::test]
async fn a_campaign_on_the_shops_name_is_a_search_campaign_with_one_ad() {
    let rig = Rig::new().await;
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, Some("https://acme.example"))
        .await
        .unwrap();
    let draft = Draft {
        kind: KIND_ADS_CAMPAIGN.to_owned(),
        subject_id: campaign_subject(CAMPAIGN_BRAND, "FR"),
        values: [
            (CAMPAIGN_NAME, "Acme · name"),
            (CAMPAIGN_DAILY_BUDGET, "2"),
            (CAMPAIGN_BID, "0.30"),
            (CAMPAIGN_COUNTRY, "FR"),
            (CAMPAIGN_LANGUAGE, "fr"),
            (CAMPAIGN_START, START_PAUSED),
            (CAMPAIGN_KEYWORDS, "acme\nacme moto"),
            (CAMPAIGN_HEADLINES, "Acme\nOfficial shop\nOrder online"),
            (
                CAMPAIGN_DESCRIPTIONS,
                "Acme: the official shop.\nOrder online, delivered to your door.",
            ),
        ]
        .into_iter()
        .map(|(field, value)| (field.to_owned(), value.to_owned()))
        .collect(),
        reason: "A Search campaign on the shop's own name.".to_owned(),
        source: SOURCE.to_owned(),
        valid_until: None,
        ..Draft::default()
    };
    let id = rig.approved(draft, &[]).await;
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let campaign = rig.campaign(CAMPAIGN_BRAND).await.unwrap();
    assert_eq!(campaign.ad_groups.len(), 1);
    assert_eq!(campaign.ad_groups[0].category_id, "");
    // The Shopping campaign is another stream.
    assert!(rig.campaign(CAMPAIGN_SHOPPING).await.is_none());

    let batch = &rig.mutations()[0];
    let created = creates(batch, "campaignOperation")[0];
    assert_eq!(created["advertisingChannelType"], "SEARCH");
    assert_eq!(created["networkSettings"]["targetContentNetwork"], false);
    assert!(created.get("shoppingSetting").is_none());
    assert_eq!(
        creates(batch, "adGroupOperation")[0]["type"],
        "SEARCH_STANDARD"
    );
    let keywords = creates(batch, "adGroupCriterionOperation");
    assert_eq!(keywords.len(), 2);
    assert_eq!(
        keywords[1]["keyword"],
        json!({"text": "acme moto", "matchType": "PHRASE"})
    );
    let ad = &creates(batch, "adGroupAdOperation")[0]["ad"];
    assert_eq!(ad["finalUrls"], json!(["https://acme.example"]));
    assert_eq!(
        ad["responsiveSearchAd"]["headlines"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

/// The Demand Gen campaign of France, as its page prepares it.
fn demand() -> Draft {
    Draft {
        kind: KIND_ADS_CAMPAIGN.to_owned(),
        subject_id: campaign_subject(CAMPAIGN_DEMAND, "FR"),
        values: [
            (CAMPAIGN_NAME, "Demand Gen · Acme · FR"),
            (CAMPAIGN_DAILY_BUDGET, "20"),
            (CAMPAIGN_COUNTRY, "FR"),
            (CAMPAIGN_FEED_LABEL, "FR"),
            (CAMPAIGN_LANGUAGE, "fr"),
            (CAMPAIGN_START, START_PAUSED),
            (CAMPAIGN_HEADLINE, "Découvrez notre sélection"),
            (CAMPAIGN_DESCRIPTION, "Acme : livraison à domicile."),
            (CAMPAIGN_BUSINESS_NAME, "Acme"),
        ]
        .into_iter()
        .map(|(field, value)| (field.to_owned(), value.to_owned()))
        .collect(),
        reason: "A Demand Gen campaign for France.".to_owned(),
        source: SOURCE.to_owned(),
        valid_until: None,
        ..Draft::default()
    }
}

/// Gives the rig's shop an address and a wide logo, kept in `media`.
async fn with_logo(rig: &Rig, media: &Media) {
    use crate::media::test_support::{png, rendered};
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, Some("https://acme.example"))
        .await
        .unwrap();
    let picture = media
        .keep(
            &rig.shop,
            "logo1",
            rendered(&png(300, 120, [200, 0, 0, 255])),
        )
        .await
        .unwrap();
    timada_tenancy::Command(rig.store.clone())
        .set_mail_branding(
            ALICE,
            &rig.shop,
            timada_tenancy::SetMailBranding {
                logo: Some(timada_tenancy::MailLogo {
                    id: "logo1".to_owned(),
                    picture,
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_demand_gen_campaign_shows_the_countrys_feed_under_one_ad_signed_with_the_logo() {
    let rig = Rig::new().await;
    let media = Media::in_memory("https://acme.example/media");
    with_logo(&rig, &media).await;
    let id = rig.approved(demand(), &[]).await;
    crate::proposals::apply::settle_with(
        &rig.store,
        &rig.google,
        (None, Some(&media)),
        &rig.shop,
        &id,
    )
    .await
    .unwrap();
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let campaign = rig.campaign(CAMPAIGN_DEMAND).await.unwrap();
    assert_eq!(campaign.ad_groups.len(), 1);
    assert_eq!(campaign.country(), "FR");
    assert_eq!(campaign.live_at, None);
    // The Shopping campaign is another stream.
    assert!(rig.campaign(CAMPAIGN_SHOPPING).await.is_none());

    let batch = &rig.mutations()[0];
    let budget = creates(batch, "campaignBudgetOperation")[0];
    assert_eq!(budget["amountMicros"], "20000000");
    assert_eq!(budget["explicitlyShared"], false);
    let created = creates(batch, "campaignOperation")[0];
    assert_eq!(created["advertisingChannelType"], "DEMAND_GEN");
    assert_eq!(created["status"], "PAUSED");
    // Google sets the bids.
    assert_eq!(created["maximizeConversions"], json!({}));
    assert!(created.get("manualCpc").is_none());
    assert_eq!(
        created["shoppingSetting"],
        json!({"merchantId": "5550001", "feedLabel": "FR"})
    );
    let group = creates(batch, "adGroupOperation")[0];
    assert!(group.get("type").is_none());
    assert!(group.get("cpcBidMicros").is_none());
    // Where and to whom is said on the ad group, then the feed's
    // products but the ones kept out of ads (the label is the third).
    assert!(creates(batch, "campaignCriterionOperation").is_empty());
    let criteria = creates(batch, "adGroupCriterionOperation");
    assert_eq!(criteria.len(), 5);
    assert_eq!(
        criteria[0]["location"]["geoTargetConstant"],
        "geoTargetConstants/2250"
    );
    assert_eq!(
        criteria[1]["language"]["languageConstant"],
        "languageConstants/1002"
    );
    assert_eq!(criteria[2]["listingGroup"], json!({"type": "SUBDIVISION"}));
    assert_eq!(criteria[3]["negative"], true);
    assert_eq!(
        criteria[3]["listingGroup"]["caseValue"]["productCustomAttribute"],
        json!({"index": "INDEX2", "value": "no_ads"})
    );
    assert!(criteria[4].get("negative").is_none());
    assert_eq!(
        criteria[4]["listingGroup"]["caseValue"]["productCustomAttribute"],
        json!({"index": "INDEX2"})
    );
    // The logo goes up with the campaign: the wide one, on a square.
    let asset = creates(batch, "assetOperation")[0];
    assert_eq!(asset["type"], "IMAGE");
    let sent = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(asset["imageAsset"]["data"].as_str().unwrap())
            .unwrap()
    };
    let logo = image::load_from_memory(&sent).unwrap();
    assert_eq!((logo.width(), logo.height()), (300, 300));
    let ad = &creates(batch, "adGroupAdOperation")[0]["ad"];
    assert_eq!(ad["finalUrls"], json!(["https://acme.example"]));
    assert_eq!(
        ad["demandGenProductAd"],
        json!({
            "headline": {"text": "Découvrez notre sélection"},
            "description": {"text": "Acme : livraison à domicile."},
            "businessName": {"text": "Acme"},
            "logoImage": {"asset": asset["resourceName"]},
        })
    );
}

#[tokio::test]
async fn a_demand_gen_campaign_is_not_created_without_the_shops_logo() {
    let rig = Rig::new().await;
    let media = Media::in_memory("https://acme.example/media");
    with_logo(&rig, &media).await;
    // A server that holds no pictures.
    let id = rig.approved(demand(), &[]).await;
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed);
    assert!(rig.mutations().is_empty());
    assert!(rig.campaign(CAMPAIGN_DEMAND).await.is_none());

    // The logo was taken off the shop's mails since.
    timada_tenancy::Command(rig.store.clone())
        .clear_mail_branding(ALICE, &rig.shop)
        .await
        .unwrap();
    let id = rig.approved(demand(), &[]).await;
    crate::proposals::apply::settle_with(
        &rig.store,
        &rig.google,
        (None, Some(&media)),
        &rig.shop,
        &id,
    )
    .await
    .unwrap();
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Failed);
    assert!(rig.mutations().is_empty());
}

#[test]
fn a_logo_is_set_whole_on_a_white_square() {
    use crate::media::test_support::png;
    let squared = square_logo(&png(300, 120, [200, 0, 0, 255])).unwrap();
    let logo = image::load_from_memory(&squared).unwrap().to_rgba8();
    assert_eq!((logo.width(), logo.height()), (300, 300));
    assert_eq!(logo.get_pixel(0, 0).0, [255, 255, 255, 255]);
    assert_eq!(logo.get_pixel(150, 150).0, [200, 0, 0, 255]);
    assert_eq!(logo.get_pixel(150, 299).0, [255, 255, 255, 255]);
    // Google Ads takes none under 128 pixels, and what is no picture is
    // none.
    assert!(square_logo(&png(100, 40, [0, 0, 0, 255])).is_err());
    assert!(square_logo(b"not a picture").is_err());
}

#[test]
fn a_demand_gen_ad_starts_in_the_countrys_language() {
    let (headline, description) = demand_texts("fr", "Acme");
    assert_eq!(headline, "Découvrez notre sélection");
    assert_eq!(
        description,
        "Acme : Commandez en ligne, livraison à domicile."
    );
    let (headline, description) = demand_texts("sv", "Acme");
    assert_eq!(headline, "Discover our selection");
    assert_eq!(description, "Acme: Order online, delivered to your door.");
    for language in ["fr", "de", "nl", "it", "es", "en"] {
        let (headline, description) = demand_texts(language, &"Long name ".repeat(12));
        assert!(headline.chars().count() <= 40, "{language}");
        assert!(description.chars().count() <= 90, "{language}");
    }
}

/// What a tuning round proposes for the products that sell well.
#[tokio::test]
async fn a_winners_campaign_outranks_the_first_and_shows_the_products_named() {
    let rig = Rig::new().await;
    let draft = Draft {
        kind: KIND_ADS_CAMPAIGN.to_owned(),
        subject_id: campaign_subject(timada_google::CAMPAIGN_WINNERS, "FR"),
        values: [
            (CAMPAIGN_NAME, "Winners · Acme"),
            (CAMPAIGN_DAILY_BUDGET, "10"),
            (CAMPAIGN_BID, "0.34"),
            (CAMPAIGN_COUNTRY, "FR"),
            (CAMPAIGN_FEED_LABEL, "FR"),
            (CAMPAIGN_START, START_PAUSED),
            (
                timada_google::CAMPAIGN_PRODUCTS,
                "01TREE Arbre à chat XXL\n01TREEBIG Arbre à chat XXL",
            ),
        ]
        .into_iter()
        .map(|(field, value)| (field.to_owned(), value.to_owned()))
        .collect(),
        reason: "Two products that sell well.".to_owned(),
        source: "tuning round".to_owned(),
        valid_until: None,
        ..Draft::default()
    };
    let id = rig.approved(draft, &[]).await;
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let campaign = rig.campaign(timada_google::CAMPAIGN_WINNERS).await.unwrap();
    assert_eq!(campaign.ad_groups.len(), 1);
    let batch = &rig.mutations()[0];
    let created = creates(batch, "campaignOperation")[0];
    assert_eq!(created["advertisingChannelType"], "SHOPPING");
    assert_eq!(created["shoppingSetting"]["campaignPriority"], 2);
    assert_eq!(created["shoppingSetting"]["feedLabel"], "FR");
    assert_eq!(created["shoppingSetting"]["merchantId"], "5550001");
    // One ad group: each item named, and no other.
    assert_eq!(creates(batch, "adGroupOperation").len(), 1);
    let listed = creates(batch, "adGroupCriterionOperation");
    assert_eq!(listed.len(), 4);
    assert_eq!(listed[0]["listingGroup"]["type"], "SUBDIVISION");
    assert_eq!(
        listed[1]["listingGroup"]["caseValue"]["productItemId"],
        json!({"value": "01tree"})
    );
    assert_eq!(listed[1]["cpcBidMicros"], "340000");
    assert_eq!(listed[3]["negative"], true);
    assert_eq!(
        listed[3]["listingGroup"]["caseValue"]["productItemId"],
        json!({})
    );
}

#[tokio::test]
async fn a_paused_campaign_is_set_running_when_a_member_asks() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping(START_PAUSED), &[]).await;
    rig.settle(&id).await;
    let connections = connections(rig.store.clone());
    let stream = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap().id;
    // Nobody asked: nothing is told to Google Ads.
    set_live(&rig.store, &rig.google, &stream).await.unwrap();
    assert_eq!(rig.mutations().len(), 1);

    // Google Ads refuses: the member reads why, and may ask again.
    connections.request_live(ALICE, &stream).await.unwrap();
    rig.held.lock().unwrap().refusals.push((
        400,
        r#"{"error":{"message":"Bad","details":[{"errors":[{"errorCode":{"campaignError":"CAMPAIGN_CANNOT_USE_SHARED_BUDGET"},"message":"The budget cannot be used."}]}]}}"#.into(),
    ));
    set_live(&rig.store, &rig.google, &stream).await.unwrap();
    let refused = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    assert!(!refused.live_requested);
    assert_eq!(refused.live_at, None);
    assert_eq!(
        refused.live_error.as_deref(),
        Some(
            "Google Ads refused it: The budget cannot be used. (CAMPAIGN_CANNOT_USE_SHARED_BUDGET)"
        )
    );

    connections.request_live(ALICE, &stream).await.unwrap();
    set_live(&rig.store, &rig.google, &stream).await.unwrap();
    let live = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    assert!(live.live_at.is_some());
    assert_eq!(live.live_error, None);
    let update = &rig.mutations()[1][0]["campaignOperation"];
    assert_eq!(update["updateMask"], "status");
    assert_eq!(
        update["update"],
        json!({"resourceName": "customers/1234567890/campaigns/501", "status": "ENABLED"})
    );
    assert!(rig.held.lock().unwrap().campaigns[0].2);
    // Delivered again: nothing more.
    set_live(&rig.store, &rig.google, &stream).await.unwrap();
    assert_eq!(rig.mutations().len(), 2);
}

/// Set running at Google Ads itself: the daily read sees it show an ad.
#[tokio::test]
async fn a_campaign_seen_showing_ads_is_recorded_as_running() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping(START_PAUSED), &[]).await;
    rig.settle(&id).await;
    let created_at = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap().created_at;
    // Another campaign of the account showed ads: not this one.
    let other = BTreeMap::from([("11".to_owned(), vec!["2999-01-01".to_owned()])]);
    note_shown(&rig.store, &rig.shop, (ACCOUNT, "Europe/Paris"), &other)
        .await
        .unwrap();
    assert_eq!(rig.campaign(CAMPAIGN_SHOPPING).await.unwrap().live_at, None);
    // Another account's read says nothing of it either.
    let shown = BTreeMap::from([("501".to_owned(), vec!["2999-01-01".to_owned()])]);
    note_shown(
        &rig.store,
        &rig.shop,
        ("9876543210", "Europe/Paris"),
        &shown,
    )
    .await
    .unwrap();
    assert_eq!(rig.campaign(CAMPAIGN_SHOPPING).await.unwrap().live_at, None);

    note_shown(&rig.store, &rig.shop, (ACCOUNT, "Europe/Paris"), &shown)
        .await
        .unwrap();
    let live_at = rig
        .campaign(CAMPAIGN_SHOPPING)
        .await
        .unwrap()
        .live_at
        .unwrap();
    assert_eq!(
        live_at,
        timada_core::civil::parse_date("2999-01-01").unwrap()
    );
    assert!(live_at > created_at);
    // The first day stands.
    let later = BTreeMap::from([("501".to_owned(), vec!["2999-02-01".to_owned()])]);
    note_shown(&rig.store, &rig.shop, (ACCOUNT, "Europe/Paris"), &later)
        .await
        .unwrap();
    assert_eq!(
        rig.campaign(CAMPAIGN_SHOPPING).await.unwrap().live_at,
        Some(live_at)
    );
}

/// Writes the campaign the shop was given before each country had its
/// own, as Google Ads holds it: one for all its `countries`.
async fn first_campaign(rig: &Rig, countries: &[&str]) -> String {
    use timada_google::aggregator::{CampaignCreated, CampaignSetting};
    let id = campaign_stream_id(&rig.shop, CAMPAIGN_SHOPPING);
    let settings = [
        (CAMPAIGN_NAME, "Shopping · Acme".to_owned()),
        (CAMPAIGN_DAILY_BUDGET, "10.00".to_owned()),
        (CAMPAIGN_BID, "0.30".to_owned()),
        (CAMPAIGN_COUNTRIES, countries.join(", ")),
        (CAMPAIGN_PHONE, "-55".to_owned()),
        (CAMPAIGN_TABLET, String::new()),
        (CAMPAIGN_START, START_LIVE.to_owned()),
        (CAMPAIGN_AD_GROUPS, "01CAT Arbres à chat".to_owned()),
    ];
    let mut write = evento::append(&id);
    write.original_version(0);
    write.event(&CampaignCreated {
        tenant_id: rig.shop.clone(),
        customer_id: ACCOUNT.to_owned(),
        kind: CAMPAIGN_SHOPPING.to_owned(),
        campaign_id: "77".to_owned(),
        name: "Shopping · Acme".to_owned(),
        settings: settings
            .into_iter()
            .map(|(field, value)| CampaignSetting {
                field: field.to_owned(),
                value,
            })
            .collect(),
        ad_groups: vec![CampaignAdGroup {
            ad_group_id: "70".into(),
            category_id: "01CAT".into(),
            name: "Arbres à chat".into(),
        }],
        live: true,
        proposal_id: "proposal-0".to_owned(),
        created_by: ALICE.to_owned(),
    });
    write.commit(&rig.store).await.unwrap();
    let mut held = rig.held.lock().unwrap();
    held.campaigns.push((
        "Shopping · Acme".to_owned(),
        "77".to_owned(),
        true,
        vec![("70".to_owned(), "Arbres à chat".to_owned())],
    ));
    for country in countries {
        let place = format!("geoTargetConstants/{}", geo_target_of(country).unwrap());
        held.places.push(("77".to_owned(), place));
    }
    id
}

/// A shop whose first campaign shows in France, Belgium and Germany on
/// one budget gives Germany its own: the first keeps its history as
/// France's and no longer shows in Germany.
#[tokio::test]
async fn a_countrys_own_campaign_takes_the_country_from_the_first_one() {
    let rig = Rig::new().await;
    let first = first_campaign(&rig, &["FR", "BE", "DE"]).await;
    // The first is France's, the shop's home: Germany has none yet.
    assert_eq!(rig.campaign(CAMPAIGN_SHOPPING).await.unwrap().id, first);
    assert!(rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.is_none());
    // France has its campaign: a second is refused.
    let again = prepare(&rig.store, &rig.shop, BOB, Rig::shopping(START_LIVE), now()).await;
    assert!(matches!(
        again,
        Err(Refusal::Google(GoogleError::CampaignExists))
    ));
    assert_eq!(
        shared_with(&rig.store, &rig.shop, CAMPAIGN_SHOPPING, "DE")
            .await
            .unwrap()
            .map(|first| first.campaign_id),
        Some("77".to_owned())
    );
    assert!(
        shared_with(&rig.store, &rig.shop, CAMPAIGN_SHOPPING, "FR")
            .await
            .unwrap()
            .is_none()
    );

    let id = rig
        .approved(Rig::shopping_in("DE", START_PAUSED), &[])
        .await;
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let germany = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap();
    assert_ne!(germany.id, first);
    assert_eq!(germany.country(), "DE");
    let batch = rig.mutations().pop().unwrap();
    let created = creates(&batch, "campaignOperation")[0];
    assert_eq!(created["name"], "Shopping · Acme · DE");
    assert_eq!(created["shoppingSetting"]["feedLabel"], "DE");
    assert_eq!(
        creates(&batch, "campaignCriterionOperation")
            .iter()
            .filter_map(|criterion| criterion["location"]["geoTargetConstant"].as_str())
            .collect::<Vec<_>>(),
        vec!["geoTargetConstants/2276"]
    );
    // Its own budget.
    assert_eq!(creates(&batch, "campaignBudgetOperation").len(), 1);

    // The first is asked to leave Germany, under the same approval.
    let leaving = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    assert_eq!(leaving.id, first);
    assert_eq!(leaving.leaving, vec![("DE".to_owned(), ALICE.to_owned())]);

    // Google Ads does not take it: it says so, and may be asked again.
    rig.held.lock().unwrap().refusals.push((
        400,
        r#"{"error":{"message":"Bad","details":[{"errors":[{"errorCode":{"criterionError":"CANNOT_REMOVE"},"message":"Not now."}]}]}}"#.into(),
    ));
    leave(&rig.store, &rig.google, &first, "DE").await.unwrap();
    let failed = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    assert!(failed.leaving.is_empty());
    assert_eq!(failed.leave_errors.len(), 1);
    assert_eq!(failed.countries(), vec!["FR", "BE", "DE"]);

    connections(rig.store.clone())
        .request_leave(ALICE, &first, "DE")
        .await
        .unwrap();
    leave(&rig.store, &rig.google, &first, "DE").await.unwrap();
    let left = rig.campaign(CAMPAIGN_SHOPPING).await.unwrap();
    assert_eq!(left.countries(), vec!["FR", "BE"]);
    assert!(left.leave_errors.is_empty());
    let removal = rig.mutations().pop().unwrap();
    assert_eq!(
        removal,
        vec![json!({"campaignCriterionOperation": {
            "remove": "customers/1234567890/campaignCriteria/77~2276",
        }})]
    );
    // Germany's own campaign still shows in Germany, the first elsewhere.
    let places = rig.held.lock().unwrap().places.clone();
    assert_eq!(
        places,
        vec![
            ("77".to_owned(), "geoTargetConstants/2250".to_owned()),
            ("77".to_owned(), "geoTargetConstants/2056".to_owned()),
            (
                germany.campaign_id.clone(),
                "geoTargetConstants/2276".to_owned()
            ),
        ]
    );
    // Delivered again: nothing more is asked.
    let asked = rig.stand_in.lines().len();
    leave(&rig.store, &rig.google, &first, "DE").await.unwrap();
    assert_eq!(rig.stand_in.lines().len(), asked);
    // Both are the shop's, each for its country.
    let mut all: Vec<(String, String)> = held_all(&rig.store, &rig.shop)
        .await
        .unwrap()
        .into_iter()
        .map(|(country, campaign)| (country, campaign.campaign_id))
        .collect();
    all.sort();
    assert_eq!(
        all,
        vec![
            ("DE".to_owned(), germany.campaign_id),
            ("FR".to_owned(), "77".to_owned()),
        ]
    );
}

/// A place someone took out at Google Ads already is left all the same.
#[tokio::test]
async fn a_country_taken_out_at_google_ads_already_is_left() {
    let rig = Rig::new().await;
    let first = first_campaign(&rig, &["FR", "DE"]).await;
    rig.held
        .lock()
        .unwrap()
        .places
        .retain(|(_, place)| place != "geoTargetConstants/2276");
    connections(rig.store.clone())
        .request_leave(ALICE, &first, "DE")
        .await
        .unwrap();
    leave(&rig.store, &rig.google, &first, "DE").await.unwrap();
    assert!(rig.mutations().is_empty());
    assert_eq!(
        rig.campaign(CAMPAIGN_SHOPPING).await.unwrap().countries(),
        vec!["FR"]
    );
}

#[tokio::test]
async fn a_running_campaign_is_paused_alone_when_a_member_asks() {
    let rig = Rig::new().await;
    let france = rig.approved(Rig::shopping(START_LIVE), &[]).await;
    rig.settle(&france).await;
    let germany = rig.approved(Rig::shopping_in("DE", START_LIVE), &[]).await;
    rig.settle(&germany).await;
    let connections = connections(rig.store.clone());
    let stream = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap().id;
    // Nobody asked: nothing is told to Google Ads.
    set_paused(&rig.store, &rig.google, &stream).await.unwrap();
    assert_eq!(rig.mutations().len(), 2);

    connections.request_pause(ALICE, &stream).await.unwrap();
    set_paused(&rig.store, &rig.google, &stream).await.unwrap();
    let paused = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap();
    assert!(paused.is_held_paused());
    assert_eq!(
        paused.paused.as_ref().map(|(_, why)| why.as_str()),
        Some(PAUSED_BY_MEMBER)
    );
    let update = &rig.mutations()[2][0]["campaignOperation"];
    assert_eq!(
        update["update"],
        json!({"resourceName": "customers/1234567890/campaigns/502", "status": "PAUSED"})
    );
    // France's runs on.
    assert!(
        rig.campaign(CAMPAIGN_SHOPPING)
            .await
            .unwrap()
            .live_at
            .is_some()
    );
    let held = rig.held.lock().unwrap().campaigns.clone();
    assert!(held[0].2);
    assert!(!held[1].2);
    drop(held);
    // Delivered again: nothing more.
    set_paused(&rig.store, &rig.google, &stream).await.unwrap();
    assert_eq!(rig.mutations().len(), 3);

    // Set running again from the page.
    connections.request_live(ALICE, &stream).await.unwrap();
    set_live(&rig.store, &rig.google, &stream).await.unwrap();
    let live = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap();
    assert!(live.live_at.is_some());
    assert!(!live.is_held_paused());
}

#[test]
fn an_ad_on_the_shops_name_is_written_in_the_countrys_language() {
    let others = ["de".to_owned(), "nl".to_owned()];
    assert_eq!(language_for("DE", "fr", &others), "de");
    assert_eq!(language_for("AT", "fr", &others), "de");
    assert_eq!(language_for("BE", "fr", &others), "nl");
    assert_eq!(language_for("BE", "fr", &[]), "fr");
    // A country whose language the shop is not read in: its main one.
    assert_eq!(language_for("IT", "fr", &others), "fr");
    assert_eq!(language_for("JP", "fr", &others), "fr");
    // A shop that never chose its languages.
    assert_eq!(language_for("DE", "", &[]), "de");
    assert_eq!(language_for("JP", "", &[]), "en");

    let (headlines, descriptions) = brand_texts("de", "Acme");
    assert_eq!(
        headlines,
        vec!["Acme", "Offizieller Shop", "Online bestellen"]
    );
    assert_eq!(descriptions[0], "Acme: der offizielle Shop.");
    assert_eq!(
        brand_texts("fr", "Acme").1[0],
        "Acme : la boutique officielle."
    );
    assert_eq!(brand_texts("ja", "Acme").0[1], "Official shop");
    // What Google Ads takes: 30 characters a headline, 90 a description.
    for language in ["en", "fr", "de", "nl", "it", "es"] {
        let (headlines, descriptions) = brand_texts(
            language,
            "A shop whose name is longer than a headline takes",
        );
        assert!(
            headlines.iter().all(|line| line.chars().count() <= 30),
            "{language}"
        );
        assert!(
            descriptions.iter().all(|line| line.chars().count() <= 90),
            "{language}"
        );
        let normal = |field: &str, lines: &[String]| {
            timada_google::normalize_campaign_field(CAMPAIGN_BRAND, field, &lines.join("\n"))
        };
        assert!(normal(CAMPAIGN_HEADLINES, &headlines).is_ok(), "{language}");
        assert!(
            normal(CAMPAIGN_DESCRIPTIONS, &descriptions).is_ok(),
            "{language}"
        );
    }
}

fn category(id: &str, name: &str, parent: Option<&str>) -> CategoryRow {
    CategoryRow {
        tenant_id: "shop".into(),
        id: id.into(),
        slug: id.to_lowercase(),
        name: name.into(),
        description: String::new(),
        parent_id: parent.map(str::to_owned),
        position: 0,
        archived: false,
        in_menu: true,
        draft: false,
        out_of_ads: false,
        created_by: ALICE.into(),
        created_at: 0,
        updated_at: 0,
        product_count: 3,
        subtree_count: 3,
    }
}

#[test]
fn the_ad_groups_are_the_categories_worth_advertising() {
    let mut empty = category("01EMPTY", "Vide", None);
    empty.product_count = 0;
    let mut draft = category("01DRAFT", "Brouillon", None);
    draft.draft = true;
    let mut gone = category("01GONE", "Ancienne", None);
    gone.archived = true;
    let mut out = category("01OUT", "Litières", Some("01CAT"));
    out.out_of_ads = true;
    let categories = vec![
        category("01CAT", "Chats", None),
        category("01TREE", "Arbres", Some("01CAT")),
        out,
        category("01DOG", "Chiens", None),
        // The same name under another parent: told apart by it.
        category("01DTREE", "Arbres", Some("01DOG")),
        empty,
        draft,
        gone,
    ];
    let (groups, left_out) = ad_groups_of(&categories);
    assert_eq!(
        groups,
        vec![
            ("01CAT".to_owned(), "Chats".to_owned()),
            ("01TREE".to_owned(), "Chats > Arbres".to_owned()),
            ("01DOG".to_owned(), "Chiens".to_owned()),
            ("01DTREE".to_owned(), "Chiens > Arbres".to_owned()),
        ]
    );
    assert_eq!(left_out, vec!["Chats > Litières"]);
    assert_eq!(cut("Acme", 30), "Acme");
    assert_eq!(
        cut("Acme Moto Équipement du Motard Exigeant", 30),
        "Acme Moto Équipement du Motard"
    );
    assert_eq!(
        cut("Acme Moto Équipement des Motards", 30),
        "Acme Moto Équipement des"
    );
}

#[test]
fn a_brand_ad_leads_to_the_countrys_own_pages_when_the_shop_has_them() {
    let shop = timada_pages::ShopLanguages {
        main: "fr".to_owned(),
        others: vec!["en".to_owned(), "de".to_owned()],
        countries: vec!["en-gb".to_owned(), "fr-be".to_owned()],
    };
    // The shop started in France.
    let leads = |language: &str, country: &str| {
        brand_address(
            "https://shop.example/",
            Some(&shop),
            language,
            (country, "FR"),
        )
    };
    assert_eq!(leads("en", "GB"), "https://shop.example/en-gb");
    // No address of its own: the country is named, as in its feed's
    // links, so it is shown its own prices (#1118).
    assert_eq!(leads("en", "IE"), "https://shop.example/en?country=IE");
    assert_eq!(leads("de", "DE"), "https://shop.example/de?country=DE");
    // The main language's pages carry no prefix, but a country's own do;
    // the country the shop started in is not named.
    assert_eq!(leads("fr", "FR"), "https://shop.example/");
    assert_eq!(leads("fr", "CH"), "https://shop.example/?country=CH");
    assert_eq!(leads("fr", "BE"), "https://shop.example/fr-be");
    // A shop that never chose its languages is read at its address.
    assert_eq!(
        brand_address("https://shop.example", None, "en", ("GB", "FR")),
        "https://shop.example?country=GB"
    );
    assert_eq!(
        brand_address("https://shop.example", None, "fr", ("FR", "FR")),
        "https://shop.example"
    );
    // English for the United Kingdom alone: there is no `/en` for an ad
    // shown in Ireland to lead to (#1136).
    let british = timada_pages::ShopLanguages {
        main: "fr".to_owned(),
        others: Vec::new(),
        countries: vec!["en-gb".to_owned()],
    };
    assert_eq!(
        brand_address("https://shop.example/", Some(&british), "en", ("GB", "FR")),
        "https://shop.example/en-gb"
    );
    assert_eq!(
        brand_address("https://shop.example/", Some(&british), "en", ("IE", "FR")),
        "https://shop.example/?country=IE"
    );
}

/// The nodes of a cluster each hear the approval, within the same second:
/// one of them makes the campaign, and the others wait for its word.
#[tokio::test]
async fn three_nodes_that_hear_an_approval_at_once_create_one_campaign() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping_in("DE", START_LIVE), &[]).await;
    tokio::join!(
        rig.settle_as("node-0", &id),
        rig.settle_as("node-1", &id),
        rig.settle_as("node-2", &id),
    );
    assert_eq!(
        rig.at_google(),
        ["Shopping · Acme · DE, number 501, running: true"]
    );
    let recorded = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap();
    assert_eq!(recorded.campaign_id, "501");
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    // One request to create it was sent.
    assert_eq!(rig.held.lock().unwrap().mutations.len(), 1);
}

/// While a node holds the claim on an approval, another makes nothing of
/// it: it waits for the first to say how it went.
#[tokio::test]
async fn a_node_waits_for_the_one_that_claimed_the_approval() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping_in("DE", START_LIVE), &[]).await;
    let proposals = Proposals::new(rig.store.clone(), &rig.shop);
    let first = timada_core::Claimant {
        node: "node-0",
        now: now(),
    };
    assert!(proposals.claim_apply(&id, first).await.unwrap());
    let second = rig.settle_as("node-1", &id);
    tokio::pin!(second);
    let waited = tokio::time::timeout(std::time::Duration::from_millis(600), &mut second).await;
    assert!(waited.is_err(), "the second node went on");
    assert!(rig.at_google().is_empty());
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Approved);

    rig.settle_as("node-0", &id).await;
    second.await;
    assert_eq!(rig.at_google().len(), 1);
    assert_eq!(rig.held.lock().unwrap().mutations.len(), 1);
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
}

/// A node that died after its claim: once the claim lapsed, the next node
/// makes the campaign.
#[tokio::test]
async fn a_claim_that_lapsed_is_taken_over() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping_in("DE", START_LIVE), &[]).await;
    let proposals = Proposals::new(rig.store.clone(), &rig.shop);
    let dead = timada_core::Claimant {
        node: "node-0",
        now: now() - timada_core::LEASE_SECS,
    };
    assert!(proposals.claim_apply(&id, dead).await.unwrap());
    rig.settle_as("node-1", &id).await;
    assert_eq!(rig.at_google().len(), 1);
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
}

/// Google Ads refuses the second campaign of a name. Two nodes got to
/// create it all the same (a claim that lapsed while Google Ads was
/// answering): the one refused finds the campaign and records it, and
/// does not say of the proposal that nothing was made.
#[tokio::test]
async fn a_campaign_refused_for_its_name_is_found_and_recorded() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping_in("DE", START_LIVE), &[]).await;
    let proposal = rig.proposal(&id).await;
    let create = || create(&rig.store, (&rig.google, None), &rig.shop, &proposal);
    let (a, b, c) = tokio::join!(create(), create(), create());
    assert_eq!(
        [a.unwrap(), b.unwrap(), c.unwrap()],
        [Made::Done, Made::Done, Made::Done]
    );
    assert_eq!(
        rig.at_google(),
        ["Shopping · Acme · DE, number 501, running: true"]
    );
    let recorded = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap();
    assert_eq!(recorded.campaign_id, "501");
    assert_eq!(recorded.ad_groups.len(), 2);
}

/// Two countries' campaigns under one name are two campaigns (#1118): the
/// one found at Google Ads under the name is another country's, which is
/// not taken for this one. Before, Germany's was recorded with France's
/// number, and pausing or bidding in Germany acted on France.
#[tokio::test]
async fn a_campaign_named_as_another_countrys_is_not_taken_for_it() {
    let rig = Rig::new().await;
    let france = rig.approved(Rig::shopping_in("FR", START_LIVE), &[]).await;
    rig.settle(&france).await;
    let held = rig.campaign_in(CAMPAIGN_SHOPPING, "FR").await.unwrap();
    assert_eq!(held.name, "Shopping · Acme");

    // The name is said taken when a campaign is prepared, whatever its
    // case; France's own name is France's.
    let taken = async |country: &str, name: &str| {
        name_taken_by(&rig.store, &rig.shop, (CAMPAIGN_SHOPPING, country), name)
            .await
            .unwrap()
    };
    assert_eq!(
        taken("DE", " shopping · acme ").await.as_deref(),
        Some("FR")
    );
    assert_eq!(taken("DE", "Shopping · Acme · DE").await, None);
    assert_eq!(taken("FR", "Shopping · Acme").await, None);

    // Germany's, approved under France's name all the same (prepared
    // before the name was checked, say).
    let mut germany = Rig::shopping_in("DE", START_LIVE);
    for (field, value) in &mut germany.values {
        if field == CAMPAIGN_NAME {
            *value = "Shopping · Acme".to_owned();
        }
    }
    let germany = rig.approved(germany, &[]).await;
    rig.settle(&germany).await;
    let proposal = rig.proposal(&germany).await;
    assert_eq!(proposal.status, ProposalStatus::Failed);
    assert_eq!(
        proposal.note,
        "« Shopping · Acme » is the name of the shop's campaign for FR: prepare this one again under a name of its own."
    );
    assert!(rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.is_none());
    // France's is untouched, and Google Ads holds one campaign.
    let still = rig.campaign_in(CAMPAIGN_SHOPPING, "FR").await.unwrap();
    assert_eq!(still.campaign_id, held.campaign_id);
    assert_eq!(rig.at_google().len(), 1);
}

/// A name taken by a campaign that is not this one (other ad groups) is
/// still told as it is.
#[tokio::test]
async fn a_name_taken_by_another_campaign_is_told() {
    let rig = Rig::new().await;
    let id = rig.approved(Rig::shopping_in("DE", START_LIVE), &[]).await;
    // Created at Google Ads by hand between the look and the request: the
    // look finds nothing (no ad group yet), the request is refused.
    rig.held.lock().unwrap().campaigns.push((
        "Shopping · Acme · DE".to_owned(),
        "777".to_owned(),
        false,
        Vec::new(),
    ));
    rig.settle(&id).await;
    let proposal = rig.proposal(&id).await;
    assert_eq!(proposal.status, ProposalStatus::Failed);
    assert!(
        proposal.note.contains("DUPLICATE_CAMPAIGN_NAME"),
        "{}",
        proposal.note
    );
    assert!(rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.is_none());
}

/// A campaign paused by a member stays paused when the daily read tells
/// of the days before the pause, on which it was still shown; one set
/// running at Google Ads after the pause is still noticed.
#[tokio::test]
async fn a_campaign_paused_from_the_page_stays_paused_the_next_day() {
    let rig = Rig::new().await;
    let germany = rig.approved(Rig::shopping_in("DE", START_LIVE), &[]).await;
    rig.settle(&germany).await;
    let connections = connections(rig.store.clone());
    let campaign = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap();
    connections
        .request_pause(ALICE, &campaign.id)
        .await
        .unwrap();
    set_paused(&rig.store, &rig.google, &campaign.id)
        .await
        .unwrap();
    let paused = rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap();
    assert!(paused.is_held_paused());
    let paused_at = paused.last_paused_at.unwrap();

    // The next read asks the last fourteen days again: the campaign was
    // shown yesterday, and today before it was paused.
    let day = |at: u64| timada_core::civil::format_date(at);
    let before = vec![day(paused_at - 86_400), day(paused_at)];
    let read = async |days: &[String]| {
        note_shown(
            &rig.store,
            &rig.shop,
            (ACCOUNT, "UTC"),
            &BTreeMap::from([(campaign.campaign_id.clone(), days.to_vec())]),
        )
        .await
        .unwrap();
        rig.campaign_in(CAMPAIGN_SHOPPING, "DE").await.unwrap()
    };
    let after = read(&before).await;
    assert_eq!(after.live_at, None);
    assert!(after.is_held_paused());

    // A member asked for it to run and Google Ads refused: the days
    // before the pause still say nothing.
    connections.request_live(ALICE, &campaign.id).await.unwrap();
    connections
        .record_live_failure(GOOGLE_ACTOR, &campaign.id, "Billing is not set up.")
        .await
        .unwrap();
    assert_eq!(read(&before).await.live_at, None);

    // Set running at Google Ads itself, the day after the pause.
    let tomorrow = day(paused_at + 86_400);
    let shown = [before, vec![tomorrow.clone()]].concat();
    let running = read(&shown).await;
    assert_eq!(running.live_at, timada_core::civil::parse_date(&tomorrow));
    assert!(!running.is_held_paused());
}

/// The settings of a campaign on the shop's name in `country`, written in
/// `language`.
fn brand_settings(country: &str, language: &str) -> Vec<(String, String)> {
    let name = format!("Acme · name · {country}");
    [
        (CAMPAIGN_NAME, name.as_str()),
        (CAMPAIGN_DAILY_BUDGET, "2"),
        (CAMPAIGN_BID, "0.30"),
        (CAMPAIGN_COUNTRY, country),
        (CAMPAIGN_LANGUAGE, language),
        (CAMPAIGN_START, START_PAUSED),
        (CAMPAIGN_KEYWORDS, "acme"),
        (CAMPAIGN_HEADLINES, "Acme\nOfficial shop\nOrder online"),
        (
            CAMPAIGN_DESCRIPTIONS,
            "Acme: the official shop.\nOrder online, delivered to your door.",
        ),
    ]
    .into_iter()
    .map(|(field, value)| (field.to_owned(), value.to_owned()))
    .collect()
}

/// #1209: a campaign keeps where its ad leads; when the country gets an
/// address of its own the change is a proposal, and approved, the ad's
/// final URL is changed at Google Ads, once.
#[tokio::test]
async fn an_ad_is_led_to_the_countrys_own_address_once_a_member_approves() {
    use super::address::{self, Drift, FINAL_URL, NotPrepared, REVIEW_WARNING};
    use timada_proposals::KIND_ADS_ADDRESS;

    let rig = Rig::new().await;
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, Some("https://acme.example"))
        .await
        .unwrap();
    let pages = timada_pages::Command::new(rig.store.clone(), &rig.shop);
    pages
        .set_languages(ALICE, "fr", &["en".to_owned()])
        .await
        .unwrap();
    let id = rig
        .approved(
            Draft {
                kind: KIND_ADS_CAMPAIGN.to_owned(),
                subject_id: campaign_subject(CAMPAIGN_BRAND, "GB"),
                values: brand_settings("GB", "en"),
                reason: "A Search campaign on the shop's own name.".to_owned(),
                source: SOURCE.to_owned(),
                ..Draft::default()
            },
            &[],
        )
        .await;
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let first = "https://acme.example/en?country=GB";
    let campaign = rig.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
    // Kept as it was sent.
    assert_eq!(campaign.ad_address, first);
    assert_eq!(rig.held.lock().unwrap().ads[0].2, first);
    let drifted = async || {
        let campaign = rig.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
        address::drift(&rig.store, &rig.shop, &campaign, "GB")
            .await
            .unwrap()
    };
    assert_eq!(drifted().await, None);
    assert_eq!(
        address::draft(&rig.store, &rig.shop, (CAMPAIGN_BRAND, "GB"), None)
            .await
            .unwrap()
            .unwrap_err(),
        NotPrepared::Same
    );
    // A Shopping campaign's ads lead to the products: nothing to lead.
    assert_eq!(
        address::draft(&rig.store, &rig.shop, (CAMPAIGN_SHOPPING, "GB"), None)
            .await
            .unwrap()
            .unwrap_err(),
        NotPrepared::NoCampaign
    );

    // The United Kingdom gets its own address: the ad leads elsewhere
    // than the shop would send it today.
    pages
        .set_languages(ALICE, "fr", &["en".to_owned(), "en-gb".to_owned()])
        .await
        .unwrap();
    let own = "https://acme.example/en-gb";
    assert_eq!(
        drifted().await,
        Some(Drift {
            held: first.to_owned(),
            today: own.to_owned(),
        })
    );
    let mut draft = address::draft(&rig.store, &rig.shop, (CAMPAIGN_BRAND, "GB"), None)
        .await
        .unwrap()
        .unwrap();
    draft.source = timada_proposals::SOURCE_PERSON.to_owned();
    assert_eq!(draft.kind, KIND_ADS_ADDRESS);
    assert_eq!(draft.warnings, vec![REVIEW_WARNING.to_owned()]);
    assert!(
        draft
            .facts
            .iter()
            .any(|(label, value)| label == "Ads changed" && value.contains(first)),
        "{:?}",
        draft.facts
    );

    // Google Ads refuses: the proposal says so, nothing is recorded.
    rig.held.lock().unwrap().refusals.push((
        400,
        json!({"error": {
            "code": 400, "message": "The ad cannot be changed.", "status": "INVALID_ARGUMENT",
        }})
        .to_string(),
    ));
    let before = rig.mutations().len();
    let id = rig.approved(draft.clone(), &[]).await;
    let waiting = rig.proposal(&id).await;
    let change = waiting.change(FINAL_URL).unwrap();
    assert_eq!(
        (change.before.as_str(), change.after.as_str()),
        (first, own)
    );
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed, "{}", failed.note);
    assert!(
        failed.note.contains("Google Ads refused it"),
        "{}",
        failed.note
    );
    assert_eq!(rig.held.lock().unwrap().ads[0].2, first);
    assert_eq!(
        rig.campaign_in(CAMPAIGN_BRAND, "GB")
            .await
            .unwrap()
            .ad_address,
        first
    );

    // Approved again, it is changed at Google Ads, once for two nodes.
    let id = rig.approved(draft, &[]).await;
    rig.settle(&id).await;
    rig.settle(&id).await;
    let applied = rig.proposal(&id).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    assert_eq!(rig.held.lock().unwrap().ads[0].2, own);
    let sent = rig.mutations();
    assert_eq!(sent.len(), before + 1);
    assert_eq!(
        sent[before],
        vec![json!({ "adOperation": {
            "updateMask": "final_urls",
            "update": {
                "resourceName": format!("customers/{ACCOUNT}/ads/9001"),
                "finalUrls": [own],
            },
        } })]
    );
    assert_eq!(
        rig.campaign_in(CAMPAIGN_BRAND, "GB")
            .await
            .unwrap()
            .ad_address,
        own
    );
    assert_eq!(drifted().await, None);

    // The address lost again, a member types another shop's in the
    // proposal: an ad of the shop's leads to the shop.
    pages
        .set_languages(ALICE, "fr", &["en".to_owned()])
        .await
        .unwrap();
    let mut draft = address::draft(&rig.store, &rig.shop, (CAMPAIGN_BRAND, "GB"), None)
        .await
        .unwrap()
        .unwrap();
    draft.source = timada_proposals::SOURCE_PERSON.to_owned();
    let id = rig
        .approved(draft, &[(FINAL_URL, "https://elsewhere.example/en")])
        .await;
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed, "{}", failed.note);
    assert!(
        failed.note.contains("the shop's own address"),
        "{}",
        failed.note
    );
    assert_eq!(rig.held.lock().unwrap().ads[0].2, own);
    assert_eq!(rig.mutations().len(), before + 1);
}

/// #1209: a campaign made before its ad's address was kept holds none.
/// The same proposal reads the ad at Google Ads, and only records it when
/// it leads where the shop would send it.
#[tokio::test]
async fn an_ad_whose_address_was_never_kept_is_read_and_recorded() {
    use super::address::{self, Drift};
    use timada_google::aggregator::CampaignAdGroup;

    let rig = Rig::new().await;
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, Some("https://acme.example"))
        .await
        .unwrap();
    connections(rig.store.clone())
        .record_campaign(
            ALICE,
            &rig.shop,
            CreatedCampaign {
                kind: CAMPAIGN_BRAND.to_owned(),
                customer_id: ACCOUNT.to_owned(),
                campaign_id: "777".to_owned(),
                settings: brand_settings("DE", "fr"),
                ad_groups: vec![CampaignAdGroup {
                    ad_group_id: "888".to_owned(),
                    category_id: String::new(),
                    name: "Acme · name · DE".to_owned(),
                }],
                proposal_id: "proposal-0".to_owned(),
                final_url: String::new(),
            },
        )
        .await
        .unwrap();
    let today = "https://acme.example?country=DE";
    rig.held.lock().unwrap().ads.push((
        "777".to_owned(),
        format!("customers/{ACCOUNT}/ads/9100"),
        today.to_owned(),
    ));
    let campaign = rig.campaign_in(CAMPAIGN_BRAND, "DE").await.unwrap();
    assert_eq!(campaign.ad_address, "");
    assert_eq!(
        address::drift(&rig.store, &rig.shop, &campaign, "DE")
            .await
            .unwrap(),
        Some(Drift {
            held: String::new(),
            today: today.to_owned(),
        })
    );
    let mut draft = address::draft(&rig.store, &rig.shop, (CAMPAIGN_BRAND, "DE"), None)
        .await
        .unwrap()
        .unwrap();
    draft.source = timada_proposals::SOURCE_PERSON.to_owned();
    assert!(
        draft
            .facts
            .iter()
            .any(|(label, value)| label == "Leads today to" && value.starts_with("not kept")),
        "{:?}",
        draft.facts
    );
    let id = rig.approved(draft, &[]).await;
    rig.settle(&id).await;
    let applied = rig.proposal(&id).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    // It led there already: read, recorded, nothing sent to change it.
    assert!(rig.mutations().is_empty());
    let campaign = rig.campaign_in(CAMPAIGN_BRAND, "DE").await.unwrap();
    assert_eq!(campaign.ad_address, today);
    assert_eq!(
        address::drift(&rig.store, &rig.shop, &campaign, "DE")
            .await
            .unwrap(),
        None
    );
}

/// The brand campaign of the United Kingdom, its ad led to
/// `/en?country=GB`, and the country given an address of its own since
/// (`/en-gb`): the proposal that leads it there, not prepared yet.
async fn an_ad_to_lead(rig: &Rig) -> Draft {
    let pages = timada_pages::Command::new(rig.store.clone(), &rig.shop);
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, Some("https://acme.example"))
        .await
        .unwrap();
    pages
        .set_languages(ALICE, "fr", &["en".to_owned()])
        .await
        .unwrap();
    let id = rig
        .approved(
            Draft {
                kind: KIND_ADS_CAMPAIGN.to_owned(),
                subject_id: campaign_subject(CAMPAIGN_BRAND, "GB"),
                values: brand_settings("GB", "en"),
                reason: "A Search campaign on the shop's own name.".to_owned(),
                source: SOURCE.to_owned(),
                ..Draft::default()
            },
            &[],
        )
        .await;
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    pages
        .set_languages(ALICE, "fr", &["en".to_owned(), "en-gb".to_owned()])
        .await
        .unwrap();
    let mut draft = super::address::draft(&rig.store, &rig.shop, (CAMPAIGN_BRAND, "GB"), None)
        .await
        .unwrap()
        .unwrap();
    draft.source = timada_proposals::SOURCE_PERSON.to_owned();
    draft
}

/// Where the ads the stand-in holds lead, in their order.
fn leads(rig: &Rig) -> Vec<String> {
    let held = rig.held.lock().unwrap();
    held.ads.iter().map(|(_, _, leads)| leads.clone()).collect()
}

/// A member led an ad of the campaign to a page of a sale at Google Ads:
/// it is theirs. The ones that lead where the campaign says they do are
/// changed, and a campaign with no other fails the change, which says where
/// its ad leads.
#[tokio::test]
async fn an_ad_led_elsewhere_by_hand_is_left_alone() {
    let rig = Rig::new().await;
    let draft = an_ad_to_lead(&rig).await;
    let (first, own) = (
        "https://acme.example/en?country=GB",
        "https://acme.example/en-gb",
    );
    let sale = "https://acme.example/en/black-friday";
    let campaign = rig.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
    // The only ad was led there.
    rig.held.lock().unwrap().ads[0].2 = sale.to_owned();
    let before = rig.mutations().len();
    let id = rig.approved(draft.clone(), &[]).await;
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed, "{}", failed.note);
    assert!(failed.note.contains(sale), "{}", failed.note);
    assert_eq!(rig.mutations().len(), before);
    assert_eq!(leads(&rig), [sale]);

    // Beside one that leads where the campaign says: that one is changed.
    rig.held.lock().unwrap().ads.push((
        campaign.campaign_id,
        format!("customers/{ACCOUNT}/ads/9100"),
        first.to_owned(),
    ));
    let id = rig.approved(draft, &[]).await;
    rig.settle(&id).await;
    let applied = rig.proposal(&id).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    assert_eq!(leads(&rig), [sale, own]);
    let sent = rig.mutations();
    assert_eq!(sent.len(), before + 1);
    assert_eq!(sent[before].len(), 1);
    let campaign = rig.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
    assert_eq!(campaign.ad_address, own);
}

/// An ad of the shop's leads to the shop: an address that only begins as
/// the shop's does is somebody else's.
#[tokio::test]
async fn an_ad_is_led_to_no_address_that_only_begins_as_the_shops() {
    use super::address::FINAL_URL;
    let rig = Rig::new().await;
    let draft = an_ad_to_lead(&rig).await;
    for elsewhere in [
        "https://acme.example.other.test/en-gb",
        "https://acme.examples/en-gb",
        "https://acme.example@other.test/en-gb",
        "https://acme.example:8443/en-gb",
        "http://acme.example/en-gb",
    ] {
        let id = rig.approved(draft.clone(), &[(FINAL_URL, elsewhere)]).await;
        rig.settle(&id).await;
        let failed = rig.proposal(&id).await;
        assert_eq!(failed.status, ProposalStatus::Failed, "{elsewhere}");
        assert!(
            failed.note.contains("the shop's own address"),
            "{elsewhere}: {}",
            failed.note
        );
    }
    assert_eq!(leads(&rig), ["https://acme.example/en?country=GB"]);
    // A page of the shop a member chose is the shop's.
    for page in [
        "https://acme.example/en-gb?utm_source=google",
        "https://acme.example",
    ] {
        let id = rig.approved(draft.clone(), &[(FINAL_URL, page)]).await;
        rig.settle(&id).await;
        let applied = rig.proposal(&id).await;
        assert_eq!(
            applied.status,
            ProposalStatus::Applied,
            "{page}: {}",
            applied.note
        );
        assert_eq!(leads(&rig), [page]);
        // Back where it was, for the next.
        let campaign = rig.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
        connections(rig.store.clone())
            .record_ad_address(
                ALICE,
                &campaign.id,
                "https://acme.example/en?country=GB",
                "by-hand",
            )
            .await
            .unwrap();
        rig.held.lock().unwrap().ads[0].2 = "https://acme.example/en?country=GB".to_owned();
    }
}

/// The shop takes the country's address off again while the change waits:
/// the proposal ends out of date, whether it is found when a member
/// approves or once they did, and the ad stays where it leads.
#[tokio::test]
async fn an_ad_is_not_led_to_an_address_the_shop_has_no_more() {
    let rig = Rig::new().await;
    let draft = an_ad_to_lead(&rig).await;
    let first = "https://acme.example/en?country=GB";
    let pages = timada_pages::Command::new(rig.store.clone(), &rig.shop);
    let speaks = async |others: &[&str]| {
        let others: Vec<String> = others.iter().map(|other| (*other).to_owned()).collect();
        pages.set_languages(ALICE, "fr", &others).await.unwrap();
    };

    // Found out when a member approves.
    let id = prepare(&rig.store, &rig.shop, BOB, draft.clone(), now())
        .await
        .unwrap();
    speaks(&["en"]).await;
    let waiting = rig.proposal(&id).await;
    let answered = approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), now()).await;
    assert!(matches!(answered, Err(Refusal::OutOfDate)), "{answered:?}");
    let ended = rig.proposal(&id).await;
    assert_eq!(ended.status, ProposalStatus::OutOfDate);
    assert!(ended.note.contains(first), "{}", ended.note);

    // Or between the approval and the change.
    speaks(&["en", "en-gb"]).await;
    let id = rig.approved(draft, &[]).await;
    speaks(&["en"]).await;
    rig.settle(&id).await;
    let failed = rig.proposal(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed, "{}", failed.note);
    assert!(
        failed.note.contains(first) && failed.note.contains("prepare the change again"),
        "{}",
        failed.note
    );
    assert_eq!(leads(&rig), [first]);
}

/// An address the member typed while approving is theirs: the page does not
/// offer the shop's again, until the shop would send the ad elsewhere than
/// on the day they chose.
#[tokio::test]
async fn an_address_a_member_typed_is_not_offered_to_be_changed_back() {
    use super::address::{self, FINAL_URL, NotPrepared};
    let rig = Rig::new().await;
    let draft = an_ad_to_lead(&rig).await;
    let own = "https://acme.example/en-gb";
    let sale = "https://acme.example/en-gb/sale";
    let id = rig.approved(draft, &[(FINAL_URL, sale)]).await;
    rig.settle(&id).await;
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Applied);
    let campaign = rig.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
    assert_eq!(
        (
            campaign.ad_address.as_str(),
            campaign.ad_address_instead_of.as_str()
        ),
        (sale, own)
    );
    let offered = async || {
        address::draft(&rig.store, &rig.shop, (CAMPAIGN_BRAND, "GB"), None)
            .await
            .unwrap()
    };
    assert_eq!(offered().await.unwrap_err(), NotPrepared::Same);
    // The shop's address for the country moves: told again.
    timada_pages::Command::new(rig.store.clone(), &rig.shop)
        .set_languages(ALICE, "fr", &["en".to_owned()])
        .await
        .unwrap();
    assert!(offered().await.is_ok());
    // And a shop that has no address is told so, not that the ad leads
    // there already.
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, None)
        .await
        .unwrap();
    assert_eq!(offered().await.unwrap_err(), NotPrepared::NoAddress);
}

/// The shop's company moves to the campaign's country: its address no
/// longer names it, and the ad that does still leads to the same page.
#[tokio::test]
async fn an_ad_that_names_the_home_country_leads_where_it_should() {
    let rig = Rig::new().await;
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, Some("https://acme.example"))
        .await
        .unwrap();
    let campaign = |address: &str| timada_google::CampaignState {
        kind: CAMPAIGN_BRAND.to_owned(),
        settings: brand_settings("FR", "fr"),
        ad_address: address.to_owned(),
        ..Default::default()
    };
    let drift = async |address: &str| {
        super::address::drift(&rig.store, &rig.shop, &campaign(address), "FR")
            .await
            .unwrap()
    };
    assert_eq!(drift("https://acme.example").await, None);
    assert_eq!(drift("https://acme.example?country=FR").await, None);
    assert!(drift("https://acme.example?country=BE").await.is_some());
    // One made before each country had its own, which shows in two.
    let several = timada_google::CampaignState {
        kind: CAMPAIGN_BRAND.to_owned(),
        settings: vec![
            (CAMPAIGN_LANGUAGE.to_owned(), "fr".to_owned()),
            (
                timada_google::CAMPAIGN_COUNTRIES.to_owned(),
                "FR, BE".to_owned(),
            ),
        ],
        ..Default::default()
    };
    let drift = super::address::drift(&rig.store, &rig.shop, &several, "FR").await;
    assert_eq!(drift.unwrap(), None);
}

/// A campaign found at Google Ads under its name and taken as this one is
/// recorded with where its ad leads there, not where the shop would send
/// one today.
#[tokio::test]
async fn a_campaign_found_is_recorded_with_where_its_ad_leads() {
    let rig = Rig::new().await;
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    orders
        .set_storefront_address(ALICE, Some("https://old.example"))
        .await
        .unwrap();
    let draft = Draft {
        kind: KIND_ADS_CAMPAIGN.to_owned(),
        subject_id: campaign_subject(CAMPAIGN_BRAND, "GB"),
        values: brand_settings("GB", "en"),
        reason: "A Search campaign on the shop's own name.".to_owned(),
        source: SOURCE.to_owned(),
        ..Draft::default()
    };
    let id = rig.approved(draft, &[]).await;
    let proposal = rig.proposal(&id).await;
    rig.settle(&id).await;
    let led = leads(&rig)[0].clone();
    assert_eq!(led, "https://old.example?country=GB");
    let held = rig.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
    assert_eq!(held.ad_address, led);
    // A shop that recorded nothing of it (the answer was lost) and moved
    // since finds the campaign in the same account.
    let again = Rig::new().await;
    timada_orders::Command::new(again.store.clone(), &again.shop)
        .set_storefront_address(ALICE, Some("https://new.example"))
        .await
        .unwrap();
    {
        let there = rig.held.lock().unwrap();
        let mut held = again.held.lock().unwrap();
        held.campaigns = there.campaigns.clone();
        held.ads = there.ads.clone();
    }
    let made = create(&again.store, (&again.google, None), &again.shop, &proposal)
        .await
        .unwrap();
    assert_eq!(made, Made::Done);
    let found = again.campaign_in(CAMPAIGN_BRAND, "GB").await.unwrap();
    assert_eq!(found.ad_address, led);
    assert!(again.mutations().is_empty());
}
