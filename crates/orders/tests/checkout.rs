mod common;

use common::*;
use timada_orders::{
    Browser, Checkout, Click, MAX_SOURCE_VALUE_LEN, OrderError, OrderSource, OrderStatus, Payment,
    PaymentAnswer, ShippingAddress, order_id,
};

#[tokio::test]
async fn a_paid_order_holds_what_the_payment_was_asked_for() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let (mat, beige, _) = varied_product(&catalog, "Mat").await;
    // The line reads the variant's values as the shop shows them: a value's
    // label once the merchant set one, else the value.
    let colour = catalog.load_product(&mat).await.unwrap().unwrap().options[0]
        .id
        .clone();
    catalog
        .label_option(
            ALICE,
            &mat,
            &colour,
            timada_catalog::OptionLabels {
                label: None,
                values: vec![("Beige".into(), Some("Sable".into()))],
            },
        )
        .await
        .unwrap();
    let cart_id = cart_with(&orders, &mug, 2).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&mat, Some(&beige), 1))
        .await
        .unwrap();

    let (request_id, payment) = open_payment(
        &orders,
        &cart_id,
        Checkout {
            note: Some("  Leave it at the door ".into()),
            expected_total_cents: Some(3500),
            vat_number: None,
            ..checkout()
        },
    )
    .await;
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert!(cart.is_paying());
    assert_eq!(cart.status(), "paying");
    let snapshot = cart
        .request(&request_id)
        .unwrap()
        .payment()
        .unwrap()
        .clone();
    assert_eq!(snapshot.total_cents, 3500);
    assert_eq!(
        snapshot.client_secret,
        format!("{}_secret", payment.payment_id)
    );

    // The catalog moves on before the payment lands: the order holds what
    // was bought.
    catalog
        .rename_product(ALICE, &mug, "Big mug")
        .await
        .unwrap();
    catalog
        .price_product(ALICE, &mug, 9999, "EUR")
        .await
        .unwrap();
    assert!(orders.load_order_of_cart(&cart_id).await.unwrap().is_none());
    let placed = orders
        .place_order(DASHBOARD, &cart_id, payment.clone(), Some("paypal"))
        .await
        .unwrap();
    assert_eq!(placed.order_id, order_id(&cart_id));

    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    // Held on the shopper's card, nothing taken yet.
    assert_eq!(order.status, OrderStatus::Authorized);
    // What the provider said it was paid with.
    assert_eq!(order.paid_with.as_deref(), Some("paypal"));
    assert_eq!(order.payment, payment);
    assert_eq!(order.payment_state(), "held");
    assert_eq!(order.outstanding_cents(), 0);
    assert_eq!(order.supplier, None);
    assert_eq!(order.total_cents, 2 * 1250 + 1000);
    assert_eq!(order.note.as_deref(), Some("Leave it at the door"));
    assert_eq!(order.email, "ada@example.org");
    assert_eq!(order.lines[0].name, "Mug");
    assert_eq!(order.lines[1].variant_label.as_deref(), Some("Sable"));
    assert_eq!(order.lines[1].sku.as_deref(), Some("MAT-B"));
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(cart.order_id.as_deref(), Some(placed.order_id.as_str()));
    assert_eq!(cart.status(), "ordered");
    let by_reference = orders
        .load_order_by_reference(&placed.reference)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_reference.id, placed.order_id);
}

#[tokio::test]
async fn the_same_payment_told_twice_is_one_order() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (_, payment) = open_payment(&orders, &cart_id, checkout()).await;

    let first = orders
        .place_order(DASHBOARD, &cart_id, payment.clone(), None)
        .await
        .unwrap();
    let again = orders
        .place_order(DASHBOARD, &cart_id, payment, None)
        .await
        .unwrap();
    assert_eq!(first, again);
}

#[tokio::test]
async fn a_second_payment_of_an_ordered_cart_is_a_duplicate() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    // Two tabs, two payments opened before either was paid.
    let (_, first) = open_payment(&orders, &cart_id, checkout()).await;
    let (_, second) = open_payment(&orders, &cart_id, checkout()).await;

    let placed = orders
        .place_order(DASHBOARD, &cart_id, first, None)
        .await
        .unwrap();
    let duplicate = orders.place_order(DASHBOARD, &cart_id, second, None).await;
    assert!(
        matches!(&duplicate, Err(OrderError::DuplicatePayment { order_id }) if *order_id == placed.order_id),
        "{duplicate:?}"
    );
}

