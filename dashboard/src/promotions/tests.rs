use evento::{Evento, Turso};
use timada_catalog::CreateProduct;
use timada_proposals::{ProposalState, ProposalStatus};
use timada_tenancy::CreateTenant;

use super::*;
use crate::auth::now;
use crate::google::Google;
use crate::proposals::apply::settle;
use crate::proposals::{Draft, Proposals, approve, prepare};

const ALICE: &str = "user-alice";
const BOB: &str = "user-bob";

struct Rig {
    store: Evento,
    shop: String,
    /// "Gants", sold 19.90 EUR.
    product: String,
}

impl Rig {
    async fn new() -> Self {
        let store = Evento::new(Turso::in_memory_concurrent().await.unwrap());
        let shop = timada_tenancy::Command(store.clone())
            .create_tenant(CreateTenant {
                name: "Acme Moto".to_owned(),
                owner_user_id: ALICE.to_owned(),
            })
            .await
            .unwrap()
            .id;
        let catalog = Catalog::new(store.clone(), &shop);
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
        Self {
            store,
            shop,
            product,
        }
    }

    fn discounts(&self) -> Discounts {
        Discounts::new(self.store.clone(), &self.shop)
    }

    fn draft(kind: &str, subject_id: &str, values: &[(&str, &str)]) -> Draft {
        Draft {
            kind: kind.to_owned(),
            subject_id: subject_id.to_owned(),
            values: values
                .iter()
                .map(|(field, value)| ((*field).to_owned(), (*value).to_owned()))
                .collect(),
            reason: "Clicks and no sales.".to_owned(),
            source: "agent Claude".to_owned(),
            ..Draft::default()
        }
    }

    async fn proposal(&self, id: &str) -> ProposalState {
        Proposals::new(self.store.clone(), &self.shop)
            .load_proposal(id)
            .await
            .unwrap()
            .unwrap()
    }

    /// Alice approves `id` with what she changed, and the saga applies it.
    async fn approved(&self, id: &str, edits: &[(&str, &str)]) -> ProposalState {
        let waiting = self.proposal(id).await;
        let edits = edits
            .iter()
            .map(|(field, after)| ((*field).to_owned(), (*after).to_owned()))
            .collect();
        approve(&self.store, &self.shop, ALICE, &waiting, edits, now())
            .await
            .unwrap();
        self.settle(id).await;
        self.proposal(id).await
    }

