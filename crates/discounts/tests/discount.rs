mod common;

use common::*;
use timada_discounts::{
    CreateDiscount, DiscountError, DiscountStatus, DiscountValue, WorkedAmount, min_charge_cents,
};

#[tokio::test]
async fn a_code_is_created_found_in_any_case_and_unique() {
    let cmd = command().await;
    let discount = create(&cmd, percent("summer-10", 1000)).await;
    assert_eq!(discount.code, "SUMMER-10");
    assert_eq!(discount.value, DiscountValue::Percent(1000));
    assert_eq!(discount.status, DiscountStatus::Active);

    let found = cmd
        .load_discount_by_code(" Summer-10")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.id, discount.id);
    assert!(cmd.load_discount_by_code("WINTER").await.unwrap().is_none());
    assert!(cmd.load_discount_by_code("no way").await.unwrap().is_none());

    let taken = cmd.create_discount(ALICE, percent("SUMMER-10", 500)).await;
    assert!(matches!(taken, Err(DiscountError::CodeTaken)));
}

#[tokio::test]
async fn what_is_refused_at_creation() {
    let cmd = command().await;
    let cases = [
        (percent("A", 1000), "invalid_code"),
        (percent("ZERO", 0), "invalid_percent"),
        (percent("MORE", 10_001), "invalid_percent"),
        (
            CreateDiscount {
                code: "NOAMOUNT".to_owned(),
                value: DiscountValue::Amount {
                    cents: 0,
                    currency: "EUR".to_owned(),
                },
                ..Default::default()
            },
            "invalid_amount",
        ),
        (
            CreateDiscount {
                code: "YEN".to_owned(),
                value: DiscountValue::Amount {
                    cents: 500,
                    currency: "JPY".to_owned(),
                },
                ..Default::default()
            },
            "invalid_currency",
        ),
        (
            CreateDiscount {
                starts_at: Some(200),
                ends_at: Some(200),
                ..percent("WINDOW", 1000)
            },
            "invalid_window",
        ),
        (
            CreateDiscount {
                max_uses: Some(0),
                ..percent("NONE", 1000)
            },
            "invalid_max_uses",
        ),
        (
            CreateDiscount {
                max_uses: Some(10_001),
                ..percent("MANY", 1000)
            },
            "invalid_max_uses",
        ),
    ];
    for (discount, code) in cases {
        let err = cmd.create_discount(ALICE, discount).await.unwrap_err();
        assert_eq!(err.code(), Some(code));
    }
}

#[tokio::test]
async fn what_a_code_takes_off() {
    let cmd = command().await;
    let ten = create(&cmd, percent("TEN", 1000)).await;
    assert_eq!(ten.amount_off(1995, "EUR", 0).unwrap(), 200);

    let five = create(
        &cmd,
        CreateDiscount {
            code: "FIVE".to_owned(),
            value: DiscountValue::Amount {
                cents: 500,
                currency: "eur".to_owned(),
            },
            ..Default::default()
        },
    )
    .await;
    assert_eq!(five.amount_off(2000, "EUR", 0).unwrap(), 500);
    assert!(matches!(
        five.amount_off(2000, "USD", 0),
        Err(DiscountError::Currency)
    ));
    // Never below what a card payment takes.
    assert_eq!(
        five.amount_off(300, "EUR", 0).unwrap(),
        300 - min_charge_cents("EUR")
    );
    assert_eq!(five.amount_off(40, "EUR", 0).unwrap(), 0);
    let all = create(&cmd, percent("FREE", 10_000)).await;
    assert_eq!(
        all.amount_off(1000, "EUR", 0).unwrap(),
        1000 - min_charge_cents("EUR")
    );
    // A krona order keeps more than the three kronor a payment in kronor
    // takes: enough for a shop paid out in another currency.
    assert_eq!(all.amount_off(1000, "SEK", 0).unwrap(), 250);
}

#[tokio::test]
async fn a_code_works_inside_its_window_while_active() {
    let cmd = command().await;
    let discount = create(
        &cmd,
        CreateDiscount {
            starts_at: Some(100),
            ends_at: Some(200),
            ..percent("WINDOW", 1000)
        },
    )
    .await;
    assert!(matches!(
        discount.amount_off(1000, "EUR", 99),
        Err(DiscountError::Inactive)
    ));
    assert_eq!(discount.amount_off(1000, "EUR", 100).unwrap(), 100);
    assert!(discount.amount_off(1000, "EUR", 200).is_err());

    cmd.deactivate_discount(ALICE, &discount.id).await.unwrap();
    cmd.deactivate_discount(ALICE, &discount.id).await.unwrap();
    let off = cmd.load_discount(&discount.id).await.unwrap().unwrap();
    assert_eq!(off.status, DiscountStatus::Inactive);
    assert!(off.amount_off(1000, "EUR", 150).is_err());

    cmd.reactivate_discount(ALICE, &discount.id).await.unwrap();
    let on = cmd.load_discount(&discount.id).await.unwrap().unwrap();
    assert_eq!(on.amount_off(1000, "EUR", 150).unwrap(), 100);
}

#[tokio::test]
async fn archiving_frees_the_code() {
    let cmd = command().await;
    let first = create(&cmd, percent("REUSE", 1000)).await;
    cmd.archive_discount(ALICE, &first.id).await.unwrap();
    cmd.archive_discount(ALICE, &first.id).await.unwrap();
    assert!(cmd.load_discount_by_code("REUSE").await.unwrap().is_none());
    assert!(matches!(
        cmd.deactivate_discount(ALICE, &first.id).await,
        Err(DiscountError::Archived)
    ));

    let second = create(&cmd, percent("REUSE", 2000)).await;
    let found = cmd.load_discount_by_code("REUSE").await.unwrap().unwrap();
    assert_eq!(found.id, second.id);
}