#[tokio::test]
async fn a_payment_must_match_what_was_asked_for() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (_, payment) = open_payment(&orders, &cart_id, checkout()).await;

    let short = orders
        .place_order(
            DASHBOARD,
            &cart_id,
            Payment {
                amount_cents: 1,
                ..payment.clone()
            },
            None,
        )
        .await;
    assert!(
        matches!(short, Err(OrderError::AmountMismatch)),
        "{short:?}"
    );
    let unknown = orders
        .place_order(
            DASHBOARD,
            &cart_id,
            Payment {
                payment_id: "pi_other".into(),
                ..payment
            },
            None,
        )
        .await;
    assert!(
        matches!(unknown, Err(OrderError::PaymentNotFound)),
        "{unknown:?}"
    );
    assert!(orders.load_order_of_cart(&cart_id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_request_is_priced_once_and_refused_when_it_cannot_go_ahead() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 2).await;

    // The price moved since the shopper saw 25.00.
    catalog
        .price_product(ALICE, &mug, 1300, "EUR")
        .await
        .unwrap();
    let request_id = orders
        .request_checkout(
            SHOPPER,
            &cart_id,
            Checkout {
                expected_total_cents: Some(2500),
                vat_number: None,
                ..checkout()
            },
        )
        .await
        .unwrap();
    let pending = orders.pending_payment(&cart_id, &request_id).await;
    assert!(
        matches!(pending, Err(OrderError::PriceChanged { total_cents: 2600 })),
        "{pending:?}"
    );
    let code = pending.unwrap_err().code().unwrap();
    orders
        .refuse_payment_request(DASHBOARD, &cart_id, &request_id, code)
        .await
        .unwrap();
    // Answered: nothing more to do, and a second answer changes nothing.
    assert!(
        orders
            .pending_payment(&cart_id, &request_id)
            .await
            .unwrap()
            .is_none()
    );
    orders
        .refuse_payment_request(DASHBOARD, &cart_id, &request_id, "other")
        .await
        .unwrap();
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(
        cart.request(&request_id).unwrap().answer,
        Some(PaymentAnswer::Refused("price_changed".into()))
    );
    assert_eq!(cart.status(), "open");

    // Off sale.
    catalog.unpublish_product(ALICE, &mug).await.unwrap();
    let request_id = orders
        .request_checkout(SHOPPER, &cart_id, checkout())
        .await
        .unwrap();
    let pending = orders.pending_payment(&cart_id, &request_id).await;
    assert!(
        matches!(pending, Err(OrderError::Unavailable { .. })),
        "{pending:?}"
    );
}

#[tokio::test]
async fn an_empty_cart_or_a_bad_address_cannot_ask_to_pay() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let empty = emptied_cart(&orders, &mug).await;
    let refused = orders.request_checkout(SHOPPER, &empty, checkout()).await;
    assert!(matches!(refused, Err(OrderError::EmptyCart)), "{refused:?}");

    let cart_id = cart_with(&orders, &mug, 1).await;
    let refused = orders
        .request_checkout(
            SHOPPER,
            &cart_id,
            Checkout {
                email: "not an address".into(),
                ..checkout()
            },
        )
        .await;
    assert!(
        matches!(refused, Err(OrderError::InvalidEmail)),
        "{refused:?}"
    );
    let refused = orders
        .request_checkout(
            SHOPPER,
            &cart_id,
            Checkout {
                shipping: ShippingAddress {
                    postal_code: " ".into(),
                    ..checkout().shipping
                },
                ..checkout()
            },
        )
        .await;
    assert!(
        matches!(refused, Err(OrderError::InvalidAddress)),
        "{refused:?}"
    );
    // The courier needs a phone; a blank one is none.
    let refused = orders
        .request_checkout(
            SHOPPER,
            &cart_id,
            Checkout {
                shipping: ShippingAddress {
                    phone: Some(" ".into()),
                    ..checkout().shipping
                },
                ..checkout()
            },
        )
        .await;
    assert!(
        matches!(refused, Err(OrderError::MissingPhone)),
        "{refused:?}"
    );
    let refused = orders
        .request_checkout(SHOPPER, "no-such-cart", checkout())
        .await;
    assert!(
        matches!(refused, Err(OrderError::CartNotFound)),
        "{refused:?}"
    );
}

