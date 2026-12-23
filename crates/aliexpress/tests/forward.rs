use serde_json::json;
use timada_aliexpress::aggregator::SkuLink;
use timada_aliexpress::aggregator::forward::{Checked, Done, Dropped, ForwardItem};
use timada_aliexpress::{
    AddressTree, AeBill, AeOrder, AeOrderItem, AeProduct, AliexpressError, ForwardRef,
    ForwardStatus, FreightOption, LinkState, LogisticsAddress, PLACE_COUNTRIES, PlaceItem,
    PlaceOrder, PlacedRecord, Placement, PlannedItem, choose_service, decode_places,
    delivery_country, describe_options, encode_places, forward_id, forward_items,
    freight_from_response, french_department, logistics_address, placed_orders_from_response,
    places_of, postal_code_awaited, province_of, replacement_forward_id, split_phone,
};
use timada_orders::{OrderLine, ShippingAddress};

const ALICE: &str = "user-alice";
/// The tenant the tests act in.
const TENANT: &str = "acme";

async fn executor() -> evento::Turso {
    evento::Turso::in_memory_concurrent().await.unwrap()
}

#[test]
fn a_combination_says_how_an_order_names_it() {
    let body: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/product.json")).unwrap();
    let product = AeProduct::from_response("1005006123456789", &body).unwrap();
    assert_eq!(
        product.sku("12000037001").unwrap().attr.as_deref(),
        Some("14:29#Rose;5:100014064")
    );
    assert_eq!(product.sku("12000037002").unwrap().attr, None);
}

#[test]
fn delivery_options_read_wrapped_or_refused() {
    let body = json!({
        "aliexpress_ds_freight_query_response": {
            "result": {
                "code": 200,
                "success": true,
                "delivery_options": {
                    "delivery_option_d_t_o": [
                        { "code": "CAINIAO_STANDARD", "free_shipping": true, "shipping_fee_cent": "450", "tracking": true, "ship_from_country": "DE", "min_delivery_days": 8, "max_delivery_days": "15" },
                        { "code": "YANWEN_JYT", "free_shipping": false, "shipping_fee_cent": "120", "tracking": false },
                        { "code": "CAINIAO_PREMIUM", "free_shipping": "false", "shipping_fee_cent": "9.90", "tracking": "true" },
                        { "company": "Without a code" }
                    ]
                }
            }
        }
    });
    assert_eq!(
        freight_from_response(&body).unwrap(),
        vec![
            FreightOption {
                service_name: "CAINIAO_STANDARD".into(),
                cents: 0,
                tracking: true,
                min_days: Some(8),
                max_days: Some(15),
                ships_from: Some("DE".into()),
            },
            FreightOption {
                service_name: "YANWEN_JYT".into(),
                cents: 120,
                tracking: false,
                min_days: None,
                max_days: None,
                ships_from: None,
            },
            FreightOption {
                service_name: "CAINIAO_PREMIUM".into(),
                cents: 990,
                tracking: true,
                min_days: None,
                max_days: None,
                ships_from: None,
            },
        ]
    );
    let refused = json!({
        "aliexpress_ds_freight_query_response": {
            "result": { "success": false, "code": 500, "msg": "DELIVERY_INFO_EMPTY" }
        }
    });
    let err = freight_from_response(&refused).unwrap_err();
    assert_eq!(err.message, "DELIVERY_INFO_EMPTY");
    // Not delivering there is an answer: no way to deliver, not a failure.
    let nowhere = json!({
        "aliexpress_ds_freight_query_response": {
            "result": { "success": false, "code": 500, "msg": "DELIVERY_NOT_AVAILABLE_TO_YOUR_ADDRESS" }
        }
    });
    assert_eq!(freight_from_response(&nowhere).unwrap(), Vec::new());
}

#[test]
fn a_placed_order_gives_its_numbers_or_why_not() {
    let wrapped = json!({
        "aliexpress_trade_buy_placeorder_response": {
            "result": { "is_success": true, "order_list": { "number": [8123456789012345u64, 8123456789012346u64] } }
        }
    });
    assert_eq!(
        placed_orders_from_response(&wrapped).unwrap(),
        vec!["8123456789012345", "8123456789012346"]
    );
    let bare = json!({
        "aliexpress_trade_buy_placeorder_response": {
            "result": { "is_success": "true", "order_list": [42] }
        }
    });
    assert_eq!(placed_orders_from_response(&bare).unwrap(), vec!["42"]);

    let refused = json!({
        "aliexpress_trade_buy_placeorder_response": {
            "result": { "is_success": false, "error_code": "B_DROPSHIPPER_DELIVERY_ADDRESS_VALIDATE_FAIL", "error_msg": "address" }
        }
    });
    let err = placed_orders_from_response(&refused).unwrap_err();
    assert_eq!(err.code, "B_DROPSHIPPER_DELIVERY_ADDRESS_VALIDATE_FAIL");
    assert!(!err.may_have_placed());

    // Taken, with no number: it may be there.
    let silent = json!({
        "aliexpress_trade_buy_placeorder_response": { "result": { "is_success": true } }
    });
    assert!(
        placed_orders_from_response(&silent)
            .unwrap_err()
            .may_have_placed()
    );
}

