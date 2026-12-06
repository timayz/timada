//! An import an agent proposes: read from the stand-in when prepared,
//! asked for once approved, filed in its category by the import.

use serde_json::{Value, json};
use timada_catalog::{CreateCategory, ProductStatus};
use timada_proposals::{KIND_IMPORT, ProposalStatus};
use timada_tenancy::{MintAgentKey, PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE};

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
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "propose_import", "arguments": arguments },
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