#[tokio::test]
async fn every_order_has_its_own_reference() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let mut references = std::collections::BTreeSet::new();
    for _ in 0..10 {
        let cart_id = cart_with(&orders, &mug, 1).await;
        references.insert(pay(&orders, &cart_id, checkout()).await.reference);
    }
    assert_eq!(references.len(), 10);
}

#[tokio::test]
async fn a_business_buyer_gives_its_vat_number_with_the_request() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart = cart_with(&orders, &mug, 1).await;
    orders.set_business_buyers(ALICE, true).await.unwrap();

    let err = orders
        .request_checkout(
            SHOPPER,
            &cart,
            Checkout {
                vat_number: Some("US123".into()),
                ..checkout()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("invalid_vat_number"));

    let request_id = orders
        .request_checkout(
            SHOPPER,
            &cart,
            Checkout {
                vat_number: Some(" de 123.456.789 ".into()),
                ..checkout()
            },
        )
        .await
        .unwrap();
    let state = orders.load_cart(&cart).await.unwrap().unwrap();
    let request = state.request(&request_id).unwrap();
    assert_eq!(request.vat_number.as_deref(), Some("DE123456789"));

    // A blank number is no number.
    let plain = orders
        .request_checkout(
            SHOPPER,
            &cart,
            Checkout {
                vat_number: Some("  ".into()),
                ..checkout()
            },
        )
        .await
        .unwrap();
    let state = orders.load_cart(&cart).await.unwrap().unwrap();
    assert_eq!(state.request(&plain).unwrap().vat_number, None);
}

#[tokio::test]
async fn an_order_is_billed_where_the_shopper_says() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;

    // Checked like a shipping address.
    let cart = cart_with(&orders, &mug, 1).await;
    let err = orders
        .request_checkout(
            SHOPPER,
            &cart,
            Checkout {
                billing: Some(ShippingAddress {
                    city: " ".into(),

                    region: None,
                    ..billing()
                }),
                ..checkout()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("invalid_address"));

    let placed = pay(
        &orders,
        &cart,
        Checkout {
            billing: Some(billing()),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    let expected = ShippingAddress {
        name: "Analytical Engines GmbH".into(),
        line1: "Unter den Linden 1".into(),
        line2: None,
        postal_code: "10117".into(),
        city: "Berlin".into(),
        region: None,
        country: "DE".into(),
        // Nobody rings a billing address.
        phone: None,
    };
    assert_eq!(order.billing.as_ref(), Some(&expected));
    assert_eq!(order.billing_address(), &expected);
    assert_eq!(order.shipping.city, "Paris");

    // Without one, it is billed where it goes.
    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(&orders, &cart, checkout()).await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.billing, None);
    assert_eq!(order.billing_address(), &order.shipping);
}

#[tokio::test]
async fn an_order_remembers_the_shoppers_language() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;

    // The browser's whole Accept-Language is kept as its primary subtag.
    let cart = cart_with(&orders, &mug, 1).await;
    let request_id = orders
        .request_checkout(
            SHOPPER,
            &cart,
            Checkout {
                language: Some("fr-FR,fr;q=0.9,en;q=0.8".into()),
                ..checkout()
            },
        )
        .await
        .unwrap();
    let state = orders.load_cart(&cart).await.unwrap().unwrap();
    let request = state
        .requests
        .iter()
        .find(|request| request.request_id == request_id)
        .unwrap();
    assert_eq!(request.language.as_deref(), Some("fr"));

    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            language: Some("fr-FR".into()),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.language.as_deref(), Some("fr"));

    // A browser that says nothing, or nothing readable, leaves it unknown.
    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(&orders, &cart, checkout()).await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.language, None);

    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            language: Some("*".into()),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.language, None);
}

#[tokio::test]
async fn an_order_remembers_the_shoppers_time_zone() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;

    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            time_zone: Some("america/new_york".into()),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.time_zone.as_deref(), Some("America/New_York"));

    // A zone the database does not name is dropped.
    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            time_zone: Some("Mars/Olympus".into()),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.time_zone, None);
}