#[tokio::test]
async fn a_discount_made_under_an_id_is_made_once() {
    let discounts = command().await;
    let cmd = || timada_discounts::CreateDiscount {
        code: "THANKS-AB12CD34".into(),
        value: timada_discounts::DiscountValue::Percent(1000),
        starts_at: None,
        ends_at: None,
        max_uses: Some(1),
        once_per_email: false,
    };
    let first = discounts
        .create_discount_with_id(ALICE, "made-for-run-1", cmd())
        .await
        .unwrap();
    // Asked again (a retry): the same discount, nothing more.
    let again = discounts
        .create_discount_with_id(ALICE, "made-for-run-1", cmd())
        .await
        .unwrap();
    assert_eq!(first.id, "made-for-run-1");
    assert_eq!(again.id, first.id);
    // Another id cannot take the code.
    assert!(
        discounts
            .create_discount_with_id(ALICE, "made-for-run-2", cmd())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_fixed_amount_is_worth_something_in_other_currencies() {
    let cmd = command().await;
    let five = create(
        &cmd,
        CreateDiscount {
            code: "FIVE".to_owned(),
            value: DiscountValue::Amount {
                cents: 500,
                currency: "EUR".to_owned(),
            },
            ..Default::default()
        },
    )
    .await;
    let worked = |currency: &str, amount_cents: u64| WorkedAmount {
        currency: currency.to_owned(),
        amount_cents,
        rate_micros: 867_100,
        rate_day: "2026-06-15".to_owned(),
    };

    // Worked out once: the amount of another day's rate changes nothing.
    assert!(
        cmd.keep_worked_amount(SHOP, &five.id, worked("gbp", 400))
            .await
            .unwrap()
    );
    assert!(
        !cmd.keep_worked_amount(SHOP, &five.id, worked("GBP", 500))
            .await
            .unwrap()
    );
    // Its own currency needs no other amount.
    assert!(
        !cmd.keep_worked_amount(SHOP, &five.id, worked("EUR", 500))
            .await
            .unwrap()
    );
    let held = cmd.load_discount(&five.id).await.unwrap().unwrap();
    assert_eq!(held.amount_off(2000, "GBP", 0).unwrap(), 400);
    assert_eq!(held.amount_off(2000, "EUR", 0).unwrap(), 500);
    assert!(matches!(
        held.amount_off(2000, "USD", 0),
        Err(DiscountError::Currency)
    ));
    let pounds = held.amount_in("GBP").unwrap();
    assert_eq!(pounds.worked.as_ref().unwrap().rate_day, "2026-06-15");
    assert_eq!(pounds.by_hand, None);

    // A typed amount stands before the one worked out, and gives way to it
    // again once cleared.
    cmd.set_discount_amount(ALICE, &five.id, "GBP", Some(450))
        .await
        .unwrap();
    cmd.set_discount_amount(ALICE, &five.id, "USD", Some(600))
        .await
        .unwrap();
    let held = cmd.load_discount(&five.id).await.unwrap().unwrap();
    assert_eq!(held.amount_off(2000, "GBP", 0).unwrap(), 450);
    assert_eq!(held.amount_off(2000, "USD", 0).unwrap(), 600);
    // Still never below what a card payment takes.
    assert_eq!(
        held.amount_off(460, "GBP", 0).unwrap(),
        460 - min_charge_cents("GBP")
    );
    cmd.set_discount_amount(ALICE, &five.id, "GBP", None)
        .await
        .unwrap();
    cmd.set_discount_amount(ALICE, &five.id, "USD", None)
        .await
        .unwrap();
    let held = cmd.load_discount(&five.id).await.unwrap().unwrap();
    assert_eq!(held.amount_off(2000, "GBP", 0).unwrap(), 400);
    assert!(matches!(
        held.amount_off(2000, "USD", 0),
        Err(DiscountError::Currency)
    ));

    for (currency, cents, refusal) in [
        ("EUR", Some(500), "discount_own_currency"),
        ("XXX", Some(500), "invalid_currency"),
        ("GBP", Some(0), "invalid_amount"),
    ] {
        let err = cmd
            .set_discount_amount(ALICE, &five.id, currency, cents)
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some(refusal), "{currency}");
    }
}

#[tokio::test]
async fn a_percentage_is_the_same_in_every_currency() {
    let cmd = command().await;
    let ten = create(&cmd, percent("TEN", 1000)).await;
    assert!(
        !cmd.keep_worked_amount(
            SHOP,
            &ten.id,
            WorkedAmount {
                currency: "GBP".to_owned(),
                amount_cents: 400,
                rate_micros: 867_100,
                rate_day: "2026-06-15".to_owned(),
            },
        )
        .await
        .unwrap()
    );
    let err = cmd
        .set_discount_amount(ALICE, &ten.id, "GBP", Some(400))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("discount_not_an_amount"));
    cmd.archive_discount(ALICE, &ten.id).await.unwrap();
    assert!(matches!(
        cmd.set_discount_amount(ALICE, &ten.id, "GBP", Some(400))
            .await,
        Err(DiscountError::Archived)
    ));
}
