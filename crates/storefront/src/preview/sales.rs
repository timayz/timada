//! The sample shop's carts, orders, parcels, invoices and reviews: the
//! events a sale leaves in a store, written as they stand at each moment of
//! an order's life, so each page that reads an order has one in the state
//! it words.
//!
//! The carts and the orders go by ids that are the same at every start
//! (an order's follows from its cart's, as [`timada_orders::order_id`] has
//! it), so a browser's cookies still name them after a restart. An event is
//! dated when it is written, so every order here was placed as the preview
//! started; the ones that have to be old to show what they show (a parcel
//! that is late) are answered older than they are ([`Desk::placed`]).

use std::collections::HashMap;

use evento::{Evento, ProjectionAggregate as _};
use timada_invoicing::{
    Address, InvoiceDiscount, InvoiceShipping, Ledger, NewCreditNote, NewInvoice, NewInvoiceLine,
    Seller, tax::TaxProfile,
};
use timada_orders::aggregator as sale;
use timada_orders::{
    Checkout, OrderLine, ParcelNews, ParcelStep, Payment, ShippingAddress, order_id,
};
use timada_reviews::aggregator as review;
use timada_reviews::{ReviewPhoto, review_id};

use super::desk::Desk;
use super::picture::drawn;
use super::shop::{DISCOUNT_CODE, LAPSED_CODE, SEARCH, SEARCH_NONE, Shop, Sold};
use super::{ACTOR, CURRENCY, Sample, SampleCarts, SampleOrders, SampleShoppers, now};

const DAY: u64 = 24 * 60 * 60;

/// Who the regular shopper is: the sample orders are theirs.
pub(crate) const EMAIL: &str = "camille.martin@example.com";

fn home() -> ShippingAddress {
    ShippingAddress {
        name: "Camille Martin".into(),
        line1: "12 rue des Lilas".into(),
        line2: Some("Bâtiment B, 3e étage".into()),
        postal_code: "69003".into(),
        city: "Lyon".into(),
        region: None,
        country: "FR".into(),
        phone: Some("+33612345678".into()),
    }
}

pub(crate) fn office() -> ShippingAddress {
    ShippingAddress {
        name: "Atelier Martin SARL".into(),
        line1: "4 place du Marché".into(),
        line2: None,
        postal_code: "1000".into(),
        city: "Bruxelles".into(),
        region: None,
        country: "BE".into(),
        phone: Some("+3225550123".into()),
    }
}

pub(crate) fn saved_addresses() -> Vec<ShippingAddress> {
    vec![home(), office()]
}

fn line(sold: &Sold, quantity: u32) -> OrderLine {
    OrderLine {
        product_id: sold.product_id.clone(),
        variant_id: sold.variant_id.clone(),
        name: sold.name.to_owned(),
        variant_label: sold.label.map(str::to_owned),
        unit_amount_cents: sold.cents,
        quantity,
        ..Default::default()
    }
}

/// Writes a cart holding `items`, under an id of the preview's choosing.
async fn cart(
    executor: &Evento,
    id: &str,
    items: &[(&Sold, u32)],
    code: Option<&str>,
) -> anyhow::Result<()> {
    let mut write = evento::append(id);
    write.original_version(0).event(&sale::Created {
        created_by: ACTOR.to_owned(),
    });
    for (sold, quantity) in items {
        write.event(&sale::ItemAdded {
            product_id: sold.product_id.clone(),
            variant_id: sold.variant_id.clone(),
            quantity: *quantity,
            added_by: ACTOR.to_owned(),
        });
    }
    if let Some(code) = code {
        write.event(&sale::DiscountApplied {
            code: code.to_owned(),
            applied_by: ACTOR.to_owned(),
        });
    }
    write.commit(executor).await?;
    Ok(())
}

/// An order to place.
struct Placing<'a> {
    /// What its cart's id ends with, and so what tells its own apart.
    key: &'a str,
    reference: &'a str,
    lines: Vec<OrderLine>,
    /// Who buys the goods for the shop once it is placed, if anyone.
    supplier: Option<&'a str>,
    /// Paid with the promo code.
    discounted: bool,
    /// Shipping charged, in cents.
    shipping_cents: Option<u64>,
    /// Billed elsewhere than it ships.
    billed_elsewhere: bool,
    note: Option<&'a str>,
}

