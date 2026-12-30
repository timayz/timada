//! An import an agent proposes: read from the stand-in when prepared,
//! asked for once approved, filed in its category by the import.

use serde_json::{Value, json};
use timada_catalog::{CreateCategory, ProductStatus};
use timada_proposals::{KIND_IMPORT, ProposalStatus};
use timada_tenancy::{
    MintAgentKey, PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_PRODUCTS_READ,
    PERMISSION_PROPOSALS_PREPARE,
};

use super::*;
use crate::aliexpress::proposed::IMPORT_CATEGORY;
use crate::mcp::{Deps, handle};
use crate::media::Media;
use crate::rate_limit::RateLimiter;

/// An item the shop does not sell yet.
const NEW_ITEM: &str = "1005009999999999";

/// Calls `propose_import` with a key of the owner's: whether it was
/// refused, and what it answered.
async fn propose(shop: &Shop, token: &str, arguments: Value) -> (bool, Value) {
    call(shop, token, "propose_import", arguments).await
}

/// Calls the tool `name` with a key of the owner's: whether it was
/// refused, and what it answered.
async fn call(shop: &Shop, token: &str, name: &str, arguments: Value) -> (bool, Value) {
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    });
    let answer = handle(
        &shop.store,
        &shop.db,
        &RateLimiter::new(None),
        Deps {
            aliexpress: Some(shop.aliexpress.as_ref()),
            ..Deps::default()
        },
        Some(&format!("Bearer {token}")),
        body.to_string().as_bytes(),
        crate::auth::now(),
    )
    .await
    .unwrap();
    let body = answer.body.unwrap();
    // Arguments that do not read are refused as the protocol's own error.
    if let Some(message) = body["error"]["message"].as_str() {
        return (true, json!(message));
    }
    let result = &body["result"];
    let said = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {body}"));
    (
        result["isError"].as_bool().unwrap(),
        serde_json::from_str(said).unwrap_or_else(|_| json!(said)),
    )
}