#[test]
fn an_order_reads_its_status_and_parcels() {
    let shipped = json!({
        "aliexpress_trade_ds_order_get_response": {
            "rsp_code": "200",
            "result": {
                "order_status": "WAIT_BUYER_ACCEPT_GOODS",
                "logistics_status": "SELLER_SEND_GOODS",
                "logistics_info_list": {
                    "ae_order_logistics_info": [
                        { "logistics_no": "LP00123", "logistics_service": "CAINIAO_STANDARD" },
                        { "logistics_no": "LP00123", "logistics_service": "CAINIAO_STANDARD" }
                    ]
                }
            }
        }
    });
    assert_eq!(
        AeOrder::from_response(&shipped).unwrap(),
        AeOrder {
            status: "WAIT_BUYER_ACCEPT_GOODS".into(),
            logistics_status: "SELLER_SEND_GOODS".into(),
            tracking: vec!["LP00123".into()],
            bill: None,
            items: Vec::new(),
        }
    );
    // What it holds, as AliExpress lists it: a line without a product is
    // none, one without a count is one.
    let holding = json!({
        "aliexpress_trade_ds_order_get_response": {
            "rsp_code": "200",
            "result": {
                "order_status": "FINISH",
                "logistics_status": "NO_LOGISTICS",
                "child_order_list": { "aeop_child_order_info": [
                    { "product_id": 1005000000000001u64, "sku_id": "A1", "product_count": 2 },
                    { "product_id": "1005000000000002" },
                    { "product_count": 4 }
                ] }
            }
        }
    });
    assert_eq!(
        AeOrder::from_response(&holding).unwrap().items,
        vec![
            AeOrderItem {
                ae_product_id: "1005000000000001".into(),
                sku_id: "A1".into(),
                quantity: 2,
            },
            AeOrderItem {
                ae_product_id: "1005000000000002".into(),
                sku_id: String::new(),
                quantity: 1,
            },
        ]
    );
    // What AliExpress asks, with its tax and its delivery, as an order sent
    // to Italy from China answered on 2026-11-13: the parts are summed over
    // the lines, and a part in another currency than the whole is left out.
    let billed = |tax_currency: &str| {
        json!({
            "aliexpress_trade_ds_order_get_response": {
                "rsp_code": "200",
                "result": {
                    "order_status": "WAIT_SELLER_SEND_GOODS",
                    "logistics_status": "NO_LOGISTICS",
                    "order_amount": { "amount": "13.01", "currency_code": "USD" },
                    "child_order_list": { "aeop_child_order_info": [
                        {
                            "product_count": 1,
                            "actual_shipping_fee": { "amount": "1.99", "currency_code": "USD" },
                            "actual_tax_fee": { "amount": "5.00", "currency_code": tax_currency }
                        },
                        {
                            "product_count": 1,
                            "actual_shipping_fee": { "amount": "0", "currency_code": "USD" },
                            "actual_tax_fee": { "amount": "0.66", "currency_code": tax_currency }
                        }
                    ] }
                }
            }
        })
    };
    assert_eq!(
        AeOrder::from_response(&billed("USD")).unwrap().bill,
        Some(AeBill {
            currency: "USD".into(),
            total_cents: 1_301,
            shipping_cents: Some(199),
            tax_cents: Some(566),
        })
    );
    assert_eq!(
        AeOrder::from_response(&billed("EUR")).unwrap().bill,
        Some(AeBill {
            currency: "USD".into(),
            total_cents: 1_301,
            shipping_cents: Some(199),
            tax_cents: None,
        })
    );
    // One parcel may come as the object itself, under the other name.
    let one = json!({
        "aliexpress_ds_trade_order_get_response": {
            "result": {
                "order_status": "WAIT_BUYER_ACCEPT_GOODS",
                "logistics_info_list": { "ae_order_logistics_info": { "logistics_no": "LP9", "logistics_service": "X" } }
            }
        }
    });
    assert_eq!(AeOrder::from_response(&one).unwrap().tracking, vec!["LP9"]);
    let waiting = json!({
        "aliexpress_trade_ds_order_get_response": {
            "result": { "order_status": "PLACE_ORDER_SUCCESS", "logistics_status": "NO_LOGISTICS" }
        }
    });
    assert!(
        AeOrder::from_response(&waiting)
            .unwrap()
            .tracking
            .is_empty()
    );
}

#[test]
fn delivery_by_aliexpress_itself_is_chosen_free_first_then_cheapest() {
    let option = |name: &str, cents, tracking| FreightOption {
        service_name: name.into(),
        cents,
        tracking,
        min_days: None,
        max_days: None,
        ships_from: None,
    };
    let options = vec![
        option("YANWEN_JYT", 0, true),
        option("CAINIAO_ECONOMY", 0, false),
        option("CAINIAO_STANDARD", 0, true),
        option("CAINIAO_PREMIUM", 900, true),
    ];
    assert_eq!(
        choose_service(&options).unwrap().service_name,
        "CAINIAO_STANDARD"
    );
    assert_eq!(
        choose_service(&[option("CAINIAO_ECONOMY", 0, false)])
            .unwrap()
            .service_name,
        "CAINIAO_ECONOMY"
    );
    // Nothing free of AliExpress's own: the cheapest it ships itself, never
    // the seller's, however cheap.
    assert_eq!(
        choose_service(&[
            option("YANWEN_JYT", 0, true),
            option("CAINIAO_PREMIUM", 900, true),
            option("CAINIAO_FULFILLMENT_STD", 199, true),
        ])
        .unwrap()
        .service_name,
        "CAINIAO_FULFILLMENT_STD"
    );
    // Only the seller's: the cheapest that can be followed, never one that
    // cannot, however cheap.
    assert_eq!(
        choose_service(&[
            option("SELLER_SHIPPING_DE", 0, true),
            option("YANWEN_JYT", 0, false),
            option("DHL_DE", 500, true),
        ])
        .unwrap()
        .service_name,
        "SELLER_SHIPPING_DE"
    );
    assert!(choose_service(&[option("YANWEN_JYT", 0, false)]).is_none());
    assert!(choose_service(&[]).is_none());
    assert_eq!(
        describe_options(
            &[
                option("CAINIAO_PREMIUM", 990, true),
                option("YANWEN_JYT", 0, false)
            ],
            "EUR"
        ),
        "CAINIAO_PREMIUM (9.90 EUR, tracked), YANWEN_JYT (free)"
    );
}

#[test]
fn an_address_and_its_phone_read_as_aliexpress_wants() {
    assert_eq!(
        split_phone("06 12 34 56 78", "FR"),
        ("+33".into(), "612345678".into())
    );
    assert_eq!(
        split_phone("+33 6 12 34 56 78", "FR"),
        ("+33".into(), "612345678".into())
    );
    assert_eq!(
        split_phone("0033612345678", "FR"),
        ("+33".into(), "612345678".into())
    );
    assert_eq!(
        split_phone("+32 470 12 34 56", "FR"),
        ("+32".into(), "470123456".into())
    );
    assert_eq!(split_phone("06 12", "IT"), ("+39".into(), "0612".into()));
    assert_eq!(split_phone("", "FR"), (String::new(), String::new()));

    let address = ShippingAddress {
        name: "Ada Lovelace".into(),
        line1: "12 rue de la Paix".into(),
        line2: Some("Bât. B".into()),
        postal_code: "75002".into(),
        city: "Paris".into(),
        region: None,
        country: "FR".into(),
        phone: Some("06 12 34 56 78".into()),
    };
    assert_eq!(
        logistics_address(&address, Some("fr"), Some("01 89 76 02 12")),
        LogisticsAddress {
            full_name: "Ada Lovelace".into(),
            contact_person: "Ada Lovelace".into(),
            address: "12 rue de la Paix".into(),
            address2: "Bât. B".into(),
            city: "Paris".into(),
            province: "Paris".into(),
            zip: "75002".into(),
            country: "FR".into(),
            phone_country: "+33".into(),
            mobile_no: "612345678".into(),
            locale: "fr_FR".into(),
        }
    );
    // Without a phone of the shopper's, the shop's; without either, none.
    let silent = ShippingAddress {
        phone: Some(" ".into()),
        ..address.clone()
    };
    let mapped = logistics_address(&silent, None, Some("01 89 76 02 12"));
    assert_eq!(
        (mapped.phone_country.as_str(), mapped.mobile_no.as_str()),
        ("+33", "189760212")
    );
    let mapped = logistics_address(&silent, None, None);
    assert!(mapped.mobile_no.is_empty());
}

