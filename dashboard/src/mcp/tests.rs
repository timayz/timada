use evento::Evento;
use serde_json::{Value, json};
use timada_catalog::CreateProduct;
use timada_proposals::ProposalStatus;
use timada_tenancy::{
    CreateTenant, DefineRole, MintAgentKey, PERMISSION_ORDERS_READ, PERMISSION_PRODUCTS_READ,
    PERMISSION_PROPOSALS_PREPARE,
};

use super::*;

const ALICE: &str = "user-alice";
const BOB: &str = "user-bob";

struct Rig {
    turso: evento::Turso,
    store: Evento,
    db: Db,
    limits: RateLimiter,
    shop: String,
    product: String,
    /// Bob's key: the catalog read, proposals prepared, in his one shop.
    token: String,
    key_id: String,
    now: u64,
    /// The keyword source and the writer the tools reach, when a test
    /// gives one, and what each may spend in a day.
    keywords: Option<crate::keywords::Keywords>,
    spending: crate::research::Spending,
    writers: Option<crate::writer::Writers>,
    /// What waits for the node's read models, when a test runs some.
    live: Option<crate::live::Hub>,
    /// Where the shop's pictures are loaded from.
    media: crate::media::Media,
}

impl Rig {
    /// A shop of Alice's where Bob reads the catalog, the orders and
    /// prepares proposals, with one product at 19.90, and a key of Bob's
    /// that covers the catalog and proposals only.
    async fn new() -> Self {
        let turso = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&turso).await.unwrap();
        let db = Db::from(turso.clone());
        let store = Evento::new(turso.clone());
        let tenancy = timada_tenancy::Command(store.clone());
        let shop = tenancy
            .create_tenant(CreateTenant {
                name: "Acme Moto".to_owned(),
                owner_user_id: ALICE.to_owned(),
            })
            .await
            .unwrap();
        tenancy
            .define_role(
                ALICE,
                &shop.id,
                DefineRole {
                    role: "helper".to_owned(),
                    label: "Helper".to_owned(),
                    permissions: vec![
                        PERMISSION_PRODUCTS_READ.to_owned(),
                        PERMISSION_ORDERS_READ.to_owned(),
                        PERMISSION_PROPOSALS_PREPARE.to_owned(),
                    ],
                },
            )
            .await
            .unwrap();
        tenancy
            .grant_member(ALICE, &shop.id, BOB, "helper")
            .await
            .unwrap();
        let catalog = timada_catalog::Command::new(store.clone(), &shop.id);
        let product = catalog
            .create_product(
                ALICE,
                CreateProduct {
                    name: "Gants".to_owned(),
                    slug: None,
                },
            )
            .await
            .unwrap()
            .id;
        catalog
            .price_product(ALICE, &product, 1990, "EUR")
            .await
            .unwrap();
        let minted = tenancy
            .mint_agent_key(
                BOB,
                MintAgentKey {
                    label: "Claude".to_owned(),
                    shops: vec![(
                        shop.id.clone(),
                        vec![
                            PERMISSION_PRODUCTS_READ.to_owned(),
                            PERMISSION_PROPOSALS_PREPARE.to_owned(),
                        ],
                    )],
                    ..MintAgentKey::default()
                },
            )
            .await
            .unwrap();
        Self {
            turso,
            store,
            db,
            limits: RateLimiter::new(None),
            shop: shop.id,
            product,
            token: minted.token,
            key_id: minted.key.id,
            now: crate::auth::now(),
            keywords: None,
            spending: crate::research::Spending {
                caps: timada_research::SpendCaps {
                    user_usd_micros: 1_000_000,
                    platform_usd_micros: 10_000_000,
                },
                reuse_secs: 30 * 86_400,
                hold_wait: crate::research::HOLD_WAIT,
            },
            writers: None,
            live: None,
            media: crate::media::Media::in_memory("https://media.example"),
        }
    }

    async fn ask(&self, token: Option<&str>, body: Value) -> Answer {
        let authorization = token.map(|token| format!("Bearer {token}"));
        handle(
            &self.store,
            &self.db,
            &self.limits,
            Deps {
                keywords: self.keywords.as_ref(),
                research: Some(self.spending),
                writers: self.writers.as_ref(),
                writing: Some(crate::writer::Spending {
                    caps: timada_writer::SpendCaps {
                        shop_usd_micros: 5_000_000,
                        platform_usd_micros: 50_000_000,
                    },
                }),
                live: self.live.as_ref(),
                media: Some(&self.media),
                ..Deps::default()
            },
            authorization.as_deref(),
            body.to_string().as_bytes(),
            self.now,
        )
        .await
        .unwrap()
    }

    /// Calls a tool with Bob's key: whether it was refused, and what it
    /// answered (the JSON it said, or the sentence it refused with).
    async fn call(&self, name: &str, arguments: Value) -> (bool, Value) {
        self.call_with(&self.token, name, arguments).await
    }

    /// A key of Bob's that covers `permissions` in the shop: its token.
    async fn key(&self, permissions: &[&str]) -> String {
        timada_tenancy::Command(self.store.clone())
            .mint_agent_key(
                BOB,
                MintAgentKey {
                    label: "Ads".to_owned(),
                    shops: vec![(
                        self.shop.clone(),
                        permissions.iter().map(|held| (*held).to_owned()).collect(),
                    )],
                    ..MintAgentKey::default()
                },
            )
            .await
            .unwrap()
            .token
    }

    /// A key of Bob's that may spend, with `permissions` in the shop: its
    /// token and its id.
    async fn spender(&self, permissions: &[&str]) -> (String, String) {
        let minted = timada_tenancy::Command(self.store.clone())
            .mint_agent_key(
                BOB,
                MintAgentKey {
                    label: "Spender".to_owned(),
                    shops: vec![(
                        self.shop.clone(),
                        permissions.iter().map(|held| (*held).to_owned()).collect(),
                    )],
                    spends: true,
                },
            )
            .await
            .unwrap();
        (minted.token, minted.key.id)
    }

    /// What the key `key_id` last asked for today, as its log holds it.
    async fn last_call(&self, key_id: &str) -> timada_tenancy::AgentCall {
        timada_tenancy::Command(self.store.clone())
            .load_agent_calls(key_id, &timada_core::civil::format_date(self.now))
            .await
            .unwrap()
            .unwrap()
            .last
            .last()
            .cloned()
            .unwrap()
    }

    /// Calls a tool with the key `token`.
    async fn call_with(&self, token: &str, name: &str, arguments: Value) -> (bool, Value) {
        let answer = self
            .ask(
                Some(token),
                json!({
                    "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": { "name": name, "arguments": arguments },
                }),
            )
            .await;
        assert_eq!(answer.status, 200, "{answer:?}");
        let body = answer.body.unwrap();
        assert_eq!(body["id"], 7);
        let result = &body["result"];
        let said = result["content"][0]["text"].as_str().unwrap_or_else(|| {
            panic!("no text in {body}");
        });
        let refused = result["isError"].as_bool().unwrap();
        let value = serde_json::from_str(said).unwrap_or_else(|_| json!(said));
        (refused, value)
    }
}

#[tokio::test]
async fn nothing_is_answered_without_a_key_that_stands() {
    let rig = Rig::new().await;
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    for token in [
        None,
        Some("mk_nobody.0123456789012345678901234567890123"),
        Some(""),
    ] {
        let answer = rig.ask(token, ping.clone()).await;
        assert_eq!(answer.status, 401, "{token:?}");
        assert_eq!(answer.body.unwrap()["error"]["code"], -32001);
    }
    assert_eq!(rig.ask(Some(&rig.token), ping.clone()).await.status, 200);
    assert_eq!(bearer(Some("bearer  abc ")), Some("abc"));
    assert_eq!(bearer(Some("Basic abc")), None);
    assert_eq!(bearer(Some("Bearer ")), None);

    // Withdrawn: turned away from the next call on.
    timada_tenancy::Command(rig.store.clone())
        .withdraw_agent_key(BOB, &rig.key_id)
        .await
        .unwrap();
    assert_eq!(rig.ask(Some(&rig.token), ping).await.status, 401);
}

#[tokio::test]
async fn a_changed_key_answers_by_the_change_from_the_next_call_on() {
    let rig = Rig::new().await;
    let sales = || rig.call("sales_report", json!({ "shop": "acme-moto" }));
    assert!(sales().await.0);

    // Bob gives his key the orders: the token he gave the client stays.
    let tenancy = timada_tenancy::Command(rig.store.clone());
    let cover = |permissions: &[&str]| timada_tenancy::ChangeAgentKey {
        shops: vec![(
            rig.shop.clone(),
            permissions.iter().map(|p| (*p).to_owned()).collect(),
        )],
        spends: false,
    };
    tenancy
        .change_agent_key(
            BOB,
            &rig.key_id,
            cover(&[PERMISSION_PRODUCTS_READ, PERMISSION_ORDERS_READ]),
        )
        .await
        .unwrap();
    let (refused, said) = sales().await;
    assert!(!refused, "{said}");
    // Nothing sold yet: no country to tell, and no ad spend read.
    assert_eq!(said["by_country"]["countries"], json!([]));
    assert_eq!(said["by_country"]["ad_spend_of_no_country"], "0.00");
    assert_eq!(said["since_opened"]["countries"], json!([]));
    // No kind of channel either; the assistants told apart are named, and
    // visits are said not to be counted.
    assert_eq!(said["by_channel_kind"]["kinds"], json!([]));
    assert_eq!(said["by_channel_kind"]["ai_assistants"], json!([]));
    assert_eq!(
        said["by_channel_kind"]["ai_assistants_told_apart"][0],
        "ChatGPT"
    );
    assert_eq!(said["by_channel_kind"]["visits"], Value::Null);
    // How many products and landing pages a kind lists is said.
    assert_eq!(
        said["by_channel_kind"]["products_and_landing_pages_listed_a_kind"],
        10
    );

    // And takes them back.
    tenancy
        .change_agent_key(BOB, &rig.key_id, cover(&[PERMISSION_PRODUCTS_READ]))
        .await
        .unwrap();
    assert!(sales().await.0);
}

#[tokio::test]
async fn a_client_is_told_what_the_server_speaks_and_offers() {
    let rig = Rig::new().await;
    let token = Some(rig.token.as_str());
    let hello = rig
        .ask(
            token,
            json!({
                "jsonrpc": "2.0", "id": "a", "method": "initialize",
                "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } },
            }),
        )
        .await;
    let body = hello.body.unwrap();
    assert_eq!(body["id"], "a");
    // The revision the client asked for, when the server knows it.
    assert_eq!(body["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(body["result"]["serverInfo"]["name"], "timada");
    assert!(body["result"]["capabilities"]["tools"].is_object());
    let newer = rig
        .ask(
            token,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "2099-01-01" } }),
        )
        .await;
    assert_eq!(newer.body.unwrap()["result"]["protocolVersion"], PROTOCOL);

    // A notification is taken, and answered with nothing.
    let noted = rig
        .ask(
            token,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
    assert_eq!(
        noted,
        Answer {
            status: 202,
            body: None
        }
    );

    let listed = rig
        .ask(
            token,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        )
        .await;
    let body = listed.body.unwrap();
    let tools = body["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), TOOLS.len());
    let change = tools
        .iter()
        .find(|tool| tool["name"] == "propose_product_change")
        .unwrap();
    assert_eq!(change["annotations"]["readOnlyHint"], false);
    assert_eq!(
        change["inputSchema"]["required"],
        json!(["shop", "product_id", "reason"])
    );
    assert_eq!(
        change["inputSchema"]["properties"]["price"]["type"],
        "string"
    );
    // No tool approves, publishes, refunds or pays.
    for tool in TOOLS {
        for word in ["approve", "publish", "refund", "pay"] {
            assert!(!tool.name.contains(word), "{}", tool.name);
        }
        // A tool about a shop takes its slug first.
        assert_eq!(
            tool.permissions.is_empty(),
            tool.arguments.first().is_none_or(|first| first.0 != "shop"),
            "{}",
            tool.name
        );
    }

    let unknown = rig
        .ask(
            token,
            json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
        )
        .await;
    assert_eq!(unknown.body.unwrap()["error"]["code"], -32601);
    let garbage = handle(
        &rig.store,
        &rig.db,
        &rig.limits,
        Deps::default(),
        Some(&format!("Bearer {}", rig.token)),
        b"{",
        rig.now,
    )
    .await
    .unwrap();
    assert_eq!(garbage.status, 400);
    let batch = rig
        .ask(
            token,
            json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]),
        )
        .await;
    assert_eq!(batch.status, 400);
}

#[tokio::test]
async fn a_key_reads_what_it_covers_and_no_more() {
    let rig = Rig::new().await;
    let (refused, shops) = rig.call("list_shops", json!({})).await;
    assert!(!refused);
    assert_eq!(
        shops,
        json!({ "shops": [{
            "slug": "acme-moto",
            "name": "Acme Moto",
            "permissions": [PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE],
        }] })
    );
    let (refused, product) = rig
        .call(
            "get_product",
            json!({ "shop": "acme-moto", "product_id": rig.product }),
        )
        .await;
    assert!(!refused, "{product}");
    assert_eq!(product["name"], "Gants");
    assert_eq!(product["price"], "19.90");
    assert_eq!(product["currency"], "EUR");
    assert_eq!(product["kept_out_of_ads"], false);
    let (refused, categories) = rig
        .call("list_categories", json!({ "shop": "acme-moto" }))
        .await;
    assert!(!refused);
    assert_eq!(categories, json!({ "categories": [] }));

    // Bob reads the orders; his key was not given them.
    let (refused, why) = rig
        .call("sales_report", json!({ "shop": "acme-moto" }))
        .await;
    assert!(refused);
    assert_eq!(
        why,
        json!("The key does not cover orders:read in « acme-moto ».")
    );
    let (refused, why) = rig
        .call("list_products", json!({ "shop": "elsewhere" }))
        .await;
    assert!(refused);
    assert!(
        why.as_str()
            .unwrap()
            .starts_with("The key covers no shop « elsewhere »")
    );
    let (refused, why) = rig
        .call(
            "get_product",
            json!({ "shop": "acme-moto", "product_id": "nope" }),
        )
        .await;
    assert!(refused);
    assert_eq!(why, json!("No such product."));

    // What Bob loses, his key loses: a role without the catalog.
    let tenancy = timada_tenancy::Command(rig.store.clone());
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "preparer".to_owned(),
                label: "Preparer".to_owned(),
                permissions: vec![PERMISSION_PROPOSALS_PREPARE.to_owned()],
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "preparer")
        .await
        .unwrap();
    let (refused, why) = rig
        .call("list_categories", json!({ "shop": "acme-moto" }))
        .await;
    assert!(refused);
    assert_eq!(
        why,
        json!("The key's user no longer holds products:read in « acme-moto ».")
    );
    let (_, shops) = rig.call("list_shops", json!({})).await;
    assert_eq!(
        shops["shops"][0]["permissions"],
        json!([PERMISSION_PROPOSALS_PREPARE])
    );
    // And out of the shop, the key covers nothing.
    tenancy.revoke_member(ALICE, &rig.shop, BOB).await.unwrap();
    let (_, shops) = rig.call("list_shops", json!({})).await;
    assert_eq!(shops, json!({ "shops": [] }));

    // Every call is on the key's log of the day, refused or not.
    let day = timada_core::civil::format_date(rig.now);
    let log = tenancy
        .load_agent_calls(&rig.key_id, &day)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(log.count, 9);
    assert_eq!(log.last[0].tool, "list_shops");
    assert_eq!(log.last[3].tool, "sales_report");
    assert_eq!(
        (log.last[3].tenant_id.as_str(), log.last[3].ok),
        (rig.shop.as_str(), false)
    );
    assert_eq!(
        tenancy.agent_key_last_day(&rig.key_id).await.unwrap(),
        Some(day)
    );
}

/// A key covers a shop by its id (#922): the shop that moved to another
/// address is listed under it, and the slug it left still names it.
#[tokio::test]
async fn a_key_follows_its_shop_to_another_address() {
    let rig = Rig::new().await;
    let tenancy = timada_tenancy::Command(rig.store.clone());
    tenancy
        .change_tenant_slug(ALICE, &rig.shop, "globex-moto")
        .await
        .unwrap();
    let (_, shops) = rig.call("list_shops", json!({})).await;
    assert_eq!(shops["shops"][0]["slug"], "globex-moto");
    for slug in ["globex-moto", "acme-moto"] {
        let (refused, product) = rig
            .call(
                "get_product",
                json!({ "shop": slug, "product_id": rig.product }),
            )
            .await;
        assert!(!refused, "{slug}: {product}");
        assert_eq!(product["name"], "Gants");
    }
    // Both are on the key's log as calls about the shop.
    let day = timada_core::civil::format_date(rig.now);
    let log = tenancy
        .load_agent_calls(&rig.key_id, &day)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(log.last.len(), 3);
    assert!(
        log.last
            .iter()
            .filter(|call| call.tool == "get_product")
            .all(|call| call.tenant_id == rig.shop)
    );
}

#[tokio::test]
async fn what_an_agent_prepares_waits_for_a_person() {
    let rig = Rig::new().await;
    let (refused, prepared) = rig
        .call(
            "propose_product_change",
            json!({
                "shop": "acme-moto",
                "product_id": rig.product,
                "name": "Gants moto été",
                "price": "24,5",
                "reason": "The keyword « gants moto été » has 2,400 searches a month.",
            }),
        )
        .await;
    assert!(!refused, "{prepared}");
    assert_eq!(prepared["status"], "waiting");
    let id = prepared["proposal_id"].as_str().unwrap();
    let proposal = timada_proposals::Command::new(rig.store.clone(), &rig.shop)
        .load_proposal(id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proposal.status, ProposalStatus::Waiting);
    // Under the user's name, with the key as what prepared it.
    assert_eq!(proposal.prepared_by, BOB);
    assert_eq!(proposal.source, "agent Claude");
    assert_eq!(proposal.changes.len(), 2);
    assert_eq!(proposal.change("price").unwrap().after, "24.50");
    // Nothing changed in the shop.
    let product = timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .load_product(&rig.product)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(product.name, "Gants");
    assert_eq!(product.price.unwrap().amount_cents, 1990);

    // A new category, to be created as a draft once approved.
    let (refused, prepared) = rig
        .call(
            "propose_category",
            json!({ "shop": "acme-moto", "name": "Gants moto", "reason": "From the study's tree." }),
        )
        .await;
    assert!(!refused, "{prepared}");

    // What the shop would refuse is told to the agent, in its words.
    let (refused, why) = rig
        .call(
            "propose_product_change",
            json!({ "shop": "acme-moto", "product_id": rig.product, "price": "cheap", "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert!(why.as_str().unwrap().starts_with("Not prepared:"), "{why}");
    // Keeping a product out of ads needs the ads' numbers, which this key
    // was not given.
    let (refused, why) = rig
        .call(
            "propose_ads_exclusion",
            json!({ "shop": "acme-moto", "product_id": rig.product, "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert_eq!(
        why,
        json!("The key does not cover orders:read in « acme-moto ».")
    );

    // Arguments that do not fit are the client's mistake, not an answer.
    let answer = rig
        .ask(
            Some(&rig.token),
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": { "name": "propose_product_change", "arguments": { "shop": "acme-moto", "product_id": rig.product, "reason": "x" } },
            }),
        )
        .await;
    assert_eq!(answer.body.unwrap()["error"]["code"], -32602);
    let answer = rig
        .ask(
            Some(&rig.token),
            json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "approve_proposal" } }),
        )
        .await;
    assert_eq!(answer.body.unwrap()["error"]["message"], "No such tool.");
}