#[tokio::test]
async fn an_agent_proposes_an_import_and_the_approved_item_is_filed_as_a_draft() {
    let shop = Shop::new().await;
    let tenant_id = shop.tenant.id.as_str();
    let catalog = timada_catalog::Command::new(shop.store.clone(), tenant_id);
    let category = catalog
        .create_category(
            ALICE,
            CreateCategory {
                name: "Tunnels".to_owned(),
                slug: None,
                parent_id: None,
            },
        )
        .await
        .unwrap();
    let token = timada_tenancy::Command(shop.store.clone())
        .mint_agent_key(
            ALICE,
            MintAgentKey {
                label: "Claude".to_owned(),
                shops: vec![(
                    tenant_id.to_owned(),
                    vec![
                        PERMISSION_PRODUCTS_READ.to_owned(),
                        PERMISSION_PROPOSALS_PREPARE.to_owned(),
                    ],
                )],
                ..MintAgentKey::default()
            },
        )
        .await
        .unwrap()
        .token;
    let reads = shop.stand_in.reads();

    // No such category: nothing is read from AliExpress.
    let (refused, why) = propose(
        &shop,
        &token,
        json!({ "shop": shop.tenant.slug, "products": [NEW_ITEM], "category_id": "nope", "reason": "x" }),
    )
    .await;
    assert!(refused);
    assert!(why.as_str().unwrap().contains("no such category"), "{why}");
    assert_eq!(shop.stand_in.reads(), reads);

    let (refused, answer) = propose(
        &shop,
        &token,
        json!({
            "shop": shop.tenant.slug,
            "products": [
                AE_PRODUCT,
                format!("https://www.aliexpress.com/item/{NEW_ITEM}.html?spm=a2g0o"),
                "a tunnel for cats",
                NEW_ITEM,
            ],
            "category_id": category.id,
            "reason": "Sells elsewhere at twice its cost.",
        }),
    )
    .await;
    assert!(!refused, "{answer}");
    // The one the shop sells already and what is no item are named; the
    // item given twice is proposed once, and read once.
    let left_out = answer["left_out"].as_array().unwrap();
    assert_eq!(left_out.len(), 2, "{answer}");
    assert_eq!(left_out[0]["product"], AE_PRODUCT);
    assert_eq!(
        left_out[0]["why"],
        json!(format!(
            "the shop sells it already, as the product {}",
            shop.product_id
        ))
    );
    assert_eq!(left_out[1]["product"], "a tunnel for cats");
    let prepared = answer["prepared"].as_array().unwrap();
    assert_eq!(prepared.len(), 1, "{answer}");
    assert_eq!(shop.stand_in.reads(), reads + 1);
    assert_eq!(answer["category"], "Tunnels");

    // The proposal says what a person needs to judge it.
    let proposals = timada_proposals::Command::new(shop.store.clone(), tenant_id);
    let id = prepared[0]["proposal_id"].as_str().unwrap();
    let waiting = proposals.load_proposal(id).await.unwrap().unwrap();
    assert_eq!(waiting.kind, KIND_IMPORT);
    assert_eq!(waiting.subject_id, NEW_ITEM);
    assert_eq!(waiting.subject_name, "Cat Tunnel");
    assert_eq!(waiting.source, "agent Claude");
    assert_eq!(waiting.batch_id, answer["batch_id"].as_str().unwrap());
    let change = waiting.change(IMPORT_CATEGORY).unwrap();
    assert_eq!(
        (change.before.as_str(), change.after.as_str()),
        ("", category.id.as_str())
    );
    let said = |label: &str| {
        waiting
            .facts
            .iter()
            .find(|fact| fact.label == label)
            .map(|fact| fact.value.clone())
            .unwrap_or_else(|| panic!("no fact {label} among {:?}", waiting.facts))
    };
    assert_eq!(said("What the supplier charges"), "4.31 to 5.50 EUR");
    assert!(said("Delivery to FR").starts_with("free"));
    // The shop's rule doubles what it pays.
    assert_eq!(said("The price the shop's rule gives"), "8.62 to 11.00 EUR");
    assert!(said("What a sale would leave").ends_with(" EUR"));
    // Nothing was imported.
    let links = shop.links();
    assert!(links.load_link(NEW_ITEM).await.unwrap().is_none());

    // The owner approves: the import is asked for, as hers.
    crate::proposals::approve(
        &shop.store,
        tenant_id,
        ALICE,
        &waiting,
        vec![],
        crate::auth::now(),
    )
    .await
    .unwrap();
    let google = crate::google::Google::new(None, &Default::default());
    for _ in 0..2 {
        crate::proposals::apply::settle(&shop.store, &google, tenant_id, id)
            .await
            .unwrap();
    }
    let applied = proposals.load_proposal(id).await.unwrap().unwrap();
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let link = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(link.status, timada_aliexpress::LinkStatus::Importing);
    assert_eq!(link.requested_by, ALICE);
    let filing = links.load_import_filing(NEW_ITEM).await.unwrap().unwrap();
    assert!(filing.pending);

    // The import that exists makes the draft, and files it where wanted.
    crate::aliexpress::subscription::subscription::<Evento>(
        shop.aliexpress.clone(),
        Arc::new(Media::in_memory("http://media.test")),
        shop.store.clone(),
    )
    .run_once(&shop.store)
    .await
    .unwrap();
    let link = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(
        link.status,
        timada_aliexpress::LinkStatus::Linked,
        "{:?}",
        link.last_error
    );
    let product = catalog
        .load_product(link.product_id.as_deref().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(product.status, ProductStatus::Draft);
    assert!(product.categories.contains(&category.id));
    let filing = links.load_import_filing(NEW_ITEM).await.unwrap().unwrap();
    assert!(!filing.pending);
    // The item imported before, by hand, was filed nowhere.
    let by_hand = catalog
        .load_product(&shop.product_id)
        .await
        .unwrap()
        .unwrap();
    assert!(by_hand.categories.is_empty());

    // Proposed again, it is one the shop sells.
    let (_, answer) = propose(
        &shop,
        &token,
        json!({ "shop": shop.tenant.slug, "products": [NEW_ITEM], "category_id": category.id, "reason": "x" }),
    )
    .await;
    assert_eq!(answer["batch_id"], Value::Null);
    assert_eq!(answer["left_out"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_item_imported_meanwhile_ends_the_approved_import_with_why() {
    let shop = Shop::new().await;
    let tenant_id = shop.tenant.id.as_str();
    let category = timada_catalog::Command::new(shop.store.clone(), tenant_id)
        .create_category(
            ALICE,
            CreateCategory {
                name: "Tunnels".to_owned(),
                slug: None,
                parent_id: None,
            },
        )
        .await
        .unwrap();
    let draft = |item: &str, category_id: &str| crate::proposals::Draft {
        kind: KIND_IMPORT.to_owned(),
        subject_id: item.to_owned(),
        values: vec![(IMPORT_CATEGORY.to_owned(), category_id.to_owned())],
        reason: "x".to_owned(),
        source: "agent Claude".to_owned(),
        ..Default::default()
    };
    let now = crate::auth::now();
    // What is no item's number, a category the shop does not hold, and an
    // item it sells are not prepared.
    for (item, category_id) in [
        ("tunnel", category.id.as_str()),
        (NEW_ITEM, "nope"),
        (AE_PRODUCT, category.id.as_str()),
    ] {
        let prepared =
            crate::proposals::prepare(&shop.store, tenant_id, ALICE, draft(item, category_id), now)
                .await;
        assert!(prepared.is_err(), "{item} {category_id}");
    }
    let id = crate::proposals::prepare(
        &shop.store,
        tenant_id,
        ALICE,
        draft(NEW_ITEM, &category.id),
        now,
    )
    .await
    .unwrap();
    // A member imports it by hand before the proposal is answered.
    shop.links().request_import(ALICE, NEW_ITEM).await.unwrap();
    let proposals = timada_proposals::Command::new(shop.store.clone(), tenant_id);
    let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
    let answered =
        crate::proposals::approve(&shop.store, tenant_id, ALICE, &waiting, vec![], now).await;
    assert_eq!(
        answered.unwrap_err().to_string(),
        "this item is being imported"
    );
}

/// A category of the shop's to import into.
async fn tunnels(shop: &Shop) -> String {
    timada_catalog::Command::new(shop.store.clone(), shop.tenant.id.as_str())
        .create_category(
            ALICE,
            CreateCategory {
                name: "Tunnels".to_owned(),
                slug: None,
                parent_id: None,
            },
        )
        .await
        .unwrap()
        .id
}

/// A key of the owner's that proposes imports and reads the shop's.
async fn key(shop: &Shop) -> String {
    timada_tenancy::Command(shop.store.clone())
        .mint_agent_key(
            ALICE,
            MintAgentKey {
                label: "Claude".to_owned(),
                shops: vec![(
                    shop.tenant.id.clone(),
                    vec![
                        PERMISSION_PRODUCTS_READ.to_owned(),
                        PERMISSION_PROPOSALS_PREPARE.to_owned(),
                        PERMISSION_ALIEXPRESS_MANAGE.to_owned(),
                    ],
                )],
                ..MintAgentKey::default()
            },
        )
        .await
        .unwrap()
        .token
}

/// The owner approves the proposal `id`, and the node makes the change.
async fn approve(shop: &Shop, id: &str) {
    let tenant_id = shop.tenant.id.as_str();
    let proposals = timada_proposals::Command::new(shop.store.clone(), tenant_id);
    let waiting = proposals.load_proposal(id).await.unwrap().unwrap();
    crate::proposals::approve(
        &shop.store,
        tenant_id,
        ALICE,
        &waiting,
        vec![],
        crate::auth::now(),
    )
    .await
    .unwrap();
    let google = crate::google::Google::new(None, &Default::default());
    crate::proposals::apply::settle(&shop.store, &google, tenant_id, id)
        .await
        .unwrap();
    let applied = proposals.load_proposal(id).await.unwrap().unwrap();
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
}

/// The node imports what was asked for.
async fn import_asked(shop: &Shop) {
    crate::aliexpress::subscription::subscription::<Evento>(
        shop.aliexpress.clone(),
        media(),
        shop.store.clone(),
    )
    .run_once(&shop.store)
    .await
    .unwrap();
}

/// An approved import AliExpress then refuses leaves the item as it was
/// before any: the agent reads that it failed and why, and proposes it
/// again into the same category (#923).
#[tokio::test]
async fn an_import_that_failed_is_read_by_the_agent_and_proposed_again() {
    use crate::aliexpress::search::Held;
    use timada_aliexpress::LinkStatus;

    let shop = Shop::new().await;
    let tenant_id = shop.tenant.id.as_str();
    let category_id = tunnels(&shop).await;
    let token = key(&shop).await;
    let links = shop.links();
    let asked = json!({
        "shop": shop.tenant.slug, "products": [NEW_ITEM], "category_id": category_id, "reason": "x",
    });

    let (_, answer) = propose(&shop, &token, asked.clone()).await;
    let first = answer["prepared"][0]["proposal_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{answer}"))
        .to_owned();
    assert_eq!(answer["prepared"][0]["failed_before"], Value::Null);
    // By the time it is approved, AliExpress delivers it nowhere.
    shop.stand_in.nowhere.store(true, Ordering::SeqCst);
    approve(&shop, &first).await;
    import_asked(&shop).await;
    let failed = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(failed.status, LinkStatus::Failed);
    let why = failed.last_error.clone().unwrap();
    assert!(why.contains("nowhere in FR"), "{why}");
    assert_eq!(failed.retry_at, None, "AliExpress said no: not tried again");

    // The agent reads which import failed, and why.
    shop.follow_read_models().await;
    let (refused, listed) = call(
        &shop,
        &token,
        "list_imports",
        json!({ "shop": shop.tenant.slug, "status": "failed" }),
    )
    .await;
    assert!(!refused, "{listed}");
    let imports = listed["imports"].as_array().unwrap();
    assert_eq!(imports.len(), 1, "{listed}");
    assert_eq!(imports[0]["ae_product_id"], NEW_ITEM);
    assert_eq!(imports[0]["status"], "failed");
    assert_eq!(imports[0]["why"], json!(why));
    assert_eq!(imports[0]["product_id"], Value::Null);
    let (_, all) = call(
        &shop,
        &token,
        "list_imports",
        json!({ "shop": shop.tenant.slug }),
    )
    .await;
    let all = all["imports"].as_array().unwrap().clone();
    assert_eq!(all.len(), 2, "{all:?}");
    let sold = all.iter().find(|row| row["status"] == "linked").unwrap();
    assert_eq!(sold["product_id"], json!(shop.product_id));
    let (refused, _) = call(
        &shop,
        &token,
        "list_imports",
        json!({ "shop": shop.tenant.slug, "status": "lost" }),
    )
    .await;
    assert!(refused);
    // A search says the same of the item.
    assert_eq!(
        Held::of(&links, NEW_ITEM).await.unwrap(),
        Held::Failed(why.clone())
    );

    // Still delivered nowhere: read again, it is left out for that.
    let (_, answer) = propose(&shop, &token, asked.clone()).await;
    let left_out = answer["left_out"].as_array().unwrap();
    assert_eq!(left_out.len(), 1, "{answer}");
    assert!(
        left_out[0]["why"]
            .as_str()
            .unwrap()
            .contains("nowhere in FR"),
        "{answer}"
    );

    // Delivered again: the same proposal, into the same category.
    shop.stand_in.nowhere.store(false, Ordering::SeqCst);
    let (refused, answer) = propose(&shop, &token, asked).await;
    assert!(!refused, "{answer}");
    assert_eq!(answer["left_out"].as_array().unwrap().len(), 0, "{answer}");
    let again = answer["prepared"][0]["proposal_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{answer}"))
        .to_owned();
    assert_eq!(answer["prepared"][0]["failed_before"], json!(why));
    let proposals = timada_proposals::Command::new(shop.store.clone(), tenant_id);
    let waiting = proposals.load_proposal(&again).await.unwrap().unwrap();
    let change = waiting.change(IMPORT_CATEGORY).unwrap();
    assert_eq!(
        (change.before.as_str(), change.after.as_str()),
        ("", category_id.as_str())
    );

    approve(&shop, &again).await;
    import_asked(&shop).await;
    let link = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(link.status, LinkStatus::Linked, "{:?}", link.last_error);
    let product = timada_catalog::Command::new(shop.store.clone(), tenant_id)
        .load_product(link.product_id.as_deref().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(product.categories.contains(&category_id));
}

/// AliExpress not answering fails no import: the item stays to import, the
/// sweep of the node it belongs to tries again once its wait is over, and
/// meanwhile the agent reads that it is on its way (#923).
#[tokio::test]
async fn an_import_aliexpress_did_not_answer_is_tried_again_on_its_own() {
    use timada_aliexpress::{IMPORT_RETRY_DELAYS_SECS, LinkStatus};

    let shop = Shop::new().await;
    let category_id = tunnels(&shop).await;
    let token = key(&shop).await;
    let links = shop.links();
    let asked = json!({
        "shop": shop.tenant.slug, "products": [NEW_ITEM], "category_id": category_id, "reason": "x",
    });
    let (_, answer) = propose(&shop, &token, asked.clone()).await;
    let id = answer["prepared"][0]["proposal_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{answer}"))
        .to_owned();
    shop.stand_in.down.store(true, Ordering::SeqCst);
    approve(&shop, &id).await;
    import_asked(&shop).await;

    let waiting = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(waiting.status, LinkStatus::Importing);
    assert_eq!(
        waiting.last_error.as_deref(),
        Some("AliExpress did not answer.")
    );
    let retry_at = waiting.retry_at.unwrap();
    assert_eq!(retry_at, waiting.updated_at + IMPORT_RETRY_DELAYS_SECS[0]);

    // The agent reads that it is still on its way, and why it waits.
    shop.follow_read_models().await;
    let (_, listed) = call(
        &shop,
        &token,
        "list_imports",
        json!({ "shop": shop.tenant.slug, "status": "importing" }),
    )
    .await;
    let row = &listed["imports"][0];
    assert_eq!(row["ae_product_id"], NEW_ITEM, "{listed}");
    assert_eq!(row["last_try"], "AliExpress did not answer.");
    assert!(row["next_try_at"].is_string(), "{listed}");
    let (_, answer) = propose(&shop, &token, asked).await;
    let why = answer["left_out"][0]["why"].as_str().unwrap();
    assert!(why.contains("tried again on its own"), "{answer}");

    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    // Not before its wait is over.
    assert_eq!(sweep.retry_imports(retry_at - 1).await.unwrap(), 0);
    // Still away: put off again, further.
    assert_eq!(sweep.retry_imports(retry_at).await.unwrap(), 1);
    let again = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!((again.status, again.failures), (LinkStatus::Importing, 2));
    let retry_at = again.retry_at.unwrap();
    assert_eq!(retry_at, again.updated_at + IMPORT_RETRY_DELAYS_SECS[1]);

    // Back: the next try makes the draft, in the category approved.
    shop.stand_in.down.store(false, Ordering::SeqCst);
    shop.follow_read_models().await;
    assert_eq!(sweep.retry_imports(retry_at).await.unwrap(), 1);
    let link = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(link.status, LinkStatus::Linked, "{:?}", link.last_error);
    let product = timada_catalog::Command::new(shop.store.clone(), shop.tenant.id.as_str())
        .load_product(link.product_id.as_deref().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(product.categories.contains(&category_id));
    shop.follow_read_models().await;
    assert_eq!(sweep.retry_imports(retry_at + 86_400).await.unwrap(), 0);
}

/// An import ends when its draft is made, at the pace the app has by
/// default and in a shop that reads a country apart: what the item costs
/// delivered there is read after it, at the products' lane's pace, and
/// holds no import up (#1102).
#[tokio::test]
async fn an_import_does_not_wait_for_the_countries_read_apart() {
    use timada_aliexpress::LinkStatus;

    let shop = Shop::spending(12_000).await;
    let catalog = timada_catalog::Command::new(shop.store.clone(), shop.tenant.id.as_str());
    catalog
        .open_market(
            ALICE,
            timada_catalog::Market {
                country: "CH".into(),
                currency: "EUR".into(),
                multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                ending: timada_catalog::PriceEnding::Cent,
            },
        )
        .await
        .unwrap();
    let links = shop.links();
    links.request_import(ALICE, NEW_ITEM).await.unwrap();
    // The country's two calls are some fourteen seconds apart at this
    // pace: an import that waited for them would not be done by now.
    tokio::time::timeout(std::time::Duration::from_secs(8), import_asked(&shop))
        .await
        .expect("the import waited for the country's read");
    let link = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(link.status, LinkStatus::Linked, "{:?}", link.last_error);
    let product_id = link.product_id.unwrap();
    assert!(
        catalog
            .load_supplier_costs(&product_id, "CH")
            .await
            .unwrap()
            .is_none()
    );

    // The country is read all the same, a little later.
    let mut read = false;
    for _ in 0..80 {
        read = catalog
            .load_supplier_costs(&product_id, "CH")
            .await
            .unwrap()
            .is_some();
        if read {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    assert!(read, "the item was never read as delivered to Switzerland");
}

/// A request that waited more than ten minutes for its turn is not left
/// « importing » for good: it is put off, the merchant reads why, and the
/// sweep makes the import (#1102). A node reading its history again finds
/// every such request settled, and writes nothing.
#[tokio::test]
async fn a_request_that_waited_too_long_is_put_off_for_the_sweep() {
    use crate::aliexpress::subscription::{WAITED_TOO_LONG, take_request};
    use timada_aliexpress::{IMPORT_RETRY_DELAYS_SECS, LinkStatus};

    let shop = Shop::new().await;
    let tenant_id = shop.tenant.id.as_str();
    let links = shop.links();
    let link_id = links.request_import(ALICE, NEW_ITEM).await.unwrap();
    let late = async || {
        take_request(
            &shop.aliexpress,
            media(),
            &shop.store,
            tenant_id,
            &link_id,
            11 * 60,
        )
        .await
        .unwrap();
        links.load_link(NEW_ITEM).await.unwrap().unwrap()
    };
    let waiting = late().await;
    assert_eq!(waiting.status, LinkStatus::Importing);
    assert_eq!(waiting.last_error.as_deref(), Some(WAITED_TOO_LONG));
    let retry_at = waiting.retry_at.unwrap();
    assert_eq!(retry_at, waiting.updated_at + IMPORT_RETRY_DELAYS_SECS[0]);
    // Read again, by this node or another: put off once.
    assert_eq!(late().await, waiting);

    let sweep = AliexpressSync::new(
        shop.db.clone(),
        shop.store.clone(),
        shop.aliexpress.clone(),
        shop.payments.clone(),
        media(),
        SWEEP_EVERY,
    );
    shop.follow_read_models().await;
    assert_eq!(sweep.retry_imports(retry_at).await.unwrap(), 1);
    let link = links.load_link(NEW_ITEM).await.unwrap().unwrap();
    assert_eq!(link.status, LinkStatus::Linked, "{:?}", link.last_error);

    // An import long made is left as it is by a request read late.
    assert_eq!(late().await, link);
    let imported = links.load_link_by_id(&shop.link_id).await.unwrap().unwrap();
    take_request(
        &shop.aliexpress,
        media(),
        &shop.store,
        tenant_id,
        &shop.link_id,
        11 * 60,
    )
    .await
    .unwrap();
    assert_eq!(
        links.load_link_by_id(&shop.link_id).await.unwrap().unwrap(),
        imported
    );
}

#[tokio::test]
async fn an_agent_reads_one_item_by_its_number_and_prepares_nothing() {
    let shop = Shop::new().await;
    let slug = shop.tenant.slug.clone();
    let key = async |permissions: &[&str]| {
        timada_tenancy::Command(shop.store.clone())
            .mint_agent_key(
                ALICE,
                MintAgentKey {
                    label: "Claude".to_owned(),
                    shops: vec![(
                        shop.tenant.id.clone(),
                        permissions.iter().map(|held| (*held).to_owned()).collect(),
                    )],
                    ..MintAgentKey::default()
                },
            )
            .await
            .unwrap()
            .token
    };
    // Reading the supplier is the AliExpress page's: a key that only
    // prepares proposals does not.
    let preparing = key(&[PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE]).await;
    let (refused, why) = call(
        &shop,
        &preparing,
        "get_supplier_item",
        json!({ "shop": slug, "product": NEW_ITEM }),
    )
    .await;
    assert!(refused, "{why}");
    let token = key(&[PERMISSION_ALIEXPRESS_MANAGE]).await;
    let (reads, freights) = (
        shop.stand_in.reads(),
        shop.stand_in.freights.load(Ordering::SeqCst),
    );

    // By its address, as a person pastes it.
    let (refused, item) = call(
        &shop,
        &token,
        "get_supplier_item",
        json!({ "shop": slug, "product": format!("https://www.aliexpress.com/item/{NEW_ITEM}.html?spm=a2g0o") }),
    )
    .await;
    assert!(!refused, "{item}");
    assert_eq!(item["ae_product_id"], NEW_ITEM);
    assert_eq!(item["title"], "Cat Tunnel");
    assert_eq!(item["currency"], "EUR");
    assert_eq!(item["ships_to"], "FR");
    assert_eq!(item["ships_to_is_the_shops"], true);
    assert_eq!(item["in_shop"], "no");
    // Which combination is which, what the supplier charges, and what the
    // shop's rule would sell it at.
    let combinations = item["combinations"].as_array().unwrap();
    assert_eq!(combinations.len(), 2, "{item}");
    assert_eq!(combinations[0]["sku_id"], "12000037001");
    assert_eq!(
        combinations[0]["values"],
        json!([{ "option": "Colour", "value": "Rose", "picture": null }])
    );
    assert_eq!(combinations[0]["supplier_price"], "4.31");
    assert_eq!(combinations[1]["supplier_price"], "5.50");
    assert_eq!(combinations[1]["available"], 9);
    assert_eq!(combinations[0]["would_be_imported"], true);
    assert!(combinations[0]["shop_price_by_its_rule"].is_string());
    assert!(
        item["says"]
            .as_array()
            .unwrap()
            .iter()
            .any(|said| said["label"] == "The price the shop's rule gives"),
        "{item}"
    );
    // One read of the item and one of its delivery, and nothing prepared.
    assert_eq!(shop.stand_in.reads(), reads + 1);
    assert_eq!(shop.stand_in.freights.load(Ordering::SeqCst), freights + 1);
    let waiting = timada_proposals::waiting_proposals(
        &shop.db,
        &shop.tenant.id,
        timada_core::page::PageFrom::First,
        10,
    )
    .await
    .unwrap();
    assert!(waiting.rows.is_empty());

    // For another country than the shop buys for: asked of AliExpress so.
    let (refused, there) = call(
        &shop,
        &token,
        "get_supplier_item",
        json!({ "shop": slug, "product": NEW_ITEM, "ships_to": "be" }),
    )
    .await;
    assert!(!refused, "{there}");
    assert_eq!(there["ships_to"], "BE");
    assert_eq!(there["ships_to_is_the_shops"], false);
    assert_eq!(shop.stand_in.read_for.lock().unwrap().last().unwrap(), "BE");
    // The one the shop sells says so.
    let (refused, held) = call(
        &shop,
        &token,
        "get_supplier_item",
        json!({ "shop": slug, "product": AE_PRODUCT }),
    )
    .await;
    assert!(!refused, "{held}");
    assert_eq!(held["in_shop"], "linked");
    assert_eq!(held["product_id"], json!(shop.product_id));

    // What is no item, and what is no country.
    for arguments in [
        json!({ "shop": slug, "product": "a tunnel for cats" }),
        json!({ "shop": slug, "product": NEW_ITEM, "ships_to": "Belgium" }),
    ] {
        let (refused, why) = call(&shop, &token, "get_supplier_item", arguments).await;
        assert!(refused, "{why}");
    }
    // The search takes the country too.
    let (refused, found) = call(
        &shop,
        &token,
        "search_supplier",
        json!({ "shop": slug, "keyword": "cat tunnel", "ships_to": "BE" }),
    )
    .await;
    assert!(!refused, "{found}");
    assert_eq!(found["ships_to"], "BE");
    assert_eq!(found["ships_to_is_the_shops"], false);
}