#[test]
fn a_french_postal_code_names_its_department_and_the_city_stands_in_elsewhere() {
    assert_eq!(french_department("75002"), Some("Paris"));
    assert_eq!(french_department("69003"), Some("Rhone"));
    assert_eq!(french_department("13 001"), Some("Bouches-du-Rhone"));
    assert_eq!(french_department("20000"), Some("Corse-du-Sud"));
    assert_eq!(french_department("20200"), Some("Haute-Corse"));
    assert_eq!(french_department("21000"), Some("Cote-d'Or"));
    assert_eq!(french_department("90000"), Some("Territoire de Belfort"));
    assert_eq!(french_department("95000"), Some("Val-d'Oise"));
    assert_eq!(french_department("97400"), None);
    assert_eq!(french_department("SW1A 1AA"), None);
    assert_eq!(province_of("FR", "59000", "Lille"), "Nord");
    assert_eq!(province_of("FR", "98800", "Nouméa"), "Other");
    assert_eq!(province_of("LU", "1009", " Luxembourg "), "Luxembourg");
}

#[test]
fn a_postal_code_names_the_province_aliexpress_lists() {
    assert_eq!(
        province_of("BE", "1000", "Bruxelles"),
        "Region Bruxelles-Capitale"
    );
    assert_eq!(province_of("BE", "1300", "Wavre"), "Region Wallonne");
    assert_eq!(province_of("BE", "1500", "Halle"), "Region Flamande");
    assert_eq!(province_of("BE", "2000", "Antwerpen"), "Region Flamande");
    assert_eq!(province_of("BE", "4000", "Liège"), "Region Wallonne");
    assert_eq!(province_of("BE", "9000", "Gent"), "Region Flamande");
    assert_eq!(province_of("BE", "0999", "Nulle part"), "Other");
    assert_eq!(province_of("ES", "28001", "Madrid"), "Madrid");
    assert_eq!(province_of("ES", "03001", "Alicante"), "Alacant");
    assert_eq!(province_of("ES", "48001", "Bilbao"), "Vizcaya");
    assert_eq!(province_of("ES", "99999", "Nulle part"), "Other");
    assert_eq!(province_of("CA", "h2x 1y4", "Montréal"), "Quebec");
    assert_eq!(province_of("CA", "M5V 2T6", "Toronto"), "Ontario");
    assert_eq!(province_of("CA", "X0A 0H0", "Iqaluit"), "Other");
    assert_eq!(province_of("IT", "66010", "Altino"), "Abruzzo");
    assert_eq!(province_of("IT", "00184", "Roma"), "Lazio");
    assert_eq!(province_of("IT", "20121", "Milano"), "Lombardia");
    assert_eq!(province_of("IT", "11100", "Aosta"), "Valle d'Aosta");
    // No "Other" on Italy's list: a postal code naming no region keeps the city.
    assert_eq!(province_of("IT", "99000", "Nulle part"), "Nulle part");
}

#[test]
fn other_is_sent_where_the_list_has_it_and_the_city_where_it_cannot_help() {
    for country in ["AT", "CZ", "DE", "GB", "LV", "NL", "PT"] {
        assert_eq!(
            province_of(country, "1010", "Somewhere"),
            "Other",
            "{country}"
        );
    }
    // A list without "Other" and no mapping yet, then no list at all.
    assert_eq!(province_of("US", "10001", "New York"), "New York");
    assert_eq!(province_of("SE", "11120", "Stockholm"), "Stockholm");
    assert_eq!(
        province_of("MQ", "97200", "Fort-de-France"),
        "Fort-de-France"
    );
}

#[test]
fn a_french_overseas_department_is_a_country_of_its_own_for_aliexpress() {
    assert_eq!(delivery_country("FR", "97200"), "MQ");
    assert_eq!(delivery_country(" fr ", "972 00"), "MQ");
    assert_eq!(delivery_country("FR", "97100"), "GP");
    assert_eq!(delivery_country("FR", "97300"), "GF");
    assert_eq!(delivery_country("FR", "97400"), "RE");
    assert_eq!(delivery_country("FR", "97600"), "YT");
    // Not part of Guadeloupe, and not departments.
    assert_eq!(delivery_country("FR", "97133"), "FR");
    assert_eq!(delivery_country("FR", "97150"), "FR");
    assert_eq!(delivery_country("FR", "98800"), "FR");
    assert_eq!(delivery_country("FR", "75002"), "FR");
    assert_eq!(delivery_country("FR", ""), "FR");
    // A postal code means nothing of the kind elsewhere.
    assert_eq!(delivery_country("DE", "97200"), "DE");
    assert_eq!(delivery_country("MQ", "97200"), "MQ");
}

#[test]
fn a_martinique_address_goes_as_martinique_with_its_city_and_calling_code() {
    let address = ShippingAddress {
        name: "Ada Lovelace".into(),
        line1: "1 rue Victor Hugo".into(),
        line2: None,
        postal_code: "97200".into(),
        city: "Fort-de-France".into(),
        region: None,
        country: "FR".into(),
        phone: Some("+596 696 12 34 56".into()),
    };
    let mapped = logistics_address(&address, Some("fr"), None);
    assert_eq!(mapped.country, "MQ");
    assert_eq!(mapped.province, "Fort-de-France");
    assert_eq!(mapped.zip, "97200");
    assert_eq!(mapped.locale, "fr_FR");
    assert_eq!(
        (mapped.phone_country.as_str(), mapped.mobile_no.as_str()),
        ("+596", "696123456")
    );
    // A number given the national way takes the department's code, one given
    // for the mainland keeps its own.
    assert_eq!(
        split_phone("0696 12 34 56", &mapped.country),
        ("+596".to_owned(), "696123456".to_owned())
    );
    assert_eq!(
        split_phone("+33 6 12 34 56 78", &mapped.country),
        ("+33".to_owned(), "612345678".to_owned())
    );
}

/// Part of AliExpress's places, in the shape it answers with.
fn places(children: serde_json::Value) -> AddressTree {
    let body = json!({
        "aliexpress_ds_address_get_response": {
            "result": {
                "ret": true,
                "data": { "country": "XX", "type": "COUNTRY", "children": children.to_string() }
            }
        }
    });
    AddressTree::from_response(&body).unwrap().unwrap()
}

fn town(name: &str) -> serde_json::Value {
    json!({ "hasChildren": false, "name": name, "type": "TOWN" })
}

fn place(places: &AddressTree, country: &str, province: &str, city: &str) -> LogisticsAddress {
    let mut address = LogisticsAddress {
        country: country.into(),
        province: province.into(),
        city: city.into(),
        ..Default::default()
    };
    places.apply(&mut address);
    address
}

#[test]
fn a_country_without_a_list_has_no_places_and_a_failure_says_why() {
    let none = json!({
        "aliexpress_ds_address_get_response": {
            "result": { "ret": false, "code": "801", "msg": "Address Exception" }
        }
    });
    assert_eq!(AddressTree::from_response(&none).unwrap(), None);
    let failed = json!({
        "aliexpress_ds_address_get_response": {
            "result": { "ret": false, "code": "500", "msg": "busy" }
        }
    });
    assert_eq!(
        AddressTree::from_response(&failed).unwrap_err().message,
        "busy"
    );
}