impl<'a> Placing<'a> {
    fn of(key: &'a str, reference: &'a str, lines: Vec<OrderLine>) -> Self {
        Self {
            key,
            reference,
            lines,
            supplier: None,
            discounted: false,
            shipping_cents: None,
            billed_elsewhere: false,
            note: None,
        }
    }

    fn subtotal(&self) -> u64 {
        self.lines
            .iter()
            .map(|line| line.unit_amount_cents * u64::from(line.quantity))
            .sum()
    }

    fn discount(&self) -> u64 {
        if self.discounted {
            self.subtotal() / 10
        } else {
            0
        }
    }

    fn total(&self) -> u64 {
        self.subtotal() - self.discount() + self.shipping_cents.unwrap_or(0)
    }
}

/// One sample order being written: its stream, with the events so far.
struct Written {
    id: String,
    payment_id: String,
    total_cents: u64,
}

struct Sales<'a> {
    executor: &'a Evento,
    shop: &'a Shop,
    orders: timada_orders::Command<Evento>,
}

impl Sales<'_> {
    /// Places the order: recorded, its money held.
    async fn place(&self, placing: &Placing<'_>) -> anyhow::Result<Written> {
        let cart_id = format!("preview-cart-of-{}", placing.key);
        let id = order_id(&cart_id);
        let payment_id = format!("pi_preview_{}", placing.key);
        let total_cents = placing.total();
        let mut write = evento::append(&id);
        write.original_version(0).event(&sale::Placed {
            reference: placing.reference.to_owned(),
            cart_id,
            email: EMAIL.to_owned(),
            shipping: home(),
            note: placing.note.map(str::to_owned),
            lines: placing.lines.clone(),
            currency: CURRENCY.to_owned(),
            total_cents,
            payment: Payment {
                provider: timada_orders::PROVIDER_STRIPE.to_owned(),
                payment_id: payment_id.clone(),
                amount_cents: total_cents,
                currency: CURRENCY.to_owned(),
                capture_before: Some(now() + 6 * DAY),
            },
            supplier: placing.supplier.map(str::to_owned),
            placed_by: timada_orders::STOREFRONT_ACTOR.to_owned(),
        });
        if placing.discounted {
            write.event(&sale::Discounted {
                discount_id: self.shop.discount_id.clone(),
                code: DISCOUNT_CODE.to_owned(),
                subtotal_cents: placing.subtotal(),
                amount_cents: placing.discount(),
                discounted_by: ACTOR.to_owned(),
            });
        }
        if let Some(amount_cents) = placing.shipping_cents {
            write.event(&sale::ShippingCharged {
                method_id: self.shop.shipping_method.clone(),
                name: "Livraison standard".to_owned(),
                amount_cents,
                charged_by: ACTOR.to_owned(),
            });
        }
        if placing.billed_elsewhere {
            write.event(&sale::BillingAddressSet {
                billing: office(),
                set_by: ACTOR.to_owned(),
            });
        }
        write.event(&sale::LanguageSet {
            language: "fr".to_owned(),
            set_by: ACTOR.to_owned(),
        });
        write.commit(self.executor).await?;
        Ok(Written {
            id,
            payment_id,
            total_cents,
        })
    }

    /// Appends to the order what happened to it next.
    async fn then(
        &self,
        order: &Written,
        events: impl FnOnce(&mut evento::WriteBuilder),
    ) -> anyhow::Result<()> {
        let state = self
            .orders
            .load_order(&order.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("the sample order {} is not there", order.id))?;
        let mut write = state.write()?;
        events(&mut write);
        write.commit(self.executor).await?;
        Ok(())
    }

    async fn pay(&self, order: &Written) -> anyhow::Result<()> {
        self.then(order, |write| {
            write.event(&sale::Paid {
                payment_id: order.payment_id.clone(),
                amount_cents: order.total_cents,
                paid_by: ACTOR.to_owned(),
            });
        })
        .await
    }

    async fn ship(&self, order: &Written, numbers: &str, url: Option<&str>) -> anyhow::Result<()> {
        self.then(order, |write| {
            write.event(&sale::Fulfilled {
                tracking: Some(numbers.to_owned()),
                tracking_url: url.map(str::to_owned),
                fulfilled_by: ACTOR.to_owned(),
            });
        })
        .await
    }

    /// What the carrier said of a parcel: each step is how many days ago,
    /// in English and in French.
    async fn parcel(
        &self,
        order: &Written,
        number: &str,
        expected_in_days: i64,
        steps: &[(u64, &str, &str)],
    ) -> anyhow::Result<()> {
        let now = now();
        let expected_at = if expected_in_days >= 0 {
            now + expected_in_days as u64 * DAY
        } else {
            now.saturating_sub(expected_in_days.unsigned_abs() * DAY)
        };
        self.orders
            .record_parcel_tracking(
                ACTOR,
                &order.id,
                ParcelNews {
                    number: number.to_owned(),
                    carrier: "Colissimo".to_owned(),
                    expected_at,
                    language: "fr".to_owned(),
                    steps: steps
                        .iter()
                        .map(|(days_ago, said, said_fr)| ParcelStep {
                            at: now.saturating_sub(days_ago * DAY),
                            name: (*said).to_owned(),
                            description: String::new(),
                            local_name: (*said_fr).to_owned(),
                            local_description: String::new(),
                        })
                        .collect(),
                },
            )
            .await?;
        Ok(())
    }

    /// Issues the order's invoice, as the dashboard does once it is paid.
    async fn invoice(&self, order: &Written, placing: &Placing<'_>) -> anyhow::Result<()> {
        let invoicing = timada_invoicing::Command::unscoped(self.executor.clone());
        let address = |address: &ShippingAddress| Address {
            name: address.name.clone(),
            line1: address.line1.clone(),
            line2: address.line2.clone(),
            postal_code: address.postal_code.clone(),
            city: address.city.clone(),
            country: address.country.clone(),
        };
        let buyer = if placing.billed_elsewhere {
            office()
        } else {
            home()
        };
        invoicing
            .issue_invoice(
                NewInvoice {
                    company_id: "preview".to_owned(),
                    tenant_id: "preview".to_owned(),
                    series_code: String::new(),
                    order_id: order.id.clone(),
                    order_reference: placing.reference.to_owned(),
                    paid_at: now(),
                    payment_method: timada_invoicing::PAYMENT_METHOD_CARD.to_owned(),
                    seller: Seller {
                        address: Address {
                            name: "Boutique d'exemple SAS".into(),
                            line1: "1 rue de l'Exemple".into(),
                            line2: None,
                            postal_code: "75001".into(),
                            city: "Paris".into(),
                            country: "FR".into(),
                        },
                        legal_form: "SAS".into(),
                        share_capital_cents: Some(1_000_000),
                        siret: "12002701600092".into(),
                        rcs_city: Some("Paris".into()),
                        contact_email: "contact@example.com".into(),
                        vat_number: Some("FR85120027016".into()),
                    },
                    buyer: address(&buyer),
                    buyer_email: EMAIL.to_owned(),
                    delivery: address(&home()),
                    currency: CURRENCY.to_owned(),
                    lines: placing
                        .lines
                        .iter()
                        .map(|line| NewInvoiceLine {
                            name: line.name.clone(),
                            variant_label: line.variant_label.clone(),
                            sku: line.sku.clone(),
                            quantity: line.quantity,
                            unit_amount_cents: line.unit_amount_cents,
                            tax_category: timada_catalog::TAX_CATEGORY_STANDARD.to_owned(),
                            outside_eu: false,
                        })
                        .collect(),
                    discount: placing.discounted.then(|| InvoiceDiscount {
                        code: DISCOUNT_CODE.to_owned(),
                        amount_cents: placing.discount(),
                    }),
                    shipping: placing.shipping_cents.map(|amount_cents| InvoiceShipping {
                        name: "Livraison standard".to_owned(),
                        amount_cents,
                    }),
                    total_cents: placing.total(),
                    issued_by: ACTOR.to_owned(),
                    tax: TaxProfile {
                        vat_registered: true,
                        oss_registered: false,
                        uk_vat_registered: false,
                        ioss_registered: false,
                    },
                    ..Default::default()
                },
                &Ledger(self.executor.clone()),
                now(),
            )
            .await?;
        Ok(())
    }

    /// What a shopper wrote of a product of the order.
    async fn review(
        &self,
        order: &Written,
        reference: &str,
        sold: &Sold,
        rating: u8,
        body: &str,
        then: impl FnOnce(&mut evento::WriteBuilder),
    ) -> anyhow::Result<()> {
        let mut write = evento::append(review_id(&order.id, &sold.product_id));
        write.original_version(0).event(&review::Submitted {
            order_id: order.id.clone(),
            order_reference: reference.to_owned(),
            product_id: sold.product_id.clone(),
            product_name: sold.name.to_owned(),
            variant_label: sold.label.map(str::to_owned),
            rating,
            title: None,
            body: body.to_owned(),
            author_name: "Camille M.".to_owned(),
            photos: Vec::new(),
            submitted_by: timada_orders::STOREFRONT_ACTOR.to_owned(),
        });
        then(&mut write);
        write.commit(self.executor).await?;
        Ok(())
    }
}