#[tokio::test]
async fn an_agent_proposes_where_things_sit_and_what_leaves_the_shop() {
    use timada_catalog::{CreateCategory, DefineVariant, OptionSelection};

    let rig = Rig::new().await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let mut categories: Vec<String> = Vec::new();
    for (name, parent) in [("Chaussures", None), ("Bottes", None), ("Vrac", Some(0))] {
        let parent_id = parent.map(|at: usize| categories[at].clone());
        let made = catalog
            .create_category(
                ALICE,
                CreateCategory {
                    name: name.to_owned(),
                    slug: None,
                    parent_id,
                },
            )
            .await
            .unwrap();
        categories.push(made.id);
    }
    let (chaussures, bottes, vrac) = (&categories[0], &categories[1], &categories[2]);
    catalog
        .categorize_product(ALICE, &rig.product, vrac)
        .await
        .unwrap();
    timada_catalog::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();

    // A product moves, alone or with others.
    let (refused, moved) = rig
        .call(
            "propose_product_change",
            json!({ "shop": "acme-moto", "product_id": rig.product, "category_id": bottes, "reason": "Misfiled." }),
        )
        .await;
    assert!(!refused, "{moved}");
    let proposal = proposals
        .load_proposal(moved["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proposal.change("categories").unwrap().before, *vrac);
    assert_eq!(proposal.change("categories").unwrap().after, *bottes);
    // Named for the person who reads it.
    assert_eq!(proposal.facts[0].label, "Moves to");
    assert_eq!(proposal.facts[0].value, "Bottes");
    let (refused, batch) = rig
        .call(
            "propose_product_changes",
            json!({
                "shop": "acme-moto", "reason": "Misfiled.",
                "changes": [{ "product_id": rig.product, "category_id": chaussures }],
            }),
        )
        .await;
    assert!(!refused, "{batch}");
    assert_eq!(batch["prepared"].as_array().unwrap().len(), 1, "{batch}");
    let (refused, why) = rig
        .call(
            "propose_product_change",
            json!({ "shop": "acme-moto", "product_id": rig.product, "category_id": "01NOSUCH", "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert!(why.as_str().unwrap().starts_with("Not prepared:"), "{why}");

    // A category moves under another, takes questions and leaves the ads.
    let (refused, placed) = rig
        .call(
            "propose_category_change",
            json!({
                "shop": "acme-moto", "category_id": bottes, "parent_id": chaussures,
                "kept_out_of_ads": true,
                "questions": [{ "question": "Quelle pointure ?", "answer": "Prenez votre taille." }],
                "reason": "One tree for footwear.",
            }),
        )
        .await;
    assert!(!refused, "{placed}");
    let proposal = proposals
        .load_proposal(placed["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proposal.change("parent").unwrap().after, *chaussures);
    assert_eq!(proposal.change("ads").unwrap().after, "kept out");
    assert_eq!(
        proposal.change("questions").unwrap().after,
        "Quelle pointure ?\nPrenez votre taille."
    );
    assert_eq!(proposal.facts[0].value, "Chaussures");
    // To the top level: an empty parent, which is not no parent given.
    let (refused, top) = rig
        .call(
            "propose_category_change",
            json!({ "shop": "acme-moto", "category_id": vrac, "parent_id": "", "reason": "x" }),
        )
        .await;
    assert!(!refused, "{top}");
    let (refused, why) = rig
        .call(
            "propose_category_change",
            json!({ "shop": "acme-moto", "category_id": chaussures, "parent_id": chaussures, "reason": "x" }),
        )
        .await;
    assert!(refused, "{why}");

    // A category with others under it is not retired; an emptied one is,
    // and one that still holds products says so.
    let (refused, why) = rig
        .call(
            "propose_category_removal",
            json!({ "shop": "acme-moto", "category_id": chaussures, "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert!(why.as_str().unwrap().contains("1 live categories"), "{why}");
    let (refused, retired) = rig
        .call(
            "propose_category_removal",
            json!({ "shop": "acme-moto", "category_id": vrac, "reason": "A throwaway." }),
        )
        .await;
    assert!(!refused, "{retired}");
    assert_eq!(retired["products_filed_under_it"], 1);
    assert!(
        retired["marked"][0]
            .as_str()
            .unwrap()
            .contains("1 products")
    );

    // A product leaves, or some of its variants do.
    let (refused, gone) = rig
        .call(
            "propose_product_removal",
            json!({ "shop": "acme-moto", "product_id": rig.product, "reason": "Not wanted." }),
        )
        .await;
    assert!(!refused, "{gone}");
    let proposal = proposals
        .load_proposal(gone["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proposal.change("removed").unwrap().after, "yes");

    let sized = catalog
        .create_product(
            ALICE,
            CreateProduct {
                name: "Bottes cuir".to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap()
        .id;
    let size = catalog
        .define_option(
            ALICE,
            &sized,
            "Taille",
            vec!["42".to_owned(), "47".to_owned()],
        )
        .await
        .unwrap();
    let mut variants = Vec::new();
    for (value, cents) in [("42", 6_290), ("47", 18_090)] {
        let id = catalog
            .define_variant(
                ALICE,
                &sized,
                DefineVariant {
                    selections: vec![OptionSelection {
                        option_id: size.clone(),
                        value: value.to_owned(),
                    }],
                    sku: None,
                    amount_cents: cents,
                    currency: "EUR".to_owned(),
                    image_id: None,
                },
            )
            .await
            .unwrap();
        variants.push(id);
    }
    let (refused, fewer) = rig
        .call(
            "propose_product_removal",
            json!({ "shop": "acme-moto", "product_id": sized, "variant_ids": [variants[1]], "reason": "Three times the others' price." }),
        )
        .await;
    assert!(!refused, "{fewer}");
    let proposal = proposals
        .load_proposal(fewer["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proposal.changes.len(), 1);
    assert_eq!(
        proposal.changes[0].field,
        format!("variant:{}", variants[1])
    );
    assert_eq!(proposal.changes[0].after, "(removed)");
    // Which one goes, in a shopper's words.
    assert_eq!(proposal.facts[0].value, "47, 180.90 EUR");
    assert_eq!(proposal.facts[1].value, "1");
    // Every variant is the product itself; one it does not have is no
    // variant.
    for named in [json!(variants), json!(["01NOSUCH"]), json!([])] {
        let answer = rig
            .ask(
                Some(&rig.token),
                json!({
                    "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": { "name": "propose_product_removal", "arguments": { "shop": "acme-moto", "product_id": sized, "variant_ids": named, "reason": "x" } },
                }),
            )
            .await;
        let body = answer.body.unwrap();
        assert!(
            body["error"].is_object() || body["result"]["isError"] == true,
            "{body}"
        );
    }
    // Nothing of all this changed the shop.
    let held = catalog.load_product(&sized).await.unwrap().unwrap();
    assert_eq!(held.variants.len(), 2);
    let held = catalog.load_category(vrac).await.unwrap().unwrap();
    assert!(!held.archived);
}

#[tokio::test]
async fn a_product_is_read_whole_and_the_list_says_what_each_lacks() {
    use timada_catalog::{AddImage, CreateCategory, DefineVariant, OptionSelection, VariantCost};
    use timada_core::picture::{Picture, RenditionFile};

    let rig = Rig::new().await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let boots = catalog
        .create_product(
            ALICE,
            CreateProduct {
                name: "Bottes cuir".to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap()
        .id;
    let category = catalog
        .create_category(
            ALICE,
            CreateCategory {
                name: "Bottes".to_owned(),
                slug: None,
                parent_id: None,
            },
        )
        .await
        .unwrap()
        .id;
    catalog
        .categorize_product(ALICE, &boots, &category)
        .await
        .unwrap();
    catalog
        .describe_product(ALICE, &boots, "Des bottes en cuir pleine fleur.")
        .await
        .unwrap();
    for (name, value) in [("Matière", "Cuir"), ("Origin", "CN")] {
        catalog
            .set_attribute(ALICE, &boots, name, value)
            .await
            .unwrap();
    }
    let file = RenditionFile {
        width: 900,
        height: 600,
        size: 1_000,
        sha256: [7; 32],
    };
    catalog
        .add_image(
            ALICE,
            &boots,
            AddImage {
                image_id: "01PICTURE".to_owned(),
                picture: Picture {
                    width: 900,
                    height: 600,
                    listing: file,
                    page: file,
                },
                alt: String::new(),
            },
        )
        .await
        .unwrap();
    let size = catalog
        .define_option(
            ALICE,
            &boots,
            "Taille",
            vec!["42".to_owned(), "47".to_owned()],
        )
        .await
        .unwrap();
    let mut variants = Vec::new();
    for (value, cents) in [("42", 6_290), ("47", 18_090)] {
        let id = catalog
            .define_variant(
                ALICE,
                &boots,
                DefineVariant {
                    selections: vec![OptionSelection {
                        option_id: size.clone(),
                        value: value.to_owned(),
                    }],
                    sku: Some(format!("BOT-{value}")),
                    amount_cents: cents,
                    currency: "EUR".to_owned(),
                    image_id: None,
                },
            )
            .await
            .unwrap();
        variants.push(id);
    }
    catalog
        .set_variant_costs(
            ALICE,
            &boots,
            &[VariantCost {
                variant_id: variants[0].clone(),
                amount_cents: Some(2_000),
            }],
        )
        .await
        .unwrap();
    timada_catalog::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();

    let (refused, product) = rig
        .call(
            "get_product",
            json!({ "shop": "acme-moto", "product_id": boots }),
        )
        .await;
    assert!(!refused, "{product}");
    assert_eq!(product["status"], "draft");
    assert_eq!(
        product["attributes"],
        json!([{ "name": "Matière", "value": "Cuir" }, { "name": "Origin", "value": "CN" }])
    );
    assert_eq!(product["options"][0]["name"], "Taille");
    assert_eq!(product["options"][0]["values"], json!(["42", "47"]));
    assert_eq!(product["category_ids"], json!([category]));
    // Which variant is which, and what each costs.
    let dear = &product["variants"][1];
    assert_eq!(dear["id"], json!(variants[1]));
    assert_eq!(dear["price"], "180.90");
    assert_eq!(
        dear["selections"],
        json!([{ "option": "Taille", "value": "47" }])
    );
    assert_eq!(dear["label"], "47");
    assert_eq!(dear["sku"], "BOT-47");
    assert_eq!(dear["on_sale"], true);
    assert_eq!(dear["in_stock"], true);
    assert_eq!(dear["cost"], Value::Null);
    assert_eq!(product["variants"][0]["cost"], "20.00");
    assert_eq!(
        product["images"],
        json!([{
            "id": "01PICTURE",
            "url": format!("https://media.example/{}/1200/01PICTURE.webp", rig.shop),
            "alt": "",
            "width": 900,
            "height": 600,
        }])
    );
    // A draft is in no feed: its margins are read from its price all the
    // same, where the shop said what the thing costs.
    assert_eq!(product["margins"].as_array().unwrap().len(), 2, "{product}");
    assert!(product["margins"][0]["margin"].is_string(), "{product}");
    assert_eq!(product["margins"][1]["margin"], Value::Null);

    // The list, a page at a time.
    let (refused, listed) = rig
        .call(
            "list_products",
            json!({ "shop": "acme-moto", "details": true }),
        )
        .await;
    assert!(!refused, "{listed}");
    assert_eq!(listed["more"], false);
    assert_eq!(listed["cursor"], Value::Null);
    let rows = listed["products"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let row = rows.iter().find(|row| row["id"] == json!(boots)).unwrap();
    assert_eq!(row["description"], "Des bottes en cuir pleine fleur.");
    assert_eq!(row["description_chars"], 32);
    assert_eq!(row["attributes"], 2);
    assert_eq!(row["pictures"], 1);
    assert_eq!(row["lacks"], json!(["meta_title", "meta_description"]));
    // Only what lacks a description: the rig's own product.
    let (refused, lacking) = rig
        .call(
            "list_products",
            json!({ "shop": "acme-moto", "missing": "description" }),
        )
        .await;
    assert!(!refused, "{lacking}");
    assert_eq!(lacking["read"], 2);
    let rows = lacking["products"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(rig.product));
    assert!(
        rows[0]["lacks"]
            .as_array()
            .unwrap()
            .contains(&json!("picture"))
    );
    for arguments in [
        json!({ "shop": "acme-moto", "missing": "taste" }),
        json!({ "shop": "acme-moto", "cursor": "nowhere" }),
    ] {
        let answer = rig
            .ask(
                Some(&rig.token),
                json!({
                    "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": { "name": "list_products", "arguments": arguments },
                }),
            )
            .await;
        assert_eq!(answer.body.unwrap()["error"]["code"], -32602);
    }

    // Facts are set, changed and removed, and a picture is described.
    let (refused, prepared) = rig
        .call(
            "propose_product_change",
            json!({
                "shop": "acme-moto", "product_id": boots,
                "attributes": [
                    { "name": "Matière", "value": "Cuir pleine fleur" },
                    { "name": "Origin" },
                    { "name": "Hauteur du talon", "value": "3 cm" },
                ],
                "image_alts": [{ "image_id": "01PICTURE", "alt": "Bottes en cuir noir, de profil" }],
                "reason": "The supplier's facts, cleaned.",
            }),
        )
        .await;
    assert!(!refused, "{prepared}");
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let id = prepared["proposal_id"].as_str().unwrap();
    let waiting = proposals.load_proposal(id).await.unwrap().unwrap();
    assert_eq!(waiting.changes.len(), 4);
    assert_eq!(waiting.change("attribute:Origin").unwrap().before, "CN");
    assert_eq!(waiting.change("attribute:Origin").unwrap().after, "");
    assert_eq!(
        waiting.change("attribute:Hauteur du talon").unwrap().before,
        ""
    );
    crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
        .await
        .unwrap();
    crate::proposals::apply::settle(
        &rig.store,
        &crate::google::Google::new(None, &Default::default()),
        &rig.shop,
        id,
    )
    .await
    .unwrap();
    let cleaned = catalog.load_product(&boots).await.unwrap().unwrap();
    let facts: Vec<(&str, &str)> = cleaned
        .attributes
        .iter()
        .map(|fact| (fact.name.as_str(), fact.value.as_str()))
        .collect();
    assert_eq!(
        facts,
        vec![
            ("Matière", "Cuir pleine fleur"),
            ("Hauteur du talon", "3 cm")
        ]
    );
    assert_eq!(cleaned.images[0].alt, "Bottes en cuir noir, de profil");
    assert_eq!(
        proposals.load_proposal(id).await.unwrap().unwrap().status,
        ProposalStatus::Applied
    );

    // The same in bulk, a fact an entry; a picture the product does not
    // have is refused.
    let (refused, batch) = rig
        .call(
            "propose_product_changes",
            json!({
                "shop": "acme-moto", "reason": "Cleaning.",
                "changes": [
                    { "product_id": boots, "attribute": "Matière", "attribute_value": "Cuir" },
                    { "product_id": boots, "attribute": "Hauteur du talon" },
                ],
            }),
        )
        .await;
    assert!(!refused, "{batch}");
    assert_eq!(batch["prepared"].as_array().unwrap().len(), 1, "{batch}");
    let (refused, why) = rig
        .call(
            "propose_product_change",
            json!({
                "shop": "acme-moto", "product_id": boots,
                "image_alts": [{ "image_id": "01NOSUCH", "alt": "x" }],
                "reason": "x",
            }),
        )
        .await;
    assert!(refused, "{why}");

    // How the shop prices what it imports: the rule a shop starts with,
    // in words and in numbers, before it chose a market to buy for.
    let shop = timada_tenancy::Command(rig.store.clone())
        .load_tenant(&rig.shop)
        .await
        .unwrap()
        .unwrap();
    let settings = super::products::supplier_settings(&shop);
    assert_eq!(settings["buys_for"], Value::Null);
    let rule = shop.aliexpress_pricing.as_ref().unwrap();
    assert_eq!(
        settings["pricing_rule"]["in_words"],
        json!(crate::app::t::slug::aliexpress::pricing_label(
            Some(rule),
            "EUR"
        ))
    );
    assert_eq!(
        settings["pricing_rule"]["above"]["multiplier"],
        json!(f64::from(rule.above.multiplier_bps) / 10_000.0)
    );
    assert_eq!(
        settings["pricing_rule"]["bands"].as_array().unwrap().len(),
        rule.bands.len()
    );

    // Still the supplier's title: what an import filled and nobody
    // renamed since. The rig's own product was made by hand.
    let links = timada_aliexpress::Command::new(rig.store.clone(), &rig.shop);
    let link_id = links.request_import(ALICE, "1005001").await.unwrap();
    links
        .record_import(ALICE, &link_id, &boots, Vec::new())
        .await
        .unwrap();
    timada_aliexpress::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let own_name = async || {
        let (refused, listed) = rig
            .call(
                "list_products",
                json!({ "shop": "acme-moto", "missing": "own_name" }),
            )
            .await;
        assert!(!refused, "{listed}");
        assert_eq!(listed["read"], 2);
        listed["products"].as_array().unwrap().clone()
    };
    let rows = own_name().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["id"], json!(boots));
    assert_eq!(rows[0]["renamed"], false);
    catalog
        .rename_product(ALICE, &boots, "Bottes de moto en cuir noir")
        .await
        .unwrap();
    assert_eq!(own_name().await, Vec::<Value>::new());
}

#[tokio::test]
async fn a_corrected_proposal_replaces_the_first_and_a_key_takes_its_own_back() {
    let rig = Rig::new().await;
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let shown = async || {
        timada_proposals::read_model_subscription::<Evento>(rig.db.clone())
            .run_once(&rig.store)
            .await
            .unwrap();
    };
    let describe = async |text: &str| {
        let (refused, prepared) = rig
            .call(
                "propose_product_change",
                json!({ "shop": "acme-moto", "product_id": rig.product, "description": text, "reason": "A description." }),
            )
            .await;
        assert!(!refused, "{prepared}");
        shown().await;
        prepared
    };
    let status = async |id: &str| proposals.load_proposal(id).await.unwrap().unwrap();

    let first = describe("Des gants en cuire.").await;
    let first_id = first["proposal_id"].as_str().unwrap().to_owned();
    assert_eq!(first["replaced"], Value::Null);
    // The corrected text stands in place of the first: one waits, not two.
    let second = describe("Des gants en cuir.").await;
    let second_id = second["proposal_id"].as_str().unwrap().to_owned();
    assert_eq!(second["replaced"], json!([first_id]));
    let withdrawn = status(&first_id).await;
    assert_eq!(withdrawn.status, ProposalStatus::Withdrawn);
    assert_eq!(
        withdrawn.note,
        format!("Replaced by the proposal {second_id}.")
    );
    assert_eq!(status(&second_id).await.status, ProposalStatus::Waiting);

    // What a person wrote about the same field is never withdrawn by a key.
    let by_hand = crate::proposals::prepare(
        &rig.store,
        &rig.shop,
        ALICE,
        crate::proposals::Draft {
            kind: "product".to_owned(),
            subject_id: rig.product.clone(),
            values: vec![("description".to_owned(), "Mes gants.".to_owned())],
            reason: "Mine.".to_owned(),
            source: timada_proposals::SOURCE_PERSON.to_owned(),
            ..Default::default()
        },
        rig.now,
    )
    .await
    .unwrap();
    shown().await;
    let third = describe("Des gants en cuir souple.").await;
    let third_id = third["proposal_id"].as_str().unwrap().to_owned();
    assert_eq!(third["replaced"], json!([second_id]));
    assert_eq!(status(&by_hand).await.status, ProposalStatus::Waiting);
    let (refused, why) = rig
        .call(
            "withdraw_proposal",
            json!({ "shop": "acme-moto", "proposal_id": by_hand }),
        )
        .await;
    assert!(refused);
    assert!(
        why.as_str()
            .unwrap()
            .starts_with("Not withdrawn: only the key"),
        "{why}"
    );

    // A proposal that changes other fields too is not dropped for one of
    // them: the new one is refused, with the earlier one's id.
    let (refused, both) = rig
        .call(
            "propose_product_change",
            json!({ "shop": "acme-moto", "product_id": rig.product, "name": "Gants cuir", "price": "24.90", "reason": "x" }),
        )
        .await;
    assert!(!refused, "{both}");
    let both_id = both["proposal_id"].as_str().unwrap().to_owned();
    shown().await;
    let (refused, why) = rig
        .call(
            "propose_product_change",
            json!({ "shop": "acme-moto", "product_id": rig.product, "price": "22.90", "reason": "x" }),
        )
        .await;
    assert!(refused);
    let why = why.as_str().unwrap();
    assert!(
        why.contains(&both_id) && why.contains("name") && why.contains("price"),
        "{why}"
    );
    // The bulk tool says the same of that product, and prepares nothing.
    let (refused, batch) = rig
        .call(
            "propose_product_changes",
            json!({ "shop": "acme-moto", "reason": "x", "changes": [{ "product_id": rig.product, "price": "22.90" }] }),
        )
        .await;
    assert!(!refused, "{batch}");
    assert_eq!(batch["prepared"], json!([]));
    assert!(
        batch["left_out"][0]["why"]
            .as_str()
            .unwrap()
            .contains(&both_id)
    );
    // Giving every field again replaces it.
    let (refused, again) = rig
        .call(
            "propose_product_change",
            json!({ "shop": "acme-moto", "product_id": rig.product, "name": "Gants cuir", "price": "22.90", "reason": "x" }),
        )
        .await;
    assert!(!refused, "{again}");
    assert_eq!(again["replaced"], json!([both_id]));
    let again_id = again["proposal_id"].as_str().unwrap().to_owned();
    shown().await;

    // What waits about the product, and of which kind, in one call each.
    let (refused, about) = rig
        .call(
            "list_proposals",
            json!({ "shop": "acme-moto", "subject_id": rig.product }),
        )
        .await;
    assert!(!refused, "{about}");
    let ids: Vec<&str> = about["waiting"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 3, "{about}");
    for id in [&again_id, &third_id, &by_hand] {
        assert!(ids.contains(&id.as_str()), "{about}");
    }
    let yours = |id: &str| {
        about["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == json!(id))
            .unwrap()["yours"]
            .clone()
    };
    assert_eq!(yours(&again_id), true);
    assert_eq!(yours(&by_hand), false);
    let (_, categories) = rig
        .call(
            "list_proposals",
            json!({ "shop": "acme-moto", "kind": "category" }),
        )
        .await;
    assert_eq!(categories["waiting"], json!([]));
    let (_, products) = rig
        .call(
            "list_proposals",
            json!({ "shop": "acme-moto", "kind": "product" }),
        )
        .await;
    assert_eq!(products["waiting"].as_array().unwrap().len(), 3);
    assert_eq!(products["more"], false);

    // A mistake with nothing to put in its place is taken back.
    let (refused, taken) = rig
        .call(
            "withdraw_proposal",
            json!({ "shop": "acme-moto", "proposal_id": again_id, "reason": "Wrong product." }),
        )
        .await;
    assert!(!refused, "{taken}");
    assert_eq!(taken["status"], "withdrawn");
    let gone = status(&again_id).await;
    assert_eq!(gone.status, ProposalStatus::Withdrawn);
    assert_eq!(gone.note, "Wrong product.");
    let (refused, why) = rig
        .call(
            "withdraw_proposal",
            json!({ "shop": "acme-moto", "proposal_id": again_id }),
        )
        .await;
    assert!(refused);
    assert_eq!(why, json!("Not withdrawn: it was answered already."));
    // Another key of the same user is not the key that prepared it.
    let other = rig
        .key(&[PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let (refused, why) = rig
        .call_with(
            &other,
            "withdraw_proposal",
            json!({ "shop": "acme-moto", "proposal_id": third_id }),
        )
        .await;
    assert!(refused, "{why}");
    assert_eq!(status(&third_id).await.status, ProposalStatus::Waiting);
}

#[tokio::test]
async fn an_agent_proposes_what_the_shop_says_of_itself() {
    use timada_tenancy::{PERMISSION_PAGES_READ, PERMISSION_SHIPPING_MANAGE};

    let rig = Rig::new().await;
    let tenancy = timada_tenancy::Command(rig.store.clone());
    let held = [
        PERMISSION_PROPOSALS_PREPARE,
        PERMISSION_PAGES_READ,
        PERMISSION_SHIPPING_MANAGE,
    ];
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "setup".to_owned(),
                label: "Setup".to_owned(),
                permissions: held.iter().map(|held| (*held).to_owned()).collect(),
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "setup")
        .await
        .unwrap();
    let token = rig.key(&held).await;
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let pages = timada_pages::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    // Alice approves what `prepared` names, and the saga makes it: twice,
    // as two nodes would.
    let approved = async |prepared: &Value| {
        let id = prepared["proposal_id"].as_str().unwrap().to_owned();
        let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
        crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
            .await
            .unwrap();
        for _ in 0..2 {
            crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &id)
                .await
                .unwrap();
        }
        let settled = proposals.load_proposal(&id).await.unwrap().unwrap();
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        waiting
    };
    let call = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        rig.call_with(&token, name, arguments).await
    };

    // The shop's name; its address stays.
    let (refused, prepared) = call(
        "propose_shop_name",
        json!({ "name": "  Acme Moto Paris ", "reason": "What the owner calls it." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.kind, "shop_name");
    assert_eq!(waiting.change("name").unwrap().before, "Acme Moto");
    let shop = tenancy.load_tenant(&rig.shop).await.unwrap().unwrap();
    assert_eq!(shop.name, "Acme Moto Paris");
    assert_eq!(shop.slug, "acme-moto");

    // Return terms and a way to ship: what the launch path asks for.
    let (refused, before) = call("list_shipping", json!({})).await;
    assert!(!refused, "{before}");
    assert_eq!(before["shipping_methods"], json!([]));
    assert_eq!(before["return_terms"], Value::Null);
    let (refused, why) = call(
        "propose_return_terms",
        json!({ "days": 0, "paid_by": "shop", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    let (refused, prepared) = call(
        "propose_return_terms",
        json!({ "days": 30, "paid_by": "Shop", "reason": "What the supplier's own terms allow." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    approved(&prepared).await;
    let terms = orders.return_policy().await.unwrap().unwrap();
    assert_eq!((terms.days, terms.free), (30, true));
    let (refused, prepared) = call(
        "propose_shipping_method",
        json!({
            "name": "Colissimo", "price": "4,9", "currency": "eur",
            "countries": "fr, BE fr", "free_above": "50",
            "reason": "What delivery costs the shop, rounded.",
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.subject_name, "Colissimo");
    assert_eq!(waiting.change("shipping_price").unwrap().after, "4.90");
    assert_eq!(waiting.change("countries").unwrap().after, "BE, FR");
    // Approved once, seen twice: one method.
    let (_, after) = call("list_shipping", json!({})).await;
    assert_eq!(after["shipping_methods"].as_array().unwrap().len(), 1);
    let method = &after["shipping_methods"][0];
    assert_eq!(method["name"], "Colissimo");
    assert_eq!(method["price"], "4.90");
    assert_eq!(method["currency"], "EUR");
    assert_eq!(method["countries"], json!(["BE", "FR"]));
    assert_eq!(method["free_above"], "50.00");
    assert_eq!(
        after["return_terms"],
        json!({ "days": 30, "paid_by": "shop" })
    );

    // A page: written as a draft, then changed.
    let (refused, prepared) = call(
        "propose_page",
        json!({
            "title": "Mentions légales", "body": "# Éditeur\n\nAcme Moto SAS.",
            "reason": "Assumes the company named on the invoices.",
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.kind, "new_page");
    assert_eq!(waiting.subject_name, "Mentions légales");
    timada_pages::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, listed) = call("list_pages", json!({})).await;
    assert!(!refused, "{listed}");
    let rows = listed["pages"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["title"], "Mentions légales");
    assert_eq!(rows[0]["slug"], "mentions-legales");
    // Nothing an agent writes is published.
    assert_eq!(rows[0]["published"], false);
    let page_id = rows[0]["id"].as_str().unwrap().to_owned();
    let (refused, prepared) = call(
        "propose_page",
        json!({
            "page_id": page_id, "body": "# Éditeur\n\nAcme Moto SAS, Paris.",
            "meta_description": "Qui édite la boutique.",
            "reason": "The city was missing.",
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    approved(&prepared).await;
    let (refused, read) = call("get_page", json!({ "page_id": page_id })).await;
    assert!(!refused, "{read}");
    assert_eq!(read["body"], "# Éditeur\n\nAcme Moto SAS, Paris.");
    assert_eq!(read["meta_description"], "Qui édite la boutique.");
    assert_eq!(read["title"], "Mentions légales");
    assert!(!pages.load_page(&page_id).await.unwrap().unwrap().published);

    // The price rule: read, proposed whole, approved, read again.
    let (refused, why) = call(
        "propose_pricing_rule",
        json!({ "above": { "multiplier": 2 }, "reason": "x" }),
    )
    .await;
    assert!(refused, "a key without the AliExpress settings: {why}");
    let pricing = [
        PERMISSION_PROPOSALS_PREPARE,
        timada_tenancy::PERMISSION_ALIEXPRESS_MANAGE,
    ];
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "pricing".to_owned(),
                label: "Pricing".to_owned(),
                // What the first key holds too: it goes on calling below.
                permissions: held
                    .iter()
                    .chain(&pricing)
                    .map(|held| (*held).to_owned())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "pricing")
        .await
        .unwrap();
    let pricer = rig.key(&pricing).await;
    let priced = async |arguments: Value| {
        let mut arguments = arguments;
        arguments["shop"] = json!("acme-moto");
        rig.call_with(&pricer, "propose_pricing_rule", arguments)
            .await
    };
    // A multiplier below the cost is no rule: nothing is prepared.
    let (refused, why) = priced(json!({ "above": { "multiplier": "0.9" }, "reason": "x" })).await;
    assert!(refused, "{why}");
    let (refused, prepared) = priced(json!({
        "bands": [
            { "up_to_cost": "25", "multiplier": 2.5, "rounding": "99" },
            { "up_to_cost": "10,00", "multiplier": "3", "plus": "1" },
        ],
        "above": { "multiplier": "1.8", "rounding": "whole" },
        "reason": "Cheap items carry the fixed costs; nothing sold yet, so no price moves.",
    }))
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.kind, "pricing_rule");
    let change = waiting.change("pricing_rule").unwrap();
    assert!(
        change.before.ends_with("above: x1.30 +0.00 round 90"),
        "{}",
        change.before
    );
    assert_eq!(
        change.after,
        "up to 10.00: x3.00 +1.00 round cent\nup to 25.00: x2.50 +0.00 round 99\nabove: x1.80 +0.00 round whole"
    );
    let shop = tenancy.load_tenant(&rig.shop).await.unwrap().unwrap();
    let rule = shop.aliexpress_pricing.as_ref().unwrap();
    assert_eq!(rule.bands.len(), 2);
    assert_eq!(rule.price(1_000), 3_100);
    assert_eq!(rule.price(2_000), 5_099);
    assert_eq!(rule.price(10_000), 18_000);
    let (refused, settings) = rig
        .call_with(&pricer, "supplier_settings", json!({ "shop": "acme-moto" }))
        .await;
    assert!(!refused, "{settings}");
    assert_eq!(settings["pricing_rule"]["above"]["rounding"], "whole");
    // The same rule again changes nothing: there is nothing to approve.
    let (refused, why) = priced(json!({
        "bands": [
            { "up_to_cost": "10", "multiplier": "3", "plus": "1.00" },
            { "up_to_cost": "25", "multiplier": "2.5", "rounding": "99" },
        ],
        "above": { "multiplier": "1.8", "rounding": "whole" },
        "reason": "x",
    }))
    .await;
    assert!(refused, "{why}");

    // What does not read is the client's mistake, and nothing is prepared.
    for (name, arguments) in [
        (
            "propose_page",
            json!({ "shop": "acme-moto", "body": "No title.", "reason": "x" }),
        ),
        (
            "propose_shipping_method",
            json!({ "shop": "acme-moto", "name": "Free", "reason": "x" }),
        ),
        (
            "propose_page",
            json!({ "shop": "acme-moto", "page_id": page_id, "slug": "legal", "reason": "x" }),
        ),
    ] {
        let answer = rig
            .ask(
                Some(&token),
                json!({
                    "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": { "name": name, "arguments": arguments },
                }),
            )
            .await;
        assert_eq!(answer.body.unwrap()["error"]["code"], -32602, "{name}");
    }
    // A key without the pages does not read them.
    let (refused, why) = rig.call("list_pages", json!({ "shop": "acme-moto" })).await;
    assert!(refused, "{why}");
}

#[tokio::test]
async fn a_key_is_held_to_its_calls_a_minute() {
    let rig = Rig::new().await;
    for _ in 0..CALLS_A_MINUTE {
        let (refused, _) = rig.call("list_shops", json!({})).await;
        assert!(!refused);
    }
    let answer = rig
        .ask(
            Some(&rig.token),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "list_shops" } }),
        )
        .await;
    assert_eq!(answer.status, 429);
    // Listing the tools is not a call of one.
    let listed = rig
        .ask(
            Some(&rig.token),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await;
    assert_eq!(listed.status, 200);
}

/// What the stand-in's Google Ads pays a click in the ad group 601.
fn ads_answer(
    bid: &std::sync::Mutex<u64>,
    request: &crate::google::tests::Request,
) -> (u16, String) {
    if request.line.starts_with("POST /token") {
        return crate::google::tests::token_answer("access-1");
    }
    let mut bid = bid.lock().unwrap();
    let body: Value = serde_json::from_str(&request.body).unwrap();
    if request.line.contains("googleAds:searchStream") {
        let row = json!({"adGroupCriterion": {
            "resourceName": "customers/1234567890/adGroupCriteria/601~9",
            "cpcBidMicros": bid.to_string(),
        }});
        return (200, json!([{ "results": [row] }]).to_string());
    }
    let operations = body["mutateOperations"].as_array().unwrap();
    for operation in operations {
        // The ad group's own bid goes with its product groups'.
        if let Some(update) = operation["adGroupCriterionOperation"].get("update") {
            *bid = update["cpcBidMicros"].as_str().unwrap().parse().unwrap();
        }
    }
    let answers: Vec<Value> = operations.iter().map(|_| json!({})).collect();
    (
        200,
        json!({ "mutateOperationResponses": answers }).to_string(),
    )
}

#[tokio::test]
async fn an_agent_prepares_what_a_tuning_round_prepares() {
    use timada_google::aggregator::CampaignAdGroup;
    use timada_google::{AdsAccount, CreatedCampaign};

    let mut rig = Rig::new().await;
    let token = rig
        .key(&[PERMISSION_ORDERS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let bid = json!({
        "shop": "acme-moto", "ad_group_id": "601", "max_cpc": "0,4",
        "reason": "A return of 6.00 over 120 clicks.",
    });
    // No campaign yet: nothing to change a bid of.
    let (refused, why) = rig.call_with(&token, "propose_ads_bid", bid.clone()).await;
    assert!(refused);
    assert_eq!(
        why,
        json!("Not prepared: the campaign was not created yet.")
    );
    // Nor a first campaign to prepare while the shop is not ready: the
    // agent is told what is missing, as the page tells a member.
    let (refused, why) = rig
        .call_with(
            &token,
            "propose_ads_campaign",
            json!({ "shop": "acme-moto", "kind": "shopping", "reason": "The launch path holds." }),
        )
        .await;
    assert!(refused);
    let why = why.as_str().unwrap();
    assert!(
        why.starts_with("Not prepared: the shop is not ready for this campaign. Connect Google"),
        "{why}"
    );

    // The shop's first campaign, created three weeks and more ago.
    let paid = std::sync::Arc::new(std::sync::Mutex::new(300_000_u64));
    let stand_in = crate::google::tests::StandIn::start({
        let paid = paid.clone();
        move |request| ads_answer(&paid, request)
    })
    .await;
    let google = stand_in.google();
    crate::google::tests::connected(&rig.turso, &google, &rig.shop, "refresh-1").await;
    let connections = timada_google::Command(rig.store.clone());
    connections
        .choose_ads_account(
            ALICE,
            &rig.shop,
            AdsAccount {
                customer_id: "1234567890".to_owned(),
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
        ("phone_adjustment", "-55"),
        ("tablet_adjustment", ""),
        ("start", "live"),
        ("ad_groups", "01CAT Arbres"),
    ];
    connections
        .record_campaign(
            ALICE,
            &rig.shop,
            CreatedCampaign {
                kind: "shopping".to_owned(),
                customer_id: "1234567890".to_owned(),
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
    // In its first three weeks it is left alone, by an agent as by a round.
    let (refused, why) = rig.call_with(&token, "propose_ads_bid", bid.clone()).await;
    assert!(refused);
    assert_eq!(
        why,
        json!("Not prepared: the campaign does not run yet, or has not had its first three weeks.")
    );
    rig.now += 22 * 86_400;

    // What a tuning round prepared about the same ad group.
    let round = crate::proposals::prepare(
        &rig.store,
        &rig.shop,
        ALICE,
        crate::proposals::Draft {
            kind: timada_proposals::KIND_ADS_BID.to_owned(),
            subject_id: "group:601".to_owned(),
            values: vec![("max_cpc".to_owned(), "0.34".to_owned())],
            reason: "Two steps up.".to_owned(),
            source: crate::tuning::SOURCE.to_owned(),
            valid_until: None,
            ..Default::default()
        },
        rig.now,
    )
    .await
    .unwrap();
    timada_proposals::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();

    let (refused, prepared) = rig.call_with(&token, "propose_ads_bid", bid).await;
    assert!(!refused, "{prepared}");
    assert_eq!(prepared["also_waiting"], json!(round));
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let agents = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(agents.kind, timada_proposals::KIND_ADS_BID);
    assert_eq!(
        (agents.subject_id.as_str(), agents.subject_name.as_str()),
        ("group:601", "Arbres · FR")
    );
    assert_eq!(agents.source, "agent Ads");
    let change = agents.change("max_cpc").unwrap();
    assert_eq!(
        (change.before.as_str(), change.after.as_str()),
        ("0.30", "0.40")
    );
    // Nothing was asked of Google Ads, and nothing changed there.
    assert!(stand_in.lines().is_empty());

    // A device, a search, and what does not fit.
    let (refused, prepared) = rig
        .call_with(
            &token,
            "propose_ads_bid",
            json!({ "shop": "acme-moto", "device": "mobile", "adjustment": "-70 %", "reason": "Phones bring a quarter." }),
        )
        .await;
    assert!(!refused, "{prepared}");
    assert_eq!(prepared["about"], "Phones");
    let device = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    let change = device.change("adjustment").unwrap();
    assert_eq!(
        (change.before.as_str(), change.after.as_str()),
        ("-55", "-70")
    );
    let (refused, prepared) = rig
        .call_with(
            &token,
            "propose_ads_negative_term",
            json!({ "shop": "acme-moto", "search": "niche chien", "reason": "Five clicks, no sale, not what the shop sells." }),
        )
        .await;
    assert!(!refused, "{prepared}");
    let term = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(term.kind, timada_proposals::KIND_ADS_NEGATIVE_TERM);
    assert_eq!(term.subject_id, "niche chien@FR");
    assert_eq!(term.change("search").unwrap().after, "excluded");
    for (arguments, says) in [
        (
            json!({ "shop": "acme-moto", "ad_group_id": "999", "max_cpc": "0.40", "reason": "x" }),
            "Not prepared: no Shopping campaign of the shop has such an ad group.",
        ),
        (
            json!({ "shop": "acme-moto", "device": "watch", "adjustment": "10", "reason": "x" }),
            "Not prepared: a device is one of mobile, tablet, desktop.",
        ),
        (
            json!({ "shop": "acme-moto", "ad_group_id": "601", "max_cpc": "free", "reason": "x" }),
            "Not prepared:",
        ),
    ] {
        let (refused, why) = rig.call_with(&token, "propose_ads_bid", arguments).await;
        assert!(refused);
        assert!(why.as_str().unwrap().starts_with(says), "{why}");
    }
    // The key that prepares proposals without the ads' numbers does not.
    let (refused, why) = rig
        .call(
            "propose_ads_negative_term",
            json!({ "shop": "acme-moto", "search": "niche chien", "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert_eq!(
        why,
        json!("The key does not cover orders:read in « acme-moto ».")
    );

    // Alice approves the agent's: Google Ads is told, the campaign says so.
    crate::proposals::approve(&rig.store, &rig.shop, ALICE, &agents, vec![], rig.now)
        .await
        .unwrap();
    crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &agents.id)
        .await
        .unwrap();
    assert_eq!(*paid.lock().unwrap(), 400_000);
    let applied = proposals.load_proposal(&agents.id).await.unwrap().unwrap();
    assert_eq!(applied.status, ProposalStatus::Applied);
    // The round's was prepared against 0.30: found out of date, not applied
    // over the agent's.
    let rounds = proposals.load_proposal(&round).await.unwrap().unwrap();
    let answered =
        crate::proposals::approve(&rig.store, &rig.shop, ALICE, &rounds, vec![], rig.now).await;
    assert!(matches!(
        answered,
        Err(crate::proposals::Refusal::OutOfDate)
    ));
    let rounds = proposals.load_proposal(&round).await.unwrap().unwrap();
    assert_eq!(rounds.status, ProposalStatus::OutOfDate);
    assert_eq!(*paid.lock().unwrap(), 400_000);

    // What the tools take, ads_report gives.
    timada_google::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, report) = rig
        .call_with(&token, "ads_report", json!({ "shop": "acme-moto" }))
        .await;
    // Google Ads was never read for this shop: the report says so.
    assert!(refused, "{report}");
    let (campaign, _) = super::ads::campaign_report(
        &Caller {
            store: &rig.store,
            db: &rig.db,
            deps: Deps::default(),
            user_id: BOB,
            key: &timada_tenancy::Command(rig.store.clone())
                .agent_key_of(&token)
                .await
                .unwrap()
                .unwrap()
                .1,
            now: rig.now,
            spent: Default::default(),
        },
        &rig.shop,
        None,
    )
    .await
    .unwrap();
    assert_eq!(campaign["country"], "FR");
    assert_eq!(
        campaign["ad_groups"],
        json!([{ "ad_group_id": "601", "name": "Arbres", "category_id": "01CAT", "max_cpc": "0.40" }])
    );
    assert_eq!(
        campaign["devices"][0],
        json!({ "device": "mobile", "adjustment": "-55" })
    );
    assert_eq!(campaign["left_alone_until"], Value::Null);
}

#[tokio::test]
async fn many_products_are_prepared_in_one_call_as_a_batch() {
    let rig = Rig::new().await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let mut products = vec![rig.product.clone()];
    for name in ["Casque", "Bottes"] {
        let id = catalog
            .create_product(
                ALICE,
                CreateProduct {
                    name: name.to_owned(),
                    slug: None,
                },
            )
            .await
            .unwrap()
            .id;
        catalog
            .price_product(ALICE, &id, 5000, "EUR")
            .await
            .unwrap();
        products.push(id);
    }
    // The gloves cost the shop 15.00: sold 12.00, each sale loses money.
    catalog
        .set_cost(ALICE, &rig.product, Some(1500))
        .await
        .unwrap();
    // The helmet costs 20.00: sold 49.90, a sale leaves 29.90.
    catalog
        .set_cost(ALICE, &products[1], Some(2000))
        .await
        .unwrap();
    let (refused, answer) = rig
        .call(
            "propose_product_changes",
            json!({
                "shop": "acme-moto",
                "reason": "Prices rounded down to the nearest .90 for the launch.",
                "changes": [
                    { "product_id": products[0], "price": "12", "meta_title": "Gants moto été" },
                    { "product_id": products[1], "price": "49.90" },
                    { "product_id": products[2], "price": "cheap" },
                    { "product_id": "nope", "price": "9.90" },
                    { "product_id": products[1], "meta_description": "Un casque léger." },
                ],
            }),
        )
        .await;
    assert!(!refused, "{answer}");
    let batch = answer["batch_id"].as_str().unwrap();
    let prepared = answer["prepared"].as_array().unwrap();
    assert_eq!(prepared.len(), 2, "{answer}");
    // What the shop would refuse is named, in its words, and left out.
    let left_out = answer["left_out"].as_array().unwrap();
    assert_eq!(left_out.len(), 2, "{answer}");
    assert_eq!(left_out[0]["product_id"], json!(products[2]));
    assert_eq!(
        left_out[1],
        json!({ "product_id": "nope", "why": "what the proposal is about is not there" })
    );

    // One proposal a product, all of one batch, the reason on each.
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let gloves = proposals
        .load_proposal(prepared[0]["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gloves.subject_id, products[0]);
    assert_eq!(gloves.batch_id, batch);
    assert_eq!(gloves.source, "agent Claude");
    assert_eq!(gloves.changes.len(), 2);
    assert_eq!(gloves.change("price").unwrap().after, "12.00");
    // Below break-even: prepared, and marked for whoever answers.
    assert_eq!(gloves.warnings.len(), 1, "{:?}", gloves.warnings);
    assert!(
        gloves.warnings[0]
            .starts_with("Below break-even: at 12.00 EUR, a sale of it loses 3.00 EUR"),
        "{}",
        gloves.warnings[0]
    );
    assert_eq!(prepared[0]["marked"], json!(gloves.warnings));
    let helmet = proposals
        .load_proposal(prepared[1]["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    // Two entries about one product are one proposal.
    assert_eq!(helmet.changes.len(), 2);
    assert_eq!(helmet.batch_id, batch);
    assert!(helmet.warnings.is_empty());
    // What a price that pays leaves is said beside the change.
    assert_eq!(helmet.facts.len(), 1);
    assert_eq!(
        (
            helmet.facts[0].label.as_str(),
            helmet.facts[0].value.as_str()
        ),
        ("What a sale of it leaves at 49.90", "29.90 EUR")
    );
    assert!(gloves.facts.is_empty());
    assert_eq!(prepared[1].get("marked"), None);
    assert_eq!(helmet.reason, gloves.reason);

    // The waiting list has them as one batch, which the agent reads too.
    timada_proposals::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let batches = timada_proposals::waiting_batches(&rig.db, &rig.shop, 10)
        .await
        .unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(
        (batches[0].batch_id.as_str(), batches[0].waiting),
        (batch, 2)
    );
    let (_, listed) = rig
        .call("list_proposals", json!({ "shop": "acme-moto" }))
        .await;
    let waiting = listed["waiting"].as_array().unwrap();
    assert!(waiting.iter().all(|row| row["batch_id"] == batch));
    assert_eq!(
        waiting
            .iter()
            .filter(|row| row["marked"] != json!([]))
            .count(),
        1
    );
    // Nothing changed in the shop.
    let product = catalog.load_product(&rig.product).await.unwrap().unwrap();
    assert_eq!(product.price.unwrap().amount_cents, 1990);

    // One call, one line of the key's log; a hundred products at most.
    let many: Vec<Value> = (0..101)
        .map(|n| json!({ "product_id": format!("p{n}"), "price": "1.00" }))
        .collect();
    let answer = rig
        .ask(
            Some(&rig.token),
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": { "name": "propose_product_changes", "arguments": { "shop": "acme-moto", "reason": "x", "changes": many } },
            }),
        )
        .await;
    let body = answer.body.unwrap();
    assert_eq!(body["error"]["code"], -32602, "{body}");
    // Nothing the shop takes: said, with why, and no batch.
    let (refused, answer) = rig
        .call(
            "propose_product_changes",
            json!({
                "shop": "acme-moto", "reason": "x",
                "changes": [{ "product_id": rig.product, "variant_id": "v1" }, { "product_id": products[1] }],
            }),
        )
        .await;
    assert!(!refused);
    assert_eq!(answer["batch_id"], Value::Null);
    assert_eq!(answer["left_out"].as_array().unwrap().len(), 2);

    // The schema says what an entry of the list holds.
    let listed = rig
        .ask(
            Some(&rig.token),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        )
        .await;
    let body = listed.body.unwrap();
    let tool = body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "propose_product_changes")
        .unwrap();
    let changes = &tool["inputSchema"]["properties"]["changes"];
    assert_eq!(changes["type"], "array");
    assert_eq!(changes["items"]["required"], json!(["product_id"]));
    assert_eq!(changes["items"]["properties"]["price"]["type"], "string");
}

#[tokio::test]
async fn an_agent_proposes_an_offer_and_a_discount_and_reads_what_the_shop_holds() {
    use timada_tenancy::PERMISSION_DISCOUNTS_READ;

    let rig = Rig::new().await;
    // A key that was not given the discounts reads none of them.
    let (refused, why) = rig
        .call("list_offers", json!({ "shop": "acme-moto" }))
        .await;
    assert!(refused);
    assert_eq!(
        why,
        json!("The key does not cover discounts:read in « acme-moto ».")
    );
    let tenancy = timada_tenancy::Command(rig.store.clone());
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "promoter".to_owned(),
                label: "Promoter".to_owned(),
                permissions: vec![
                    PERMISSION_DISCOUNTS_READ.to_owned(),
                    PERMISSION_PROPOSALS_PREPARE.to_owned(),
                ],
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "promoter")
        .await
        .unwrap();
    let token = rig
        .key(&[PERMISSION_DISCOUNTS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let (refused, listed) = rig
        .call_with(&token, "list_offers", json!({ "shop": "acme-moto" }))
        .await;
    assert!(!refused, "{listed}");
    assert_eq!(listed, json!({ "offers": [], "at_most": 20 }));

    // The gloves cost 10.00 and sell 19.90: at 9.00 the offer loses money.
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    catalog
        .set_cost(ALICE, &rig.product, Some(1000))
        .await
        .unwrap();
    let offer = |price: &str| {
        json!({
            "shop": "acme-moto", "product_id": rig.product, "price": price,
            "title": "A second pair for less", "ends": "2030-12-24",
            "reason": "Clicks and no sales: a second pair for less first.",
        })
    };
    let (refused, why) = rig.call_with(&token, "propose_offer", offer("9.00")).await;
    assert!(refused);
    let why = why.as_str().unwrap().to_owned();
    assert!(
        why.starts_with("Not prepared: at 9.00 EUR a sale of it loses 1.00 EUR"),
        "{why}"
    );
    assert!(why.ends_with("An offer does not sell below cost."), "{why}");
    // An offer says its last day.
    let (refused, why) = rig
        .call_with(
            &token,
            "propose_offer",
            json!({ "shop": "acme-moto", "product_id": rig.product, "price": "14.90", "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert_eq!(
        why,
        json!("Not prepared: an offer says its last day. Give « ends ».")
    );
    let (refused, prepared) = rig.call_with(&token, "propose_offer", offer("14.90")).await;
    assert!(!refused, "{prepared}");
    // What it leaves on the product, since its cost is known.
    assert_eq!(prepared["leaves"]["margin"], "4.90");
    assert_eq!(prepared["leaves"]["currency"], "EUR");
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let waiting = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waiting.kind, timada_proposals::KIND_NEW_OFFER);
    assert_eq!(waiting.subject_id, rig.product);
    assert_eq!(waiting.source, "agent Ads");
    assert_eq!(waiting.change("ends").unwrap().after, "2030-12-24");
    assert_eq!(waiting.facts.len(), 1);
    assert_eq!(waiting.facts[0].value, "4.90 EUR");
    // Nothing is offered, and the product's price is as it was.
    let discounts = timada_discounts::Command::new(rig.store.clone(), &rig.shop);
    assert!(discounts.offers().await.unwrap().is_empty());
    let product = catalog.load_product(&rig.product).await.unwrap().unwrap();
    assert_eq!(product.price.unwrap().amount_cents, 1990);
    assert_eq!(product.compare_at_cents, None);

    // A code, and the one the shop holds already.
    let (refused, prepared) = rig
        .call_with(
            &token,
            "propose_discount",
            json!({
                "shop": "acme-moto", "code": "noel10", "percent": "10", "ends": "2030-12-24",
                "max_uses": 200, "once_per_email": true, "reason": "A code for the newsletter.",
            }),
        )
        .await;
    assert!(!refused, "{prepared}");
    let waiting = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waiting.kind, timada_proposals::KIND_NEW_DISCOUNT);
    assert_eq!(waiting.subject_id, "NOEL10");
    assert_eq!(waiting.change("max_uses").unwrap().after, "200");
    assert_eq!(waiting.change("once_per_email").unwrap().after, "yes");
    let held = discounts
        .create_discount(
            ALICE,
            timada_discounts::CreateDiscount {
                code: "ETE".to_owned(),
                value: timada_discounts::DiscountValue::Percent(500),
                starts_at: None,
                ends_at: None,
                max_uses: None,
                once_per_email: false,
            },
        )
        .await
        .unwrap();
    timada_discounts::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, why) = rig
        .call_with(
            &token,
            "propose_discount",
            json!({ "shop": "acme-moto", "code": "ete", "percent": "10", "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert_eq!(why, json!("Not prepared: this code is already taken."));
    let (refused, listed) = rig
        .call_with(&token, "list_discounts", json!({ "shop": "acme-moto" }))
        .await;
    assert!(!refused, "{listed}");
    assert_eq!(
        listed["discounts"],
        json!([{
            "id": held.id, "code": "ETE", "percent": "5", "amount": null, "currency": null,
            "other_currencies": [],
            "starts": null, "ends": null, "max_uses": null, "once_per_email": false,
            "status": "active", "orders_that_used_it": 0,
        }])
    );
    // A fixed amount says what it is worth in the other currencies the
    // shop sells in: nothing yet in zlotys, four pounds typed (#1111).
    let fixed = discounts
        .create_discount(
            ALICE,
            timada_discounts::CreateDiscount {
                code: "CINQ".to_owned(),
                value: timada_discounts::DiscountValue::Amount {
                    cents: 500,
                    currency: "EUR".to_owned(),
                },
                starts_at: None,
                ends_at: None,
                max_uses: None,
                once_per_email: false,
            },
        )
        .await
        .unwrap();
    for (country, currency) in [("PL", "PLN"), ("GB", "GBP"), ("DE", "EUR")] {
        catalog
            .open_market(
                ALICE,
                timada_catalog::Market {
                    country: country.into(),
                    currency: currency.into(),
                    multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                    ending: timada_catalog::PriceEnding::Cent,
                },
            )
            .await
            .unwrap();
    }
    discounts
        .set_discount_amount(ALICE, &fixed.id, "GBP", Some(400))
        .await
        .unwrap();
    timada_discounts::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, listed) = rig
        .call_with(&token, "list_discounts", json!({ "shop": "acme-moto" }))
        .await;
    assert!(!refused, "{listed}");
    let cinq = listed["discounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|discount| discount["code"] == "CINQ")
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(
        (&cinq["amount"], &cinq["currency"]),
        (&json!("5.00"), &json!("EUR"))
    );
    let mut others = cinq["other_currencies"].as_array().unwrap().clone();
    others.sort_by_key(|other| other["currency"].as_str().unwrap().to_owned());
    assert_eq!(
        others,
        vec![
            json!({ "currency": "GBP", "amount": "4.00", "typed": true }),
            json!({ "currency": "PLN", "amount": null, "typed": false }),
        ]
    );
    // Stopping it is prepared too, alone.
    let (refused, prepared) = rig
        .call_with(
            &token,
            "propose_discount",
            json!({ "shop": "acme-moto", "deactivate": held.id, "reason": "No order used it in ninety days." }),
        )
        .await;
    assert!(!refused, "{prepared}");
    let waiting = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waiting.kind, timada_proposals::KIND_DISCOUNT);
    assert_eq!(waiting.subject_name, "ETE");
    let answer = rig
        .ask(
            Some(&token),
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": { "name": "propose_discount", "arguments": { "shop": "acme-moto", "deactivate": held.id, "code": "X", "reason": "x" } },
            }),
        )
        .await;
    assert_eq!(answer.body.unwrap()["error"]["code"], -32602);
    // Approving asks what creating a discount asks today.
    assert_eq!(
        crate::proposals::permissions_of(timada_proposals::KIND_NEW_OFFER),
        Some(("discounts:read", "discounts:manage"))
    );
}

/// #927: a study for Martinique could not be fetched, and each try left an
/// empty study behind.
#[tokio::test]
async fn no_study_is_started_where_the_source_has_nothing_nor_left_when_no_seed_is_fetched() {
    use crate::keywords::KeywordError;
    use crate::keywords::fake::{FakeKeywords, keyword};

    let mut rig = Rig::new().await;
    let source = FakeKeywords::new();
    rig.keywords = Some(crate::keywords::Keywords(Some(source.clone())));
    let (token, _) = rig.spender(&[PERMISSION_PRODUCTS_READ]).await;

    // Where a study may be searched is said for free.
    let (refused, places) = rig
        .call_with(&token, "list_keyword_places", json!({}))
        .await;
    assert!(!refused, "{places}");
    assert_eq!(
        places["every_figure"][0],
        json!({ "country": "FR", "name": "France", "languages": ["fr"] })
    );
    assert_eq!(
        places["other_countries"]["languages"],
        json!([{ "language": "fr", "name": "French" }])
    );

    // A country the source has nothing for: no study, no paid call.
    let nowhere = json!({
        "name": "Nowhere", "country": "ZZ", "language": "fr", "seeds": ["arbre a chat"],
    });
    let (refused, why) = rig.call_with(&token, "fetch_keywords", nowhere).await;
    assert!(refused);
    let why = why.as_str().unwrap();
    assert!(why.starts_with("No study started:"), "{why}");
    assert!(why.contains("list_keyword_places"), "{why}");
    assert!(source.asked().is_empty());

    // Every seed of a new study refused: the study does not stay.
    let island = json!({
        "name": "Arbres à chat", "country": "mq", "language": "fr", "seeds": ["arbre a chat"],
    });
    source.fail(Some(KeywordError::Refused("Insufficient Funds.".into())));
    let (refused, why) = rig
        .call_with(&token, "fetch_keywords", island.clone())
        .await;
    assert!(refused);
    let why = why.as_str().unwrap();
    assert!(
        why.starts_with("Not fetched, and no study started:"),
        "{why}"
    );
    assert!(why.contains("Insufficient Funds."), "{why}");
    assert_eq!(source.asked().len(), 1);

    // Martinique is fetched by its volumes alone, and the score says what
    // it could not check.
    source.fail(None);
    let small = |name: &str, volume: u64| crate::keywords::Keyword {
        difficulty: None,
        intent: None,
        ..keyword(name, volume, 11, 0)
    };
    source.give(
        "arbre a chat",
        vec![small("arbre a chat", 70), small("griffoir chat", 10)],
    );
    let (refused, fetched) = rig.call_with(&token, "fetch_keywords", island).await;
    assert!(!refused, "{fetched}");
    assert_eq!(fetched["seeds"][0]["status"], "fetched");
    let asked = source.asked();
    assert_eq!(asked.last().unwrap().country, "MQ");
}

#[tokio::test]
async fn a_key_that_may_spend_fetches_keywords_within_its_users_cap() {
    use crate::keywords::fake::{FakeKeywords, keyword};

    let mut rig = Rig::new().await;
    let source = FakeKeywords::new();
    source.give(
        "gants moto",
        vec![
            keyword("gants moto été", 2_400, 45, 20),
            keyword("gants moto cuir", 900, 60, 25),
        ],
    );
    rig.keywords = Some(crate::keywords::Keywords(Some(source.clone())));
    let study = json!({
        "name": "Gants moto", "country": "fr", "language": "FR", "seeds": ["Gants  Moto"],
    });
    // A key spends nothing unless its user said it may.
    let (refused, why) = rig.call("fetch_keywords", study.clone()).await;
    assert!(refused);
    assert!(
        why.as_str().unwrap().starts_with("This key may not spend."),
        "{why}"
    );
    assert!(source.asked().is_empty());

    let (token, key_id) = rig.spender(&[PERMISSION_PRODUCTS_READ]).await;
    let (refused, fetched) = rig.call_with(&token, "fetch_keywords", study.clone()).await;
    assert!(!refused, "{fetched}");
    let study_id = fetched["study_id"].as_str().unwrap().to_owned();
    assert_eq!(
        fetched["seeds"],
        json!([{ "seed": "gants moto", "status": "fetched", "keywords": 2, "error": null }])
    );
    // One call and two rows, at the source's price: said, and logged.
    assert_eq!(fetched["cost_usd"], 0.01224);
    assert_eq!(source.asked().len(), 1);
    let logged = rig.last_call(&key_id).await;
    assert_eq!(
        (logged.tool.as_str(), logged.ok, logged.cost_usd_micros),
        ("fetch_keywords", true, 12_240)
    );
    // Counted to the key's user, in the day's spending.
    let studies = timada_research::Command(rig.store.clone());
    let day = studies
        .load_spend_day(&timada_research::spend_day(rig.now))
        .await
        .unwrap();
    assert_eq!(day.charged_to(BOB), 12_240);

    // The study whole, once it is scored.
    timada_research::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, whole) = rig
        .call_with(&token, "get_study", json!({ "study_id": study_id }))
        .await;
    assert!(!refused, "{whole}");
    assert_eq!(whole["name"], "Gants moto");
    assert_eq!(whole["keywords"]["scored"], 2);
    // Two keywords are not enough main ones: a test fails.
    assert_eq!(whole["verdict"], "no_go");
    let tests = whole["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 6);
    let products = tests
        .iter()
        .find(|test| test["test"] == "supplier_products")
        .unwrap();
    assert_eq!(products["state"], "not_checked");
    assert!(
        products["waits_for"]
            .as_str()
            .unwrap()
            .contains("propose_study_checks")
    );
    let listed: Vec<&str> = ["main", "long_tail"]
        .iter()
        .flat_map(|tier| whole["kept"][tier]["keywords"].as_array().unwrap())
        .map(|row| row["keyword"].as_str().unwrap())
        .collect();
    assert!(listed.contains(&"gants moto été"), "{whole}");

    // The same seed for another study of the same country is answered
    // from that fetch, at no cost and without a call.
    let (refused, again) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "name": "Gants bis", "country": "FR", "language": "fr", "seeds": ["gants moto"] }),
        )
        .await;
    assert!(!refused, "{again}");
    assert_eq!(again["cost_usd"], 0.0);
    assert_eq!(source.asked().len(), 1);
    assert_eq!(rig.last_call(&key_id).await.cost_usd_micros, 0);

    // No room left in the user's day: refused, the cap named, no call.
    rig.spending.caps.user_usd_micros = 12_240;
    let (refused, why) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "study_id": study_id, "seeds": ["casque moto"] }),
        )
        .await;
    assert!(refused);
    let why = why.as_str().unwrap().to_owned();
    assert!(
        why.contains("You have reached the $0.0122 keyword research may cost you in a day"),
        "{why}"
    );
    assert_eq!(source.asked().len(), 1);
    let logged = rig.last_call(&key_id).await;
    assert_eq!((logged.ok, logged.cost_usd_micros), (false, 0));

    // A study is its owner's: Alice's is none of this key's.
    let alices = studies
        .create_study(
            ALICE,
            timada_research::CreateStudy {
                name: "Casques".to_owned(),
                seeds: vec!["casque".to_owned()],
                country: "FR".to_owned(),
                language: "fr".to_owned(),
            },
        )
        .await
        .unwrap();
    for (tool, arguments) in [
        ("get_study", json!({ "study_id": alices.id })),
        (
            "fetch_keywords",
            json!({ "study_id": alices.id, "seeds": ["casque"] }),
        ),
        (
            "propose_study_checks",
            json!({ "study_id": alices.id, "brands": ["shoei"], "reason": "x" }),
        ),
    ] {
        let (refused, why) = rig.call_with(&token, tool, arguments).await;
        assert!(refused, "{tool}");
        assert!(
            why.as_str().unwrap().starts_with("No such study"),
            "{tool}: {why}"
        );
    }

    // What the agent suggests for the hand checks waits on the study.
    let (refused, suggested) = rig
        .call_with(
            &token,
            "propose_study_checks",
            json!({
                "study_id": study_id,
                "brands": ["Dainese", "alpinestars"],
                "products_at_the_supplier": 64,
                "specialists": ["www.Gants-Moto.example"],
                "generalists": ["amazon.fr"],
                "reason": "Read from the first results of the main keywords.",
            }),
        )
        .await;
    assert!(!refused, "{suggested}");
    assert_eq!(
        suggested["waits_at"],
        json!(format!("/research/{study_id}"))
    );
    let waiting = studies.load_study(&study_id).await.unwrap().unwrap();
    let held = waiting.suggested.as_ref().unwrap();
    assert_eq!(held.source, "agent Spender");
    assert_eq!(held.supplier_products, Some(64));
    // Nothing of it counts until Bob takes it.
    assert!(waiting.inputs.brands.is_empty());
    assert_eq!(
        studies
            .load_marks(BOB)
            .await
            .unwrap()
            .specialist("amazon.fr"),
        None
    );
    let (_, whole) = rig
        .call_with(&token, "get_study", json!({ "study_id": study_id }))
        .await;
    assert_eq!(whole["suggested"]["by"], "agent Spender");
    // An empty suggestion is none.
    let (refused, _) = rig
        .call_with(
            &token,
            "propose_study_checks",
            json!({ "study_id": study_id, "reason": "x" }),
        )
        .await;
    assert!(refused);

    // Taken: the brands and the count are the study's, and the sites are
    // marked for Bob by the saga.
    studies.take_checks(BOB, &study_id).await.unwrap();
    crate::research::checks_subscription::<Evento>(rig.store.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let taken = studies.load_study(&study_id).await.unwrap().unwrap();
    assert!(taken.suggested.is_none());
    assert_eq!(taken.inputs.brands, ["Dainese", "alpinestars"]);
    assert_eq!(taken.inputs.supplier_products, Some(64));
    let marks = studies.load_marks(BOB).await.unwrap();
    assert_eq!(marks.specialist("gants-moto.example"), Some(true));
    assert_eq!(marks.specialist("amazon.fr"), Some(false));
}

/// Who holds the first results is said both ways: the main keywords of
/// each site, and the sites of each main keyword, one no specialist holds
/// named apart (#872).
#[tokio::test]
async fn a_study_says_which_main_keywords_each_site_holds() {
    use crate::keywords::fake::{FakeKeywords, keyword};
    use timada_research::aggregator::ResultRow;

    let mut rig = Rig::new().await;
    let source = FakeKeywords::new();
    source.give(
        "gants moto",
        vec![
            keyword("gants moto été", 2_400, 45, 20),
            keyword("gants moto cuir", 1_900, 60, 25),
            keyword("gants moto chauffants", 1_300, 60, 25),
        ],
    );
    rig.keywords = Some(crate::keywords::Keywords(Some(source.clone())));
    let (token, _) = rig.spender(&[PERMISSION_PRODUCTS_READ]).await;
    let (refused, fetched) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "name": "Gants moto", "country": "fr", "language": "FR", "seeds": ["gants moto"] }),
        )
        .await;
    assert!(!refused, "{fetched}");
    let study_id = fetched["study_id"].as_str().unwrap().to_owned();
    let studies = timada_research::Command(rig.store.clone());
    for (searched, sites) in [
        ("gants moto été", &["amazon.fr", "gants-moto.example"][..]),
        ("gants moto cuir", &["dafy.example", "amazon.fr"][..]),
    ] {
        let asked = [searched.to_owned()];
        studies
            .request_results(BOB, &study_id, &asked, true)
            .await
            .unwrap();
        let actor = timada_research::RESEARCH_ACTOR;
        studies
            .start_results(actor, &study_id, searched)
            .await
            .unwrap();
        let results = sites
            .iter()
            .enumerate()
            .map(|(at, site)| ResultRow {
                position: at as u8 + 1,
                domain: (*site).to_owned(),
                url: format!("https://{site}/"),
                title: (*site).to_owned(),
            })
            .collect();
        studies
            .record_results(actor, &study_id, searched, results, 4_000)
            .await
            .unwrap();
    }
    for (site, specialist) in [
        ("amazon.fr", false),
        ("dafy.example", false),
        ("gants-moto.example", true),
    ] {
        studies.mark_domain(BOB, site, specialist).await.unwrap();
    }
    timada_research::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();

    let (refused, whole) = rig
        .call_with(&token, "get_study", json!({ "study_id": study_id }))
        .await;
    assert!(!refused, "{whole}");
    let first = &whole["first_results"];
    assert_eq!(
        first["sites"][0],
        json!({
            "domain": "amazon.fr",
            "main_keywords": 2,
            "best_place": 1,
            "marked": "generalist",
            "found_for": [
                { "keyword": "gants moto été", "place": 1 },
                { "keyword": "gants moto cuir", "place": 2 },
            ],
        }),
        "{whole}"
    );
    assert_eq!(
        first["by_keyword"],
        json!([
            {
                "keyword": "gants moto été",
                "holder": "specialist",
                "sites": [
                    { "place": 1, "domain": "amazon.fr", "marked": "generalist" },
                    { "place": 2, "domain": "gants-moto.example", "marked": "specialist" },
                ],
            },
            {
                "keyword": "gants moto cuir",
                "holder": "no_specialist",
                "sites": [
                    { "place": 1, "domain": "dafy.example", "marked": "generalist" },
                    { "place": 2, "domain": "amazon.fr", "marked": "generalist" },
                ],
            },
            { "keyword": "gants moto chauffants", "holder": "not_searched", "sites": null },
        ]),
        "{whole}"
    );
    assert_eq!(first["without_specialist"], json!(["gants moto cuir"]));

    // What no specialist holds starts a narrower study, in the parent's
    // country and language and from what was said of its sale (#881).
    assert!(
        first["to_narrow"]
            .as_str()
            .is_some_and(|how| how.contains("narrowed_from")),
        "{whole}"
    );
    assert_eq!(whole["narrowed_from"], Value::Null);
    assert_eq!(whole["narrowed"], json!([]));
    studies
        .set_inputs(
            BOB,
            &study_id,
            timada_research::SetInputs {
                sale: timada_research::Sale {
                    currency: "EUR".into(),
                    price_cents: Some(6_000),
                    cost_cents: Some(1_500),
                    ..Default::default()
                },
                supplier_products: Some(64),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    source.give(
        "gants moto cuir",
        vec![
            keyword("gants moto cuir", 1_900, 60, 25),
            keyword("gants moto cuir femme", 400, 50, 20),
        ],
    );
    let (refused, narrowed) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({
                "name": "Gants moto cuir",
                "narrowed_from": study_id,
                "seeds": first["without_specialist"],
            }),
        )
        .await;
    assert!(!refused, "{narrowed}");
    let narrowed_id = narrowed["study_id"].as_str().unwrap().to_owned();
    assert_ne!(narrowed_id, study_id);
    assert_eq!(narrowed["seeds"][0]["status"], "fetched", "{narrowed}");
    let state = studies.load_study(&narrowed_id).await.unwrap().unwrap();
    assert_eq!(state.narrowed_from.as_deref(), Some(study_id.as_str()));
    assert_eq!(state.inputs.sale.price_cents, Some(6_000));
    assert_eq!(state.inputs.supplier_products, None);
    timada_research::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, child) = rig
        .call_with(&token, "get_study", json!({ "study_id": narrowed_id }))
        .await;
    assert!(!refused, "{child}");
    assert_eq!(
        child["narrowed_from"],
        json!({ "id": study_id, "name": "Gants moto" })
    );
    assert_eq!(
        (child["country"].as_str(), child["language"].as_str()),
        (Some("FR"), Some("fr"))
    );
    let (refused, parent) = rig
        .call_with(&token, "get_study", json!({ "study_id": study_id }))
        .await;
    assert!(!refused, "{parent}");
    assert_eq!(parent["narrowed"][0]["id"], json!(narrowed_id), "{parent}");
    assert_eq!(parent["narrowed"][0]["name"], "Gants moto cuir");
    // The marks are the user's: the narrower study knows them at once.
    let marks = studies.load_marks(BOB).await.unwrap();
    assert_eq!(marks.specialist("dafy.example"), Some(false));
}

/// A study is made again for another country: the seeds the agent gives,
/// each standing for one of the source's, and the source's sale (#961).
#[tokio::test]
async fn an_agent_makes_a_study_again_for_another_country() {
    use crate::keywords::fake::{FakeKeywords, keyword};

    let mut rig = Rig::new().await;
    let source = FakeKeywords::new();
    source.give("gants moto", vec![keyword("gants moto été", 2_400, 45, 20)]);
    source.give(
        "motorradhandschuhe",
        vec![keyword("motorradhandschuhe sommer", 5_400, 80, 30)],
    );
    rig.keywords = Some(crate::keywords::Keywords(Some(source.clone())));
    let (token, _) = rig.spender(&[PERMISSION_PRODUCTS_READ]).await;
    let (refused, fetched) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "name": "Gants moto", "country": "FR", "language": "fr", "seeds": ["gants moto", "bottes moto"] }),
        )
        .await;
    assert!(!refused, "{fetched}");
    let study_id = fetched["study_id"].as_str().unwrap().to_owned();
    let studies = timada_research::Command(rig.store.clone());
    studies
        .set_inputs(
            BOB,
            &study_id,
            timada_research::SetInputs {
                sale: timada_research::Sale {
                    currency: "EUR".into(),
                    price_cents: Some(6_000),
                    cost_cents: Some(1_500),
                    vat_bps: 2_000,
                    ..Default::default()
                },
                excluded_words: vec!["occasion".into()],
                supplier_products: Some(64),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let (refused, whole) = rig
        .call_with(&token, "get_study", json!({ "study_id": study_id }))
        .await;
    assert!(!refused, "{whole}");
    assert_eq!(whole["country_of"], Value::Null);
    assert!(
        whole["to_other_country"]
            .as_str()
            .is_some_and(|how| how.contains("country_of")),
        "{whole}"
    );

    // The same place is the study itself, and the seeds it stands for go
    // one for one.
    let (refused, same) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "name": "Encore", "country": "FR", "language": "fr", "country_of": study_id, "seeds": ["gants moto"] }),
        )
        .await;
    assert!(refused, "{same}");
    let asked = source.asked().len();
    let german = json!({
        "name": "Motorradhandschuhe",
        "country": "de",
        "language": "DE",
        "country_of": study_id,
        "seeds": ["Motorradhandschuhe", "motorradstiefel", "motorradjacke"],
        "stand_for": ["gants moto", "bottes moto", ""],
        "words_excluded": ["gebraucht"],
    });
    let (refused, made) = rig.call_with(&token, "fetch_keywords", german).await;
    assert!(!refused, "{made}");
    let german_id = made["study_id"].as_str().unwrap().to_owned();
    assert_ne!(german_id, study_id);
    assert_eq!(made["seeds"][0]["status"], "fetched", "{made}");
    assert_eq!(made["not_fetched_yet"], json!([]), "{made}");
    // Searched in the country asked for, in its language.
    let calls = source.asked();
    assert_eq!(calls.len(), asked + 3);
    assert!(
        calls[asked..]
            .iter()
            .all(|call| call.country == "DE" && call.language == "de"),
        "{calls:?}"
    );
    let state = studies.load_study(&german_id).await.unwrap().unwrap();
    let from = state.country_of.as_ref().unwrap();
    assert_eq!(from.source, study_id);
    assert_eq!(from.stands_for("motorradhandschuhe"), Some("gants moto"));
    assert_eq!(from.stands_for("motorradjacke"), None);
    // The source's sale with Germany's VAT, its count of products, and the
    // country's own excluded words.
    assert_eq!(state.inputs.sale.price_cents, Some(6_000));
    assert_eq!(state.inputs.sale.vat_bps, 1_900);
    assert_eq!(state.inputs.supplier_products, Some(64));
    assert_eq!(state.inputs.excluded_words, ["gebraucht"]);
    timada_research::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, there) = rig
        .call_with(&token, "get_study", json!({ "study_id": german_id }))
        .await;
    assert!(!refused, "{there}");
    assert_eq!(
        there["country_of"],
        json!({ "id": study_id, "name": "Gants moto", "country": "FR", "language": "fr" })
    );
    assert_eq!(
        (there["country"].as_str(), there["language"].as_str()),
        (Some("DE"), Some("de"))
    );
    assert_eq!(there["seeds"][0]["stands_for"], "gants moto", "{there}");
    assert_eq!(there["seeds"][2]["stands_for"], Value::Null, "{there}");

    // The two countries side by side, the first study first, whichever is
    // read: each as it was scored, and its seeds with the first study's
    // seed each stands for.
    let countries = there["countries"].as_array().unwrap();
    assert_eq!(countries.len(), 2, "{there}");
    assert_eq!(
        (&countries[0]["study_id"], &countries[0]["country"]),
        (&json!(study_id), &json!("FR"))
    );
    assert_eq!(
        (&countries[1]["study_id"], &countries[1]["country"]),
        (&json!(german_id), &json!("DE"))
    );
    assert_eq!(countries[0]["main"], 1, "{there}");
    assert_eq!(countries[0]["searches_a_month_kept"], 2_400);
    assert_eq!(countries[1]["searches_a_month_kept"], 5_400);
    assert_eq!(countries[1]["difficulty_of_main_keywords"], 30);
    assert_eq!(countries[0]["difficulty_of_main_keywords"], 20);
    // The same sale, less VAT in Germany: it leaves more there.
    let leaves = |country: &Value| country["sale"]["leaves"].as_f64().unwrap();
    assert!(leaves(&countries[1]) > leaves(&countries[0]), "{there}");
    assert_eq!(countries[1]["sale"]["currency"], "EUR");
    assert_eq!(
        countries[1]["seeds"][0]["stands_for_in_the_first_study"],
        "gants moto"
    );
    assert_eq!(
        countries[0]["seeds"][0]["stands_for_in_the_first_study"],
        "gants moto"
    );
    assert_eq!(
        countries[1]["seeds"][2]["stands_for_in_the_first_study"],
        Value::Null
    );
    let (refused, home) = rig
        .call_with(&token, "get_study", json!({ "study_id": study_id }))
        .await;
    assert!(!refused, "{home}");
    assert_eq!(home["countries"], there["countries"]);
}

/// The read models run behind the store, as on a node: a study read right
/// after its fetch is answered once they show it (#843).
#[tokio::test]
async fn an_agent_suggests_a_sale_asks_for_the_first_results_and_links_the_study() {
    use crate::keywords::fake::{FakeKeywords, keyword};

    let mut rig = Rig::new().await;
    let source = FakeKeywords::new();
    source.give(
        "gants moto",
        vec![
            keyword("gants moto été", 2_400, 45, 20),
            keyword("gants moto cuir", 1_900, 60, 25),
        ],
    );
    source.find("gants moto été", &["amazon.fr", "gants-moto.example"]);
    source.find("gants moto cuir", &["dafy.example"]);
    rig.keywords = Some(crate::keywords::Keywords(Some(source.clone())));
    let (token, key_id) = rig
        .spender(&[PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let (refused, fetched) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "name": "Gants moto", "country": "fr", "language": "FR", "seeds": ["gants moto"] }),
        )
        .await;
    assert!(!refused, "{fetched}");
    let study_id = fetched["study_id"].as_str().unwrap().to_owned();
    let studies = timada_research::Command(rig.store.clone());
    let shown = async || {
        timada_research::read_model_subscription::<Evento>(rig.db.clone())
            .run_once(&rig.store)
            .await
            .unwrap();
    };
    shown().await;

    // The sale: it waits on the study, and counts once its owner takes it.
    // Without what the supplier charges it works nothing out.
    let answer = rig
        .ask(
            Some(&token),
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": { "name": "propose_study_sale", "arguments": { "study_id": study_id, "currency": "EUR", "price": "59.90", "reason": "x" } },
            }),
        )
        .await;
    assert_eq!(answer.body.unwrap()["error"]["code"], -32602);
    let (refused, suggested) = rig
        .call_with(
            &token,
            "propose_study_sale",
            json!({
                "study_id": study_id, "currency": "eur",
                "price": "59.90", "supplier_cost": "21.40", "delivery": "4.50",
                "vat_percent": "20", "payment_fee_percent": "1.5", "payment_fee_fixed": "0.25",
                "reason": "The item 1005009999999999, delivered to France.",
            }),
        )
        .await;
    assert!(!refused, "{suggested}");
    assert_eq!(suggested["status"], "waiting");
    assert_eq!(suggested["at_a_loss"], false);
    assert!(suggested["a_sale_would_leave"].is_string());
    let study = studies.load_study(&study_id).await.unwrap().unwrap();
    // Nothing of it counts yet.
    assert_eq!(study.inputs.sale.price_cents, None);
    let waiting = study.suggested_sale.unwrap();
    assert_eq!(waiting.source, "agent Spender");
    assert_eq!(waiting.sale.currency, "EUR");
    assert_eq!(waiting.sale.price_cents, Some(5_990));
    assert_eq!(waiting.sale.vat_bps, 2_000);
    assert_eq!(waiting.sale.payment_fee_bps, 150);
    let (_, whole) = rig
        .call_with(&token, "get_study", json!({ "study_id": study_id }))
        .await;
    assert_eq!(whole["suggested_sale"]["price"], "59.90", "{whole}");
    studies
        .take_sale(BOB, &study_id, Some(1_080_000))
        .await
        .unwrap();
    let taken = studies.load_study(&study_id).await.unwrap().unwrap();
    assert_eq!(taken.suggested_sale, None);
    assert_eq!(taken.inputs.sale.price_cents, Some(5_990));
    assert_eq!(taken.inputs.sale.cost_cents, Some(2_140));
    assert_eq!(taken.inputs.usd_micros, Some(1_080_000));
    // A second one, dismissed, changes nothing.
    let (refused, _) = rig
        .call_with(
            &token,
            "propose_study_sale",
            json!({ "study_id": study_id, "price": "10.00", "supplier_cost": "20.00", "reason": "x" }),
        )
        .await;
    assert!(!refused);
    studies.dismiss_sale(BOB, &study_id).await.unwrap();
    let kept = studies.load_study(&study_id).await.unwrap().unwrap();
    assert_eq!(kept.inputs.sale.price_cents, Some(5_990));
    assert_eq!(kept.suggested_sale, None);
    shown().await;

    // The first results: asked for through the tool, searched by the
    // node's own saga, which a task stands in for here.
    let searcher = {
        let (store, keywords, spending) = (
            rig.store.clone(),
            rig.keywords.clone().unwrap(),
            rig.spending,
        );
        tokio::spawn(async move {
            loop {
                crate::research::results_subscription::<Evento>(
                    keywords.clone(),
                    store.clone(),
                    spending,
                )
                .retry(0)
                .run_once(&store)
                .await
                .unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
    };
    let (refused, why) = rig
        .call_with(
            &token,
            "fetch_first_results",
            json!({ "study_id": study_id, "keywords": ["gants de ski"] }),
        )
        .await;
    assert!(refused);
    assert!(
        why.as_str()
            .unwrap()
            .contains("not one of the study's main keywords"),
        "{why}"
    );
    let (refused, searched) = rig
        .call_with(
            &token,
            "fetch_first_results",
            json!({ "study_id": study_id }),
        )
        .await;
    searcher.abort();
    assert!(!refused, "{searched}");
    assert_eq!(searched["asked_for"], 2);
    assert_eq!(searched["searched"], 2, "{searched}");
    assert_eq!(searched["on_their_way"], 0);
    assert_eq!(searched["failed"], json!([]));
    assert!(searched["cost_so_far_usd"].as_f64().unwrap() > 0.0);
    assert_eq!(source.searched().len(), 2);
    // What the searches cost is logged with the call.
    assert!(rig.last_call(&key_id).await.cost_usd_micros > 0);
    // Nothing is left to search: said, and nothing more is paid.
    let (refused, why) = rig
        .call_with(
            &token,
            "fetch_first_results",
            json!({ "study_id": study_id }),
        )
        .await;
    assert!(refused, "{why}");
    assert_eq!(source.searched().len(), 2);
    // A key that may not spend does not search.
    let (refused, why) = rig
        .call("fetch_first_results", json!({ "study_id": study_id }))
        .await;
    assert!(refused);
    assert!(why.as_str().unwrap().starts_with("This key may not spend"));

    // The study is linked to the shop once a member approves it.
    let (refused, prepared) = rig
        .call_with(
            &token,
            "propose_study_link",
            json!({ "shop": "acme-moto", "study_id": study_id, "reason": "The niche this shop is built on." }),
        )
        .await;
    assert!(!refused, "{prepared}");
    let id = prepared["proposal_id"].as_str().unwrap();
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let waiting = proposals.load_proposal(id).await.unwrap().unwrap();
    assert_eq!(waiting.kind, "study_link");
    assert_eq!(waiting.subject_name, "Gants moto");
    assert_eq!(waiting.change("link").unwrap().before, "not linked");
    assert_eq!(waiting.change("link").unwrap().after, "linked");
    assert_eq!(
        studies.load_study(&study_id).await.unwrap().unwrap().shop,
        None
    );
    crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
        .await
        .unwrap();
    let google = crate::google::Google::new(None, &Default::default());
    crate::proposals::apply::settle(&rig.store, &google, &rig.shop, id)
        .await
        .unwrap();
    assert_eq!(
        proposals.load_proposal(id).await.unwrap().unwrap().status,
        ProposalStatus::Applied
    );
    assert_eq!(
        studies.load_study(&study_id).await.unwrap().unwrap().shop,
        Some(rig.shop.clone())
    );
    // The launch path's first step reads it.
    shown().await;
    let linked = timada_research::study_of_shop(&rig.db, &rig.shop)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(linked.id, study_id);
    // Linked already: nothing to propose. And a study that is not the
    // key's user's is no study to the key.
    let (refused, why) = rig
        .call_with(
            &token,
            "propose_study_link",
            json!({ "shop": "acme-moto", "study_id": study_id, "reason": "x" }),
        )
        .await;
    assert!(refused, "{why}");
    let (refused, why) = rig
        .call_with(
            &token,
            "propose_study_link",
            json!({ "shop": "acme-moto", "study_id": "01NOSUCHSTUDY", "reason": "x" }),
        )
        .await;
    assert!(refused);
    assert!(why.as_str().unwrap().starts_with("No such study"), "{why}");
}

#[tokio::test]
async fn a_study_read_right_after_its_fetch_is_scored() {
    use crate::keywords::fake::{FakeKeywords, keyword};
    use crate::workers::Workers;

    let mut rig = Rig::new().await;
    let source = FakeKeywords::new();
    source.give(
        "gants moto",
        vec![
            keyword("gants moto été", 2_400, 45, 20),
            keyword("gants moto cuir", 900, 60, 25),
        ],
    );
    rig.keywords = Some(crate::keywords::Keywords(Some(source.clone())));
    let read_model = crate::workers::start(
        "research",
        timada_research::read_model_subscription(rig.db.clone()),
        &rig.store,
    )
    .await
    .unwrap();
    let hub = crate::live::Hub::new();
    tokio::spawn(crate::live::settle(
        hub.clone(),
        rig.store.clone(),
        Workers::new(vec![read_model.clone()]),
    ));
    // Until it ran once, the hub knows of no read model to wait for.
    tokio::task::yield_now().await;
    rig.live = Some(hub.clone());

    let (token, _) = rig.spender(&[PERMISSION_PRODUCTS_READ]).await;
    let (refused, fetched) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "name": "Gants moto", "country": "fr", "language": "FR", "seeds": ["gants moto"] }),
        )
        .await;
    assert!(!refused, "{fetched}");
    let (refused, whole) = rig
        .call_with(
            &token,
            "get_study",
            json!({ "study_id": fetched["study_id"] }),
        )
        .await;
    assert!(!refused, "{whole}");
    assert_eq!(whole["seeds"][0]["status"], "fetched");
    assert_eq!(whole["keywords"]["scored"], 2, "{whole}");

    hub.close();
    read_model.stop();
    read_model.stopped().await;
}

#[tokio::test]
async fn a_key_that_may_spend_asks_the_writer_for_a_text() {
    use crate::writer::fake::{COST_USD_MICROS, FakeWriter};

    let mut rig = Rig::new().await;
    let writer = std::sync::Arc::new(FakeWriter::default());
    let draft = json!({
        "shop": "acme-moto", "product_id": rig.product, "keyword": "gants moto été",
    });
    // No writer on the platform; then a key that may not spend.
    let (token, key_id) = rig
        .spender(&[PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let (refused, why) = rig.call_with(&token, "draft_text", draft.clone()).await;
    assert!(refused);
    assert_eq!(why, json!(crate::writer::drafts::NO_WRITER));
    rig.writers = Some(crate::writer::Writers(Some(writer.clone())));
    let (refused, why) = rig.call("draft_text", draft.clone()).await;
    assert!(refused);
    assert!(
        why.as_str().unwrap().starts_with("This key may not spend."),
        "{why}"
    );
    assert_eq!(writer.calls(), 0);

    let (refused, drafted) = rig.call_with(&token, "draft_text", draft.clone()).await;
    assert!(!refused, "{drafted}");
    assert_eq!(writer.calls(), 1);
    assert_eq!(drafted["status"], "waiting");
    assert_eq!(drafted["cost_usd"], COST_USD_MICROS as f64 / 1_000_000.0);
    // The proposal the writer prepares, under Bob, its source naming both.
    let proposal = timada_proposals::Command::new(rig.store.clone(), &rig.shop)
        .load_proposal(drafted["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proposal.status, ProposalStatus::Waiting);
    assert_eq!(proposal.prepared_by, BOB);
    assert_eq!(proposal.source, "writer, agent Spender");
    assert!(timada_writer::is_writer_source(&proposal.source));
    assert!(!timada_writer::is_writer_source("writers"));
    assert_eq!(
        proposal.change("name").unwrap().after,
        "gants moto été drafted"
    );
    // Nothing changed in the shop, and the call's cost is on the key's log.
    let product = timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .load_product(&rig.product)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(product.name, "Gants");
    let logged = rig.last_call(&key_id).await;
    assert_eq!(
        (
            logged.tool.as_str(),
            logged.tenant_id.as_str(),
            logged.cost_usd_micros
        ),
        ("draft_text", rig.shop.as_str(), COST_USD_MICROS)
    );

    // One at a time for a subject, and what is not there is not drafted.
    timada_writer::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, why) = rig
        .call_with(
            &token,
            "draft_text",
            json!({ "shop": "acme-moto", "product_id": "nope" }),
        )
        .await;
    assert!(refused);
    assert!(why.as_str().unwrap().contains("no such product"), "{why}");
    let answer = rig
        .ask(
            Some(&token),
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": { "name": "draft_text", "arguments": { "shop": "acme-moto" } },
            }),
        )
        .await;
    assert_eq!(answer.body.unwrap()["error"]["code"], -32602);
    assert_eq!(writer.calls(), 1);
}

/// A shop of a company that charges VAT at home: its margins hold the VAT
/// of where its shipping methods say it sells (#867).
#[tokio::test]
async fn a_shop_that_only_ships_outside_the_eu_has_no_vat_in_its_margins() {
    let rig = Rig::new().await;
    let tenancy = timada_tenancy::Command(rig.store.clone());
    let company = tenancy
        .create_company(
            ALICE,
            timada_tenancy::LegalIdentity {
                legal_name: "Acme Moto SAS".into(),
                legal_form: "SAS".into(),
                siret: "12002701600092".into(),
                line1: "1 rue de la Paix".into(),
                postal_code: "75002".into(),
                city: "Paris".into(),
                country: "FR".into(),
                contact_email: "shop@example.org".into(),
                vat_number: Some("FR85120027016".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tenancy
        .link_tenant(ALICE, &company.id, &rig.shop, None)
        .await
        .unwrap();
    // The gloves cost 10.00 and sell 19.90.
    timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .set_cost(ALICE, &rig.product, Some(1000))
        .await
        .unwrap();
    let left = || async {
        crate::proposals::Costing::of(&rig.store, &rig.shop, &rig.product)
            .await
            .unwrap()
            .unwrap()
            .margin(None, 1990)
            .unwrap()
            .margin_cents()
    };
    let read_for = || async {
        let (refused, product) = rig
            .call(
                "get_product",
                json!({ "shop": "acme-moto", "product_id": rig.product }),
            )
            .await;
        assert!(!refused, "{product}");
        product["margins_read_for"].as_str().unwrap().to_owned()
    };
    // No method: it sells anywhere, and is read at home, 3.32 of VAT off.
    assert_eq!(left().await, 658);
    assert!(
        read_for()
            .await
            .starts_with("A sale at home, VAT taken out")
    );

    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let to = |countries: &[&str]| timada_orders::NewShippingMethod {
        name: "Standard".into(),
        price_cents: 490,
        currency: "EUR".into(),
        countries: countries.iter().map(|c| (*c).to_owned()).collect(),
        free_above_cents: None,
    };
    // The United States only: every sale is an export.
    orders
        .add_shipping_method(ALICE, to(&["US"]))
        .await
        .unwrap();
    assert_eq!(left().await, 990);
    assert!(read_for().await.starts_with("A sale outside the EU"));

    // France as well: at home again, and said so.
    orders
        .add_shipping_method(ALICE, to(&["FR"]))
        .await
        .unwrap();
    assert_eq!(left().await, 658);
    assert!(
        read_for()
            .await
            .starts_with("A sale at home, VAT taken out")
    );

    // The company joins the Import One-Stop Shop and the shop sends the
    // gloves from outside the EU (#1073): at home they carry France's VAT
    // as before, and none once a pair is worth more than 150 € without
    // it, taxed when it is imported.
    let vat_at = async |price: u64| {
        crate::proposals::Costing::of(&rig.store, &rig.shop, &rig.product)
            .await
            .unwrap()
            .unwrap()
            .margin(None, price)
            .unwrap()
            .vat_cents
    };
    assert_eq!(vat_at(24_000).await, 4_000);
    tenancy
        .set_company_ioss(ALICE, &company.id, Some("IM2501234567"))
        .await
        .unwrap();
    assert_eq!(vat_at(24_000).await, 4_000);
    timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .set_sent_from_outside(ALICE, &rig.product, true)
        .await
        .unwrap();
    assert_eq!(left().await, 658);
    assert_eq!(vat_at(18_000).await, 3_000);
    assert_eq!(vat_at(18_001).await, 0);
    assert_eq!(vat_at(24_000).await, 0);
    // What `get_product` says each thing leaves is worked out the same
    // way, from what the shop pays for it: for a draft, and once it is on
    // sale and read from the feed's row, which holds no cost of its own.
    let margin_said = || async {
        let (refused, product) = rig
            .call(
                "get_product",
                json!({ "shop": "acme-moto", "product_id": rig.product }),
            )
            .await;
        assert!(!refused, "{product}");
        product["margins"][0]["margin"].clone()
    };
    assert_eq!(margin_said().await, "6.58");
    timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .publish_product(ALICE, &rig.product)
        .await
        .unwrap();
    timada_catalog::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    assert!(
        timada_catalog::feed_product(&rig.db, &rig.shop, &rig.product)
            .await
            .unwrap()
            .is_some(),
        "on sale: in the feed"
    );
    assert_eq!(margin_said().await, "6.58");
}

#[tokio::test]
async fn an_agent_lists_what_a_language_lacks_and_proposes_translations() {
    use timada_catalog::{CreateCategory, TranslationKind};
    use timada_pages::{CreateArticle, CreatePage, TextKind};
    use timada_tenancy::PERMISSION_PAGES_READ;

    let rig = Rig::new().await;
    let tenancy = timada_tenancy::Command(rig.store.clone());
    let held = [
        PERMISSION_PRODUCTS_READ,
        PERMISSION_PROPOSALS_PREPARE,
        PERMISSION_PAGES_READ,
    ];
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "translator".to_owned(),
                label: "Translator".to_owned(),
                permissions: held.iter().map(|held| (*held).to_owned()).collect(),
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "translator")
        .await
        .unwrap();
    let token = rig.key(&held).await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let pages = timada_pages::Command::new(rig.store.clone(), &rig.shop);
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    catalog
        .describe_product(ALICE, &rig.product, "Gants en cuir.")
        .await
        .unwrap();
    let category = catalog
        .create_category(
            ALICE,
            CreateCategory {
                name: "Gants moto".to_owned(),
                slug: None,
                parent_id: None,
            },
        )
        .await
        .unwrap()
        .id;
    let page = pages
        .create_page(
            ALICE,
            CreatePage {
                slug: String::new(),
                title: "Livraison".to_owned(),
                body: "Sous 48 h.".to_owned(),
            },
        )
        .await
        .unwrap();
    let article = pages
        .create_article(
            ALICE,
            CreateArticle {
                slug: String::new(),
                title: "Choisir ses gants".to_owned(),
                summary: "Trois critères.".to_owned(),
                body: "La taille d'abord.".to_owned(),
            },
        )
        .await
        .unwrap();
    let read_models = async || {
        timada_catalog::read_model_subscription::<Evento>(rig.db.clone())
            .run_once(&rig.store)
            .await
            .unwrap();
        timada_pages::read_model_subscription::<Evento>(rig.db.clone())
            .run_once(&rig.store)
            .await
            .unwrap();
        timada_proposals::read_model_subscription::<Evento>(rig.db.clone())
            .run_once(&rig.store)
            .await
            .unwrap();
    };
    read_models().await;
    let call = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        rig.call_with(&token, name, arguments).await
    };
    // Alice approves what a row names, and the saga writes it: twice, as
    // two nodes would.
    let approved = async |row: &Value| {
        let id = row["proposal_id"].as_str().unwrap().to_owned();
        let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
        crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
            .await
            .unwrap();
        for _ in 0..2 {
            crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &id)
                .await
                .unwrap();
        }
        let settled = proposals.load_proposal(&id).await.unwrap().unwrap();
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        waiting
    };

    // A shop read in one language has nothing to translate into.
    let (refused, why) = call("list_untranslated", json!({ "language": "de" })).await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("one language only"), "{why}");
    pages
        .set_languages(ALICE, "fr", &["de".to_owned()])
        .await
        .unwrap();
    let (refused, why) = call("list_untranslated", json!({ "language": "en" })).await;
    assert!(refused, "{why}");
    assert!(
        why.as_str()
            .unwrap()
            .contains("its other languages are: de"),
        "{why}"
    );

    // Nothing of the product is said in German: its name and its
    // description, which the main language gives.
    let (refused, listed) = call(
        "list_untranslated",
        json!({ "language": "de", "texts": true }),
    )
    .await;
    assert!(!refused, "{listed}");
    assert_eq!(listed["more"], false);
    let products = listed["products"].as_array().unwrap();
    assert_eq!(products.len(), 1, "{listed}");
    assert_eq!(products[0]["product_id"], rig.product.as_str());
    assert_eq!(products[0]["untranslated"], true);
    assert_eq!(products[0]["missing"], json!(["name", "description"]));
    assert_eq!(products[0]["source"]["description"], "Gants en cuir.");
    for (what, id_name, id) in [
        ("categories", "category_id", &category),
        ("pages", "page_id", &page),
        ("articles", "article_id", &article),
    ] {
        let (refused, listed) = call(
            "list_untranslated",
            json!({ "language": "de", "what": what }),
        )
        .await;
        assert!(!refused, "{listed}");
        assert_eq!(listed[what][0][id_name], id.as_str(), "{listed}");
        assert_eq!(listed[what].as_array().unwrap().len(), 1, "{listed}");
    }

    // One call words the four; what the shop would refuse is left out.
    let (refused, prepared) = call(
        "propose_translations",
        json!({
            "language": "DE",
            "reason": "Opening Germany: the words the study of the country holds.",
            "translations": [
                {
                    "product_id": rig.product, "name": " Motorradhandschuhe ",
                    "slug": "motorradhandschuhe-leder", "description": "Handschuhe aus Leder.",
                },
                { "category_id": category, "name": "Motorradhandschuhe",
                  "questions": [{ "question": "Welche Größe?", "answer": "Siehe Tabelle." }] },
                { "page_id": page, "title": "Lieferung", "text": "In 48 Stunden." },
                { "article_id": article, "title": "Handschuhe wählen", "summary": "Drei Kriterien." },
                // No name the first time, a thing that is not there, and
                // one named twice.
                { "product_id": "nope", "name": "Nichts" },
                { "page_id": page, "title": "Noch einmal" },
            ],
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    assert_eq!(prepared["language"], "de");
    let rows = prepared["prepared"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{prepared}");
    let left_out = prepared["left_out"].as_array().unwrap();
    assert_eq!(left_out.len(), 2, "{prepared}");
    assert_eq!(left_out[0]["product_id"], "nope");
    assert_eq!(left_out[1]["why"], "it is named twice in the call");
    // Nothing is said in German before a person says yes.
    assert!(
        catalog
            .load_translation(TranslationKind::Product, &rig.product, "de")
            .await
            .unwrap()
            .is_none()
    );
    let waiting = approved(&rows[0]).await;
    assert_eq!(waiting.kind, "product_translation");
    assert_eq!(waiting.subject_name, "Gants (German)");
    assert_eq!(waiting.source, "agent Ads");
    assert_eq!(waiting.batch_id, prepared["batch_id"].as_str().unwrap());
    assert_eq!(waiting.change("name").unwrap().after, "Motorradhandschuhe");
    for row in &rows[1..] {
        approved(row).await;
    }
    let german = catalog
        .load_translation(TranslationKind::Product, &rig.product, "de")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(german.name, "Motorradhandschuhe");
    assert_eq!(german.slug, "motorradhandschuhe-leder");
    assert_eq!(german.description, "Handschuhe aus Leder.");
    let german = catalog
        .load_translation(TranslationKind::Category, &category, "de")
        .await
        .unwrap()
        .unwrap();
    // No address given: the name's.
    assert_eq!(german.slug, "motorradhandschuhe");
    assert_eq!(german.questions[0].answer, "Siehe Tabelle.");
    let german = pages
        .load_text_translation(TextKind::Page, &page, "de")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (german.title.as_str(), german.body.as_str()),
        ("Lieferung", "In 48 Stunden.")
    );
    let german = pages
        .load_text_translation(TextKind::Article, &article, "de")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(german.slug, "handschuhe-wahlen");
    assert_eq!(german.summary, "Drei Kriterien.");

    // The product is said whole now; the article still lacks its text.
    let (_, listed) = call("list_untranslated", json!({ "language": "de" })).await;
    assert_eq!(listed["products"], json!([]), "{listed}");
    let (_, listed) = call(
        "list_untranslated",
        json!({ "language": "de", "what": "articles", "texts": true }),
    )
    .await;
    assert_eq!(listed["articles"][0]["untranslated"], false);
    assert_eq!(listed["articles"][0]["missing"], json!(["text"]));
    assert_eq!(
        listed["articles"][0]["source"]["text"],
        "La taille d'abord."
    );

    // The page is said whole; once marked a seed's placeholder, all of it
    // is to translate again.
    let pages_listed = async || {
        call(
            "list_untranslated",
            json!({ "language": "de", "what": "pages", "texts": true }),
        )
        .await
        .1
    };
    assert_eq!(pages_listed().await["pages"], json!([]));
    pages
        .mark_text_placeholder("user-owner", TextKind::Page, &page, "de")
        .await
        .unwrap();
    let listed = pages_listed().await;
    assert_eq!(listed["pages"][0]["page_id"], page.as_str(), "{listed}");
    assert_eq!(listed["pages"][0]["placeholder"], true, "{listed}");
    assert_eq!(listed["pages"][0]["untranslated"], false, "{listed}");
    assert_eq!(listed["pages"][0]["missing"], json!(["title", "text"]));
    assert!(listed["pages"][0]["source"]["text"].is_string(), "{listed}");
    assert!(
        listed["pages"][0].get("main_placeholder").is_none(),
        "{listed}"
    );
    // The page's own text, a seed's too: said, and what the writer goes
    // by reads the same (#1119).
    pages
        .mark_page_placeholder("user-owner", &page)
        .await
        .unwrap();
    let listed = pages_listed().await;
    assert_eq!(listed["pages"][0]["main_placeholder"], true, "{listed}");
    let seeded = crate::translating::seeded(
        &rig.store,
        &rig.shop,
        timada_proposals::KIND_PAGE_TRANSLATION,
        &page,
        "de",
    )
    .await
    .unwrap();
    assert!(seeded.source && seeded.translation, "{seeded:?}");
    // Written over, it is the shop's text again.
    pages
        .translate_text(
            "user-owner",
            TextKind::Page,
            &page,
            "de",
            timada_pages::TextTranslation {
                title: "Lieferung".to_owned(),
                body: "In 48 Stunden, mit DHL.".to_owned(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(pages_listed().await["pages"], json!([]));

    // One more field later keeps what the translation holds, and a
    // corrected proposal stands in place of the first.
    let (refused, first) = call(
        "propose_translations",
        json!({
            "language": "de", "reason": "What Germans search.",
            "translations": [{ "product_id": rig.product, "meta_title": "Motorradhandschuhe Leder" }],
        }),
    )
    .await;
    assert!(!refused, "{first}");
    read_models().await;
    let (refused, second) = call(
        "propose_translations",
        json!({
            "language": "de", "reason": "What Germans search, shorter.",
            "translations": [{ "product_id": rig.product, "meta_title": "Lederhandschuhe Motorrad" }],
        }),
    )
    .await;
    assert!(!refused, "{second}");
    assert_eq!(
        second["prepared"][0]["replaced"],
        json!([first["prepared"][0]["proposal_id"]])
    );
    let waiting = approved(&second["prepared"][0]).await;
    assert_eq!(waiting.changes.len(), 1);
    let german = catalog
        .load_translation(TranslationKind::Product, &rig.product, "de")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(german.meta_title, "Lederhandschuhe Motorrad");
    assert_eq!(german.name, "Motorradhandschuhe");
    assert_eq!(german.slug, "motorradhandschuhe-leder");

    // A key without the pages reads no page's translation.
    let (refused, why) = rig
        .call(
            "list_untranslated",
            json!({ "shop": "acme-moto", "language": "de", "what": "pages" }),
        )
        .await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("pages:read"), "{why}");
}

#[tokio::test]
async fn a_key_that_may_spend_asks_the_writer_for_a_translation() {
    use crate::keywords::fake::{FakeKeywords, keyword};
    use crate::writer::fake::{COST_USD_MICROS, FakeWriter};
    use timada_catalog::TranslationKind;

    let mut rig = Rig::new().await;
    let writer = std::sync::Arc::new(FakeWriter::default());
    rig.writers = Some(crate::writer::Writers(Some(writer.clone())));
    let source = FakeKeywords::new();
    source.give(
        "motorradhandschuhe",
        vec![keyword("motorradhandschuhe sommer", 5_400, 80, 30)],
    );
    rig.keywords = Some(crate::keywords::Keywords(Some(source)));
    let (token, key_id) = rig
        .spender(&[PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let ask = json!({ "shop": "acme-moto", "language": "de", "product_id": rig.product });

    // A shop read in one language, then a key that may not spend.
    let (refused, why) = rig
        .call_with(&token, "draft_translation", ask.clone())
        .await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("one language only"), "{why}");
    timada_pages::Command::new(rig.store.clone(), &rig.shop)
        .set_languages(ALICE, "fr", &["de".to_owned()])
        .await
        .unwrap();
    let (refused, why) = rig.call("draft_translation", ask.clone()).await;
    assert!(refused);
    assert!(
        why.as_str().unwrap().starts_with("This key may not spend."),
        "{why}"
    );

    // The study the shop goes by in German: its keywords are what the
    // translation is written for.
    let (refused, fetched) = rig
        .call_with(
            &token,
            "fetch_keywords",
            json!({ "name": "Motorradhandschuhe", "country": "DE", "language": "de", "seeds": ["motorradhandschuhe"] }),
        )
        .await;
    assert!(!refused, "{fetched}");
    let study_id = fetched["study_id"].as_str().unwrap().to_owned();
    timada_research::Command(rig.store.clone())
        .link_shop(BOB, &study_id, &rig.shop)
        .await
        .unwrap();
    timada_research::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();

    let (refused, drafted) = rig
        .call_with(&token, "draft_translation", ask.clone())
        .await;
    assert!(!refused, "{drafted}");
    assert_eq!(drafted["status"], "waiting");
    assert_eq!(drafted["language"], "de");
    assert_eq!(drafted["written_for"], "motorradhandschuhe sommer");
    assert_eq!(drafted["cost_usd"], COST_USD_MICROS as f64 / 1_000_000.0);
    let asked = writer.translations.lock().unwrap()[0].clone();
    assert_eq!(asked.keyword, "");
    assert_eq!(
        asked.searches,
        [("motorradhandschuhe sommer".to_owned(), Some(5_400))]
    );
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let id = drafted["proposal_id"].as_str().unwrap().to_owned();
    let proposal = proposals.load_proposal(&id).await.unwrap().unwrap();
    assert_eq!(proposal.kind, "product_translation");
    assert_eq!(proposal.source, "writer, agent Spender");
    assert_eq!(proposal.prepared_by, BOB);
    assert_eq!(proposal.change("name").unwrap().after, "Gants [de]");
    assert_eq!(
        proposal.change("slug").unwrap().after,
        "motorradhandschuhe-sommer-de"
    );
    assert_eq!(
        proposal.reason,
        "Translated by the writer into German for the search “motorradhandschuhe sommer”."
    );
    assert_eq!(proposal.facts[1].value, "Motorradhandschuhe");
    let logged = rig.last_call(&key_id).await;
    assert_eq!(
        (logged.tool.as_str(), logged.cost_usd_micros),
        ("draft_translation", COST_USD_MICROS)
    );

    // Approved, the product is said in German at the address written for
    // the search; nothing is then left for the writer, and nothing paid.
    let google = crate::google::Google::new(None, &Default::default());
    crate::proposals::approve(&rig.store, &rig.shop, ALICE, &proposal, Vec::new(), rig.now)
        .await
        .unwrap();
    crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &id)
        .await
        .unwrap();
    let german = timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .load_translation(TranslationKind::Product, &rig.product, "de")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(german.name, "Gants [de]");
    assert_eq!(german.slug, "motorradhandschuhe-sommer-de");
    let (refused, why) = rig.call_with(&token, "draft_translation", ask).await;
    assert!(refused, "{why}");
    assert!(
        why.as_str()
            .unwrap()
            .contains("Nothing is left to translate"),
        "{why}"
    );
    assert_eq!(writer.translations.lock().unwrap().len(), 1);
    assert_eq!(rig.last_call(&key_id).await.cost_usd_micros, 0);
}

#[tokio::test]
async fn an_agent_words_what_products_share_and_names_the_shipping_methods() {
    use timada_orders::NewShippingMethod;
    use timada_tenancy::PERMISSION_SHIPPING_MANAGE;

    let rig = Rig::new().await;
    let tenancy = timada_tenancy::Command(rig.store.clone());
    let held = [
        PERMISSION_PRODUCTS_READ,
        PERMISSION_PROPOSALS_PREPARE,
        PERMISSION_SHIPPING_MANAGE,
    ];
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "translator".to_owned(),
                label: "Translator".to_owned(),
                permissions: held.iter().map(|held| (*held).to_owned()).collect(),
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "translator")
        .await
        .unwrap();
    let token = rig.key(&held).await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    catalog
        .set_attribute(ALICE, &rig.product, "Matière", "Cuir")
        .await
        .unwrap();
    let method_id = orders
        .add_shipping_method(
            ALICE,
            NewShippingMethod {
                name: "Livraison standard".to_owned(),
                price_cents: 490,
                currency: "EUR".to_owned(),
                countries: Vec::new(),
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    timada_pages::Command::new(rig.store.clone(), &rig.shop)
        .set_languages(ALICE, "fr", &["de".to_owned()])
        .await
        .unwrap();
    timada_catalog::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let call = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        rig.call_with(&token, name, arguments).await
    };
    let approve = async |prepared: &Value| {
        let id = prepared["proposal_id"].as_str().unwrap().to_owned();
        let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
        let answered =
            crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
                .await;
        if answered.is_ok() {
            // Twice, as two nodes would.
            for _ in 0..2 {
                crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &id)
                    .await
                    .unwrap();
            }
            let settled = proposals.load_proposal(&id).await.unwrap().unwrap();
            assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        }
        (waiting, answered)
    };

    // The words of the product's facts, which German does not read yet.
    let words = json!({ "language": "de", "what": "words" });
    let (refused, listed) = call("list_untranslated", words.clone()).await;
    assert!(!refused, "{listed}");
    assert_eq!(
        listed["words"],
        json!([{ "word": "Matière", "on": "Gants" }, { "word": "Cuir", "on": "Gants" }])
    );
    // A word is named as the main language writes it, whatever its case.
    let (refused, prepared) = call(
        "propose_words",
        json!({
            "language": "de", "reason": "What German shops call them.",
            "words": [
                { "word": "matière", "wording": "Material" },
                { "word": "Cuir", "wording": " Leder " },
            ],
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let german = async || {
        catalog
            .load_words("de", &["Matière".to_owned(), "Cuir".to_owned()])
            .await
            .unwrap()
    };
    assert!(german().await.is_empty());
    let (waiting, answered) = approve(&prepared).await;
    answered.unwrap();
    assert_eq!(waiting.kind, "words");
    assert_eq!(waiting.subject_id, "de");
    assert_eq!(waiting.subject_name, "Words of options and facts (German)");
    assert_eq!(waiting.change("word:Cuir").unwrap().after, "Leder");
    let read = german().await;
    assert_eq!(read["matière"], "Material");
    assert_eq!(read["cuir"], "Leder");
    let (_, listed) = call("list_untranslated", words).await;
    assert_eq!(listed["words"], json!([]), "{listed}");

    // A word a person worded meanwhile puts the proposal out of date.
    let (refused, prepared) = call(
        "propose_words",
        json!({
            "language": "de", "reason": "Closer to what is searched.",
            "words": [{ "word": "Cuir", "wording": "Echtleder" }],
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    catalog
        .word(ALICE, "de", "Cuir", "Rindsleder")
        .await
        .unwrap();
    let (waiting, answered) = approve(&prepared).await;
    assert_eq!(waiting.change("word:Cuir").unwrap().before, "Leder");
    assert!(
        matches!(answered, Err(crate::proposals::Refusal::OutOfDate)),
        "{answered:?}"
    );
    assert_eq!(german().await["cuir"], "Rindsleder");

    // The shipping method German has no name for.
    let (refused, listed) = call(
        "list_untranslated",
        json!({ "language": "de", "what": "shipping_methods" }),
    )
    .await;
    assert!(!refused, "{listed}");
    assert_eq!(
        listed["shipping_methods"],
        json!([{ "method_id": method_id, "name": "Livraison standard" }])
    );
    let (refused, prepared) = call(
        "propose_shipping_names",
        json!({
            "language": "de", "reason": "The carrier's own word there.",
            "names": [{ "method_id": method_id, "name": "Standardversand" }],
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let (waiting, answered) = approve(&prepared).await;
    answered.unwrap();
    assert_eq!(waiting.kind, "shipping_names");
    assert_eq!(
        (
            waiting.facts[0].label.as_str(),
            waiting.facts[0].value.as_str()
        ),
        ("Livraison standard", "Standardversand")
    );
    assert_eq!(
        orders.shipping_names("de").await.unwrap()[&method_id],
        "Standardversand"
    );
    let (_, listed) = call(
        "list_untranslated",
        json!({ "language": "de", "what": "shipping_methods" }),
    )
    .await;
    assert_eq!(listed["shipping_methods"], json!([]), "{listed}");
    // A method the shop does not offer is not named.
    let (refused, why) = call(
        "propose_shipping_names",
        json!({
            "language": "de", "reason": "x",
            "names": [{ "method_id": "nope", "name": "Nichts" }],
        }),
    )
    .await;
    assert!(refused, "{why}");

    // A key without the shipping settings names no method.
    let (refused, why) = rig
        .call(
            "list_untranslated",
            json!({ "shop": "acme-moto", "language": "de", "what": "shipping_methods" }),
        )
        .await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("shipping:manage"), "{why}");
}

/// What an order's replacements are tried on: the order, the goods its
/// supplier cannot fill, and two products of the same category.
struct Unfilled {
    order_id: String,
    mug: String,
    cup: String,
    bowl: String,
    /// A key of Bob's that reads the orders and prepares proposals.
    token: String,
}

/// An order of `goods` (a product, how many) shipped to France, its money
/// held; `supplier` is who buys them for the shop, if anyone.
async fn placed_order(rig: &Rig, goods: &[(&str, u32)], supplier: Option<&str>) -> String {
    use timada_orders::{
        CartItem, Checkout, OpenedPayment, PROVIDER_STRIPE, Payment, STOREFRONT_ACTOR,
        ShippingAddress,
    };
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let mut items = goods.iter().map(|(product_id, quantity)| CartItem {
        product_id: (*product_id).to_owned(),
        variant_id: None,
        quantity: *quantity,
    });
    let cart_id = orders
        .start_cart(STOREFRONT_ACTOR, items.next().unwrap())
        .await
        .unwrap();
    for item in items {
        orders
            .add_to_cart(STOREFRONT_ACTOR, &cart_id, item)
            .await
            .unwrap();
    }
    let request_id = orders
        .request_checkout(
            STOREFRONT_ACTOR,
            &cart_id,
            Checkout {
                email: "ada@example.org".to_owned(),
                shipping: ShippingAddress {
                    name: "Ada Lovelace".to_owned(),
                    line1: "1 rue de la Paix".to_owned(),
                    line2: None,
                    postal_code: "75002".to_owned(),
                    city: "Paris".to_owned(),
                    region: None,
                    country: "FR".to_owned(),
                    phone: Some("06 12 34 56 78".to_owned()),
                },
                note: None,
                expected_total_cents: None,
                vat_number: None,
                billing: None,
                shipping_method: None,
                language: None,
                newsletter: false,
                time_zone: None,
                source: None,
                browser: None,
            },
        )
        .await
        .unwrap();
    let mut pending = orders
        .pending_payment(&cart_id, &request_id)
        .await
        .unwrap()
        .expect("a request waiting for its answer");
    pending.supplier = supplier.map(str::to_owned);
    let payment = Payment {
        provider: PROVIDER_STRIPE.to_owned(),
        payment_id: format!("pi_{request_id}"),
        amount_cents: pending.total_cents,
        currency: pending.currency.clone(),
        capture_before: None,
    };
    orders
        .record_payment_request(
            "timada-dashboard",
            &cart_id,
            pending,
            OpenedPayment {
                provider: PROVIDER_STRIPE.to_owned(),
                payment_id: payment.payment_id.clone(),
                client_secret: format!("{}_secret", payment.payment_id),
                publishable_key: "pk_test".to_owned(),
            },
        )
        .await
        .unwrap();
    orders
        .place_order("timada-dashboard", &cart_id, payment, None)
        .await
        .unwrap()
        .order_id
}

/// An order of two mugs at 12.50, its money held, whose supplier cannot
/// fill them; a bowl at 14.00 and a cup at 10.00 sit in the same category.
async fn unfilled_order(rig: &Rig) -> Unfilled {
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let category = catalog
        .create_category(
            ALICE,
            timada_catalog::CreateCategory {
                name: "Tasses".to_owned(),
                slug: None,
                parent_id: None,
            },
        )
        .await
        .unwrap()
        .id;
    let mut products = Vec::new();
    for (name, cents) in [("Mug", 1250), ("Cup", 1000), ("Bowl", 1400)] {
        let id = catalog
            .create_product(
                ALICE,
                CreateProduct {
                    name: name.to_owned(),
                    slug: None,
                },
            )
            .await
            .unwrap()
            .id;
        catalog
            .price_product(ALICE, &id, cents, "EUR")
            .await
            .unwrap();
        catalog
            .categorize_product(ALICE, &id, &category)
            .await
            .unwrap();
        catalog.publish_product(ALICE, &id).await.unwrap();
        products.push(id);
    }
    let (mug, cup, bowl) = (
        products[0].clone(),
        products[1].clone(),
        products[2].clone(),
    );

    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let order_id = placed_order(rig, &[(&mug, 2)], None).await;
    orders
        .record_unfilled_line(
            "timada-dashboard",
            &order_id,
            &mug,
            None,
            "aliexpress",
            "AliExpress no longer sells “Mug”.",
        )
        .await
        .unwrap();
    read_models(rig).await;
    Unfilled {
        order_id,
        mug,
        cup,
        bowl,
        token: rig
            .key(&[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ])
            .await,
    }
}

/// Brings the catalog's and the orders' read models to what the store holds.
async fn read_models(rig: &Rig) {
    timada_catalog::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    timada_orders::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
}

/// A node's AliExpress app with no platform app set: a shop that buys
/// nothing there has nothing checked there.
fn no_aliexpress(rig: &Rig) -> std::sync::Arc<crate::aliexpress::Aliexpress> {
    crate::aliexpress::Aliexpress::new(
        None,
        &crate::config::AliexpressConfig {
            app_key: None,
            app_secret: None,
            api_url: None,
            authorize_url: None,
            sync_check_secs: 3600,
            sync_every_secs: 3600,
            order_read_every_secs: 86_400,
            parcel_read_every_secs: 3600,
            calls_per_day: 1_000,
            read_fresh_secs: 60,
            import_duty_cents: 0,
            import_fee_cents: 0,
            orders_per_hour: 0,
        },
        false,
        std::sync::Arc::new(crate::media::Quota::new(rig.db.clone(), None)),
        std::sync::Arc::new(|_| timada_core::Share::ALONE),
        std::sync::Arc::new(timada_invoicing::rates::RateTable::default()),
    )
    .unwrap()
}

#[tokio::test]
async fn an_agent_reads_the_orders_whose_goods_the_supplier_cannot_fill() {
    let rig = Rig::new().await;
    let unfilled = unfilled_order(&rig).await;
    let list = || {
        rig.call_with(
            &unfilled.token,
            "list_unfilled_orders",
            json!({ "shop": "acme-moto" }),
        )
    };

    // A key that does not read the orders reads none of them.
    let (refused, why) = rig
        .call("list_unfilled_orders", json!({ "shop": "acme-moto" }))
        .await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("orders:read"), "{why}");

    let (refused, listed) = list().await;
    assert!(!refused, "{listed}");
    let [order] = listed["orders"].as_array().unwrap().as_slice() else {
        panic!("{listed}");
    };
    assert_eq!(order["order_id"], json!(unfilled.order_id));
    assert_eq!(order["ships_to"], "FR");
    assert_eq!(order["currency"], "EUR");
    assert!(order["reference"].as_str().is_some_and(|r| !r.is_empty()));
    let [missing] = order["missing"].as_array().unwrap().as_slice() else {
        panic!("{order}");
    };
    assert_eq!(missing["product_id"], json!(unfilled.mug));
    assert_eq!(missing["variant_id"], Value::Null);
    assert_eq!(missing["name"], "Mug");
    assert_eq!(missing["quantity"], 2);
    assert_eq!(missing["unit_price"], "12.50");
    assert_eq!(missing["reason"], "AliExpress no longer sells “Mug”.");
    // What its category holds, the nearest in price first.
    assert_eq!(
        missing["candidates"],
        json!([
            {
                "product_id": unfilled.bowl, "variant_id": null, "name": "Bowl",
                "variant": null, "price": "14.00", "on_hand": null,
            },
            {
                "product_id": unfilled.cup, "variant_id": null, "name": "Cup",
                "variant": null, "price": "10.00", "on_hand": null,
            },
        ])
    );

    // Once something is offered for the goods, the order wants nothing.
    let cup = timada_orders::ReplacementChoice {
        product_id: unfilled.cup.clone(),
        name: "Cup".to_owned(),
        unit_amount_cents: 1000,
        ..Default::default()
    };
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .offer_replacement(
            ALICE,
            &unfilled.order_id,
            &unfilled.mug,
            None,
            vec![cup],
            rig.now,
            7 * 86_400,
        )
        .await
        .unwrap();
    read_models(&rig).await;
    let (refused, listed) = list().await;
    assert!(!refused, "{listed}");
    assert_eq!(listed["orders"], json!([]));
}

#[tokio::test]
async fn a_prepared_replacement_waits_and_offers_the_shopper_nothing() {
    let rig = Rig::new().await;
    let unfilled = unfilled_order(&rig).await;
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let propose = async |choices: Value| {
        rig.call_with(
            &unfilled.token,
            "propose_order_replacement",
            json!({
                "shop": "acme-moto", "order_id": unfilled.order_id,
                "product_id": unfilled.mug, "choices": choices,
                "reason": "The nearest in price that the shop has.",
            }),
        )
        .await
    };

    // A product that is not on sale, and goods the order does not hold,
    // are refused in the shop's words: nothing is prepared.
    let (refused, why) = propose(json!([{ "product_id": rig.product }])).await;
    assert!(refused, "{why}");
    assert_eq!(
        why,
        json!("Not prepared: the first choice is not a product on sale in the order's currency.")
    );
    let (refused, why) = propose(json!([
        { "product_id": unfilled.cup }, { "product_id": unfilled.mug },
    ]))
    .await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("second choice"), "{why}");
    let (refused, why) = rig
        .call_with(
            &unfilled.token,
            "propose_order_replacement",
            json!({
                "shop": "acme-moto", "order_id": unfilled.order_id,
                "product_id": unfilled.cup,
                "choices": [{ "product_id": unfilled.bowl }], "reason": "x",
            }),
        )
        .await;
    assert!(refused, "{why}");

    let (refused, prepared) = propose(json!([
        { "product_id": unfilled.bowl }, { "product_id": unfilled.cup },
    ]))
    .await;
    assert!(!refused, "{prepared}");
    let id = prepared["proposal_id"].as_str().unwrap().to_owned();
    let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
    // Worth approving until the offer can no longer be made, not for the
    // usual month.
    let order = orders
        .load_order(&unfilled.order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waiting.valid_until, order.replacement_answer_before(0, 0));
    assert_eq!(waiting.status, ProposalStatus::Waiting);
    assert_eq!(waiting.kind, "order_replacement");
    assert_eq!(
        waiting.subject_id,
        format!("{}:{}", unfilled.order_id, unfilled.mug)
    );
    assert!(
        waiting.subject_name.starts_with("Mug of order "),
        "{}",
        waiting.subject_name
    );
    assert_eq!(waiting.source, "agent Ads");
    let changes: Vec<(&str, &str, &str)> = waiting
        .changes
        .iter()
        .map(|change| {
            (
                change.field.as_str(),
                change.before.as_str(),
                change.after.as_str(),
            )
        })
        .collect();
    assert_eq!(
        changes,
        vec![
            ("choice_1", "", unfilled.bowl.as_str()),
            ("choice_2", "", unfilled.cup.as_str()),
        ]
    );
    let facts: Vec<(&str, &str)> = waiting
        .facts
        .iter()
        .map(|fact| (fact.label.as_str(), fact.value.as_str()))
        .collect();
    assert_eq!(
        facts,
        vec![
            ("In place of", "2 × Mug at 12.50 €"),
            ("First choice", "Bowl: 14.00 €"),
            ("Second choice", "Cup: 10.00 €"),
        ]
    );
    // Approving it asks what offering replacements on the order's page asks.
    assert_eq!(
        crate::proposals::permissions_of("order_replacement"),
        Some(("orders:read", "orders:manage"))
    );

    // While it waits, the saga makes nothing of it and the order holds no
    // offer: nothing was mailed to the shopper.
    let google = crate::google::Google::new(None, &Default::default());
    let aliexpress = no_aliexpress(&rig);
    crate::proposals::apply::settle_with(
        &rig.store,
        &google,
        (Some(&aliexpress), None),
        &rig.shop,
        &id,
    )
    .await
    .unwrap();
    let order = orders
        .load_order(&unfilled.order_id)
        .await
        .unwrap()
        .unwrap();
    assert!(order.replacement_offers.is_empty());
    assert_eq!(order.replacements_wanted(), 1);

    // A second call about the same goods stands in place of the first.
    timada_proposals::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (refused, again) = propose(json!([{ "product_id": unfilled.cup }])).await;
    assert!(!refused, "{again}");
    assert_eq!(again["replaced"], json!([id]));
    let first = proposals.load_proposal(&id).await.unwrap().unwrap();
    assert_eq!(first.status, ProposalStatus::Withdrawn);
}

#[tokio::test]
async fn an_approved_replacement_is_offered_to_the_shopper_once() {
    let rig = Rig::new().await;
    let unfilled = unfilled_order(&rig).await;
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    let aliexpress = no_aliexpress(&rig);
    let settle = async |id: &str| {
        crate::proposals::apply::settle_with(
            &rig.store,
            &google,
            (Some(&aliexpress), None),
            &rig.shop,
            id,
        )
        .await
        .unwrap();
        proposals.load_proposal(id).await.unwrap().unwrap()
    };
    let propose = async |choices: Value| {
        let (refused, prepared) = rig
            .call_with(
                &unfilled.token,
                "propose_order_replacement",
                json!({
                    "shop": "acme-moto", "order_id": unfilled.order_id,
                    "product_id": unfilled.mug, "choices": choices, "reason": "x",
                }),
            )
            .await;
        assert!(!refused, "{prepared}");
        prepared["proposal_id"].as_str().unwrap().to_owned()
    };

    let id = propose(json!([
        { "product_id": unfilled.bowl }, { "product_id": unfilled.cup },
    ]))
    .await;
    let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
    crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
        .await
        .unwrap();
    let applied = settle(&id).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let order = orders
        .load_order(&unfilled.order_id)
        .await
        .unwrap()
        .unwrap();
    let offer = order.replacement_offer(&unfilled.mug, None).unwrap();
    let offered: Vec<(&str, u64)> = offer
        .choices
        .iter()
        .map(|choice| (choice.name.as_str(), choice.unit_amount_cents))
        .collect();
    assert_eq!(offered, vec![("Bowl", 1400), ("Cup", 1000)]);
    assert_eq!(order.replacements_wanted(), 0);

    // Seen again, as by another node: nothing more is written to the order.
    settle(&id).await;
    let again = orders
        .load_order(&unfilled.order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again, order);

    // The offer standing is what the next proposal is read against: the
    // bowl leaves it, and the cup moves to the first place.
    let id = propose(json!([{ "product_id": unfilled.cup }])).await;
    let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
    assert_eq!(waiting.change("choice_1").unwrap().before, unfilled.bowl);
    assert_eq!(waiting.change("choice_2").unwrap().after, "");

    // The cup goes off sale before a person answers: approved, the offer
    // is not made, and the proposal says which choice and why.
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
        .await
        .unwrap();
    catalog
        .unpublish_product(ALICE, &unfilled.cup)
        .await
        .unwrap();
    let failed = settle(&id).await;
    assert_eq!(failed.status, ProposalStatus::Failed);
    assert_eq!(
        failed.note,
        "The first choice is no longer on sale in the shop, or not in the order's currency."
    );
    let kept = orders
        .load_order(&unfilled.order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept, order);
}

/// An order paid in a country the shop prices apart takes the candidates
/// its listing gave: a choice is checked, and worded for the person who
/// approves, at the price that country pays, as the offer is made (#1111).
#[tokio::test]
async fn a_replacement_is_proposed_at_the_price_of_the_orders_country() {
    let rig = Rig::new().await;
    let unfilled = unfilled_order(&rig).await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    catalog
        .open_market(
            ALICE,
            timada_catalog::Market {
                country: "PL".into(),
                currency: "PLN".into(),
                multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                ending: timada_catalog::PriceEnding::Cent,
            },
        )
        .await
        .unwrap();
    // The cup is sold in Poland, the bowl is not.
    catalog
        .set_country_prices(
            ALICE,
            &unfilled.cup,
            "PL",
            &[timada_catalog::HandPrice {
                variant_id: None,
                amount_cents: Some(4300),
                compare_at_cents: None,
            }],
        )
        .await
        .unwrap();
    // An order to Poland, paid in zlotys, whose mugs went.
    evento::append("a-polish-order")
        .tenant(&rig.shop)
        .original_version(0)
        .event(&timada_orders::aggregator::Placed {
            reference: "P7Q4-MZP2".to_owned(),
            cart_id: "a-polish-cart".to_owned(),
            email: "ada@example.com".to_owned(),
            shipping: timada_orders::ShippingAddress {
                name: "Ada Lovelace".into(),
                line1: "ul. Nowy Swiat 1".into(),
                postal_code: "00-001".into(),
                city: "Warszawa".into(),
                country: "PL".into(),
                phone: Some("600 100 200".into()),
                ..Default::default()
            },
            note: None,
            lines: vec![timada_orders::OrderLine {
                product_id: unfilled.mug.clone(),
                variant_id: None,
                name: "Mug".to_owned(),
                unit_amount_cents: 5000,
                quantity: 1,
                ..Default::default()
            }],
            currency: "PLN".to_owned(),
            total_cents: 5000,
            payment: timada_orders::Payment {
                provider: timada_orders::PROVIDER_STRIPE.to_owned(),
                payment_id: "pi_a-polish-cart".to_owned(),
                amount_cents: 5000,
                currency: "PLN".to_owned(),
                capture_before: None,
            },
            supplier: None,
            placed_by: "storefront".to_owned(),
        })
        .commit(&rig.store)
        .await
        .unwrap();
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .record_unfilled_line(
            "timada-dashboard",
            "a-polish-order",
            &unfilled.mug,
            None,
            "",
            "",
        )
        .await
        .unwrap();
    read_models(&rig).await;

    // What is listed for it is what Poland buys, at Poland's price.
    let (refused, listed) = rig
        .call_with(
            &unfilled.token,
            "list_unfilled_orders",
            json!({ "shop": "acme-moto" }),
        )
        .await;
    assert!(!refused, "{listed}");
    let polish = listed["orders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|order| order["order_id"] == "a-polish-order")
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(polish["currency"], "PLN");
    let candidates = &polish["missing"][0]["candidates"];
    assert_eq!(candidates.as_array().unwrap().len(), 1, "{candidates}");
    assert_eq!(candidates[0]["product_id"], json!(unfilled.cup));
    assert_eq!(candidates[0]["price"], "43.00");

    let propose = async |product_id: &str| {
        rig.call_with(
            &unfilled.token,
            "propose_order_replacement",
            json!({
                "shop": "acme-moto", "order_id": "a-polish-order",
                "product_id": unfilled.mug,
                "choices": [{ "product_id": product_id }], "reason": "x",
            }),
        )
        .await
    };
    // What has no price in Poland is not a choice there.
    let (refused, why) = propose(&unfilled.bowl).await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("first choice"), "{why}");
    // The candidate listed is taken, and said at what the shopper is
    // offered it for: 43.00 zlotys, not the shop's 10.00 euros.
    let (refused, prepared) = propose(&unfilled.cup).await;
    assert!(!refused, "{prepared}");
    let id = prepared["proposal_id"].as_str().unwrap().to_owned();
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
    let choice = waiting
        .facts
        .iter()
        .find(|fact| fact.label == "First choice")
        .unwrap();
    assert!(choice.value.starts_with("Cup: 43.00"), "{}", choice.value);
    assert!(!choice.value.contains('€'), "{}", choice.value);

    // Approved, it is checked again the same way, and offered.
    crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
        .await
        .unwrap();
    let google = crate::google::Google::new(None, &Default::default());
    let aliexpress = no_aliexpress(&rig);
    crate::proposals::apply::settle_with(
        &rig.store,
        &google,
        (Some(&aliexpress), None),
        &rig.shop,
        &id,
    )
    .await
    .unwrap();
    let applied = proposals.load_proposal(&id).await.unwrap().unwrap();
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let order = timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .load_order("a-polish-order")
        .await
        .unwrap()
        .unwrap();
    let offer = order.replacement_offer(&unfilled.mug, None).unwrap();
    assert_eq!(offer.choices[0].unit_amount_cents, 4300);
}

/// The report says what a supplier could not fill and what the
/// replacements kept of it, as the sales page does (#1111).
#[test]
fn the_sales_report_says_what_a_supplier_could_not_fill() {
    let said = super::tools::sales_said(&timada_orders::SalesTotals {
        currency: "PLN".to_owned(),
        orders: 4,
        revenue_cents: 20_000,
        refunded_cents: 5_000,
        items: 5,
        cancelled: 1,
        costed_orders: 3,
        profit_cents: 4_000,
        unfilled: 3,
        replacements_offered: 2,
        replacements_accepted: 1,
        replacements_refunded: 1,
    });
    assert_eq!(
        said,
        json!({
            "currency": "PLN", "orders": 4, "revenue": "200.00", "refunded": "50.00",
            "items": 5, "profit": null,
            "goods_supplier_could_not_fill": 3, "replacements_offered": 2,
            "replacements_taken": 1, "replacements_refunded": 1,
        })
    );
}

/// An offer holds nothing on the shelf: what the shop counts of a choice is
/// looked at again when the shopper takes it, and a choice it has too few
/// of is refused as a cart's line is, the offer left standing (#1112).
#[tokio::test]
async fn a_replacement_the_shop_ran_out_of_is_not_taken() {
    use crate::replacements::{Pick, take};
    use timada_orders::{OrderError, STOREFRONT_ACTOR};

    let rig = Rig::new().await;
    let unfilled = unfilled_order(&rig).await;
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let cup = timada_orders::ReplacementChoice {
        product_id: unfilled.cup.clone(),
        name: "Cup".to_owned(),
        unit_amount_cents: 1000,
        ..Default::default()
    };
    orders
        .offer_replacement(
            ALICE,
            &unfilled.order_id,
            &unfilled.mug,
            None,
            vec![cup],
            rig.now,
            7 * 86_400,
        )
        .await
        .unwrap();
    let taking = async || {
        take(
            &rig.store,
            &rig.shop,
            STOREFRONT_ACTOR,
            &unfilled.order_id,
            &unfilled.mug,
            None,
            &Pick {
                product_id: unfilled.cup.clone(),
                variant_id: None,
            },
            rig.now,
        )
        .await
    };

    // Two mugs went missing, and one cup is left when the shopper answers.
    catalog
        .set_stock(ALICE, &unfilled.cup, None, 1)
        .await
        .unwrap();
    let refused = taking().await;
    assert!(
        matches!(
            &refused,
            Err(OrderError::OutOfStock { product_id, available: 1 }) if *product_id == unfilled.cup
        ),
        "{refused:?}"
    );
    let order = orders
        .load_order(&unfilled.order_id)
        .await
        .unwrap()
        .unwrap();
    assert!(order.replacement_offer(&unfilled.mug, None).is_some());
    assert!(order.replacements.is_empty());

    // Counted again with enough: taken. Told twice, the answer stands.
    catalog
        .set_stock(ALICE, &unfilled.cup, None, 2)
        .await
        .unwrap();
    taking().await.unwrap();
    taking().await.unwrap();
    let order = orders
        .load_order(&unfilled.order_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.lines[0].name, "Cup");
}

/// The launch path takes a country: the path for opening it beside the
/// one the shop started in (#966).
#[tokio::test]
async fn the_launch_path_is_read_for_a_country_the_shop_opens() {
    let rig = Rig::new().await;
    let token = rig.key(&[PERMISSION_ORDERS_READ]).await;
    let keys = |said: &Value| -> Vec<String> {
        said["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["step"].as_str().unwrap().to_owned())
            .collect()
    };
    // The shop's own, to start with: its home country's.
    let (refused, own) = rig
        .call_with(&token, "launch_path", json!({ "shop": "acme-moto" }))
        .await;
    assert!(!refused, "{own}");
    assert_eq!(own["country"], "FR");
    assert_eq!(own["other_countries"], json!([]));
    assert_eq!(keys(&own).len(), 21);
    let (_, home) = rig
        .call_with(
            &token,
            "launch_path",
            json!({ "shop": "acme-moto", "country": "fr" }),
        )
        .await;
    assert_eq!(keys(&home), keys(&own));

    // Germany, named before anything of the shop names it.
    let (refused, germany) = rig
        .call_with(
            &token,
            "launch_path",
            json!({ "shop": "acme-moto", "country": "de" }),
        )
        .await;
    assert!(!refused, "{germany}");
    assert_eq!(germany["country"], "DE");
    assert_eq!(germany["shown_in"], Value::Null);
    assert_eq!(keys(&germany).len(), 17);
    assert_eq!(keys(&germany)[1], "country_name");
    assert_eq!(keys(&germany)[2], "language");
    let vat = germany["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["step"] == "country_vat")
        .unwrap();
    assert_eq!(vat["before_ads"], true);
    assert_eq!(vat["a_member_confirms"], true);
    assert_eq!(vat["state"], "todo");

    // A method that names it lists it.
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .add_shipping_method(
            ALICE,
            timada_orders::NewShippingMethod {
                name: "Paket".to_owned(),
                price_cents: 690,
                currency: "EUR".to_owned(),
                countries: vec!["DE".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let (_, own) = rig
        .call_with(&token, "launch_path", json!({ "shop": "acme-moto" }))
        .await;
    assert_eq!(own["other_countries"], json!(["DE"]));

    // A country that is none is an argument to put right.
    let answer = rig
        .ask(
            Some(&token),
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {
                    "name": "launch_path",
                    "arguments": { "shop": "acme-moto", "country": "Germany" },
                },
            }),
        )
        .await;
    assert_eq!(
        answer.body.unwrap()["error"]["message"],
        "« country » is two letters, as DE."
    );
}

/// An agent reads what ties the shop's name and its storefront's domain to
/// another country, tries a name before proposing it, and is told what a
/// proposed one is read as where the shop opens (#1062).
#[tokio::test]
async fn an_agent_tries_a_name_abroad_before_proposing_it() {
    let rig = Rig::new().await;
    let token = rig
        .key(&[PERMISSION_ORDERS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    orders
        .set_storefront_address(ALICE, Some("https://acme-moto.fr"))
        .await
        .unwrap();
    let call = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        rig.call_with(&token, name, arguments).await
    };

    // No path for another country yet: nothing to read the name in.
    let (refused, own) = call("check_shop_name", json!({})).await;
    assert!(!refused, "{own}");
    assert_eq!(own["name"], "Acme Moto");
    assert_eq!(own["domain"], "acme-moto.fr");
    assert_eq!(own["tied"], Value::Null);
    assert_eq!(own["countries"], json!([]));
    assert_eq!(
        own["note"],
        "The shop has no path for another country yet: give « countries » to read the name in."
    );

    // Countries named: the shop's own name passes, its ending does not.
    let (_, named) = call("check_shop_name", json!({ "countries": ["de", "FR"] })).await;
    let found = |said: &Value, at: usize| -> Vec<String> {
        said["countries"][at]["found"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(named["countries"][0]["country"], "DE");
    assert_eq!(found(&named, 0).len(), 1);
    assert!(found(&named, 0)[0].starts_with("The storefront's address ends in .fr"));
    assert!(found(&named, 1).is_empty());

    // A name and a domain to try.
    let (_, tried) = call(
        "check_shop_name",
        json!({ "name": "Chez Acme Paris", "domain": "acme.com", "countries": ["DE"] }),
    )
    .await;
    assert_eq!(tried["name"], "Chez Acme Paris");
    assert_eq!(tried["domain"], "acme.com");
    assert!(
        tried["tied"]
            .as_str()
            .unwrap()
            .starts_with("« Chez » is a French word")
    );
    assert_eq!(
        found(&tried, 0),
        [
            "The name holds French words (« Chez »): Germany reads German.",
            "The name names France (« Paris »): a shopper in Germany reads a shop from there.",
        ]
    );

    // A country that is none is an argument to put right.
    let answer = rig
        .ask(
            Some(&token),
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {
                    "name": "check_shop_name",
                    "arguments": { "shop": "acme-moto", "countries": ["Germany"] },
                },
            }),
        )
        .await;
    assert_eq!(
        answer.body.unwrap()["error"]["message"],
        "« countries » is a list of countries, each by its two letters, as DE."
    );

    // A name proposed before the shop opens anywhere says nothing more.
    let (refused, prepared) = call(
        "propose_shop_name",
        json!({ "name": "Chez Acme", "reason": "Shorter." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    assert_eq!(prepared["abroad"], Value::Null);
    // Once a method names Germany, the answer carries what Germany reads.
    orders
        .add_shipping_method(
            ALICE,
            timada_orders::NewShippingMethod {
                name: "Paket".to_owned(),
                price_cents: 690,
                currency: "EUR".to_owned(),
                countries: vec!["DE".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let (refused, prepared) = call(
        "propose_shop_name",
        json!({ "name": "Chez Acme", "reason": "Shorter still." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    assert_eq!(prepared["status"], "waiting");
    assert_eq!(prepared["abroad"][0]["country"], "DE");
    assert_eq!(
        prepared["abroad"][0]["found"][0],
        "The name holds French words (« Chez »): Germany reads German."
    );
}

#[tokio::test]
async fn an_agent_proposes_a_countrys_rule_and_a_price_typed_there() {
    let rig = Rig::new().await;
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    // Alice approves what `prepared` names, and the saga makes it: twice,
    // as two nodes would.
    let approved = async |prepared: &Value| {
        let id = prepared["proposal_id"].as_str().unwrap().to_owned();
        let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
        crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
            .await
            .unwrap();
        for _ in 0..2 {
            crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &id)
                .await
                .unwrap();
        }
        let settled = proposals.load_proposal(&id).await.unwrap().unwrap();
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        waiting
    };
    let call = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        rig.call(name, arguments).await
    };

    // Arguments that do not fit the tool are the protocol's to refuse.
    let unfit = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        let answer = rig
            .ask(
                Some(&rig.token),
                json!({
                    "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": { "name": name, "arguments": arguments },
                }),
            )
            .await;
        answer.body.unwrap()["error"]["code"] == -32602
    };

    // A price in a country the shop does not price apart is told where to
    // start.
    let (refused, why) = call(
        "propose_product_change",
        json!({ "product_id": rig.product, "country": "gb", "price": "17.99", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    assert!(why.to_string().contains("propose_pricing_rule"), "{why}");

    // The import rule's arguments are not a country's, and a rule that is
    // none prepares nothing.
    for arguments in [
        json!({ "country": "GB", "above": { "multiplier": 2 }, "reason": "x" }),
        json!({ "country": "Britain", "reason": "x" }),
    ] {
        assert!(
            unfit("propose_pricing_rule", arguments.clone()).await,
            "{arguments}"
        );
    }
    for arguments in [
        json!({ "country": "GB", "multiplier": "9", "reason": "x" }),
        json!({ "country": "GB", "ending": "95", "reason": "x" }),
    ] {
        let (refused, why) = call("propose_pricing_rule", arguments.clone()).await;
        assert!(refused, "{arguments}: {why}");
    }
    // Without a country it is the import rule, which this key may not
    // propose.
    let (refused, why) = call(
        "propose_pricing_rule",
        json!({ "above": { "multiplier": 2 }, "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    assert!(why.to_string().contains("aliexpress:manage"), "{why}");

    // The United Kingdom, in its own currency by default, a tenth dearer.
    let (refused, prepared) = call(
        "propose_pricing_rule",
        json!({ "country": "gb", "multiplier": 1.1, "ending": "99", "reason": "Returns cost more from there." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    assert!(catalog.load_markets().await.unwrap().is_empty());
    let waiting = approved(&prepared).await;
    assert_eq!(
        (waiting.kind.as_str(), waiting.subject_id.as_str()),
        ("market", "GB")
    );
    assert_eq!(waiting.change("market_currency").unwrap().after, "GBP");
    assert_eq!(waiting.change("market_multiplier").unwrap().before, "");
    let markets = catalog.load_markets().await.unwrap();
    assert_eq!(
        markets,
        vec![timada_catalog::Market {
            country: "GB".to_owned(),
            currency: "GBP".to_owned(),
            multiplier_bps: 11_000,
            ending: timada_catalog::PriceEnding::NinetyNine,
        }]
    );

    // Changed: what is left out stays.
    let (refused, prepared) = call(
        "propose_pricing_rule",
        json!({ "country": "GB", "ending": "whole", "reason": "Whole pounds read better." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.changes.len(), 1, "{:?}", waiting.changes);
    assert_eq!(waiting.change("market_ending").unwrap().before, "99");
    let market = catalog.load_markets().await.unwrap().remove(0);
    assert_eq!(
        (market.multiplier_bps, market.ending),
        (11_000, timada_catalog::PriceEnding::Whole)
    );

    // A price typed there: alone, for a product sold as is.
    for arguments in [
        json!({ "product_id": rig.product, "country": "GB", "price": "17.99", "name": "Gloves", "reason": "x" }),
        json!({ "product_id": rig.product, "country": "GB", "price": "17.99", "variant_id": "v1", "reason": "x" }),
        json!({ "product_id": rig.product, "country": "GB", "reason": "x" }),
    ] {
        assert!(
            unfit("propose_product_change", arguments.clone()).await,
            "{arguments}"
        );
    }
    let (refused, why) = call(
        "propose_product_change",
        json!({ "product_id": rig.product, "country": "GB", "price": "free", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    let (refused, prepared) = call(
        "propose_product_change",
        json!({ "product_id": rig.product, "country": "GB", "price": "17,99", "reason": "What the two shops beside it charge." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.kind, "country_price");
    assert_eq!(waiting.subject_id, format!("{}:GB", rig.product));
    let change = waiting.change("price").unwrap();
    assert_eq!(
        (change.before.as_str(), change.after.as_str()),
        ("", "17.99")
    );
    assert!(
        waiting
            .facts
            .iter()
            .any(|fact| fact.label == "Shop's price" && fact.value == "19.90 €"),
        "{:?}",
        waiting.facts
    );
    let held = catalog
        .load_country_price(&rig.product, "GB")
        .await
        .unwrap()
        .unwrap();
    assert!(held.is_by_hand(None));
    assert_eq!(held.amount_of(None).unwrap().amount_cents, 1799);
    // The shop's own price is untouched.
    let product = catalog.load_product(&rig.product).await.unwrap().unwrap();
    assert_eq!(product.price.unwrap().amount_cents, 1990);

    // Left to the rule again.
    let (refused, prepared) = call(
        "propose_product_change",
        json!({ "product_id": rig.product, "country": "GB", "price": "", "reason": "The rule's price is the right one now." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.change("price").unwrap().before, "17.99");
    let held = catalog
        .load_country_price(&rig.product, "GB")
        .await
        .unwrap()
        .unwrap();
    assert!(!held.is_by_hand(None));
}

/// #1207: what the shop holds of its countries is read and proposed like
/// the rest: what a market's imports start from, closing one, a country's
/// prices for many products, the price a reduction is shown against
/// there, and what a sale there costs.
#[tokio::test]
async fn an_agent_proposes_the_rest_of_what_a_country_holds() {
    let rig = Rig::new().await;
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    // Each on the heap: the test's own future is what the thread's stack
    // holds, and a tool's whole answer is in it otherwise.
    let approved = async |prepared: &Value| {
        let id = prepared["proposal_id"].as_str().unwrap().to_owned();
        let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
        Box::pin(crate::proposals::approve(
            &rig.store,
            &rig.shop,
            ALICE,
            &waiting,
            Vec::new(),
            rig.now,
        ))
        .await
        .unwrap();
        for _ in 0..2 {
            Box::pin(crate::proposals::apply::settle(
                &rig.store, &google, &rig.shop, &id,
            ))
            .await
            .unwrap();
        }
        let settled = proposals.load_proposal(&id).await.unwrap().unwrap();
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        waiting
    };
    let call = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        Box::pin(rig.call(name, arguments)).await
    };
    let unfit = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        let answer = Box::pin(rig.ask(
            Some(&rig.token),
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": { "name": name, "arguments": arguments },
            }),
        ))
        .await;
        answer.body.unwrap()["error"]["code"] == -32602
    };
    let gb = timada_catalog::Market {
        country: "GB".to_owned(),
        currency: "GBP".to_owned(),
        multiplier_bps: timada_catalog::SAME_PRICE_BPS,
        ending: timada_catalog::PriceEnding::default(),
    };
    catalog.open_market(ALICE, gb.clone()).await.unwrap();

    // What the shop holds is read first.
    let (refused, settings) = call("country_settings", json!({})).await;
    assert!(!refused, "{settings}");
    assert_eq!(settings["markets"][0]["country"], "GB");
    assert_eq!(settings["markets"][0]["basis"], "price");
    assert_eq!(settings["costs"]["usual"], Value::Null);

    // What its imported products start from, and nothing else of the rule.
    let (refused, why) = call(
        "propose_pricing_rule",
        json!({ "country": "GB", "basis": "stock", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    let (refused, prepared) = call(
        "propose_pricing_rule",
        json!({ "country": "GB", "basis": "cost", "reason": "The supplier ships there from a local warehouse." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.changes.len(), 1, "{:?}", waiting.changes);
    let change = waiting.change("market_basis").unwrap();
    assert_eq!(
        (change.before.as_str(), change.after.as_str()),
        ("price", "cost")
    );
    assert_eq!(
        catalog.load_cost_based_markets().await.unwrap(),
        vec!["GB".to_owned()]
    );
    assert_eq!(catalog.load_markets().await.unwrap(), vec![gb.clone()]);
    let (_, settings) = call("country_settings", json!({})).await;
    assert_eq!(settings["markets"][0]["basis"], "cost");

    // The price a reduction is shown against there: with a price typed,
    // above it, and at most the lowest the country was shown before.
    catalog
        .set_country_prices(
            ALICE,
            &rig.product,
            "GB",
            &[timada_catalog::HandPrice {
                variant_id: None,
                amount_cents: Some(1799),
                compare_at_cents: None,
            }],
        )
        .await
        .unwrap();
    // A draft has its prices there too, and nobody was asked them.
    let (refused, why) = call(
        "propose_product_change",
        json!({
            "product_id": rig.product, "country": "GB", "price": "13.99", "compare_at": "17.99",
            "reason": "x",
        }),
    )
    .await;
    assert!(refused, "{why}");
    assert!(why.to_string().contains("is not on sale"), "{why}");
    catalog.publish_product(ALICE, &rig.product).await.unwrap();
    for (arguments, said) in [
        (
            json!({ "price": "13.99", "compare_at": "25.00" }),
            "at most 17.99",
        ),
        (json!({ "compare_at": "17.00" }), "not above 17.99"),
        (
            json!({ "price": "", "compare_at": "17.99" }),
            "goes with a price",
        ),
    ] {
        let mut arguments = arguments;
        arguments["product_id"] = json!(rig.product);
        arguments["country"] = json!("GB");
        arguments["reason"] = json!("x");
        let (refused, why) = call("propose_product_change", arguments.clone()).await;
        assert!(refused, "{arguments}: {why}");
        assert!(why.to_string().contains(said), "{arguments}: {why}");
    }
    let (refused, prepared) = call(
        "propose_product_change",
        json!({
            "product_id": rig.product, "country": "GB", "price": "14.99", "compare_at": "17.99",
            "reason": "A reduction for the January sales.",
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.change("compare_at").unwrap().after, "17.99");
    let there = async || {
        let held = catalog
            .load_country_price(&rig.product, "GB")
            .await
            .unwrap()
            .unwrap();
        let amount = held.amount_of(None).unwrap();
        (amount.amount_cents, amount.compare_at_cents)
    };
    assert_eq!(there().await, (1499, Some(1799)));
    // The reduction over: the price stays.
    let (refused, prepared) = call(
        "propose_product_change",
        json!({ "product_id": rig.product, "country": "GB", "compare_at": "", "reason": "The sales are over." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    approved(&prepared).await;
    assert_eq!(there().await, (1499, None));

    // The country's prices for many products, one batch.
    let helmet = catalog
        .create_product(
            ALICE,
            CreateProduct {
                name: "Casque".to_owned(),
                slug: None,
            },
        )
        .await
        .unwrap()
        .id;
    catalog
        .price_product(ALICE, &helmet, 4990, "EUR")
        .await
        .unwrap();
    let (refused, batch) = call(
        "propose_product_changes",
        json!({
            "country": "gb",
            "reason": "Whole pounds less a penny, as the shops beside it.",
            "changes": [
                { "product_id": rig.product, "price": "15.99" },
                { "product_id": helmet, "price": "44.99" },
                { "product_id": "nope", "price": "9.99" },
                { "product_id": "other", "meta_title": "Gloves" },
            ],
        }),
    )
    .await;
    assert!(!refused, "{batch}");
    assert_eq!(batch["prepared"].as_array().unwrap().len(), 2, "{batch}");
    assert_eq!(batch["left_out"].as_array().unwrap().len(), 2, "{batch}");
    assert!(batch["batch_id"].as_str().is_some(), "{batch}");
    for (prepared, product) in batch["prepared"]
        .as_array()
        .unwrap()
        .iter()
        .zip([&rig.product, &helmet])
    {
        let waiting = approved(prepared).await;
        assert_eq!(waiting.kind, "country_price");
        assert_eq!(waiting.subject_id, format!("{product}:GB"));
        assert!(!waiting.batch_id.is_empty());
    }
    assert_eq!(there().await, (1599, None));
    let typed = catalog
        .load_country_price(&helmet, "GB")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(typed.amount_of(None).unwrap().amount_cents, 4499);
    // A country the shop does not price apart has no price to type.
    let (refused, why) = call(
        "propose_product_changes",
        json!({ "country": "DE", "reason": "x", "changes": [{ "product_id": helmet, "price": "44.99" }] }),
    )
    .await;
    assert!(refused, "{why}");

    // What a sale there costs: the shop's usual costs come first.
    let (refused, why) = call(
        "propose_country_costs",
        json!({ "country": "GB", "shipping": "6.50", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    assert!(why.to_string().contains("under Costs"), "{why}");
    catalog
        .set_sale_costs(
            ALICE,
            timada_catalog::ShopCosts {
                currency: "EUR".to_owned(),
                shipping_cents: 450,
                payment_fee_bps: 150,
                payment_fee_cents: 25,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        unfit(
            "propose_country_costs",
            json!({ "country": "GB", "reason": "x" })
        )
        .await
    );
    let (refused, why) = call(
        "propose_country_costs",
        json!({ "country": "GB", "fee_percent": "250", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    let (refused, prepared) = call(
        "propose_country_costs",
        json!({
            "country": "gb", "shipping": "6,5", "fee_percent": 2.9, "conversion": "2",
            "reason": "A parcel to the United Kingdom, and a card of there.",
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(
        (waiting.kind.as_str(), waiting.subject_id.as_str()),
        ("country_costs", "GB")
    );
    assert_eq!(waiting.change("cost_shipping").unwrap().after, "6.50");
    let said = async || catalog.load_sale_costs().await.unwrap().countries["GB"];
    let costs = said().await;
    assert_eq!(
        (
            costs.shipping_cents,
            costs.payment_fee_bps,
            costs.conversion_bps,
            costs.import_cents
        ),
        (Some(650), Some(290), 200, None)
    );
    // One value back to the shop's usual: the others stay.
    let (refused, prepared) = call(
        "propose_country_costs",
        json!({ "country": "GB", "shipping": "", "reason": "The carrier's price is the usual one now." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    approved(&prepared).await;
    let costs = said().await;
    assert_eq!(
        (costs.shipping_cents, costs.payment_fee_bps),
        (None, Some(290))
    );
    let (_, settings) = call("country_settings", json!({})).await;
    assert_eq!(settings["costs"]["usual"]["shipping"], "4.50");
    assert_eq!(settings["costs"]["countries"][0]["fee_percent"], "2.90");
    assert_eq!(settings["costs"]["countries"][0]["shipping"], Value::Null);

    // Closing the country: alone, marked, and only one that is priced
    // apart.
    assert!(
        unfit(
            "propose_pricing_rule",
            json!({ "country": "GB", "close": true, "currency": "GBP", "reason": "x" })
        )
        .await
    );
    let (refused, why) = call(
        "propose_pricing_rule",
        json!({ "country": "DE", "close": true, "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    let (refused, prepared) = call(
        "propose_pricing_rule",
        json!({ "country": "GB", "close": true, "reason": "Nothing sold there in a year." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    assert!(
        prepared["marked"][0]
            .as_str()
            .is_some_and(|mark| mark.starts_with("Closes United Kingdom")),
        "{prepared}"
    );
    let waiting = approved(&prepared).await;
    assert_eq!(waiting.change("market_currency").unwrap().after, "");
    assert_eq!(waiting.change("market_basis").unwrap().after, "");
    assert!(catalog.load_markets().await.unwrap().is_empty());
    assert!(catalog.load_cost_based_markets().await.unwrap().is_empty());
    let (_, settings) = call("country_settings", json!({})).await;
    assert_eq!(settings["markets"], json!([]));
}

/// A market of the rig's shop: the United Kingdom, in pounds, at the shop's
/// own price.
async fn open_the_uk(rig: &Rig) {
    timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .open_market(
            ALICE,
            timada_catalog::Market {
                country: "GB".to_owned(),
                currency: "GBP".to_owned(),
                multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                ending: timada_catalog::PriceEnding::default(),
            },
        )
        .await
        .unwrap();
}

/// A key that corrects what it said of a country has one proposal wait, not
/// two: the older one would be answered first, and the correction then find
/// a shop that changed.
#[tokio::test]
async fn a_corrected_price_or_cost_of_a_country_stands_in_place_of_the_first() {
    let rig = Rig::new().await;
    open_the_uk(&rig).await;
    timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .set_sale_costs(
            ALICE,
            timada_catalog::ShopCosts {
                currency: "EUR".to_owned(),
                shipping_cents: 450,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let call = async |name: &str, mut arguments: Value| {
        timada_proposals::read_model_subscription::<Evento>(rig.db.clone())
            .run_once(&rig.store)
            .await
            .unwrap();
        arguments["shop"] = json!("acme-moto");
        arguments["reason"] = json!("x");
        Box::pin(rig.call(name, arguments)).await
    };
    // Many products in one call, as for the shop's own prices.
    let batch = |country: Option<&str>, price: &str| {
        let mut arguments = json!({ "changes": [{ "product_id": rig.product, "price": price }] });
        if let Some(country) = country {
            arguments["country"] = json!(country);
        }
        arguments
    };
    for country in [None, Some("GB")] {
        let (refused, wrong) = call("propose_product_changes", batch(country, "139.90")).await;
        assert!(!refused, "{wrong}");
        let (refused, right) = call("propose_product_changes", batch(country, "13.99")).await;
        assert!(!refused, "{right}");
        assert_eq!(
            right["prepared"][0]["replaced"],
            json!([wrong["prepared"][0]["proposal_id"]]),
            "{country:?}: {right}"
        );
        // One product at a time, too.
        let mut one = json!({ "product_id": rig.product, "price": "14.49" });
        if let Some(country) = country {
            one["country"] = json!(country);
        }
        let (refused, again) = call("propose_product_change", one).await;
        assert!(!refused, "{again}");
        assert_eq!(
            again["replaced"],
            json!([right["prepared"][0]["proposal_id"]]),
            "{country:?}: {again}"
        );
    }
    // What a sale there costs the shop.
    let (_, wrong) = call(
        "propose_country_costs",
        json!({ "country": "GB", "shipping": "65.00" }),
    )
    .await;
    let (_, right) = call(
        "propose_country_costs",
        json!({ "country": "GB", "shipping": "6.50" }),
    )
    .await;
    assert_eq!(right["replaced"], json!([wrong["proposal_id"]]), "{right}");
    // Another of its costs waits beside it.
    let (_, beside) = call(
        "propose_country_costs",
        json!({ "country": "GB", "fee_percent": "2.9" }),
    )
    .await;
    assert_eq!(beside["replaced"], Value::Null, "{beside}");
}

/// A reduction in a country may be said after its price was lowered,
/// measured from what its shoppers paid until then.
#[tokio::test]
async fn a_reduction_in_a_country_is_proposed_after_its_price_was_lowered() {
    let rig = Rig::new().await;
    open_the_uk(&rig).await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    catalog.publish_product(ALICE, &rig.product).await.unwrap();
    // The store's clock tells seconds: 17.99 £ is to outlast the one the
    // product went on sale in.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let typed = async |cents: u64| {
        let price = timada_catalog::HandPrice {
            variant_id: None,
            amount_cents: Some(cents),
            compare_at_cents: None,
        };
        catalog
            .set_country_prices(ALICE, &rig.product, "GB", &[price])
            .await
            .unwrap();
    };
    let reduced_from = async |compare_at: &str| {
        Box::pin(rig.call(
            "propose_product_change",
            json!({
                "shop": "acme-moto", "product_id": rig.product, "country": "GB",
                "compare_at": compare_at, "reason": "The January sales.",
            }),
        ))
        .await
    };
    // One price ever: nothing to come down from.
    typed(1799).await;
    let (refused, why) = reduced_from("19.99").await;
    assert!(refused, "{why}");
    assert!(
        why.to_string().contains("shown no price above 17.99"),
        "{why}"
    );
    // Lowered, and said after.
    typed(1499).await;
    let (refused, why) = reduced_from("18.99").await;
    assert!(refused, "{why}");
    assert!(why.to_string().contains("at most 17.99"), "{why}");
    let (refused, prepared) = reduced_from("17.99").await;
    assert!(!refused, "{prepared}");
}

/// What a country's wording leaves out is its language's: a name is not
/// asked for. It has no address of its own, and one given is refused
/// rather than left out without a word.
#[tokio::test]
async fn a_countrys_wording_is_proposed_without_a_name_and_with_no_address() {
    use timada_tenancy::{PERMISSION_PAGES_MANAGE, PERMISSION_PAGES_READ};

    let rig = Rig::new().await;
    let tenancy = timada_tenancy::Command(rig.store.clone());
    let held = [
        PERMISSION_PROPOSALS_PREPARE,
        PERMISSION_PRODUCTS_READ,
        PERMISSION_PAGES_READ,
    ];
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "storefront".to_owned(),
                label: "Storefront".to_owned(),
                permissions: held
                    .into_iter()
                    .chain([PERMISSION_PAGES_MANAGE])
                    .map(str::to_owned)
                    .collect(),
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "storefront")
        .await
        .unwrap();
    let token = rig.key(&held).await;
    let pages = timada_pages::Command::new(rig.store.clone(), &rig.shop);
    pages
        .set_languages(ALICE, "fr", &["en".to_owned(), "en-gb".to_owned()])
        .await
        .unwrap();
    let page = pages
        .create_page(
            ALICE,
            timada_pages::CreatePage {
                slug: "livraison".to_owned(),
                title: "Livraison".to_owned(),
                body: "Sous deux jours.".to_owned(),
            },
        )
        .await
        .unwrap();
    let propose = async |language: &str, translation: Value| {
        Box::pin(rig.call_with(
            &token,
            "propose_translations",
            json!({
                "shop": "acme-moto", "language": language, "reason": "x",
                "translations": [translation],
            }),
        ))
        .await
        .1
    };

    // A language needs the name; its wording for one country does not, and
    // a page's title is the same.
    let gloves = json!({ "product_id": rig.product, "description": "Gloves the colour of rain." });
    let unnamed = propose("en", gloves.clone()).await;
    assert!(
        unnamed["left_out"][0]["why"]
            .as_str()
            .is_some_and(|why| why.contains("has a name")),
        "{unnamed}"
    );
    let worded = propose("en-gb", gloves).await;
    assert_eq!(worded["left_out"], json!([]), "{worded}");
    let titled = propose(
        "en-gb",
        json!({ "page_id": page, "text": "Two days, rain or shine." }),
    )
    .await;
    assert_eq!(titled["left_out"], json!([]), "{titled}");

    // Approved, it is written, and its name is left to the language.
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    for prepared in [&worded, &titled] {
        let id = prepared["prepared"][0]["proposal_id"].as_str().unwrap();
        let waiting = proposals.load_proposal(id).await.unwrap().unwrap();
        Box::pin(crate::proposals::approve(
            &rig.store,
            &rig.shop,
            ALICE,
            &waiting,
            Vec::new(),
            rig.now,
        ))
        .await
        .unwrap();
        Box::pin(crate::proposals::apply::settle(
            &rig.store, &google, &rig.shop, id,
        ))
        .await
        .unwrap();
        let settled = proposals.load_proposal(id).await.unwrap().unwrap();
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
    }
    let held = timada_catalog::Command::new(rig.store.clone(), &rig.shop)
        .load_translation(
            timada_catalog::TranslationKind::Product,
            &rig.product,
            "en-gb",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (held.name.as_str(), held.description.as_str()),
        ("", "Gloves the colour of rain.")
    );

    // An address would be dropped by the shop: said before, in place of a
    // proposal that reads as applied.
    let addressed = propose(
        "en-gb",
        json!({ "product_id": rig.product, "name": "Motorcycle gloves", "slug": "motorcycle-gloves" }),
    )
    .await;
    assert!(
        addressed["left_out"][0]["why"]
            .as_str()
            .is_some_and(|why| why.contains("goes by its language's address")),
        "{addressed}"
    );
}

/// A country that says one part of its border says the whole of it: the
/// person who answers is told what no longer counts. Its two letters are a
/// country's, and every cost of a sale is read before one is proposed.
#[tokio::test]
async fn a_countrys_costs_say_what_its_border_comes_to() {
    let rig = Rig::new().await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    catalog
        .set_sale_costs(
            ALICE,
            timada_catalog::ShopCosts {
                currency: "EUR".to_owned(),
                shipping_cents: 450,
                import_cents: 500,
                supplier_tax_bps: 800,
                fixed_cents: 150,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let (_, settings) =
        Box::pin(rig.call("country_settings", json!({ "shop": "acme-moto" }))).await;
    let usual = &settings["costs"]["usual"];
    assert_eq!(usual["import"], "5.00");
    assert_eq!(usual["supplier_tax"], "8.00");
    assert_eq!(usual["fixed"], "1.50");

    let costs = async |mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        arguments["reason"] = json!("x");
        Box::pin(rig.call("propose_country_costs", arguments))
            .await
            .1
    };
    // The share alone: the 5.00 of the shop's usual is gone.
    let share = costs(json!({ "country": "US", "import_share": "12" })).await;
    let mark = share["marked"][0]
        .as_str()
        .unwrap_or_else(|| panic!("{share}"));
    assert!(
        mark.contains("12.00 % of what the goods are worth")
            && mark.contains("usual 5.00 EUR for each kind of item no longer counts"),
        "{mark}"
    );
    // Both, neither, or the one the shop's usual has nothing beside: there
    // is nothing to warn of.
    for plain in [
        json!({ "country": "US", "import_share": "12", "import": "5.00" }),
        json!({ "country": "GB", "import": "2.00" }),
        json!({ "country": "GB", "shipping": "6.50" }),
    ] {
        let prepared = costs(plain.clone()).await;
        assert!(prepared["proposal_id"].is_string(), "{plain}: {prepared}");
        assert_eq!(prepared["marked"], Value::Null, "{plain}: {prepared}");
    }

    // « UK » is two letters and no country: a cost saved under it would
    // count for no sale.
    for (name, arguments) in [
        (
            "propose_country_costs",
            json!({ "country": "UK", "shipping": "6.50" }),
        ),
        (
            "propose_pricing_rule",
            json!({ "country": "uk", "currency": "GBP" }),
        ),
        (
            "propose_country_costs",
            json!({ "country": "ZZ", "shipping": "6.50" }),
        ),
    ] {
        let mut arguments = arguments;
        arguments["shop"] = json!("acme-moto");
        arguments["reason"] = json!("x");
        let answer = Box::pin(rig.ask(
            Some(&rig.token),
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": { "name": name, "arguments": arguments },
            }),
        ))
        .await
        .body
        .unwrap();
        assert_eq!(answer["error"]["code"], -32602, "{answer}");
        if arguments["country"] != "ZZ" {
            assert!(answer.to_string().contains("is GB"), "{answer}");
        }
    }
}

/// #1207: the choice about AI crawlers and one more language are proposed,
/// and a country's wording takes its texts as a language does.
#[tokio::test]
async fn an_agent_proposes_a_language_and_what_crawlers_are_told() {
    use timada_tenancy::PERMISSION_PAGES_READ;

    let rig = Rig::new().await;
    let tenancy = timada_tenancy::Command(rig.store.clone());
    let held = [
        PERMISSION_PROPOSALS_PREPARE,
        PERMISSION_PRODUCTS_READ,
        PERMISSION_PAGES_READ,
    ];
    tenancy
        .define_role(
            ALICE,
            &rig.shop,
            DefineRole {
                role: "storefront".to_owned(),
                label: "Storefront".to_owned(),
                permissions: held.iter().map(|held| (*held).to_owned()).collect(),
            },
        )
        .await
        .unwrap();
    tenancy
        .change_member_role(ALICE, &rig.shop, BOB, "storefront")
        .await
        .unwrap();
    let token = rig.key(&held).await;
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let pages = timada_pages::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    let approved = async |prepared: &Value| {
        let id = prepared["proposal_id"].as_str().unwrap().to_owned();
        let waiting = proposals.load_proposal(&id).await.unwrap().unwrap();
        crate::proposals::approve(&rig.store, &rig.shop, ALICE, &waiting, Vec::new(), rig.now)
            .await
            .unwrap();
        for _ in 0..2 {
            crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &id)
                .await
                .unwrap();
        }
        let settled = proposals.load_proposal(&id).await.unwrap().unwrap();
        assert_eq!(settled.status, ProposalStatus::Applied, "{}", settled.note);
        waiting
    };
    let call = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        rig.call_with(&token, name, arguments).await
    };
    // The first key does not read the pages.
    let (refused, why) = rig
        .call("storefront_settings", json!({ "shop": "acme-moto" }))
        .await;
    assert!(refused, "{why}");

    // The crawlers that train models: welcome until the shop says no.
    let (refused, settings) = call("storefront_settings", json!({})).await;
    assert!(!refused, "{settings}");
    assert_eq!(settings["languages"], Value::Null);
    assert_eq!(settings["ai_crawlers"]["training"], "welcome");
    let (refused, why) = call(
        "propose_crawlers",
        json!({ "training": "sometimes", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    let (refused, why) = call(
        "propose_crawlers",
        json!({ "training": "welcome", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    let (refused, prepared) = call(
        "propose_crawlers",
        json!({ "training": "Kept out", "reason": "The owner asked that the shop's pictures train no model." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    assert!(!pages.crawlers().await.unwrap().training_refused);
    let waiting = approved(&prepared).await;
    assert_eq!(
        (waiting.kind.as_str(), waiting.subject_id.as_str()),
        ("crawlers", "shop")
    );
    assert!(pages.crawlers().await.unwrap().training_refused);
    let (_, settings) = call("storefront_settings", json!({})).await;
    assert_eq!(settings["ai_crawlers"]["training"], "kept out");
    assert_eq!(settings["ai_crawlers"]["assistants"], "welcome");

    // A language: the shop says its main one first.
    let (refused, why) = call(
        "propose_language",
        json!({ "language": "en-gb", "reason": "x" }),
    )
    .await;
    assert!(refused, "{why}");
    assert!(why.to_string().contains("under Languages"), "{why}");
    pages
        .set_languages(ALICE, "fr", &["en".to_owned()])
        .await
        .unwrap();
    for language in ["fr", "en"] {
        let (refused, why) = call(
            "propose_language",
            json!({ "language": language, "reason": "x" }),
        )
        .await;
        assert!(refused, "{language}: {why}");
    }
    let (refused, prepared) = call(
        "propose_language",
        json!({ "language": "EN-GB", "reason": "The United Kingdom says colour, and pays in pounds." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    let waiting = approved(&prepared).await;
    assert_eq!(
        (waiting.kind.as_str(), waiting.subject_id.as_str()),
        ("language", "en-gb")
    );
    assert!(
        waiting
            .facts
            .iter()
            .any(|fact| fact.value == "English (United Kingdom)"),
        "{:?}",
        waiting.facts
    );
    let languages = pages.languages().await.unwrap().unwrap();
    assert_eq!(languages.others, vec!["en".to_owned()]);
    assert_eq!(languages.countries, vec!["en-gb".to_owned()]);
    let (refused, prepared) = call(
        "propose_language",
        json!({ "language": "de", "reason": "Germany opens next." }),
    )
    .await;
    assert!(!refused, "{prepared}");
    approved(&prepared).await;
    let languages = pages.languages().await.unwrap().unwrap();
    assert!(languages.others.iter().any(|other| other == "de"));
    assert!(languages.others.iter().any(|other| other == "en"));
    assert_eq!(languages.countries, vec!["en-gb".to_owned()]);
    let (_, settings) = call("storefront_settings", json!({})).await;
    assert_eq!(settings["languages"]["main"], "fr");
    assert_eq!(
        settings["languages"]["worded_for_a_country"],
        json!(["en-gb"])
    );

    // The country's wording takes its texts as a language does, and says
    // only what differs: nothing lists what it leaves out.
    let (refused, why) = call(
        "list_untranslated",
        json!({ "language": "en-gb", "what": "products" }),
    )
    .await;
    assert!(refused, "{why}");
    assert!(why.to_string().contains("propose_translations"), "{why}");
    let (refused, prepared) = call(
        "propose_translations",
        json!({
            "language": "en-gb",
            "reason": "What the United Kingdom calls them.",
            "translations": [{ "product_id": rig.product, "name": "Motorcycle gloves" }],
        }),
    )
    .await;
    assert!(!refused, "{prepared}");
    assert_eq!(prepared["left_out"], json!([]), "{prepared}");
    let waiting = approved(&prepared["prepared"][0]).await;
    assert_eq!(waiting.subject_id, format!("{}:en-gb", rig.product));
    assert!(
        waiting.subject_name.contains("English (United Kingdom)"),
        "{}",
        waiting.subject_name
    );
}

/// #1157: a paid order does not wait for ever. The list says the time each
/// of its missing goods is refunded on its own, and names the paid orders
/// nobody placed with their supplier, each with the time it is cancelled.
/// One whose money all went back is in neither.
#[tokio::test]
async fn an_agent_reads_when_a_paid_order_nobody_sends_is_refunded() {
    let rig = Rig::new().await;
    let unfilled = unfilled_order(&rig).await;
    let orders = timada_orders::Command::new(rig.store.clone(), &rig.shop);
    let list = async || {
        read_models(&rig).await;
        let (refused, listed) = rig
            .call_with(
                &unfilled.token,
                "list_unfilled_orders",
                json!({ "shop": "acme-moto" }),
            )
            .await;
        assert!(!refused, "{listed}");
        listed
    };
    // The shop's days, which a shopper has to answer an offer too: this
    // shop gives three.
    let days = 3;
    timada_tenancy::Command(rig.store.clone())
        .set_aliexpress_replacement_days(ALICE, &rig.shop, days)
        .await
        .unwrap();
    let wait_secs = u64::from(days) * 86_400;
    let paid = async |order_id: &str| {
        orders
            .request_capture("timada-dashboard", order_id)
            .await
            .unwrap();
        let order = orders.load_order(order_id).await.unwrap().unwrap();
        orders
            .record_payment(
                "timada-dashboard",
                order_id,
                &order.payment.payment_id,
                order.payment.amount_cents,
            )
            .await
            .unwrap();
    };

    // An order whose money is only held ends with its hold: no such day.
    let listed = list().await;
    assert_eq!(listed["days_before_a_refund"], json!(days));
    assert_eq!(listed["orders"][0]["order_id"], json!(unfilled.order_id));
    assert_eq!(
        listed["orders"][0]["missing"][0]["refund_after"],
        Value::Null
    );
    assert_eq!(listed["not_placed"], json!([]));

    // A paid order AliExpress buys the goods of, which it can no longer
    // fill, found one after the other: each is refunded on its own once
    // the shop's days are over for it.
    let goods = [&unfilled.cup, &unfilled.mug];
    let missing_id =
        placed_order(&rig, &goods.map(|id| (id.as_str(), 1)), Some("aliexpress")).await;
    paid(&missing_id).await;
    for product_id in goods {
        orders
            .record_unfilled_line(
                "timada-dashboard",
                &missing_id,
                product_id,
                None,
                "aliexpress",
                "Closed.",
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    }
    let order = orders.load_order(&missing_id).await.unwrap().unwrap();
    let refunds: Vec<Value> = order
        .unfilled
        .iter()
        .map(|line| {
            json!(timada_core::civil::format_time(
                line.waiting_since + wait_secs
            ))
        })
        .collect();
    assert_ne!(refunds[0], refunds[1]);
    let listed = list().await;
    let row = |listed: &Value| {
        listed["orders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["order_id"] == json!(missing_id))
            .cloned()
    };
    let missing = row(&listed).unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(missing["paid"], true);
    assert_eq!(missing["offer_before"], Value::Null);
    for (goods, refunded) in order.unfilled.iter().zip(&refunds) {
        let said = missing["missing"]
            .as_array()
            .unwrap()
            .iter()
            .find(|said| said["product_id"] == json!(goods.product_id))
            .unwrap_or_else(|| panic!("{missing}"));
        assert_eq!(&said["refund_after"], refunded, "{missing}");
    }
    assert_eq!(listed["not_placed"], json!([]));
    // Its money all given back by hand, in Stripe's own dashboard: goods
    // sent in place of the ones missing would be given away.
    orders
        .record_refund(
            "timada-dashboard",
            &missing_id,
            "re_whole",
            order.paid_cents,
        )
        .await
        .unwrap();
    let listed = list().await;
    assert!(row(&listed).is_none(), "{listed}");

    // A paid order nobody placed: no supplier buys anything of it while
    // its product is not linked to one, so nothing ends it.
    let waiting_id = placed_order(&rig, &[(&unfilled.bowl, 1)], Some("aliexpress")).await;
    paid(&waiting_id).await;
    let order = orders.load_order(&waiting_id).await.unwrap().unwrap();
    let Some((timada_orders::Unsent::Order, since)) = order.unsent() else {
        panic!("{:?}", order.unsent());
    };
    let listed = list().await;
    let [row] = listed["not_placed"].as_array().unwrap().as_slice() else {
        panic!("{listed}");
    };
    assert_eq!(row["order_id"], json!(waiting_id));
    assert_eq!(row["ships_to"], "FR");
    assert_eq!(row["total"], "14.00");
    assert_eq!(row["refunded"], "0.00");
    assert_eq!(row["supplier"], "not asked");
    assert!(
        row["to_do"].as_str().unwrap().starts_with("the shop sends"),
        "{row}"
    );
    assert_eq!(
        (&listed["more_orders"], &listed["more_not_placed"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(
        row["waiting_since"],
        json!(timada_core::civil::format_time(since))
    );
    assert_eq!(row["cancelled_after"], Value::Null);

    // Its product linked to an AliExpress item, the order is one
    // AliExpress buys: cancelled and refunded once the days are over.
    let links = timada_aliexpress::Command::new(rig.store.clone(), &rig.shop);
    let link_id = links.request_import(ALICE, "1005001").await.unwrap();
    links
        .record_import(
            ALICE,
            &link_id,
            &unfilled.bowl,
            vec![timada_aliexpress::aggregator::SkuLink {
                sku_id: "12000037001".to_owned(),
                variant_id: None,
                cost_cents: 600,
            }],
        )
        .await
        .unwrap();
    let listed = list().await;
    assert_eq!(
        listed["not_placed"][0]["cancelled_after"],
        json!(timada_core::civil::format_time(since + wait_secs)),
        "{listed}"
    );
    // No AliExpress account here: connected first, then placed.
    let to_do = |listed: &Value| {
        listed["not_placed"][0]["to_do"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(
        to_do(&listed).starts_with("a member connects AliExpress"),
        "{listed}"
    );

    // Unlinked since: nobody sends it, and nothing ends it.
    links.unlink(ALICE, &link_id).await.unwrap();
    let listed = list().await;
    assert_eq!(listed["not_placed"][0]["cancelled_after"], Value::Null);
    assert!(to_do(&listed).contains("linked to nothing"), "{listed}");
    let link_id = links.request_import(ALICE, "1005001").await.unwrap();
    links
        .record_import(
            ALICE,
            &link_id,
            &unfilled.bowl,
            vec![timada_aliexpress::aggregator::SkuLink {
                sku_id: "12000037001".to_owned(),
                variant_id: None,
                cost_cents: 600,
            }],
        )
        .await
        .unwrap();

    // Given to the supplier, it is the supplier's to send: no longer named.
    orders
        .begin_supplier_order("timada-dashboard", &waiting_id, "aliexpress", 0)
        .await
        .unwrap();
    let listed = list().await;
    assert_eq!(listed["not_placed"], json!([]));

    // Refused by the supplier: named again, and counted from the refusal.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    orders
        .record_supplier_refusal("timada-dashboard", &waiting_id, "aliexpress", "No.")
        .await
        .unwrap();
    let order = orders.load_order(&waiting_id).await.unwrap().unwrap();
    let Some((timada_orders::Unsent::Order, refused_at)) = order.unsent() else {
        panic!("{:?}", order.unsent());
    };
    assert!(refused_at > since);
    let listed = list().await;
    assert_eq!(listed["not_placed"][0]["supplier"], "refused");
    assert_eq!(
        listed["not_placed"][0]["cancelled_after"],
        json!(timada_core::civil::format_time(refused_at + wait_secs))
    );

    // Its goods bought on AliExpress by hand, as a member says on its page
    // (#1249): it waits for nothing and is no longer named. Said by
    // mistake and taken back, it is named again.
    orders
        .record_bought_by_hand(ALICE, &waiting_id, "aliexpress", "8201234567890123", "")
        .await
        .unwrap();
    let listed = list().await;
    assert_eq!(listed["not_placed"], json!([]), "{listed}");
    orders
        .take_back_bought_by_hand(ALICE, &waiting_id, "aliexpress")
        .await
        .unwrap();
    let listed = list().await;
    assert_eq!(listed["not_placed"][0]["order_id"], waiting_id, "{listed}");

    // Given back in part by hand, the row says what is left; given back
    // whole, nobody is told to place it again.
    orders
        .record_refund("timada-dashboard", &waiting_id, "re_part", 400)
        .await
        .unwrap();
    let listed = list().await;
    assert_eq!(listed["not_placed"][0]["total"], "14.00");
    assert_eq!(listed["not_placed"][0]["refunded"], "4.00");
    orders
        .record_refund("timada-dashboard", &waiting_id, "re_rest", 1000)
        .await
        .unwrap();
    let listed = list().await;
    assert_eq!(listed["not_placed"], json!([]));
}

/// An amount is approved in the currency it was said in: 6.50 € is never
/// saved as 6.50 £, whether the currency moved before the answer or between
/// the answer and the change.
#[tokio::test]
async fn an_amount_whose_currency_moved_is_out_of_date() {
    let rig = Rig::new().await;
    open_the_uk(&rig).await;
    let catalog = timada_catalog::Command::new(rig.store.clone(), &rig.shop);
    let usual = async |currency: &str| {
        catalog
            .set_sale_costs(
                ALICE,
                timada_catalog::ShopCosts {
                    currency: currency.to_owned(),
                    shipping_cents: 450,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    };
    let pays_in = async |currency: &str| {
        catalog
            .open_market(
                ALICE,
                timada_catalog::Market {
                    country: "GB".to_owned(),
                    currency: currency.to_owned(),
                    multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                    ending: timada_catalog::PriceEnding::default(),
                },
            )
            .await
            .unwrap();
    };
    usual("EUR").await;
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let google = crate::google::Google::new(None, &Default::default());
    let prepared = async |name: &str, mut arguments: Value| {
        arguments["shop"] = json!("acme-moto");
        arguments["country"] = json!("GB");
        arguments["reason"] = json!("x");
        let (refused, prepared) = Box::pin(rig.call(name, arguments)).await;
        assert!(!refused, "{prepared}");
        let id = prepared["proposal_id"].as_str().unwrap().to_owned();
        proposals.load_proposal(&id).await.unwrap().unwrap()
    };
    let approve = async |waiting: &timada_proposals::ProposalState| {
        Box::pin(crate::proposals::approve(
            &rig.store,
            &rig.shop,
            ALICE,
            waiting,
            Vec::new(),
            rig.now,
        ))
        .await
    };
    let ended = async |id: &str| proposals.load_proposal(id).await.unwrap().unwrap();

    // What a parcel costs, said in euros.
    let costs = prepared("propose_country_costs", json!({ "shipping": "6.50" })).await;
    assert!(
        costs.facts.iter().any(|fact| fact.value == "EUR"),
        "{:?}",
        costs.facts
    );
    // A percentage is one in any currency.
    let fee = prepared("propose_country_costs", json!({ "fee_percent": "2.9" })).await;
    usual("GBP").await;
    let refused = approve(&costs).await;
    assert!(
        matches!(refused, Err(crate::proposals::Refusal::OutOfDate)),
        "{refused:?}"
    );
    let costs = ended(&costs.id).await;
    assert_eq!(costs.status, ProposalStatus::OutOfDate);
    approve(&fee).await.unwrap();
    crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &fee.id)
        .await
        .unwrap();
    assert_eq!(ended(&fee.id).await.status, ProposalStatus::Applied);

    // A price typed there, and the country turned to euros once approved.
    let price = prepared(
        "propose_product_change",
        json!({ "product_id": rig.product, "price": "14.49" }),
    )
    .await;
    approve(&price).await.unwrap();
    pays_in("EUR").await;
    crate::proposals::apply::settle(&rig.store, &google, &rig.shop, &price.id)
        .await
        .unwrap();
    assert_eq!(ended(&price.id).await.status, ProposalStatus::OutOfDate);
    let there = catalog
        .load_country_price(&rig.product, "GB")
        .await
        .unwrap();
    assert!(
        there.is_none_or(|there| !there.is_by_hand(None)),
        "a price in pounds was kept in euros"
    );
}

/// Where a paid order's placing stands, in the words an agent reads: only a
/// supplier that said no, or an attempt that failed for good, « refused ».
#[test]
fn an_order_not_placed_says_where_its_placing_stands() {
    use super::orders::Asked;
    use timada_aliexpress::{ForwardState, ForwardStatus};
    use timada_orders::{OrderState, SupplierOrder};
    let order = |supplier_order, refused_at| OrderState {
        supplier_order,
        supplier_refused_at: refused_at,
        ..Default::default()
    };
    let none = order(SupplierOrder::None, None);
    let forward = |status, retry, failures| ForwardState {
        status,
        retry,
        failures,
        failed_at: Some(1_000),
        last_error: Some("No phone number.".to_owned()),
        ..Default::default()
    };
    let word = |order: &OrderState, forward: Option<&ForwardState>| Asked::of(order, forward).word;
    assert_eq!(word(&none, None), "not asked");
    let asked = Asked::of(&none, Some(&forward(ForwardStatus::Requested, false, 0)));
    assert!(asked.word == "being placed" && asked.on_its_own);
    // Refused while it was prepared: AliExpress was never asked.
    let asked = Asked::of(&none, Some(&forward(ForwardStatus::Failed, false, 0)));
    assert_eq!(asked.word, "refused");
    assert_eq!(asked.said.as_deref(), Some("No phone number."));
    assert!(!asked.on_its_own);
    let asked = Asked::of(&none, Some(&forward(ForwardStatus::Failed, true, 1)));
    assert_eq!(asked.word, "not placed yet");
    assert!(asked.on_its_own && asked.again_at.is_some());
    // « Not on AliExpress », a member said: nobody refused it.
    let failed = forward(ForwardStatus::Failed, false, 0);
    assert_eq!(
        word(&order(SupplierOrder::Refused, None), Some(&failed)),
        "not there"
    );
    assert_eq!(
        word(&order(SupplierOrder::Refused, Some(5)), Some(&failed)),
        "refused"
    );
    assert_eq!(
        word(&order(SupplierOrder::Refused, Some(5)), None),
        "refused"
    );
}

/// What an agent reads of where a country's ad leads, and prepares: once,
/// however often it asks.
#[tokio::test]
async fn an_agent_prepares_where_an_ad_leads_once() {
    use timada_google::aggregator::CampaignAdGroup;
    use timada_google::{AdsAccount, CreatedCampaign};

    let rig = Rig::new().await;
    let token = rig
        .key(&[PERMISSION_ORDERS_READ, PERMISSION_PROPOSALS_PREPARE])
        .await;
    let stand_in = crate::google::tests::StandIn::start(|_| (404, String::new())).await;
    let google = stand_in.google();
    crate::google::tests::connected(&rig.turso, &google, &rig.shop, "refresh-1").await;
    let connections = timada_google::Command(rig.store.clone());
    connections
        .choose_ads_account(
            ALICE,
            &rig.shop,
            AdsAccount {
                customer_id: "1234567890".to_owned(),
                login_customer_id: None,
                name: "Acme".to_owned(),
                currency: "EUR".to_owned(),
                time_zone: "UTC".to_owned(),
            },
        )
        .await
        .unwrap();
    let ask = async || {
        timada_proposals::read_model_subscription::<Evento>(rig.db.clone())
            .run_once(&rig.store)
            .await
            .unwrap();
        rig.call_with(
            &token,
            "propose_ad_address",
            json!({ "shop": "acme-moto", "kind": "brand", "country": "GB", "reason": "Its own pages." }),
        )
        .await
    };
    let (refused, why) = ask().await;
    assert!(refused, "{why}");
    assert!(why.as_str().unwrap().contains("no such campaign"), "{why}");

    let first = "https://acme.example/en?country=GB";
    let settings = [
        ("name", "Acme · name · GB"),
        ("daily_budget", "5"),
        ("bid", "0.50"),
        ("country", "GB"),
        ("language", "en"),
        ("keywords", "acme moto"),
        ("headlines", "Acme Moto\nHelmets and boots\nFree returns"),
        (
            "descriptions",
            "Everything for the road.\nDelivered in the United Kingdom.",
        ),
        ("start", "paused"),
    ];
    connections
        .record_campaign(
            ALICE,
            &rig.shop,
            CreatedCampaign {
                kind: "brand".to_owned(),
                customer_id: "1234567890".to_owned(),
                campaign_id: "501".to_owned(),
                settings: settings
                    .into_iter()
                    .map(|(field, value)| (field.to_owned(), value.to_owned()))
                    .collect(),
                ad_groups: vec![CampaignAdGroup {
                    ad_group_id: "601".into(),
                    category_id: String::new(),
                    name: "Acme · name · GB".into(),
                }],
                proposal_id: "proposal-0".to_owned(),
                final_url: first.to_owned(),
            },
        )
        .await
        .unwrap();
    // Nowhere to lead it while the shop has no address.
    let (refused, why) = ask().await;
    assert!(
        refused && why.as_str().unwrap().contains("nowhere to lead"),
        "{why}"
    );
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .set_storefront_address(ALICE, Some("https://acme.example"))
        .await
        .unwrap();
    timada_pages::Command::new(rig.store.clone(), &rig.shop)
        .set_languages(ALICE, "fr", &["en".to_owned(), "en-gb".to_owned()])
        .await
        .unwrap();
    // The report answers once a day of the account was read.
    connections
        .record_ads_day(
            ALICE,
            &rig.shop,
            "1234567890",
            timada_google::AdsDayReport {
                day: timada_core::civil::format_date(rig.now - 86_400),
                currency: "EUR".to_owned(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    timada_google::read_model_subscription::<Evento>(rig.db.clone())
        .run_once(&rig.store)
        .await
        .unwrap();
    let (_, report) = rig
        .call_with(&token, "ads_report", json!({ "shop": "acme-moto" }))
        .await;
    let held = &report["campaigns_held"][0];
    assert_eq!(held["ad_leads_to"], first, "{report}");
    assert_eq!(held["ad_would_lead_to"], "https://acme.example/en-gb");

    let (refused, prepared) = ask().await;
    assert!(!refused, "{prepared}");
    let id = prepared["proposal_id"].clone();
    let (refused, again) = ask().await;
    assert!(!refused, "{again}");
    assert_eq!(again["proposal_id"], id);
    assert!(
        again["note"]
            .as_str()
            .unwrap()
            .starts_with("Prepared already"),
        "{again}"
    );
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    let waiting = proposals
        .load_proposal(id.as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waiting.status, ProposalStatus::Waiting);
    assert_eq!(
        waiting.change("final_url").unwrap().after,
        "https://acme.example/en-gb"
    );
}

/// The stack a tool is given here: half of what a test's thread, or one
/// of the server's workers, has.
const SMALL_STACK: usize = 1 << 20;

/// One tool of each group the tools' function hands over to answers on a
/// thread with half the usual stack (#1236): the function held every
/// tool's temporaries in one frame, which took nearly the whole of a
/// thread's. A tool that grows its group past this fails here and says
/// so, before it aborts every test of the run.
#[test]
fn a_tool_of_each_group_answers_on_half_the_usual_stack() {
    let asked = async {
        let rig = Rig::new().await;
        // Alice owns the shop: a key of hers reaches every tool.
        let token = timada_tenancy::Command(rig.store.clone())
            .mint_agent_key(
                ALICE,
                MintAgentKey {
                    label: "Everything".to_owned(),
                    shops: vec![(
                        rig.shop.clone(),
                        timada_tenancy::PERMISSIONS
                            .iter()
                            .map(|held| (*held).to_owned())
                            .collect(),
                    )],
                    ..MintAgentKey::default()
                },
            )
            .await
            .unwrap()
            .token;
        let shop = json!({ "shop": "acme-moto" });
        let product = json!({ "shop": "acme-moto", "product_id": rig.product });
        let exclusion = json!({
            "shop": "acme-moto",
            "product_id": rig.product,
            "reason": "Its clicks cost more than it sells for.",
        });
        for (name, arguments) in [
            ("list_categories", shop.clone()),
            ("get_product", product),
            ("sales_report", shop.clone()),
            ("ads_report", shop.clone()),
            ("launch_path", shop.clone()),
            ("checkpoints", shop.clone()),
            ("list_studies", json!({})),
            ("list_offers", shop.clone()),
            ("country_settings", shop.clone()),
            (
                "list_untranslated",
                json!({ "shop": "acme-moto", "language": "de" }),
            ),
            ("list_unfilled_orders", shop.clone()),
            ("propose_ads_exclusion", exclusion),
        ] {
            // Whatever it answers, it is the tool's own answer.
            let (_, answer) = rig.call_with(&token, name, arguments).await;
            let said = answer.to_string();
            assert!(!said.contains("No such tool"), "{name}: {said}");
            assert!(!said.contains("does not cover"), "{name}: {said}");
        }
    };
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(asked);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A product is proposed out of one country's ads where the country has
/// a feed of its own, and nowhere else (#1235): in a shop whose one feed
/// is every country's, nothing would carry the mark, and the proposal,
/// once approved, read as applied.
#[tokio::test]
async fn a_product_is_kept_out_of_one_countrys_ads_where_the_country_has_a_feed() {
    let rig = Rig::new().await;
    let token = rig
        .key(&[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ])
        .await;
    timada_orders::Command::new(rig.store.clone(), &rig.shop)
        .add_shipping_method(
            ALICE,
            timada_orders::NewShippingMethod {
                name: "Colis".to_owned(),
                price_cents: 490,
                currency: "EUR".to_owned(),
                countries: vec!["FR".to_owned(), "DE".to_owned()],
                free_above_cents: None,
            },
        )
        .await
        .unwrap();
    let ask = async |country: Option<&str>| {
        let mut arguments = json!({
            "shop": "acme-moto",
            "product_id": rig.product,
            "reason": "Its clicks cost more than it sells for there.",
        });
        if let Some(country) = country {
            arguments["country"] = json!(country);
        }
        Box::pin(rig.call_with(&token, "propose_ads_exclusion", arguments)).await
    };

    // The shop never chose its languages: its one feed is every country's.
    let (refused, why) = ask(Some("de")).await;
    assert!(refused, "{why}");
    let why = why.as_str().unwrap().to_owned();
    assert!(why.starts_with("DE has no feed of its own"), "{why}");
    assert!(why.ends_with("Leave « country » out to keep it out of every country's ads."));
    let proposals = timada_proposals::Command::new(rig.store.clone(), &rig.shop);
    // Out of every country's, it is proposed there as before.
    let (refused, prepared) = ask(None).await;
    assert!(!refused, "{prepared}");
    let everywhere = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(everywhere.subject_id, rig.product);

    // With its languages chosen, each country it delivers to has feeds.
    timada_pages::Command::new(rig.store.clone(), &rig.shop)
        .set_languages(ALICE, "fr", &[])
        .await
        .unwrap();
    let (refused, prepared) = ask(Some("de")).await;
    assert!(!refused, "{prepared}");
    let there = proposals
        .load_proposal(prepared["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(there.subject_id, format!("{}@DE", rig.product));
    assert_eq!(there.status, ProposalStatus::Waiting);
    // A country it does not deliver to has none.
    let (refused, why) = ask(Some("NL")).await;
    assert!(refused, "{why}");
    assert!(
        why.as_str()
            .unwrap()
            .starts_with("NL has no feed of its own"),
        "{why}"
    );
}

/// An agent has the seeds of a study drafted for another country before
/// it starts the study there (#1208): `fetch_keywords` with `country_of`
/// and no seed asks the writer for the whole list in one paid call,
/// counted in the day's spending on text drafts, fetches nothing and
/// starts no study.
#[tokio::test]
async fn an_agent_has_a_countrys_seeds_drafted_before_anything_is_fetched() {
    use crate::keywords::fake::{FakeKeywords, keyword};
    use crate::writer::fake::{COST_USD_MICROS, FakeWriter, seed_there};

    let mut rig = Rig::new().await;
    let source = FakeKeywords::new();
    source.give("gants moto", vec![keyword("gants moto été", 2_400, 45, 20)]);
    rig.keywords = Some(crate::keywords::Keywords(Some(source.clone())));
    let (token, key_id) = rig.spender(&[PERMISSION_PRODUCTS_READ]).await;
    let (refused, fetched) = Box::pin(rig.call_with(
        &token,
        "fetch_keywords",
        json!({ "name": "Gants moto", "country": "FR", "language": "fr", "seeds": ["gants moto", "bottes moto"] }),
    ))
    .await;
    assert!(!refused, "{fetched}");
    let study_id = fetched["study_id"].as_str().unwrap().to_owned();
    let asked = source.asked().len();
    let german = json!({ "country": "DE", "language": "de", "country_of": study_id });
    let ask = async |arguments: &Value| {
        Box::pin(rig.call_with(&token, "fetch_keywords", arguments.clone())).await
    };

    // Without a writer the seeds are the agent's to give.
    let (refused, why) = ask(&german).await;
    assert!(refused, "{why}");
    assert!(
        why.as_str()
            .unwrap()
            .starts_with(crate::writer::drafts::NO_WRITER),
        "{why}"
    );
    let writer = std::sync::Arc::new(FakeWriter::default());
    rig.writers = Some(crate::writer::Writers(Some(writer.clone())));
    let ask = async |arguments: &Value| {
        Box::pin(rig.call_with(&token, "fetch_keywords", arguments.clone())).await
    };

    // In the study's own language there is nothing to draft.
    let (refused, why) =
        ask(&json!({ "country": "FR", "language": "fr", "country_of": study_id })).await;
    assert!(refused, "{why}");
    assert!(
        why.as_str().unwrap().starts_with("Nothing to draft"),
        "{why}"
    );
    assert!(writer.seeds.lock().unwrap().is_empty());

    // One call for the whole list, and what it cost.
    let (refused, drafted) = ask(&german).await;
    assert!(!refused, "{drafted}");
    {
        let asked = writer.seeds.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].from, ("FR".to_owned(), "fr".to_owned()));
        assert_eq!(asked[0].into, ("DE".to_owned(), "de".to_owned()));
        assert_eq!(asked[0].seeds, ["gants moto", "bottes moto"]);
    }
    assert_eq!(
        drafted["drafted"],
        json!([
            { "seed": seed_there("gants moto", "de"), "stands_for": "gants moto" },
            { "seed": seed_there("bottes moto", "de"), "stands_for": "bottes moto" },
        ])
    );
    assert_eq!(drafted["not_drafted"], json!([]));
    assert_eq!(drafted["cost_usd"], COST_USD_MICROS as f64 / 1_000_000.0);
    assert!(
        drafted["note"]
            .as_str()
            .unwrap()
            .starts_with("A machine's draft"),
        "{drafted}"
    );
    // The call is logged with what it spent, and counted in the day's
    // spending on text drafts, to the study's owner: it is of no shop.
    assert_eq!(
        rig.last_call(&key_id).await.cost_usd_micros,
        COST_USD_MICROS
    );
    let study = timada_research::Command(rig.store.clone())
        .load_study(&study_id)
        .await
        .unwrap()
        .unwrap();
    let day = timada_writer::Spend(rig.store.clone())
        .load_spend_day(&timada_writer::spend_day(rig.now))
        .await
        .unwrap();
    assert_eq!(
        day.charged_to(&crate::writer::seeds::counted_to(&study))
            .usd_micros,
        COST_USD_MICROS
    );
    assert_eq!(
        crate::writer::seeds::counted_to(&study),
        format!("user:{BOB}")
    );
    // Nothing was fetched and no study was started on the draft alone.
    assert_eq!(source.asked().len(), asked);
    let studies = timada_research::studies_of_user(&rig.db, BOB, 10)
        .await
        .unwrap();
    assert!(studies.len() <= 1, "{}", studies.len());
    assert_eq!(
        timada_research::Command(rig.store.clone())
            .load_study(&study_id)
            .await
            .unwrap()
            .unwrap()
            .cost_usd_micros,
        study.cost_usd_micros
    );

    // A writer that gives nothing is said so, and a key that may not
    // spend is not let through.
    *writer.fault.lock().unwrap() = Some(crate::writer::WriterFault::Refused(
        "the model declined to write this".to_owned(),
    ));
    let (refused, why) = ask(&german).await;
    assert!(refused, "{why}");
    assert!(
        why.as_str().unwrap().starts_with("No seed drafted: "),
        "{why}"
    );
    let (refused, why) = Box::pin(rig.call("fetch_keywords", german.clone())).await;
    assert!(refused, "{why}");
    assert!(
        why.as_str().unwrap().starts_with("This key may not spend."),
        "{why}"
    );
}