#[test]
fn a_town_goes_under_its_city_and_stays_in_the_address() {
    let italy = places(json!([
        { "name": "Sicilia", "children": [
            { "name": "Catania", "children": [town("Aci Castello"), town("Catania")] }
        ] },
        { "name": "Emilia-Romagna", "children": [
            { "name": "Forli-Cesena", "children": [town("Forli")] }
        ] }
    ]));
    let address = place(&italy, "IT", "Sicilia", " aci-castello ");
    assert_eq!(address.province, "Sicilia");
    assert_eq!(address.city, "Catania");
    assert_eq!(address.address2, "aci-castello");
    // The second line the shopper gave is kept.
    let mut address = LogisticsAddress {
        country: "IT".into(),
        province: "Sicilia".into(),
        city: "Aci Castello".into(),
        address2: "Scala B".into(),
        ..Default::default()
    };
    italy.apply(&mut address);
    assert_eq!(address.address2, "Scala B, Aci Castello");
    // A city by that name needs no town, and accents do not matter.
    let address = place(&italy, "IT", "Sicilia", "CATANIA");
    assert_eq!(
        (address.city.as_str(), address.address2.as_str()),
        ("Catania", "")
    );
    let address = place(&italy, "IT", "Emilia-Romagna", "Forlì");
    assert_eq!(address.city, "Forli-Cesena");
    // Not on the list, and Italy has no "Other": it goes as given.
    let address = place(&italy, "IT", "Sicilia", "Nulle part");
    assert_eq!(
        (address.city.as_str(), address.address2.as_str()),
        ("Nulle part", "")
    );
}

#[test]
fn a_town_names_the_province_a_postal_code_could_not() {
    let germany = places(json!([
        { "name": "Baden-Wuerttemberg", "children": [
            { "name": "Loerrach", "children": [town("Rheinfelden")] },
            { "name": "Other" }
        ] },
        { "name": "Bayern", "children": [
            { "name": "Muenchen", "children": [town("Muenchen")] },
            { "name": "Freising", "children": [town("Neufahrn")] },
            { "name": "Other" }
        ] },
        { "name": "Sachsen", "children": [
            { "name": "Bautzen", "children": [town("Neufahrn")] },
            { "name": "Other" }
        ] },
        { "name": "Other" }
    ]));
    let address = place(&germany, "DE", "Other", "Rheinfelden");
    assert_eq!(address.province, "Baden-Wuerttemberg");
    assert_eq!(address.city, "Loerrach");
    assert_eq!(address.address2, "Rheinfelden");
    assert!(germany.names_province(&address.province));
    // Umlauts are spelled out on the list.
    let address = place(&germany, "DE", "Other", "München");
    assert_eq!(
        (address.province.as_str(), address.city.as_str()),
        ("Bayern", "Muenchen")
    );
    // Two provinces have that town, or none does: nothing says which.
    for unknown in ["Neufahrn", "Nirgendwo"] {
        let address = place(&germany, "DE", "Other", unknown);
        assert_eq!(
            (address.province.as_str(), address.city.as_str()),
            ("Other", unknown)
        );
        assert!(!germany.names_province(&address.province));
    }
    // A named province with an "Other" takes a town it does not list.
    let address = place(&germany, "DE", "Sachsen", "Nirgendwo");
    assert_eq!(
        (address.city.as_str(), address.address2.as_str()),
        ("Other", "Nirgendwo")
    );
}

#[test]
fn the_shoppers_pick_settles_what_a_town_cannot() {
    let germany = places(json!([
        { "name": "Baden-Wuerttemberg", "children": [
            { "name": "Freiburg im Breisgau", "children": [town("Freiburg")] },
            { "name": "Other" }
        ] },
        { "name": "Niedersachsen", "children": [
            { "name": "Stade", "children": [town("Freiburg"), town("Drochtersen")] },
            { "name": "Other" }
        ] },
        { "name": "Other" }
    ]));
    let shipping = |region: Option<&str>, country: &str, postal_code: &str| ShippingAddress {
        name: "Ada".into(),
        line1: "1 Hauptstrasse".into(),
        line2: None,
        postal_code: postal_code.into(),
        city: "Freiburg".into(),
        region: region.map(str::to_owned),
        country: country.into(),
        phone: None,
    };
    // Without it Freiburg is in two Länder; with it, one.
    let mut address = logistics_address(&shipping(None, "DE", "79098"), None, None);
    germany.apply(&mut address);
    assert_eq!(address.province, "Other");
    let mut address =
        logistics_address(&shipping(Some("Niedersachsen"), "DE", "21706"), None, None);
    germany.apply(&mut address);
    assert_eq!(
        (address.province.as_str(), address.city.as_str()),
        ("Niedersachsen", "Stade")
    );
    assert_eq!(address.address2, "Freiburg");
    // It wins over the postal code, but means nothing for an overseas
    // department, which goes as a country of its own.
    assert_eq!(
        logistics_address(&shipping(Some("Aude"), "FR", "59000"), None, None).province,
        "Aude"
    );
    let overseas = logistics_address(&shipping(Some("Aude"), "FR", "97200"), None, None);
    assert_eq!(
        (overseas.country.as_str(), overseas.province.as_str()),
        ("MQ", "Freiburg")
    );
}

#[test]
fn the_lists_shipped_are_read_for_every_country() {
    let gard = places_of("FR").expect("France has a list");
    assert!(gard.names_province("Gard"));
    assert!(
        gard.cities_in("Gard")
            .iter()
            .any(|(city, _)| *city == "Ales")
    );
    assert!(places_of("MQ").is_none(), "Martinique types its city");
    assert!(places_of("ZZ").is_none());
    // Every list opens, and what is written reads back the same.
    let lists: Vec<_> = PLACE_COUNTRIES
        .iter()
        .filter_map(|country| Some(((*country).to_owned(), places_of(country)?.clone())))
        .collect();
    assert!(lists.len() >= 17, "only {} lists", lists.len());
    let file = encode_places(&lists).unwrap();
    assert_eq!(decode_places(&file).unwrap(), lists);
    assert!(decode_places(b"nonsense").is_err());
}

#[test]
fn a_form_lists_the_provinces_then_each_ones_cities_and_their_towns() {
    let germany = places(json!([
        { "name": "Bayern", "children": [
            { "name": "Other" },
            { "name": "Muenchen", "children": [town("Muenchen"), town("Aschheim")] },
            { "name": "Dachau", "children": [town("Karlsfeld")] },
            { "name": "Augsburg" }
        ] },
        { "name": "Other" }
    ]));
    assert_eq!(germany.provinces(), ["Bayern", "Other"]);
    assert_eq!(
        germany.cities_in("Bayern"),
        [
            ("Augsburg", vec![]),
            ("Dachau", vec!["Dachau", "Karlsfeld"]),
            ("Muenchen", vec!["Aschheim", "Muenchen"]),
            ("Other", vec![]),
        ]
    );
    assert!(germany.cities_in("Other").is_empty());
    assert!(germany.cities_in("Nirgendwo").is_empty());
}