/// Writes the sample carts and orders, and says what the preview holds.
pub(crate) async fn write(executor: &Evento, shop: &Shop) -> anyhow::Result<(Sample, Desk)> {
    let s = Sales {
        executor,
        shop,
        orders: timada_orders::Command::unscoped(executor.clone()),
    };
    let discounts = timada_discounts::Command::unscoped(executor.clone());

    // The carts.
    let carts = SampleCarts {
        full: "preview-cart-full".into(),
        discounted: "preview-cart-discounted".into(),
        off_sale: "preview-cart-off-sale".into(),
        code_refused: "preview-cart-code-refused".into(),
        paying: "preview-cart-paying".into(),
        paying_request: String::new(),
    };
    cart(
        executor,
        &carts.full,
        &[(&shop.mug, 2), (&shop.lamp, 1), (&shop.notebook, 3)],
        None,
    )
    .await?;
    cart(
        executor,
        &carts.discounted,
        &[(&shop.candles, 1)],
        Some(DISCOUNT_CODE),
    )
    .await?;
    cart(
        executor,
        &carts.off_sale,
        &[(&shop.mug, 1), (&shop.discontinued, 1)],
        None,
    )
    .await?;
    timada_catalog::Command::unscoped(executor.clone())
        .unpublish_product(ACTOR, &shop.discontinued.product_id)
        .await?;
    cart(
        executor,
        &carts.code_refused,
        &[(&shop.blanket, 1)],
        Some(LAPSED_CODE),
    )
    .await?;
    if let Some(lapsed) = discounts.load_discount_by_code(LAPSED_CODE).await? {
        discounts.deactivate_discount(ACTOR, &lapsed.id).await?;
    }
    cart(executor, &carts.paying, &[(&shop.mug, 1)], None).await?;
    let paying_request = s
        .orders
        .request_checkout(
            timada_orders::STOREFRONT_ACTOR,
            &carts.paying,
            Checkout {
                email: EMAIL.to_owned(),
                shipping: home(),
                ..Default::default()
            },
        )
        .await?;

    let mut desk = Desk::new(HashMap::new());

    // Recorded, the money held while a supplier is asked for the goods.
    let held = Placing {
        supplier: Some("aliexpress"),
        ..Placing::of("held", "H3LD-0001", vec![line(&shop.lamp, 1)])
    };
    let held = s.place(&held).await?;

    // Recorded, the money being taken.
    let authorized = s
        .place(&Placing::of(
            "authorized",
            "AUTH-0002",
            vec![line(&shop.mug, 2)],
        ))
        .await?;
    s.then(&authorized, |write| {
        write.event(&sale::CaptureRequested {
            payment_id: authorized.payment_id.clone(),
            amount_cents: authorized.total_cents,
            requested_by: ACTOR.to_owned(),
        });
    })
    .await?;

    // Paid a moment ago.
    let paid = s
        .place(&Placing::of(
            "paid",
            "PA1D-0003",
            vec![line(&shop.notebook, 4), line(&shop.mug, 1)],
        ))
        .await?;
    s.pay(&paid).await?;

    // Paid and invoiced, with everything an order can carry.
    let invoiced_placing = Placing {
        discounted: true,
        shipping_cents: Some(490),
        billed_elsewhere: true,
        note: Some("Merci de sonner deux fois : l'interphone est capricieux."),
        ..Placing::of(
            "invoiced",
            "1NV0-0004",
            vec![line(&shop.mug, 2), line(&shop.notebook, 1)],
        )
    };
    let invoiced = s.place(&invoiced_placing).await?;
    s.pay(&invoiced).await?;
    s.invoice(&invoiced, &invoiced_placing).await?;

    // Shipped in two parcels.
    let shipped_placing = Placing::of(
        "shipped",
        "SH1P-0005",
        vec![line(&shop.lamp, 1), line(&shop.candles, 1)],
    );
    let shipped = s.place(&shipped_placing).await?;
    s.pay(&shipped).await?;
    s.invoice(&shipped, &shipped_placing).await?;
    s.ship(
        &shipped,
        "6A12345678901, 6A12345678902",
        Some("https://example.com/suivi/6A12345678901"),
    )
    .await?;
    s.parcel(
        &shipped,
        "6A12345678901",
        2,
        &[
            (3, "Shipping label created", "Étiquette d'expédition créée"),
            (
                2,
                "Accepted by the carrier",
                "Pris en charge par le transporteur",
            ),
            (
                1,
                "Arrived at the sorting centre",
                "Arrivé au centre de tri",
            ),
        ],
    )
    .await?;
    s.parcel(
        &shipped,
        "6A12345678902",
        0,
        &[
            (3, "Shipping label created", "Étiquette d'expédition créée"),
            (
                2,
                "Accepted by the carrier",
                "Pris en charge par le transporteur",
            ),
            (0, "Out for delivery", "En cours de livraison"),
        ],
    )
    .await?;

    // Shipped, and the carrier has said nothing yet.
    let shipped_no_news = s
        .place(&Placing::of(
            "no-news",
            "N0NE-0006",
            vec![line(&shop.blanket, 1)],
        ))
        .await?;
    s.pay(&shipped_no_news).await?;
    s.ship(&shipped_no_news, "6A12345678903", None).await?;

    // Shipped a month ago, a parcel in trouble.
    let late = s
        .place(&Placing::of(
            "late",
            "LA7E-0007",
            vec![OrderLine {
                delivery_days: Some(timada_catalog::DeliveryDays::new(3, 5)?),
                ..line(&shop.lamp, 1)
            }],
        ))
        .await?;
    s.pay(&late).await?;
    s.ship(&late, "6A12345678904", None).await?;
    s.parcel(
        &late,
        "6A12345678904",
        -20,
        &[
            (28, "Shipping label created", "Étiquette d'expédition créée"),
            (
                26,
                "Accepted by the carrier",
                "Pris en charge par le transporteur",
            ),
            (
                21,
                "Delivery attempted, nobody home",
                "Tentative de livraison, destinataire absent",
            ),
            (14, "Held at customs", "Retenu en douane"),
        ],
    )
    .await?;
    desk.backdate(&late.id, 30 * DAY);

    // Delivered, and reviewed: a review in each state, and one to write.
    let delivered_placing = Placing::of(
        "delivered",
        "DE1V-0008",
        vec![
            line(&shop.mug, 1),
            line(&shop.lamp, 1),
            line(&shop.blanket, 1),
            line(&shop.notebook, 2),
        ],
    );
    let delivered = s.place(&delivered_placing).await?;
    s.pay(&delivered).await?;
    s.invoice(&delivered, &delivered_placing).await?;
    s.ship(&delivered, "6A12345678905", None).await?;
    s.parcel(
        &delivered,
        "6A12345678905",
        -16,
        &[
            (20, "Shipping label created", "Étiquette d'expédition créée"),
            (
                19,
                "Accepted by the carrier",
                "Pris en charge par le transporteur",
            ),
            (17, "Out for delivery", "En cours de livraison"),
            (17, "Delivered", "Livré"),
        ],
    )
    .await?;
    desk.backdate(&delivered.id, 21 * DAY);
    s.review(
        &delivered,
        delivered_placing.reference,
        &shop.mug,
        4,
        "Très jolie, un peu plus petite que je ne l'imaginais.",
        |_| {},
    )
    .await?;
    s.review(
        &delivered,
        delivered_placing.reference,
        &shop.lamp,
        5,
        "Stable, bien finie, et la lumière est douce. Je recommande.",
        |write| {
            write
                .event(&review::Published {
                    published_by: ACTOR.to_owned(),
                })
                .event(&review::Replied {
                    body: "Merci Camille, ravis qu'elle vous plaise !".to_owned(),
                    replied_by: ACTOR.to_owned(),
                });
        },
    )
    .await?;
    s.review(
        &delivered,
        delivered_placing.reference,
        &shop.blanket,
        1,
        "Livraison trop lente.",
        |write| {
            write.event(&review::Rejected {
                reason: "Ne parle pas du produit".to_owned(),
                rejected_by: ACTOR.to_owned(),
            });
        },
    )
    .await?;
    let review_link = timada_reviews::Command::unscoped(executor.clone())
        .issue_review_link(&delivered.id, ACTOR, now())
        .await?;

    // The shopper asked to cancel, and nothing is settled yet.
    let cancelling = s
        .place(&Placing {
            supplier: Some("aliexpress"),
            ..Placing::of("cancelling", "CANC-0009", vec![line(&shop.candles, 1)])
        })
        .await?;
    s.then(&cancelling, |write| {
        write.event(&sale::CancellationRequested {
            reason: "Demandée par le client".to_owned(),
            requested_by: timada_orders::STOREFRONT_ACTOR.to_owned(),
        });
    })
    .await?;

    // Cancelled before anything was taken.
    let cancelled = s
        .place(&Placing::of(
            "cancelled",
            "CNCL-0010",
            vec![line(&shop.blanket, 1)],
        ))
        .await?;
    s.then(&cancelled, |write| {
        write
            .event(&sale::CancellationRequested {
                reason: "Demandée par le client".to_owned(),
                requested_by: timada_orders::STOREFRONT_ACTOR.to_owned(),
            })
            .event(&sale::PaymentReleased {
                payment_id: cancelled.payment_id.clone(),
                released_by: ACTOR.to_owned(),
            })
            .event(&sale::Cancelled {
                reason: "Demandée par le client".to_owned(),
                cancelled_by: ACTOR.to_owned(),
            });
    })
    .await?;

    // Paid, then cancelled and refunded.
    let refunded_placing = Placing::of("refunded", "REFD-0011", vec![line(&shop.candles, 1)]);
    let refunded = s.place(&refunded_placing).await?;
    s.pay(&refunded).await?;
    s.invoice(&refunded, &refunded_placing).await?;
    let refund_id = "re_preview_refunded";
    s.then(&refunded, |write| {
        write
            .event(&sale::CancellationRequested {
                reason: "Article arrivé abîmé".to_owned(),
                requested_by: ACTOR.to_owned(),
            })
            .event(&sale::RefundRequested {
                payment_id: refunded.payment_id.clone(),
                amount_cents: refunded.total_cents,
                idempotency_key: "preview-refund".to_owned(),
                requested_by: ACTOR.to_owned(),
            })
            .event(&sale::Refunded {
                payment_id: refunded.payment_id.clone(),
                refund_id: refund_id.to_owned(),
                amount_cents: refunded.total_cents,
                refunded_by: ACTOR.to_owned(),
            })
            .event(&sale::Cancelled {
                reason: "Article arrivé abîmé".to_owned(),
                cancelled_by: ACTOR.to_owned(),
            });
    })
    .await?;
    timada_invoicing::Command::unscoped(executor.clone())
        .issue_credit_note(
            NewCreditNote {
                order_id: refunded.id.clone(),
                refund_id: refund_id.to_owned(),
                amount_cents: refunded.total_cents,
                issued_by: ACTOR.to_owned(),
                ..Default::default()
            },
            now(),
        )
        .await?;
    // Another shopper's: in nobody's history, and no link remembers it.
    let someone_elses = s
        .place(&Placing::of(
            "someone-else-s",
            "0THR-0012",
            vec![line(&shop.mug, 1)],
        ))
        .await?;
    s.pay(&someone_elses).await?;

    desk.backdate(&refunded.id, 45 * DAY);
    desk.backdate(&cancelled.id, 60 * DAY);
    desk.backdate(&invoiced.id, 3 * DAY);
    desk.backdate(&shipped.id, 4 * DAY);
    desk.backdate(&shipped_no_news.id, DAY);

    // The regular shopper's orders, as their account lists them.
    desk.history = [
        &held,
        &authorized,
        &paid,
        &shipped_no_news,
        &invoiced,
        &shipped,
        &delivered,
        &late,
        &refunded,
        &cancelled,
        &cancelling,
    ]
    .into_iter()
    .map(|order| order.id.clone())
    .collect();

    let sample = Sample {
        products: shop.products.clone(),
        categories: shop.categories.clone(),
        articles: shop.articles.clone(),
        in_english: shop.in_english.clone(),
        carts: SampleCarts {
            paying_request,
            ..carts
        },
        orders: SampleOrders {
            held: held.id,
            authorized: authorized.id,
            paid: paid.id,
            invoiced: invoiced.id,
            shipped: shipped.id,
            shipped_no_news: shipped_no_news.id,
            late: late.id,
            delivered: delivered.id,
            cancelling: cancelling.id,
            cancelled: cancelled.id,
            refunded: refunded.id,
            someone_elses: someone_elses.id,
        },
        shoppers: SampleShoppers {
            regular: super::desk::REGULAR,
            new: super::desk::NEW,
        },
        discount_code: DISCOUNT_CODE,
        search: SEARCH,
        search_none: SEARCH_NONE,
        review_link,
        review_link_expired: "preview-expired",
        newsletter_token: super::desk::NEWSLETTER_TOKEN,
        newsletter_token_unknown: "preview-unknown",
    };
    Ok((sample, desk))
}