#[tokio::test]
async fn an_order_remembers_what_brought_the_shopper() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let newsletter = Click {
        utm_source: Some(" Lettre ".into()),
        utm_medium: Some("email".into()),
        landing: Some("/boutique".into()),
        at: 1_800_000_000,
        ..Click::default()
    };
    let ad = Click {
        gclid: Some("Cj0KCQ".into()),
        // Too long to be a click id: dropped, the rest stays.
        fbclid: Some("x".repeat(MAX_SOURCE_VALUE_LEN + 1)),
        referrer: Some("https://www.google.com/".into()),
        at: 1_800_000_600,
        ..Click::default()
    };

    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            source: Some(OrderSource {
                first: newsletter,
                last: ad,
            }),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    let source = order.source.expect("the order keeps its source");
    assert_eq!(source.first.utm_source.as_deref(), Some("Lettre"));
    assert_eq!(source.first.channel(), "lettre / email");
    assert_eq!(source.last.gclid.as_deref(), Some("Cj0KCQ"));
    assert_eq!(source.last.fbclid, None);
    assert_eq!(source.channel(), "google / cpc");

    // Nothing said, or nothing that says where from: no source, and the
    // checkout goes through all the same.
    for source in [
        None,
        Some(OrderSource::default()),
        Some(OrderSource {
            first: Click {
                landing: Some("/".into()),
                utm_source: Some("  ".into()),
                ..Click::default()
            },
            last: Click {
                gclid: Some("bad\u{0}id".into()),
                ..Click::default()
            },
        }),
    ] {
        let cart = cart_with(&orders, &mug, 1).await;
        let placed = pay(
            &orders,
            &cart,
            Checkout {
                source,
                ..checkout()
            },
        )
        .await;
        let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
        assert_eq!(order.source, None);
    }
}

#[tokio::test]
async fn an_order_keeps_the_browser_a_checkout_gave() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;

    // Nothing given (the shopper did not allow advertising): nothing kept.
    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(&orders, &cart, checkout()).await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.browser, None);

    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            browser: Some(Browser {
                user_agent: Some(" Mozilla/5.0 (X11; Linux x86_64) ".into()),
                fbp: Some("fb.1.1800000000000.1234567890".into()),
                // Too long to be Meta's: dropped, the rest stays.
                fbc: Some("x".repeat(MAX_SOURCE_VALUE_LEN + 1)),
                page: Some("https://shop.example/checkout".into()),
            }),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    let browser = order.browser.expect("the order keeps the browser");
    assert_eq!(
        browser.user_agent.as_deref(),
        Some("Mozilla/5.0 (X11; Linux x86_64)")
    );
    assert_eq!(
        browser.fbp.as_deref(),
        Some("fb.1.1800000000000.1234567890")
    );
    assert_eq!(browser.fbc, None);

    // One that says nothing still says the shopper allowed advertising.
    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            browser: Some(Browser::default()),
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.browser, Some(Browser::default()));
}

#[tokio::test]
async fn an_order_remembers_the_shopper_asked_for_news() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;

    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(
        &orders,
        &cart,
        Checkout {
            newsletter: true,
            ..checkout()
        },
    )
    .await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert!(order.newsletter);

    // Left unticked, nothing is asked.
    let cart = cart_with(&orders, &mug, 1).await;
    let placed = pay(&orders, &cart, checkout()).await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert!(!order.newsletter);
}

#[tokio::test]
async fn a_shop_sells_to_businesses_only_once_its_merchant_says_so() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart = cart_with(&orders, &mug, 1).await;
    let as_business = || Checkout {
        vat_number: Some("DE123456789".into()),
        ..checkout()
    };

    assert!(!orders.accepts_business_buyers().await.unwrap());
    let err = orders
        .request_checkout(SHOPPER, &cart, as_business())
        .await
        .unwrap_err();
    assert!(matches!(err, OrderError::BusinessBuyersRefused));
    assert_eq!(err.code(), Some("business_buyers_refused"));
    // A blank number is still a consumer's checkout.
    orders
        .request_checkout(
            SHOPPER,
            &cart,
            Checkout {
                vat_number: Some("  ".into()),
                ..checkout()
            },
        )
        .await
        .unwrap();

    orders.set_business_buyers(ALICE, true).await.unwrap();
    assert!(orders.accepts_business_buyers().await.unwrap());
    orders
        .request_checkout(SHOPPER, &cart, as_business())
        .await
        .unwrap();

    // Saying it twice is fine; closing it again refuses again.
    orders.set_business_buyers(ALICE, true).await.unwrap();
    orders.set_business_buyers(ALICE, false).await.unwrap();
    let err = orders
        .request_checkout(SHOPPER, &cart, as_business())
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("business_buyers_refused"));
}

