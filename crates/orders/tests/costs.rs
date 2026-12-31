mod common;

use common::*;
use timada_catalog::{ShopCosts, UnitCosts, VariantCost};
use timada_orders::{OpenedPayment, OrderCosts, OrderLine, PROVIDER_STRIPE, Payment};

fn shop_costs() -> ShopCosts {
    ShopCosts {
        currency: "EUR".into(),
        shipping_cents: 400,
        import_cents: 500,
        import_bps: 0,
        supplier_tax_bps: 0,
        fixed_cents: 100,
        payment_fee_bps: 150,
        payment_fee_cents: 25,
        conversion_bps: 0,
    }
}

/// Opens a payment for the cart as the dashboard would, saying the VAT the
/// sale is expected to carry; the payment to place the order with.
async fn open_with_vat(orders: &Orders, cart_id: &str, vat_cents: u64) -> Payment {
    let request_id = orders
        .request_checkout(SHOPPER, cart_id, checkout())
        .await
        .unwrap();
    let mut pending = orders
        .pending_payment(cart_id, &request_id)
        .await
        .unwrap()
        .unwrap();
    if let Some(costs) = &mut pending.costs {
        costs.vat_cents = vat_cents;
    }
    let payment = Payment {
        provider: PROVIDER_STRIPE.into(),
        payment_id: format!("pi_{request_id}"),
        amount_cents: pending.total_cents,
        currency: pending.currency.clone(),
        capture_before: None,
    };
    orders
        .record_payment_request(
            DASHBOARD,
            cart_id,
            pending,
            OpenedPayment {
                provider: PROVIDER_STRIPE.into(),
                payment_id: payment.payment_id.clone(),
                client_secret: "secret".into(),
                publishable_key: "pk_test".into(),
            },
        )
        .await
        .unwrap();
    payment
}

#[tokio::test]
async fn an_order_keeps_what_its_sale_cost_when_it_was_made() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    catalog.set_cost(ALICE, &mug, Some(400)).await.unwrap();
    let (mat, beige, _) = varied_product(&catalog, "Mat").await;
    catalog
        .set_variant_costs(
            ALICE,
            &mat,
            &[VariantCost {
                variant_id: beige.clone(),
                amount_cents: Some(300),
            }],
        )
        .await
        .unwrap();
    // The mat comes from inside the EU, by its supplier's own carrier.
    catalog
        .set_own_costs(
            ALICE,
            &mat,
            timada_catalog::OwnCosts {
                shipping_cents: Some(250),
                import_cents: Some(0),
                import_bps: None,
            },
        )
        .await
        .unwrap();
    catalog.set_sale_costs(ALICE, shop_costs()).await.unwrap();

    let cart_id = cart_with(&orders, &mug, 2).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&mat, Some(&beige), 1))
        .await
        .unwrap();
    let payment = open_with_vat(&orders, &cart_id, 583).await;

    // The costs move on before the payment lands: the order keeps what
    // they were.
    catalog.set_cost(ALICE, &mug, Some(900)).await.unwrap();
    catalog
        .set_sale_costs(
            ALICE,
            ShopCosts {
                fixed_cents: 9_000,
                ..shop_costs()
            },
        )
        .await
        .unwrap();
    let placed = orders
        .place_order(DASHBOARD, &cart_id, payment, None)
        .await
        .unwrap();
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.total_cents, 3_500);
    let costs = order.costs.clone().expect("the sale's costs");
    assert_eq!(
        costs,
        OrderCosts {
            unit_costs: vec![Some(400), Some(300)],
            // The mug the shop's usual way, the mat its own.
            shipping_cents: 400 + 250,
            // The mug at the border, the mat not.
            import_cents: 500,
            fixed_cents: 100,
            // 1.5 % of 35.00, rounded, and 0.25.
            payment_fee_cents: 53 + 25,
            vat_cents: 583,
        }
    );
    assert_eq!(costs.goods_cents(&order.lines), Some(2 * 400 + 300));
    assert_eq!(
        order.profit_cents(),
        Some(3_500 - 1_100 - 650 - 500 - 100 - 78 - 583)
    );
}