/// The published reviews of a product: enough for two pages, some with
/// photos, one with the shop's reply, of every rating.
pub(crate) async fn write_reviews(
    executor: &Evento,
    product_id: &str,
    product_name: &str,
) -> anyhow::Result<()> {
    const REVIEWS: [(&str, u8, Option<&str>, &str); 14] = [
        (
            "Léa D.",
            5,
            Some("Parfaite"),
            "Elle tient bien en main et garde le café chaud longtemps.",
        ),
        (
            "Hugo B.",
            5,
            None,
            "Offerte à ma mère, elle l'utilise tous les matins.",
        ),
        (
            "Inès R.",
            4,
            Some("Belle pièce"),
            "L'émail est superbe. Un peu lourde, mais c'est aussi ce qui fait son charme.",
        ),
        (
            "Marc T.",
            3,
            None,
            "Correcte. La teinte est plus grise que sur les photos.",
        ),
        (
            "Chloé P.",
            5,
            Some("Je rachète"),
            "C'est la troisième que je commande : la série s'agrandit.",
        ),
        ("Nadia K.", 5, None, "Emballage soigné, livraison rapide."),
        (
            "Paul G.",
            2,
            Some("Déçu"),
            "Arrivée avec un léger éclat sur le bord. Le service client a été réactif, mais tout de même.",
        ),
        ("Sarah L.", 4, None, "Très bien."),
        (
            "Thomas V.",
            5,
            Some("Un beau cadeau"),
            "Achetée pour un anniversaire, elle a fait son effet. La boîte est jolie, on n'a pas besoin de l'emballer. Je regrette seulement qu'il n'existe pas de sous-tasse assortie : j'en aurais pris deux.",
        ),
        ("Julie F.", 5, None, "Rien à redire."),
        (
            "Karim A.",
            4,
            None,
            "Passe au lave-vaisselle sans souci depuis six mois.",
        ),
        (
            "Emma C.",
            1,
            Some("Trop petite"),
            "25 cl, c'est peu pour un thé.",
        ),
        ("Louis M.", 5, None, "Simple et belle."),
        ("Anne S.", 4, Some("Conforme"), "Conforme à la description."),
    ];
    for (n, (author, rating, title, body)) in REVIEWS.into_iter().enumerate() {
        let order = format!("preview-review-{n}");
        let photos = match n {
            0 => vec![(28, 1200, 1600), (28, 1600, 1200)],
            2 => vec![(200, 1200, 1200)],
            _ => Vec::new(),
        };
        let mut write = evento::append(review_id(&order, product_id));
        write
            .original_version(0)
            .event(&review::Submitted {
                order_id: order.clone(),
                order_reference: format!("AV1S-{n:04}"),
                product_id: product_id.to_owned(),
                product_name: product_name.to_owned(),
                variant_label: None,
                rating,
                title: title.map(str::to_owned),
                body: body.to_owned(),
                author_name: author.to_owned(),
                photos: photos
                    .into_iter()
                    .enumerate()
                    .map(|(k, (hue, width, height))| {
                        let (id, picture) = drawn(hue, width, height, 1000 + (n * 10 + k) as u32);
                        ReviewPhoto { id, picture }
                    })
                    .collect(),
                submitted_by: timada_orders::STOREFRONT_ACTOR.to_owned(),
            })
            .event(&review::Published {
                published_by: ACTOR.to_owned(),
            });
        if n == 6 {
            write.event(&review::Replied {
                body: "Toutes nos excuses, Paul : une tasse de remplacement est partie ce matin."
                    .to_owned(),
                replied_by: ACTOR.to_owned(),
            });
        }
        write.commit(executor).await?;
    }
    Ok(())
}