    async fn settle(&self, id: &str) {
        settle(
            &self.store,
            &Google::new(None, &Default::default()),
            &self.shop,
            id,
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn an_approved_offer_is_created_once_as_the_member_left_it() {
    let rig = Rig::new().await;
    let id = prepare(
        &rig.store,
        &rig.shop,
        BOB,
        Rig::draft(
            KIND_NEW_OFFER,
            &rig.product,
            &[
                (OFFER_PRICE, "14,9"),
                (OFFER_TITLE, " A second pair for less "),
                (OFFER_MIN, "30"),
                (STARTS, ""),
                (ENDS, "2030-12-24"),
            ],
        ),
        now(),
    )
    .await
    .unwrap();
    let waiting = rig.proposal(&id).await;
    // About the product, as the shop would keep each value; what would
    // stay empty is left out.
    assert_eq!(waiting.subject_name, "Gants");
    assert_eq!(waiting.changes.len(), 4);
    assert_eq!(waiting.change(OFFER_PRICE).unwrap().after, "14.90");
    assert_eq!(
        waiting.change(OFFER_TITLE).unwrap().after,
        "A second pair for less"
    );
    assert_eq!(waiting.change(OFFER_MIN).unwrap().after, "30.00");
    // Nothing is offered until a member says yes.
    assert!(rig.discounts().offers().await.unwrap().is_empty());

    // Alice lowers the price before approving.
    let applied = rig.approved(&id, &[(OFFER_PRICE, "13.90")]).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let offers = rig.discounts().offers().await.unwrap();
    assert_eq!(offers.len(), 1);
    let offer = &offers[0];
    assert_eq!(offer.id, proposed_offer_id(&id));
    assert_eq!(offer.product_id, rig.product);
    assert_eq!((offer.price_cents, offer.currency.as_str()), (1390, "EUR"));
    assert_eq!(offer.title.as_deref(), Some("A second pair for less"));
    assert_eq!(offer.min_subtotal_cents, Some(3000));
    assert_eq!(offer.starts_at, None);
    // The last day is included.
    assert_eq!(offer.ends_at, Some(parse_date("2030-12-25").unwrap()));
    assert_eq!(offer.created_by, ALICE);
    assert!(offer.active);

    // Seen a second time, the approval makes no second offer.
    rig.settle(&id).await;
    assert_eq!(rig.discounts().offers().await.unwrap().len(), 1);
    let held = subject(
        &rig.store,
        &rig.shop,
        KIND_NEW_OFFER,
        &rig.product,
        Some(&id),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(held.value(OFFER_PRICE), Some("13.90"));
    assert_eq!(held.value(ENDS), Some("2030-12-24"));
    assert_eq!(held.value(STARTS), Some(""));

    // Stopping it is a proposal too: nothing is archived from here.
    let stop = prepare(
        &rig.store,
        &rig.shop,
        BOB,
        Rig::draft(KIND_OFFER, &offer.id, &[(STATE, INACTIVE)]),
        now(),
    )
    .await
    .unwrap();
    let waiting = rig.proposal(&stop).await;
    assert_eq!(waiting.subject_name, "A second pair for less");
    assert_eq!(waiting.change(STATE).unwrap().before, ACTIVE);
    let applied = rig.approved(&stop, &[]).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let offers = rig.discounts().offers().await.unwrap();
    assert_eq!(offers.len(), 1);
    assert!(!offers[0].active);
}

#[tokio::test]
async fn an_offer_the_shop_would_refuse_is_not_prepared() {
    let rig = Rig::new().await;
    let refused = async |values: &[(&str, &str)]| {
        prepare(
            &rig.store,
            &rig.shop,
            BOB,
            Rig::draft(KIND_NEW_OFFER, &rig.product, values),
            now(),
        )
        .await
        .unwrap_err()
        .to_string()
    };
    // No last day; a price that is not below the product's; a window that
    // ends before it starts; a variant of a product that has none.
    assert_eq!(
        refused(&[(OFFER_PRICE, "14.90")]).await,
        "an offer says its last day"
    );
    assert_eq!(
        refused(&[(OFFER_PRICE, "19.90"), (ENDS, "2030-12-24")]).await,
        "the offer price must be more than 0 and below the product's price"
    );
    assert_eq!(
        refused(&[
            (OFFER_PRICE, "14.90"),
            (STARTS, "2030-12-25"),
            (ENDS, "2030-12-24")
        ])
        .await,
        "the end must come after the start"
    );
    assert!(
        !refused(&[
            (OFFER_PRICE, "14.90"),
            (ENDS, "2030-12-24"),
            (OFFER_VARIANT, "v1")
        ])
        .await
        .is_empty()
    );
    assert!(
        prepare(
            &rig.store,
            &rig.shop,
            BOB,
            Rig::draft(
                KIND_NEW_OFFER,
                "nope",
                &[(OFFER_PRICE, "1"), (ENDS, "2030-12-24")]
            ),
            now(),
        )
        .await
        .is_err()
    );
    // An offer that does not exist is not stopped.
    assert!(
        prepare(
            &rig.store,
            &rig.shop,
            BOB,
            Rig::draft(KIND_OFFER, "nope", &[(STATE, INACTIVE)]),
            now(),
        )
        .await
        .is_err()
    );

    // The price rose above the offer after it was prepared: fine. It fell
    // to it: the shop refuses the approved offer, and says why.
    let id = prepare(
        &rig.store,
        &rig.shop,
        BOB,
        Rig::draft(
            KIND_NEW_OFFER,
            &rig.product,
            &[(OFFER_PRICE, "14.90"), (ENDS, "2030-12-24")],
        ),
        now(),
    )
    .await
    .unwrap();
    Catalog::new(rig.store.clone(), &rig.shop)
        .price_product(ALICE, &rig.product, 1490, "EUR")
        .await
        .unwrap();
    let waiting = rig.proposal(&id).await;
    let answered = approve(&rig.store, &rig.shop, ALICE, &waiting, vec![], now()).await;
    assert_eq!(
        answered.unwrap_err().to_string(),
        "the offer price must be more than 0 and below the product's price"
    );
    assert_eq!(rig.proposal(&id).await.status, ProposalStatus::Waiting);
}

#[tokio::test]
async fn an_approved_discount_is_created_under_its_code_and_stopped_by_another() {
    let rig = Rig::new().await;
    let id = prepare(
        &rig.store,
        &rig.shop,
        BOB,
        Rig::draft(
            KIND_NEW_DISCOUNT,
            "NOEL10",
            &[
                (DISCOUNT_PERCENT, "10 %"),
                (ENDS, "2030-12-24"),
                (DISCOUNT_MAX_USES, "200"),
                (DISCOUNT_ONCE, "yes"),
            ],
        ),
        now(),
    )
    .await
    .unwrap();
    let waiting = rig.proposal(&id).await;
    assert_eq!(waiting.subject_name, "NOEL10");
    assert_eq!(waiting.change(DISCOUNT_PERCENT).unwrap().after, "10");
    assert!(
        rig.discounts()
            .load_discount_by_code("NOEL10")
            .await
            .unwrap()
            .is_none()
    );
    let applied = rig.approved(&id, &[]).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let discount = rig
        .discounts()
        .load_discount_by_code("noel10")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(discount.id, proposed_discount_id(&id));
    assert_eq!(discount.value, DiscountValue::Percent(1000));
    assert_eq!(discount.max_uses, Some(200));
    assert!(discount.once_per_email);
    assert_eq!(discount.ends_at, Some(parse_date("2030-12-25").unwrap()));
    assert_eq!(discount.created_by, ALICE);
    rig.settle(&id).await;

    // The code is taken now; neither a percentage and an amount, nor an
    // amount without its currency, is a discount.
    for (code, values, says) in [
        (
            "NOEL10",
            vec![(DISCOUNT_PERCENT, "5")],
            "this code is already taken",
        ),
        (
            "ETE",
            vec![(DISCOUNT_PERCENT, "5"), (DISCOUNT_AMOUNT, "5")],
            "give either a percentage or an amount off",
        ),
        ("ETE", vec![], "give either a percentage or an amount off"),
    ] {
        let refused = prepare(
            &rig.store,
            &rig.shop,
            BOB,
            Rig::draft(KIND_NEW_DISCOUNT, code, &values),
            now(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(refused.starts_with(says), "{refused}");
    }
    assert!(
        prepare(
            &rig.store,
            &rig.shop,
            BOB,
            Rig::draft(KIND_NEW_DISCOUNT, "ETE", &[(DISCOUNT_AMOUNT, "5")]),
            now(),
        )
        .await
        .is_err()
    );
    // An amount off, in its currency.
    let amount = prepare(
        &rig.store,
        &rig.shop,
        BOB,
        Rig::draft(
            KIND_NEW_DISCOUNT,
            "ETE5",
            &[(DISCOUNT_AMOUNT, "5"), (DISCOUNT_CURRENCY, "eur")],
        ),
        now(),
    )
    .await
    .unwrap();
    let applied = rig.approved(&amount, &[]).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let five = rig
        .discounts()
        .load_discount_by_code("ETE5")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        five.value,
        DiscountValue::Amount {
            cents: 500,
            currency: "EUR".to_owned()
        }
    );

    // Stopped by a proposal; one stopped by hand meanwhile is out of date.
    let stop = prepare(
        &rig.store,
        &rig.shop,
        BOB,
        Rig::draft(KIND_DISCOUNT, &discount.id, &[(STATE, INACTIVE)]),
        now(),
    )
    .await
    .unwrap();
    let applied = rig.approved(&stop, &[]).await;
    assert_eq!(applied.status, ProposalStatus::Applied, "{}", applied.note);
    let stopped = rig
        .discounts()
        .load_discount(&discount.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.status, DiscountStatus::Inactive);
    // Nothing to stop any more: it changes nothing.
    assert!(
        prepare(
            &rig.store,
            &rig.shop,
            BOB,
            Rig::draft(KIND_DISCOUNT, &discount.id, &[(STATE, INACTIVE)]),
            now(),
        )
        .await
        .is_err()
    );
}

#[test]
fn a_value_is_kept_as_the_shop_would_keep_it() {
    assert_eq!(normalized(OFFER_PRICE, " 9,9 ").unwrap(), "9.90");
    assert_eq!(normalized(OFFER_MIN, "").unwrap(), "");
    assert!(normalized(OFFER_PRICE, "0").is_err());
    assert_eq!(normalized(DISCOUNT_PERCENT, "12.5%").unwrap(), "12.5");
    assert_eq!(normalized(DISCOUNT_CURRENCY, "eur").unwrap(), "EUR");
    assert_eq!(normalized(ENDS, "2026-12-24").unwrap(), "2026-12-24");
    assert!(normalized(ENDS, "24/12/2026").is_err());
    assert!(normalized(ENDS, "2026-02-30").is_err());
    assert_eq!(normalized(DISCOUNT_MAX_USES, "200").unwrap(), "200");
    assert!(normalized(DISCOUNT_MAX_USES, "0").is_err());
    assert_eq!(normalized(DISCOUNT_ONCE, "no").unwrap(), "");
    assert_eq!(normalized(STATE, INACTIVE).unwrap(), INACTIVE);
    assert!(normalized(STATE, "archived").is_err());
    assert!(normalized(OFFER_TITLE, &"x".repeat(81)).is_err());
    assert!(normalized("name", "x").is_err());
}