#[tokio::test]
async fn a_payment_left_unconfirmed_is_cancelled_once_and_closes_the_request() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let cart_id = cart_with(&orders, &mug, 1).await;
    let (request_id, payment) = open_payment(&orders, &cart_id, checkout()).await;
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    let opened = cart.request(&request_id).unwrap().payment().unwrap();
    assert!(opened.opened_at > 0);
    // Still held: nothing to cancel yet; held long enough: this one.
    assert!(cart.lapsed_payments(opened.opened_at, 1800).is_empty());
    assert_eq!(
        cart.lapsed_payments(opened.opened_at + 1800, 1800),
        vec![opened]
    );

    // A payment the cart never opened is nothing to cancel.
    assert!(matches!(
        orders.cancel_payment(DASHBOARD, &cart_id, "pi_other").await,
        Err(OrderError::PaymentNotFound)
    ));
    orders
        .cancel_payment(DASHBOARD, &cart_id, &payment.payment_id)
        .await
        .unwrap();
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(
        cart.request(&request_id).unwrap().answer,
        Some(PaymentAnswer::Cancelled(payment.payment_id.clone()))
    );
    assert!(cart.is_payment_cancelled(&payment.payment_id));
    assert!(!cart.is_paying(), "nothing left to confirm");
    assert_eq!(cart.status(), "open");
    assert!(cart.lapsed_payments(u64::MAX, 0).is_empty());
    // Told twice: the same answer.
    orders
        .cancel_payment(DASHBOARD, &cart_id, &payment.payment_id)
        .await
        .unwrap();
    let cart = orders.load_cart(&cart_id).await.unwrap().unwrap();
    assert_eq!(cart.status(), "open");
    // Nor can the cancelled payment still place the order.
    assert!(matches!(
        orders
            .place_order(DASHBOARD, &cart_id, payment.clone(), None)
            .await,
        Err(OrderError::PaymentNotFound)
    ));

    // The shopper asks again and pays: that payment is no longer cancellable.
    let (_, again) = open_payment(&orders, &cart_id, checkout()).await;
    orders
        .place_order(DASHBOARD, &cart_id, again.clone(), None)
        .await
        .unwrap();
    assert!(matches!(
        orders
            .cancel_payment(DASHBOARD, &cart_id, &again.payment_id)
            .await,
        Err(OrderError::PaymentNotFound)
    ));
}

#[tokio::test]
async fn a_line_keeps_its_products_delivery_time_else_the_shops_default() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let lamp = product(&catalog, "Lamp", 3000, "EUR").await;
    let days = |min, max| timada_catalog::DeliveryDays::new(min, max).unwrap();
    let cart_id = cart_with(&orders, &mug, 1).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&lamp, None, 1))
        .await
        .unwrap();

    // Nothing said: no line, nor the order, gives a time.
    let quote = orders.quote_cart(&cart_id).await.unwrap();
    assert!(quote.lines.iter().all(|line| line.delivery_days.is_none()));
    assert_eq!(quote.delivery_window(), None);

    catalog
        .set_default_delivery_days(ALICE, Some(days(2, 4)))
        .await
        .unwrap();
    catalog
        .set_product_delivery_days(ALICE, &lamp, Some(days(8, 15)))
        .await
        .unwrap();
    let quote = orders.quote_cart(&cart_id).await.unwrap();
    let of = |id: &str| {
        quote
            .lines
            .iter()
            .find(|line| line.product_id == id)
            .unwrap()
            .delivery_days
    };
    assert_eq!(of(&mug), Some(days(2, 4)));
    assert_eq!(of(&lamp), Some(days(8, 15)));
    assert_eq!(quote.delivery_window(), Some(days(8, 15)));

    // The order keeps what was said when it sold.
    let placed = pay(&orders, &cart_id, checkout()).await;
    catalog
        .set_product_delivery_days(ALICE, &lamp, Some(days(20, 30)))
        .await
        .unwrap();
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.delivery_window(), Some(days(8, 15)));
}