#[test]
fn a_postal_code_naming_no_province_is_not_overruled_by_a_town_elsewhere() {
    let france = places(json!([
        { "name": "Aude", "children": [{ "name": "Saint-denis" }, { "name": "Other" }] },
        { "name": "Other" }
    ]));
    // Saint-Denis de La Réunion is not the one in the Aude.
    let address = place(&france, "FR", "Other", "Saint-Denis");
    assert_eq!(
        (address.province.as_str(), address.city.as_str()),
        ("Other", "Saint-Denis")
    );
    let address = place(&france, "FR", "Aude", "Saint Denis");
    assert_eq!(
        (address.province.as_str(), address.city.as_str()),
        ("Aude", "Saint-denis")
    );
}

#[test]
fn an_order_is_sent_with_its_items_and_how_it_is_paid() {
    let order = PlaceOrder {
        address: LogisticsAddress {
            full_name: "Ada".into(),
            address: "1 rue".into(),
            country: "FR".into(),
            ..Default::default()
        },
        items: vec![PlaceItem {
            product_id: "1005006123456789".into(),
            sku_attr: "14:29#Rose".into(),
            product_count: 2,
            logistics_service_name: "CAINIAO_STANDARD".into(),
            order_memo: "K7Q4-MZP2".into(),
        }],
        try_to_pay: true,
        pay_currency: "EUR".into(),
    };
    let (request, extend) = order.params();
    let request: serde_json::Value = serde_json::from_str(&request).unwrap();
    let extend: serde_json::Value = serde_json::from_str(&extend).unwrap();
    assert_eq!(
        request["product_items"][0]["product_id"],
        json!(1005006123456789u64)
    );
    assert_eq!(request["product_items"][0]["sku_attr"], "14:29#Rose");
    assert_eq!(request["logistics_address"]["country"], "FR");
    assert!(request["logistics_address"].get("address2").is_none());
    assert_eq!(extend["payment"]["try_to_pay"], "true");
    assert_eq!(extend["payment"]["pay_currency"], "EUR");
}

/// A linked item: two variants of `product-1`, and `product-2` that does
/// not vary.
async fn links(executor: &evento::Turso) -> Vec<LinkState> {
    let gateway = timada_aliexpress::Command::new(executor.clone(), TENANT);
    let sku = |sku_id: &str, variant_id: Option<&str>| SkuLink {
        sku_id: sku_id.into(),
        variant_id: variant_id.map(Into::into),
        cost_cents: 100,
    };
    let mut all = Vec::new();
    for (ae_id, product_id, skus) in [
        (
            "1005000000000001",
            "product-1",
            vec![
                sku("A1", Some("variant-red")),
                sku("A2", Some("variant-blue")),
            ],
        ),
        ("1005000000000002", "product-2", vec![sku("B1", None)]),
    ] {
        let link_id = gateway.request_import(ALICE, ae_id).await.unwrap();
        gateway
            .record_import(ALICE, &link_id, product_id, skus)
            .await
            .unwrap();
        all.push(gateway.load_link_by_id(&link_id).await.unwrap().unwrap());
    }
    all
}

fn line(product_id: &str, variant_id: Option<&str>, quantity: u32) -> OrderLine {
    OrderLine {
        product_id: product_id.into(),
        variant_id: variant_id.map(Into::into),
        name: product_id.into(),
        quantity,
        unit_amount_cents: 1000,
        ..Default::default()
    }
}

#[tokio::test]
async fn an_order_buys_the_combinations_its_lines_were_imported_from() {
    let executor = executor().await;
    let links = links(&executor).await;

    // An offer splits a unit into its own line: they buy one combination.
    let plan = forward_items(
        &[
            line("product-1", Some("variant-red"), 1),
            line("product-1", Some("variant-red"), 2),
            line("product-2", None, 1),
        ],
        &links,
    );
    assert!(plan.complete);
    assert_eq!(
        plan.items,
        vec![
            PlannedItem {
                ae_product_id: "1005000000000001".into(),
                sku_id: "A1".into(),
                quantity: 3,
                product_id: "product-1".into(),
                variant_id: Some("variant-red".into()),
            },
            PlannedItem {
                ae_product_id: "1005000000000002".into(),
                sku_id: "B1".into(),
                quantity: 1,
                product_id: "product-2".into(),
                variant_id: None,
            },
        ]
    );

    // A product of the shop's own, or a variant added by hand, is not one.
    let mixed = forward_items(
        &[
            line("product-1", Some("variant-blue"), 1),
            line("product-1", Some("variant-hand-made"), 1),
            line("product-own", None, 1),
        ],
        &links,
    );
    assert!(!mixed.complete);
    assert_eq!(mixed.items.len(), 1);
    assert_eq!(mixed.items[0].sku_id, "A2");

    let none = forward_items(&[line("product-own", None, 1)], &links);
    assert!(none.items.is_empty());
    assert!(!none.complete);
}

#[tokio::test]
async fn an_order_is_placed_once_and_read_until_it_ships() {
    let executor = executor().await;
    let forwards = timada_aliexpress::Command::new(executor.clone(), TENANT);

    let id = forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    assert!(matches!(
        forwards.request_forward(ALICE, "order-1", false).await,
        Err(AliexpressError::Forwarding)
    ));
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    assert!(!forwards.start_forward(ALICE, &id).await.unwrap());

    // Taken on, never heard of again: only asked for again on purpose.
    assert!(matches!(
        forwards.request_forward(ALICE, "order-1", false).await,
        Err(AliexpressError::Forwarding)
    ));
    forwards
        .request_forward(ALICE, "order-1", true)
        .await
        .unwrap();
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    forwards
        .record_forward_failure(ALICE, &id, "AliExpress refused: address", false)
        .await
        .unwrap();
    let failed = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(failed.status, ForwardStatus::Failed);
    assert_eq!(
        failed.last_error.as_deref(),
        Some("AliExpress refused: address")
    );

    // A failure is asked for again like any request.
    forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    let item = ForwardItem {
        ae_product_id: "1005000000000001".into(),
        sku_id: "A1".into(),
        quantity: 1,
        service_name: "CAINIAO_STANDARD".into(),
    };
    forwards
        .record_placed(
            ALICE,
            &id,
            Placement {
                ae_order_ids: vec!["81".into(), "82".into()],
                items: vec![item.clone()],
                pay_requested: true,
                complete: true,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        forwards.request_forward(ALICE, "order-1", true).await,
        Err(AliexpressError::AlreadyForwarded)
    ));
    let placed = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(placed.status, ForwardStatus::Placed);
    assert_eq!(placed.items, vec![item]);
    assert!(placed.last_error.is_none());
    assert!(!placed.all_shipped());

    let (_, version) = forwards.load_forward_versioned(&id).await.unwrap().unwrap();
    let checked = |id: &str, tracking: &str| Checked {
        ae_order_id: id.into(),
        status: "WAIT_BUYER_ACCEPT_GOODS".into(),
        logistics_status: "SELLER_SEND_GOODS".into(),
        tracking: vec![tracking.into()],
        closed: false,
    };
    let after = forwards
        .record_checked(&id, version, vec![checked("81", "LP1")], None)
        .await
        .unwrap();
    assert_eq!(after, version + 1);
    // Nothing to record leaves it where it is.
    assert_eq!(
        forwards
            .record_checked(&id, after, Vec::new(), None)
            .await
            .unwrap(),
        after
    );
    // A read from the version before loses to the one recorded.
    assert!(matches!(
        forwards
            .record_checked(&id, version, vec![checked("82", "LP2")], None)
            .await,
        Err(AliexpressError::Write(
            evento::WriteError::InvalidOriginalVersion
        ))
    ));
    let (_, version) = forwards.load_forward_versioned(&id).await.unwrap().unwrap();
    assert_eq!(version, after);
    let after = forwards
        .record_checked(
            &id,
            version,
            vec![checked("82", "LP2")],
            Some(Done {
                tracking: Some("LP1, LP2".into()),
                fulfilled: true,
            }),
        )
        .await
        .unwrap();
    assert_eq!(after, version + 2);
    let (_, version) = forwards.load_forward_versioned(&id).await.unwrap().unwrap();
    assert_eq!(version, after);
    let done = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(done.status, ForwardStatus::Done);
    assert!(done.all_shipped());
    assert_eq!(done.tracking(), vec!["LP1", "LP2"]);
    assert_eq!(done.fulfilled_tracking.as_deref(), Some("LP1, LP2"));
}