/// A sale to a country that said what a sale there costs counts that, and
/// one paid in another currency than the shop's costs is left for whoever
/// knows the rate, then told in the payment's currency (#970).
#[tokio::test]
async fn a_sale_to_another_country_keeps_what_a_sale_there_costs() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    catalog.set_cost(ALICE, &mug, Some(400)).await.unwrap();
    catalog.set_sale_costs(ALICE, shop_costs()).await.unwrap();
    // The United Kingdom: a dearer card, nothing for each parcel at the
    // border, pounds to turn into euros.
    catalog
        .set_country_costs(
            ALICE,
            "GB",
            timada_catalog::CountryCosts {
                import_cents: Some(0),
                payment_fee_bps: Some(325),
                conversion_bps: 200,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // Germany: a dearer parcel, paid in euros like the shop.
    catalog
        .set_country_costs(
            ALICE,
            "DE",
            timada_catalog::CountryCosts {
                shipping_cents: Some(650),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let to = |country: &str| {
        let mut checkout = checkout();
        checkout.shipping.country = country.into();
        checkout
    };

    // To Germany: reckoned at once, with its parcel.
    let cart_id = cart_with(&orders, &mug, 2).await;
    let request_id = orders
        .request_checkout(SHOPPER, &cart_id, to("DE"))
        .await
        .unwrap();
    let pending = orders
        .pending_payment(&cart_id, &request_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.costs_currency, None);
    let costs = pending.costs.expect("a sale in the costs' currency");
    assert_eq!(costs.shipping_cents, 650);
    assert_eq!(costs.import_cents, 500);
    assert_eq!(costs.payment_fee_cents, 38 + 25);

    // The United Kingdom is priced apart, in pounds: 10.00 £ a mug.
    catalog
        .open_market(
            ALICE,
            timada_catalog::Market {
                country: "GB".into(),
                currency: "GBP".into(),
                multiplier_bps: timada_catalog::SAME_PRICE_BPS,
                ending: timada_catalog::PriceEnding::Cent,
            },
        )
        .await
        .unwrap();
    catalog
        .set_country_prices(
            ALICE,
            &mug,
            "GB",
            &[timada_catalog::HandPrice {
                variant_id: None,
                amount_cents: Some(1_000),
                compare_at_cents: None,
            }],
        )
        .await
        .unwrap();
    let cart_id = cart_with(&orders, &mug, 2).await;
    let request_id = orders
        .request_checkout(SHOPPER, &cart_id, to("GB"))
        .await
        .unwrap();
    let pending = orders
        .pending_payment(&cart_id, &request_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.currency, "GBP");
    assert_eq!(pending.total_cents, 2_000);
    // Pounds less euros would say nothing true: left to the rate.
    assert_eq!(pending.costs, None);
    assert_eq!(pending.costs_currency.as_deref(), Some("EUR"));
    // At 1.25 € a pound the sale is worth 25.00 €: 3.25 % and 0.25 to be
    // paid (1.06), 2 % to turn it (0.50), 4.00 to send it, 1.00 of fixed
    // costs, nothing at the border; all of it told in pounds.
    let costs = orders
        .costs_at_rate(&pending.lines, "GB", pending.total_cents, 1_250_000)
        .await
        .unwrap()
        .expect("the sale's costs");
    assert_eq!(
        costs,
        OrderCosts {
            unit_costs: vec![Some(320)],
            shipping_cents: 320,
            import_cents: 0,
            fixed_cents: 80,
            // 1.56 € is 1.248 £.
            payment_fee_cents: 125,
            vat_cents: 0,
        }
    );
    assert_eq!(
        costs.profit_cents(&pending.lines, pending.total_cents),
        Some(2_000 - 640 - 320 - 80 - 125)
    );
}

#[tokio::test]
async fn a_shop_that_said_no_cost_keeps_none() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    catalog.set_sale_costs(ALICE, shop_costs()).await.unwrap();
    let cart_id = cart_with(&orders, &mug, 1).await;
    let placed = place(&orders, &cart_id, checkout()).await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    assert_eq!(order.costs, None);
    assert_eq!(order.profit_cents(), None);
}

#[tokio::test]
async fn a_line_without_a_cost_leaves_the_profit_unsaid() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 1250, "EUR").await;
    let plate = product(&catalog, "Plate", 900, "EUR").await;
    catalog.set_cost(ALICE, &mug, Some(400)).await.unwrap();
    let cart_id = cart_with(&orders, &mug, 1).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&plate, None, 1))
        .await
        .unwrap();
    let placed = place(&orders, &cart_id, checkout()).await;
    let order = orders.load_order(&placed.order_id).await.unwrap().unwrap();
    let costs = order.costs.clone().expect("what is known is kept");
    assert_eq!(costs.unit_costs, vec![Some(400), None]);
    // A shop that said no cost of its own counts none.
    assert_eq!(costs.other_cents(), 0);
    assert_eq!(costs.goods_cents(&order.lines), None);
    assert_eq!(order.profit_cents(), None);
}

fn line(product_id: &str, quantity: u32) -> OrderLine {
    OrderLine {
        product_id: product_id.to_owned(),
        unit_amount_cents: 1_000,
        quantity,
        ..OrderLine::default()
    }
}

