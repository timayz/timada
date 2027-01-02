mod common;

use common::*;
use evento::ProjectionAggregate;
use timada_orders::PAYMENT_OFFER_SAME_SECS;

/// What the merchant's account at the provider offers is kept as it was
/// last read (#1113): sorted, each method once, and the same reading is
/// not written again within the day.
#[tokio::test]
async fn what_the_account_offers_is_kept_as_last_read() {
    let (orders, _) = store().await;
    assert_eq!(orders.load_payment_offer().await.unwrap(), None);
    let now = 1_800_000_000;
    let methods =
        |names: &[&str]| -> Vec<String> { names.iter().map(|name| (*name).to_owned()).collect() };

    orders
        .record_payment_offer(ALICE, &methods(&["ideal", " Card ", "card", ""]), now)
        .await
        .unwrap();
    let read = orders.load_payment_offer().await.unwrap().unwrap();
    assert_eq!(read.methods, ["card", "ideal"]);
    assert!(read.offers("ideal"));
    assert!(!read.offers("klarna"));
    let version = read.aggregate_version().unwrap();
    let first_read_at = read.read_at;

    // The same a moment later: nothing is written.
    orders
        .record_payment_offer(ALICE, &methods(&["card", "ideal"]), first_read_at + 60)
        .await
        .unwrap();
    let again = orders.load_payment_offer().await.unwrap().unwrap();
    assert_eq!(again.aggregate_version().unwrap(), version);

    // The same a day later is read anew: its date is what the path goes by.
    orders
        .record_payment_offer(
            ALICE,
            &methods(&["card", "ideal"]),
            first_read_at + PAYMENT_OFFER_SAME_SECS,
        )
        .await
        .unwrap();
    let later = orders.load_payment_offer().await.unwrap().unwrap();
    assert!(later.aggregate_version().unwrap() > version);
    let version = later.aggregate_version().unwrap();

    // A method turned off is gone from the next reading, at once.
    orders
        .record_payment_offer(ALICE, &methods(&["card"]), first_read_at + 120)
        .await
        .unwrap();
    let off = orders.load_payment_offer().await.unwrap().unwrap();
    assert_eq!(off.methods, ["card"]);
    assert!(off.aggregate_version().unwrap() > version);
    // An account with nothing turned on offers nothing.
    orders
        .record_payment_offer(ALICE, &[], first_read_at + 180)
        .await
        .unwrap();
    assert!(
        orders
            .load_payment_offer()
            .await
            .unwrap()
            .unwrap()
            .methods
            .is_empty()
    );
}