/// What a closed order held is told from what AliExpress lists in it, or,
/// when it lists nothing, from being the only order that could hold what is
/// still to come.
#[tokio::test]
async fn what_a_closed_order_held_is_no_longer_to_come() {
    let store = executor().await;
    let forwards = timada_aliexpress::Command::new(store, TENANT);
    let item = |ae_product_id: &str, sku_id: &str| ForwardItem {
        ae_product_id: ae_product_id.into(),
        sku_id: sku_id.into(),
        quantity: 1,
        service_name: "CAINIAO_STANDARD".into(),
    };
    let (mug, cup, lamp) = (item("11", "A"), item("11", "B"), item("22", "C"));
    let id = forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    forwards
        .record_placed(
            ALICE,
            &id,
            Placement {
                ae_order_ids: vec!["81".into(), "82".into(), "83".into()],
                items: vec![mug.clone(), cup.clone(), lamp.clone()],
                pay_requested: true,
                complete: true,
            },
        )
        .await
        .unwrap();
    let placed = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(placed.coming(), placed.items);
    assert!(placed.closures_known(), "nothing closed");
    assert!(!placed.open_orders_shipped());
    let listed = |ae_product_id: &str, sku_id: &str| AeOrderItem {
        ae_product_id: ae_product_id.into(),
        sku_id: sku_id.into(),
        quantity: 1,
    };
    // Listed by AliExpress: that combination, not the other of the item.
    assert_eq!(
        placed.held_by("81", &[listed("11", "A")]),
        Some(vec![mug.clone()])
    );
    // Without the combination, every one of the item the forward bought.
    assert_eq!(
        placed.held_by("81", &[listed("11", "")]),
        Some(vec![mug.clone(), cup.clone()])
    );
    // Nothing of the forward's, or nothing listed while other orders are
    // open: nobody can tell.
    assert_eq!(placed.held_by("81", &[listed("99", "Z")]), None);
    assert_eq!(placed.held_by("81", &[]), None);

    let closed = |id: &str| Checked {
        ae_order_id: id.into(),
        status: "FINISH".into(),
        logistics_status: "NO_LOGISTICS".into(),
        tracking: Vec::new(),
        closed: true,
    };
    let (_, version) = forwards.load_forward_versioned(&id).await.unwrap().unwrap();
    let version = forwards
        .record_read(
            &id,
            version,
            vec![closed("81")],
            vec![Dropped {
                ae_order_id: "81".into(),
                items: vec![mug.clone()],
            }],
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let after = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(after.coming(), vec![cup.clone(), lamp.clone()]);
    assert_eq!(
        after.items.len(),
        3,
        "what was bought stays what was bought"
    );
    assert!(after.closures_known());
    assert!(!after.all_closed());

    // A second one closes and nobody can tell what it held: the forward
    // says so, and what is to come stays as it was.
    let version = forwards
        .record_read(
            &id,
            version,
            vec![closed("82")],
            Vec::new(),
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let after = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert!(!after.closures_known());
    assert_eq!(after.coming(), vec![cup.clone(), lamp.clone()]);
    // The last one open is not alone while that one is unknown.
    assert_eq!(after.held_by("83", &[]), None);
    // Told later, on its own.
    let version = forwards
        .record_read(
            &id,
            version,
            Vec::new(),
            vec![Dropped {
                ae_order_id: "82".into(),
                items: vec![cup.clone()],
            }],
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let after = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert!(after.closures_known());
    assert_eq!(after.coming(), vec![lamp.clone()]);
    // The last one: what is left is its.
    assert_eq!(after.held_by("83", &[]), Some(vec![lamp.clone()]));
    let (_, read_at) = forwards.load_forward_versioned(&id).await.unwrap().unwrap();
    assert_eq!(read_at, version);

    // The one open order shipping is all that is awaited.
    let after = forwards
        .record_checked(
            &id,
            version,
            vec![Checked {
                ae_order_id: "83".into(),
                status: "WAIT_BUYER_ACCEPT_GOODS".into(),
                logistics_status: "SELLER_SEND_GOODS".into(),
                tracking: vec!["LP3".into()],
                closed: false,
            }],
            None,
        )
        .await
        .unwrap();
    assert_eq!(after, version + 1);
    let shipped = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert!(shipped.open_orders_shipped());
    assert!(!shipped.all_shipped(), "two of its orders never shipped");
    assert_eq!(shipped.tracking(), vec!["LP3"]);
}

/// A replacement taken once the order was placed is bought by a forward of
/// its own, one per answer, beside the order's.
#[tokio::test]
async fn a_replacement_is_bought_by_a_forward_of_its_own() {
    let store = executor().await;
    let forwards = timada_aliexpress::Command::new(store, TENANT);
    let first = forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    assert_eq!(first, forward_id("order-1"));
    assert!(forwards.start_forward(ALICE, &first).await.unwrap());
    forwards
        .record_placed(ALICE, &first, placement(&["81"]))
        .await
        .unwrap();

    let more = forwards
        .request_replacement_forward(ALICE, "order-1", 12, false)
        .await
        .unwrap();
    assert_eq!(more, replacement_forward_id("order-1", 12));
    assert_ne!(more, first);
    assert_ne!(more, replacement_forward_id("order-1", 13));
    assert_ne!(more, replacement_forward_id("order-2", 12));
    let asked = forwards
        .load_replacement_forward("order-1", 12)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(asked.order_id, "order-1");
    assert_eq!(asked.status, ForwardStatus::Requested);
    assert!(
        forwards
            .load_replacement_forward("order-1", 13)
            .await
            .unwrap()
            .is_none()
    );
    // Asked for once, like the order's own.
    assert!(matches!(
        forwards
            .request_replacement_forward(ALICE, "order-1", 12, false)
            .await,
        Err(AliexpressError::Forwarding)
    ));
    assert!(forwards.start_forward(ALICE, &more).await.unwrap());
    assert_eq!(
        forwards
            .record_placed(ALICE, &more, placement(&["91"]))
            .await
            .unwrap(),
        PlacedRecord::Placed
    );
    assert!(matches!(
        forwards
            .request_replacement_forward(ALICE, "order-1", 12, true)
            .await,
        Err(AliexpressError::AlreadyForwarded)
    ));
    // The order's own forward is as it was.
    let own = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(own.ae_orders.len(), 1);
    assert_eq!(own.ae_orders[0].id, "81");
    assert!(own.also_placed.is_empty());
    let placed = forwards.load_forward_by_id(&more).await.unwrap().unwrap();
    assert_eq!(placed.status, ForwardStatus::Placed);
    assert_eq!(placed.ae_orders[0].id, "91");
}

fn placement(ae_order_ids: &[&str]) -> Placement {
    Placement {
        ae_order_ids: ae_order_ids.iter().map(|id| (*id).to_owned()).collect(),
        items: Vec::new(),
        pay_requested: true,
        complete: true,
    }
}

/// How many `Placed` the forward's stream holds.
async fn placed_events(executor: &evento::Turso, forward_id: &str) -> usize {
    evento::read::<timada_aliexpress::aggregator::forward::Forward>(forward_id)
        .tenant(TENANT)
        .execute(executor)
        .await
        .unwrap()
        .iter()
        .filter(|event| event.name == "Placed")
        .count()
}

/// AliExpress has the orders once it answered: recording them is tried
/// again and again, by one node or two at once, and lands once; each
/// AliExpress order then names its forward in the platform's streams.
#[tokio::test]
async fn the_orders_aliexpress_took_are_recorded_once_however_often_told() {
    let executor = executor().await;
    let forwards = timada_aliexpress::Command::new(executor.clone(), TENANT);
    let id = forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());

    let (first, second) = tokio::join!(
        forwards.record_placed(ALICE, &id, placement(&["81", "82"])),
        forwards.record_placed(ALICE, &id, placement(&["81", "82"])),
    );
    first.unwrap();
    second.unwrap();
    forwards
        .record_placed(ALICE, &id, placement(&["81", "82"]))
        .await
        .unwrap();
    assert_eq!(placed_events(&executor, &id).await, 1);
    let placed = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(placed.status, ForwardStatus::Placed);
    for ae_order_id in ["81", "82"] {
        let order = timada_aliexpress::load_ae_order(&executor, ae_order_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(order.ae_order_id, ae_order_id);
        assert_eq!(
            order.forward,
            Some(ForwardRef {
                tenant_id: TENANT.into(),
                forward_id: id.clone(),
            })
        );
    }

    // AliExpress took it again, from an attempt that overlapped the one
    // recorded: kept beside it for the merchant to cancel there, once.
    for _ in 0..2 {
        assert_eq!(
            forwards
                .record_placed(ALICE, &id, placement(&["91"]))
                .await
                .unwrap(),
            PlacedRecord::AlsoPlaced
        );
    }
    let placed = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(placed.also_placed, vec!["91"]);
    assert_eq!(placed.ae_orders.len(), 2, "what was placed first stays");
    assert_eq!(placed_events(&executor, &id).await, 1);
    let also_placed = evento::read::<timada_aliexpress::aggregator::forward::Forward>(&id)
        .tenant(TENANT)
        .execute(&executor)
        .await
        .unwrap()
        .iter()
        .filter(|event| event.name == "AlsoPlaced")
        .count();
    assert_eq!(also_placed, 1);
    let extra = timada_aliexpress::load_ae_order(&executor, "91")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(extra.forward.unwrap().forward_id, id);
}

/// The forward's fence, written right before AliExpress is asked at the
/// version the attempt took it on at: an attempt overtaken in between asks
/// nothing.
#[tokio::test]
async fn an_attempt_overtaken_before_asking_is_fenced_out() {
    let executor = executor().await;
    let forwards = timada_aliexpress::Command::new(executor.clone(), TENANT);
    let id = forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    let (_, first) = forwards.load_forward_versioned(&id).await.unwrap().unwrap();

    // The merchant asks again, another attempt takes it on.
    forwards
        .request_forward(ALICE, "order-1", true)
        .await
        .unwrap();
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    let (_, second) = forwards.load_forward_versioned(&id).await.unwrap().unwrap();

    assert!(
        !forwards
            .begin_asking(ALICE, &id, first, "company-1")
            .await
            .unwrap()
    );
    assert!(
        forwards
            .begin_asking(ALICE, &id, second, "company-1")
            .await
            .unwrap()
    );
    assert!(
        !forwards
            .begin_asking(ALICE, &id, second, "company-1")
            .await
            .unwrap(),
        "asked once"
    );
}

/// The sweep giving a forward up as stalled and the late record of what
/// AliExpress took, at the same moment: whichever lands first, the forward
/// ends placed.
#[tokio::test]
async fn a_late_record_racing_the_stall_sweep_ends_placed() {
    let executor = executor().await;
    let forwards = timada_aliexpress::Command::new(executor.clone(), TENANT);
    let id = forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    let started = forwards.load_forward("order-1").await.unwrap().unwrap();
    let stalled_at = started.updated_at + timada_aliexpress::FORWARD_STALL_SECS + 1;

    let (failed, recorded) = tokio::join!(
        forwards.fail_stalled_forward(ALICE, &id, "Look on AliExpress first.", stalled_at),
        forwards.record_placed(ALICE, &id, placement(&["81"])),
    );
    failed.unwrap();
    assert_eq!(recorded.unwrap(), PlacedRecord::Placed);
    let forward = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(forward.status, ForwardStatus::Placed);
    assert_eq!(forward.ae_orders[0].id, "81");
    assert!(forward.last_error.is_none());
}

/// A forward taken on and never heard of: once stalled, it says AliExpress
/// may have the order, and only the merchant places it again. AliExpress
/// answering after all still places it.
#[tokio::test]
async fn a_stalled_forward_says_aliexpress_may_have_the_order() {
    let executor = executor().await;
    let forwards = timada_aliexpress::Command::new(executor.clone(), TENANT);
    let id = forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    let reason = "Look on AliExpress first.";

    // Only asked for: nothing was taken on.
    assert!(
        !forwards
            .fail_stalled_forward(ALICE, &id, reason, u64::MAX)
            .await
            .unwrap()
    );
    assert!(forwards.start_forward(ALICE, &id).await.unwrap());
    let started = forwards.load_forward("order-1").await.unwrap().unwrap();
    let stalled_at = started.updated_at + timada_aliexpress::FORWARD_STALL_SECS + 1;
    assert!(
        !forwards
            .fail_stalled_forward(ALICE, &id, reason, stalled_at - 1)
            .await
            .unwrap(),
        "still being placed"
    );
    assert!(
        forwards
            .fail_stalled_forward(ALICE, &id, reason, stalled_at)
            .await
            .unwrap()
    );
    let failed = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(failed.status, ForwardStatus::Failed);
    assert_eq!(failed.last_error.as_deref(), Some(reason));
    assert!(
        !forwards
            .fail_stalled_forward(ALICE, &id, reason, stalled_at)
            .await
            .unwrap(),
        "said once"
    );

    // The node was only slow: what AliExpress took is recorded all the same.
    forwards
        .record_placed(ALICE, &id, placement(&["81"]))
        .await
        .unwrap();
    let placed = forwards.load_forward("order-1").await.unwrap().unwrap();
    assert_eq!(placed.status, ForwardStatus::Placed);
    assert!(placed.last_error.is_none());
    assert!(
        !forwards
            .fail_stalled_forward(ALICE, &id, reason, u64::MAX)
            .await
            .unwrap()
    );
}

/// A push names an AliExpress order and nothing else: it is recorded in the
/// platform's stream of that order whether or not a forward recorded it yet,
/// and the forward's record finds the pushes that came first.
#[tokio::test]
async fn a_push_before_the_forward_records_its_order_waits_for_that_record() {
    let executor = executor().await;
    let forward = ForwardRef {
        tenant_id: TENANT.into(),
        forward_id: "forward-1".into(),
    };

    assert_eq!(
        timada_aliexpress::record_push(&executor, "81", "OrderCreated")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        timada_aliexpress::record_push(&executor, "81", timada_aliexpress::ORDER_CLOSED)
            .await
            .unwrap(),
        None
    );
    let order = timada_aliexpress::load_ae_order(&executor, "81")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.waiting, 2);
    assert!(order.closed);
    assert!(order.waited(1) && order.waited(2));

    timada_aliexpress::claim_ae_order(&executor, "81", TENANT, "forward-1")
        .await
        .unwrap();
    // Told again: nothing more. Told by another forward: refused, the first
    // record stands.
    timada_aliexpress::claim_ae_order(&executor, "81", TENANT, "forward-1")
        .await
        .unwrap();
    let elsewhere =
        timada_aliexpress::claim_ae_order(&executor, "81", "another-shop", "forward-9").await;
    assert!(
        matches!(elsewhere, Err(AliexpressError::ClaimedElsewhere { ref ae_order_id }) if ae_order_id == "81"),
        "{elsewhere:?}"
    );
    assert_eq!(
        timada_aliexpress::record_push(&executor, "81", "OrderShipped")
            .await
            .unwrap(),
        Some(forward.clone())
    );
    let order = timada_aliexpress::load_ae_order(&executor, "81")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.forward, Some(forward));
    assert_eq!(order.claimed_version, Some(3));
    assert_eq!(order.waiting, 2, "only the pushes before the record wait");
    assert!(order.waited(2));
    assert!(!order.waited(4));
    let events = evento::read::<timada_aliexpress::aggregator::ae_order::AeOrder>(
        timada_aliexpress::ae_order_index_id("81"),
    )
    .execute(&executor)
    .await
    .unwrap();
    assert_eq!(events.len(), 4);
    assert!(
        events.iter().all(|event| event.tenant.is_empty()),
        "the platform's"
    );
}

#[test]
fn a_form_waits_for_a_postal_code_only_where_it_names_the_province() {
    for (country, short, whole) in [
        ("FR", "7500", "75002"),
        ("ES", "2800", "28001"),
        ("IT", "9502", "95021"),
        ("BE", "600", "6000"),
        ("CA", "", "H"),
    ] {
        assert!(postal_code_awaited(country, short), "{country} {short}");
        assert!(!postal_code_awaited(country, whole), "{country} {whole}");
    }
    assert!(!postal_code_awaited("DE", ""));
    assert!(!postal_code_awaited("US", "1"));
    // Too long names nothing either, but is no longer awaited.
    assert!(!postal_code_awaited("FR", "750021"));
}

#[test]
fn a_delivery_service_says_how_many_days_it_takes() {
    let option = |min_days, max_days| FreightOption {
        service_name: "CAINIAO_STANDARD".into(),
        cents: 0,
        tracking: true,
        min_days,
        max_days,
        ships_from: None,
    };
    let days = |min, max| timada_catalog::DeliveryDays::new(min, max).unwrap();
    assert_eq!(option(Some(8), Some(15)).delivery_days(), Some(days(8, 15)));
    assert_eq!(option(None, Some(12)).delivery_days(), Some(days(12, 12)));
    assert_eq!(option(None, None).delivery_days(), None);
    // Days a shop could not announce are no time at all.
    assert_eq!(option(Some(20), Some(10)).delivery_days(), None);
    assert_eq!(option(Some(8), Some(400)).delivery_days(), None);
    assert_eq!(
        describe_options(&[option(Some(8), Some(15))], "EUR"),
        "CAINIAO_STANDARD (free, tracked, 8–15 days)"
    );
}

/// An attempt that bought nothing is placed again on its own, a while after
/// each failure, five times at most; the dashboard's own requests count on,
/// a member's starts the tries over, and a refusal for the merchant is never
/// tried again (#470).
#[tokio::test]
async fn a_failure_that_bought_nothing_is_tried_again_a_few_times() {
    use timada_aliexpress::{ALIEXPRESS_ACTOR, FORWARD_RETRY_DELAYS_SECS};

    let executor = executor().await;
    let forwards = timada_aliexpress::Command::new(executor.clone(), TENANT);
    let id = forwards
        .request_forward(ALIEXPRESS_ACTOR, "order-1", false)
        .await
        .unwrap();
    let fail = async |retry: bool| {
        assert!(forwards.start_forward(ALIEXPRESS_ACTOR, &id).await.unwrap());
        forwards
            .record_forward_failure(ALIEXPRESS_ACTOR, &id, "AliExpress did not answer", retry)
            .await
            .unwrap();
        forwards.load_forward("order-1").await.unwrap().unwrap()
    };

    for (tries, delay) in FORWARD_RETRY_DELAYS_SECS.iter().enumerate() {
        let failed = fail(true).await;
        assert_eq!(failed.failures as usize, tries + 1);
        assert_eq!(failed.retry_at(), Some(failed.failed_at.unwrap() + delay));
        forwards
            .request_forward(ALIEXPRESS_ACTOR, "order-1", false)
            .await
            .unwrap();
        assert_eq!(
            forwards
                .load_forward("order-1")
                .await
                .unwrap()
                .unwrap()
                .retry_at(),
            None
        );
    }
    // The tries ran out: the merchant decides.
    let failed = fail(true).await;
    assert!(failed.retry);
    assert_eq!(failed.retry_at(), None);

    // A member asking starts them over.
    forwards
        .request_forward(ALICE, "order-1", false)
        .await
        .unwrap();
    let failed = fail(true).await;
    assert_eq!(failed.failures, 1);
    assert!(failed.retry_at().is_some());

    // A refusal for the merchant is tried no more.
    forwards
        .request_forward(ALIEXPRESS_ACTOR, "order-1", false)
        .await
        .unwrap();
    let refused = fail(false).await;
    assert!(!refused.retry);
    assert_eq!(refused.retry_at(), None);
}