#[test]
fn the_border_and_the_carrier_charge_by_product() {
    let unit = |cost_cents, shipping_cents, import_cents| UnitCosts {
        cost_cents,
        shipping_cents,
        import_cents,
        ..UnitCosts::default()
    };
    // An offer split the mug in two lines; it is one product at the border.
    let lines = [line("mug", 1), line("mug", 2), line("mat", 1)];
    let costs = OrderCosts::reckon(
        &lines,
        |line| match line.product_id.as_str() {
            "mug" => unit(Some(400), None, None),
            _ => unit(Some(300), None, Some(0)),
        },
        Some(&shop_costs()),
        "EUR",
        4_000,
    )
    .unwrap();
    assert_eq!(costs.unit_costs, vec![Some(400), Some(400), Some(300)]);
    assert_eq!(
        costs.shipping_cents, 400,
        "one parcel, the shop's usual way"
    );
    assert_eq!(costs.import_cents, 500);
    assert_eq!(costs.goods_cents(&lines), Some(3 * 400 + 300));

    // A border that takes a share of what the goods are worth counts every
    // one of them: 25 % of three mugs at 4.00, and the mat's own 10 % of
    // 3.00 with no amount, where the shop's 5.00 goes once, for the mug.
    let by_value = ShopCosts {
        import_bps: 2_500,
        ..shop_costs()
    };
    let costs = OrderCosts::reckon(
        &lines,
        |line| match line.product_id.as_str() {
            "mug" => unit(Some(400), None, None),
            _ => UnitCosts {
                import_bps: Some(1_000),
                ..unit(Some(300), None, None)
            },
        },
        Some(&by_value),
        "EUR",
        4_000,
    )
    .unwrap();
    assert_eq!(costs.import_cents, 500 + 300 + 30);
    // Goods that pass the border free pay neither.
    let costs = OrderCosts::reckon(
        &lines,
        |_| UnitCosts {
            border_free: true,
            ..unit(Some(400), None, None)
        },
        Some(&by_value),
        "EUR",
        4_000,
    )
    .unwrap();
    assert_eq!(costs.import_cents, 0);

    // In another currency than the shop's costs, nothing true can be said.
    assert_eq!(
        OrderCosts::reckon(
            &lines,
            |_| unit(Some(400), None, None),
            Some(&shop_costs()),
            "USD",
            4_000,
        ),
        None
    );
    assert_eq!(
        OrderCosts::reckon(&lines, |_| unit(None, Some(1), Some(1)), None, "EUR", 4_000),
        None
    );
}

#[test]
fn a_sale_paid_in_another_currency_is_reckoned_at_the_rate_and_told_in_its_own() {
    let lines = vec![line("mug", 2)];
    let unit = |_: &OrderLine| UnitCosts {
        cost_cents: Some(400),
        ..UnitCosts::default()
    };
    let shop = ShopCosts {
        conversion_bps: 200,
        ..shop_costs()
    };
    // 20.00 paid, each unit worth 1.25 of the costs' currency: 25.00.
    let costs = OrderCosts::reckon_at(&lines, unit, Some(&shop), 2_000, 1_250_000).unwrap();
    assert_eq!(costs.unit_costs, vec![Some(320)]);
    assert_eq!(costs.shipping_cents, 320);
    assert_eq!(costs.import_cents, 400);
    assert_eq!(costs.fixed_cents, 80);
    // 1.5 % of 25.00 (0.38), 0.25 and 2 % (0.50): 1.13, or 0.904.
    assert_eq!(costs.payment_fee_cents, 90);
    // At one for one it is the plain reckoning.
    assert_eq!(
        OrderCosts::reckon_at(&lines, unit, Some(&shop), 2_000, 1_000_000),
        OrderCosts::reckon(&lines, unit, Some(&shop), "EUR", 2_000)
    );
    // No rate, nothing said.
    assert_eq!(
        OrderCosts::reckon_at(&lines, unit, Some(&shop), 2_000, 0),
        None
    );
}

#[test]
fn a_sale_is_worth_its_profit_to_a_shop_that_bids_on_it_and_its_total_otherwise() {
    let order = |unit_cost: Option<u64>| timada_orders::OrderState {
        lines: vec![line("mug", 2)],
        total_cents: 2_500,
        costs: Some(OrderCosts {
            unit_costs: vec![unit_cost],
            vat_cents: 417,
            ..Default::default()
        }),
        ..Default::default()
    };
    let sold = order(Some(400));
    assert_eq!(sold.profit_cents(), Some(2_500 - 800 - 417));
    assert_eq!(sold.conversion_value_cents(false), 2_500);
    assert_eq!(sold.conversion_value_cents(true), 1_283);
    // A line with no cost: the profit is not known, the total stands.
    assert_eq!(order(None).conversion_value_cents(true), 2_500);
    // Sold at a loss: worth nothing, never less.
    assert_eq!(order(Some(2_000)).conversion_value_cents(true), 0);
    // A storefront has no costs, only the profit the store API told it.
    let told = timada_orders::OrderState {
        total_cents: 2_500,
        conversion_profit_cents: Some(1_283),
        ..Default::default()
    };
    assert_eq!(told.conversion_value_cents(true), 1_283);
    assert_eq!(told.conversion_value_cents(false), 2_500);
    // And it travels only when there is one to tell.
    let json = serde_json::to_value(&told).unwrap();
    assert_eq!(json["conversion_profit_cents"], 1_283);
    let json = serde_json::to_value(&sold).unwrap();
    assert!(json.get("conversion_profit_cents").is_none());
    assert!(json.get("costs").is_none());
}

/// A held order of 60.00 + 40.00, 16.67 of VAT kept with it. The shopper
/// takes their money back for the 40.00 lamp: the order is worth 60.00,
/// and its costs are said again for what it is worth now, the payment's
/// fee by the orders and the VAT by whoever knows the tax (#1082).
#[tokio::test]
async fn a_held_order_made_cheaper_has_its_costs_said_again() {
    let (orders, catalog) = store().await;
    let mug = product(&catalog, "Mug", 6_000, "EUR").await;
    let lamp = product(&catalog, "Lamp", 4_000, "EUR").await;
    catalog.set_cost(ALICE, &mug, Some(400)).await.unwrap();
    catalog.set_cost(ALICE, &lamp, Some(300)).await.unwrap();
    catalog.set_sale_costs(ALICE, shop_costs()).await.unwrap();
    let cart_id = cart_with(&orders, &mug, 1).await;
    orders
        .add_to_cart(SHOPPER, &cart_id, item(&lamp, None, 1))
        .await
        .unwrap();
    let payment = open_with_vat(&orders, &cart_id, 1_667).await;
    let order_id = orders
        .place_order(DASHBOARD, &cart_id, payment, None)
        .await
        .unwrap()
        .order_id;
    let before = orders.load_order(&order_id).await.unwrap().unwrap();
    let kept = before.costs.clone().unwrap();
    // 1.5 % of 100.00 and 0.25; the border once a product.
    assert_eq!(kept.payment_fee_cents, 150 + 25);
    assert_eq!(kept.import_cents, 2 * 500);
    assert_eq!(kept.vat_cents, 1_667);

    orders
        .record_unfilled_line(DASHBOARD, &order_id, &lamp, None, "aliexpress", "Gone.")
        .await
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    orders
        .offer_replacement(
            ALICE,
            &order_id,
            &lamp,
            None,
            vec![timada_orders::ReplacementChoice {
                product_id: "cup".into(),
                name: "Cup".into(),
                unit_amount_cents: 1_000,
                ..Default::default()
            }],
            now,
            86_400,
        )
        .await
        .unwrap();
    orders
        .decline_replacement(SHOPPER, &order_id, &lamp, None, now)
        .await
        .unwrap();
    let after = orders.load_order(&order_id).await.unwrap().unwrap();
    assert_eq!(after.total_cents, 6_000);
    // The answer alone leaves what was kept, the lamp's cost aside.
    assert_eq!(after.costs.as_ref().unwrap().vat_cents, 1_667);
    assert!(after.costs_version < Some(after.replacements[0].version));

    // As it stands: the fee of 60.00, the border for one product.
    let timada_orders::Reckoned::Costs(Some(mut again)) =
        orders.costs_as_it_stands(&after, None).await.unwrap()
    else {
        panic!("the order is reckoned in its own currency");
    };
    assert_eq!(again.payment_fee_cents, 90 + 25);
    assert_eq!(again.import_cents, 500);
    assert_eq!(again.vat_cents, 0, "the orders know no tax");
    again.vat_cents = 1_000;
    // What the mug cost stays what the order kept, whatever it costs now.
    catalog.set_cost(ALICE, &mug, Some(900)).await.unwrap();
    again.unit_costs = vec![Some(900)];
    assert!(
        orders
            .say_costs_again(DASHBOARD, &order_id, &again)
            .await
            .unwrap()
    );
    let said = orders.load_order(&order_id).await.unwrap().unwrap();
    let costs = said.costs.clone().unwrap();
    assert_eq!(costs.unit_costs, vec![Some(400)]);
    assert_eq!(costs.vat_cents, 1_000);
    assert_eq!(costs.payment_fee_cents, 115);
    assert!(said.costs_version > Some(said.replacements[0].version));
    assert_eq!(
        said.profit_cents(),
        Some(6_000 - 400 - 400 - 500 - 100 - 115 - 1_000)
    );
    // The same again is nothing to write.
    assert!(
        !orders
            .say_costs_again(DASHBOARD, &order_id, &again)
            .await
            .unwrap()
    );
}
