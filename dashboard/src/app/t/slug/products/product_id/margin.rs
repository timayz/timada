//! The "Cost & margin" tab of a product's page: what the shop pays for
//! each thing the product sells, what sending and importing it cost when
//! they are not the shop's usual, and what a sale of each leaves.

use timada_catalog::{
    Border, CountryPriceState, Margin, MarginTiers, ProductCosts, ProductState, ShopCosts,
    UnitCosts, format_money, tax_category_label,
};
use timada_invoicing::format_rate_fr;
use topcoat::{
    Result,
    context::Cx,
    router::href,
    view::{View, attributes, component, view},
};

use super::{Tab, cost, own_costs, product_id};
use crate::app::t::slug::slug;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::checkbox::checkbox;
use crate::components::field::{field, field_description, field_label};
use crate::components::input::input;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::margins::{CountrySale, PriceVat, Turned};
use crate::ui::{LINK, fact, facts, section_card, signed_money};

/// The form field of one combination's cost: `cost:<variant id>`.
pub const COST_FIELD_PREFIX: &str = "cost:";

/// One thing the product sells: the product itself, or a combination.
pub struct MarginRow {
    /// The combination's id; empty for a product sold as is.
    pub id: String,
    pub label: String,
    /// Whether shoppers can buy it: a hidden option may leave it off sale.
    pub on_sale: bool,
    /// What the shop pays for one, as the form wants it typed; empty when
    /// it has not said.
    pub cost: String,
    /// What a sale of it leaves at the price asked about; `None` without a
    /// cost.
    pub margin: Option<Margin>,
    pub tier: &'static str,
}

/// Everything the tab shows.
pub struct MarginView {
    pub currency: String,
    pub has_variants: bool,
    pub rows: Vec<MarginRow>,
    /// What sending and importing one cost for this product, as the forms
    /// want them typed; empty for the shop's.
    pub own_shipping: String,
    pub own_import: String,
    /// Its own share of what one costs that the border takes, as a
    /// percentage; empty for the shop's.
    pub own_import_share: String,
    /// The shop's usual, said under each field.
    pub shop_shipping: String,
    pub shop_import: String,
    /// A supplier's read found it shipped from inside the country, or
    /// charged duty paid: nothing at the border, whatever is typed.
    pub border_free: bool,
    /// A supplier's read found it shipped from inside the country, outside
    /// the EU: the supplier's tax in place of the border, whatever is
    /// typed.
    pub shipped_inside: bool,
    /// A supplier's item fills the product: its reads say where it leaves
    /// from, and the merchant is not asked.
    pub supplied: bool,
    /// The merchant said the shop sends it from outside the EU.
    pub sent_from_outside: bool,
    /// What a sale carries whatever the thing: (what it is, how much).
    pub shared: Vec<(&'static str, String)>,
    /// The price asked about with "what if", as typed; empty for each
    /// thing's own.
    pub what_if: String,
    /// The shop's costs are in another currency than the product: no margin
    /// can be told.
    pub other_currency: Option<String>,
    /// The sale the margins are read for, as the table's heading says it.
    pub read_for: &'static str,
    /// What a sale leaves in each country read apart: those the shop
    /// prices apart and those that said what a sale there costs.
    pub countries: Vec<CountryMargins>,
}

/// One thing the product sells, in a country.
pub struct CountryRow {
    /// The combination's id; empty for a product sold as is.
    pub id: String,
    pub label: String,
    /// What a shopper there pays for it, in their currency; `None` when it
    /// has no price there.
    pub price: Option<String>,
    /// What a sale of it there leaves, in the product's own currency.
    pub margin: Option<Margin>,
    pub tier: &'static str,
}

/// What a sale of the product leaves in one country.
pub struct CountryMargins {
    pub country: String,
    pub name: String,
    /// How a sale there is read: what it is paid in and at which rate, the
    /// VAT in its price, what it costs beyond the goods.
    pub read_with: String,
    /// No rate turns the country's currency into the product's: nothing
    /// is told.
    pub no_rate: bool,
    pub rows: Vec<CountryRow>,
}

impl CountryMargins {
    /// The country `sale` for `product`: each thing at its price there
    /// (`held`, in a country priced apart; the shop's own elsewhere), with
    /// what the shop pays for it there (`costs`: what its supplier asks
    /// for it delivered there when `supplier_read`, its own otherwise).
    /// `supplied` says whether a supplier's item fills the product: where
    /// its goods leave from, and so their VAT there, hangs on it.
    #[allow(clippy::too_many_arguments)]
    pub fn of(
        product: &ProductState,
        costs: &ProductCosts,
        supplier_read: bool,
        tiers: MarginTiers,
        vat: PriceVat,
        sale: &CountrySale,
        held: Option<&CountryPriceState>,
        supplied: bool,
    ) -> Self {
        let own_currency = product
            .currency()
            .unwrap_or(timada_catalog::CURRENCIES[0])
            .to_owned();
        // Goods sent from outside the EU carry their own VAT there, by
        // what each thing is worth, at the price paid there.
        let outside = costs.leaves_from_outside(supplied);
        let vat_of = |price: u64| {
            vat.rate_of_in(
                &sale.country,
                product.tax_category(),
                outside,
                price,
                &sale.currency,
            )
        };
        let vat_bps = vat_of(0);
        let row = |id: Option<&str>, label: String| {
            let price = if sale.priced_apart {
                held.and_then(|held| held.amount_of(id))
                    .map(|amount| amount.amount_cents)
            } else {
                product.amount_of(id)
            };
            let margin = price.and_then(|price| {
                sale.margin(price, &own_currency, vat_of(price), costs.unit_costs(id))
            });
            CountryRow {
                id: id.unwrap_or_default().to_owned(),
                label,
                price: price.map(|price| format_money(price, &sale.currency)),
                tier: margin
                    .as_ref()
                    .map_or("", |margin| tiers.tier(margin).as_str()),
                margin,
            }
        };
        let rows = if product.variants.is_empty() {
            vec![row(None, product.name.clone())]
        } else {
            product
                .sold_variants()
                .map(|variant| {
                    let label = variant
                        .selections
                        .iter()
                        .map(|selection| selection.value.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    row(Some(&variant.id), label)
                })
                .collect()
        };
        let money = |cents: u64| format_money(cents, &own_currency);
        let mut read_with = match &sale.turned {
            Turned::Same if sale.priced_apart => "Priced apart, in the shop's currency.".to_owned(),
            Turned::Same => "Sold at the shop's price.".to_owned(),
            Turned::At { micros, day } => format!(
                "Paid in {}, read at {} {} for 1 {} (European Central Bank, {day}).",
                sale.currency,
                rate_label(*micros),
                own_currency,
                sale.currency
            ),
            Turned::NoRate => format!(
                "Paid in {}: no rate could be read to turn it into {}.",
                sale.currency, own_currency
            ),
        };
        read_with.push_str(&if vat_bps == 0 {
            " No VAT in the price.".to_owned()
        } else {
            format!(" VAT in the price: {}.", format_rate_fr(vat_bps))
        });
        if outside && vat.imports_apart(Some(&sale.country)) {
            read_with.push_str(IMPORTS_APART);
        }
        if let Some(note) = vat.britain_note(&sale.country) {
            read_with.push_str(note);
        }
        if supplier_read {
            read_with.push_str(" Cost: what the supplier asks for it delivered there.");
        }
        if let Some(shop) = sale
            .costs
            .as_ref()
            .filter(|shop| shop.currency == own_currency)
        {
            read_with.push_str(&format!(
                " Sending a parcel {}, payment fee {} % and {}",
                money(shop.shipping_cents),
                percent(shop.payment_fee_bps),
                money(shop.payment_fee_cents)
            ));
            if shop.conversion_bps > 0 {
                read_with.push_str(&format!(
                    ", {} % to turn the payment into {}",
                    percent(shop.conversion_bps),
                    own_currency
                ));
            }
            read_with.push('.');
        }
        Self {
            name: timada_core::languages::country_name(&sale.country).to_owned(),
            country: sale.country.clone(),
            read_with,
            no_rate: sale.turned == Turned::NoRate,
            rows,
        }
    }
}

/// What is said of goods a company with the Import One-Stop Shop sends
/// from outside the EU, beside the VAT in their price.
const IMPORTS_APART: &str = " Sent from outside the EU: the VAT of the buyer's country, under the Import One-Stop Shop; none on one worth more than 150 € without it, taxed when it is imported.";

/// A rate in millionths as a person reads it, four decimals: `1.1533`.
fn rate_label(micros: u64) -> String {
    let rounded = (micros + 50) / 100;
    format!("{}.{:04}", rounded / 10_000, rounded % 10_000)
}

impl MarginView {
    /// The tab for `product`: each thing at its own price, or all of them
    /// at `what_if` when the merchant asks about another one. `costs` is
    /// what the shop pays for them, `vat` the VAT in its price where the
    /// shop sells, `supplied` whether a supplier's item fills it.
    #[allow(clippy::too_many_arguments)]
    pub fn of(
        product: &ProductState,
        costs: &ProductCosts,
        shop: Option<&ShopCosts>,
        tiers: MarginTiers,
        vat: PriceVat,
        what_if: Option<(u64, String)>,
        countries: Vec<CountryMargins>,
        supplied: bool,
    ) -> Self {
        let currency = product
            .currency()
            .unwrap_or(timada_catalog::CURRENCIES[0])
            .to_owned();
        // Goods sent from outside the EU carry their own VAT, by what
        // each thing is worth.
        let outside = costs.leaves_from_outside(supplied);
        let vat_of = |price: u64| vat.rate_of(product.tax_category(), outside, price, &currency);
        let vat_bps = vat_of(0);
        let imports_apart = outside && vat.imports_apart(None);
        let amount = |cents: Option<u64>| cents.map(timada_core::format_amount).unwrap_or_default();
        let row = |id: Option<&str>, label: String, price: Option<u64>, on_sale: bool| {
            let unit = costs.unit_costs(id);
            let price = what_if.as_ref().map(|(cents, _)| *cents).or(price);
            let margin =
                price.and_then(|price| Margin::of(price, &currency, vat_of(price), unit, shop));
            MarginRow {
                id: id.unwrap_or_default().to_owned(),
                label,
                on_sale,
                cost: amount(unit.cost_cents),
                tier: margin
                    .as_ref()
                    .map_or("", |margin| tiers.tier(margin).as_str()),
                margin,
            }
        };
        let rows = if product.variants.is_empty() {
            vec![row(
                None,
                product.name.clone(),
                product.amount_of(None),
                true,
            )]
        } else {
            product
                .variants
                .iter()
                .map(|variant| {
                    let label = variant
                        .selections
                        .iter()
                        .map(|selection| selection.value.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    row(
                        Some(&variant.id),
                        label,
                        Some(variant.price.amount_cents),
                        product.sells(variant),
                    )
                })
                .collect()
        };
        let money = |cents: u64| format_money(cents, &currency);
        let usable = shop.filter(|shop| shop.currency == currency);
        let shop_shipping = money(usable.map_or(0, |shop| shop.shipping_cents));
        let border = |border: Border| match (border.bps, border.cents) {
            (0, cents) => money(cents),
            (bps, 0) => format!("{} % of what it costs", percent(bps)),
            (bps, cents) => format!("{} % of what it costs and {}", percent(bps), money(cents)),
        };
        let shop_import = border(usable.map(ShopCosts::border).unwrap_or_default());
        let own_border = UnitCosts {
            border_free: false,
            inside: false,
            ..costs.unit_costs(None)
        };
        let supplier_tax = usable.map_or(0, |shop| shop.supplier_tax_bps);
        let read_for = if vat.uk_only() {
            "One sold on its own, to Great Britain, the only place the shop's shipping methods deliver to, in a parcel worth 135 £ or less: its price less the United Kingdom's VAT in it, its cost, and what the sale costs the shop. The break-even return is what an ad must bring back for each unit of money spent on it before it loses money: the price over the margin."
        } else if vat.exports_only() {
            "One sold on its own, outside the EU, the only place the shop's shipping methods deliver to: its price, which holds no VAT there, less its cost and what the sale costs the shop. The break-even return is what an ad must bring back for each unit of money spent on it before it loses money: the price over the margin."
        } else if vat.home_among_exports() {
            "One sold on its own, at home: its price less the VAT in it, its cost, and what the sale costs the shop. The shop also ships outside the EU, where a sale carries no VAT and leaves more than is said here. The break-even return is what an ad must bring back for each unit of money spent on it before it loses money: the price over the margin."
        } else {
            "One sold on its own, at home: its price less the VAT in it, its cost, and what the sale costs the shop. The break-even return is what an ad must bring back for each unit of money spent on it before it loses money: the price over the margin."
        };
        let vat = if vat.exports_only() {
            "None: a sale outside the EU carries none".to_owned()
        } else if vat_bps == 0 {
            "None".to_owned()
        } else if imports_apart {
            format!(
                "{} ({}).{IMPORTS_APART}",
                format_rate_fr(vat_bps),
                tax_category_label(product.tax_category())
            )
        } else {
            format!(
                "{} ({})",
                format_rate_fr(vat_bps),
                tax_category_label(product.tax_category())
            )
        };
        let mut shared = vec![
            ("VAT in the price", vat),
            (
                "Sending one",
                costs
                    .own_shipping_cents
                    .map_or_else(|| format!("{shop_shipping} (the shop's)"), money),
            ),
            (
                "At the border",
                if costs.shipped_inside {
                    format!(
                        "No border: its supplier ships it from inside the country, and adds {} % of what it costs as tax (the shop's)",
                        percent(supplier_tax)
                    )
                } else if costs.border_free {
                    "Nothing: its supplier ships it from inside the country, or duty paid"
                        .to_owned()
                } else if own_border.import_cents.is_some() || own_border.import_bps.is_some() {
                    border(own_border.border(None))
                } else {
                    format!("{shop_import} (the shop's)")
                },
            ),
        ];
        if let Some(shop) = usable {
            shared.push(("Fixed costs", money(shop.fixed_cents)));
            shared.push((
                "Payment fee",
                format!(
                    "{} % of the price and {}",
                    timada_core::format_amount(u64::from(shop.payment_fee_bps)),
                    money(shop.payment_fee_cents)
                ),
            ));
        }
        Self {
            has_variants: !product.variants.is_empty(),
            rows,
            own_shipping: amount(costs.own_shipping_cents),
            own_import: amount(costs.own_import_cents),
            own_import_share: costs.own_import_bps.map(percent).unwrap_or_default(),
            shop_shipping,
            shop_import,
            border_free: costs.border_free,
            shipped_inside: costs.shipped_inside,
            supplied,
            sent_from_outside: costs.sent_from_outside,
            shared,
            read_for,
            what_if: what_if.map(|(_, typed)| typed).unwrap_or_default(),
            other_currency: shop
                .filter(|shop| shop.currency != currency)
                .map(|shop| shop.currency.clone()),
            currency,
            countries,
        }
    }
}

/// A share in basis points as the forms want it typed, `25.50`.
fn percent(bps: u32) -> String {
    timada_core::format_amount(u64::from(bps))
}

/// A share in basis points as a percentage with one decimal, `39.7 %`.
fn share_label(bps: i64) -> String {
    let tenths = bps / 10;
    let sign = if tenths < 0 { "-" } else { "" };
    format!("{sign}{}.{} %", tenths.abs() / 10, tenths.abs() % 10)
}

/// A return on ad spend in hundredths, `2.52`.
fn roas_label(hundredths: u64) -> String {
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

#[component]
pub async fn margin_tab(cx: &Cx, editable: bool, margin: &MarginView) -> Result<impl View> {
    let slug = slug(cx).to_owned();
    let product_id = product_id(cx).to_owned();
    let currency = margin.currency.as_str();
    let costs_page = href!(crate::app::t::slug::costs::index, slug: slug.clone()).resolve(cx);
    Ok(view! {
        section_card(
            title: Some("What it costs"),
            description: Some("What the shop pays its supplier for one, in the product's currency and as the shop bears it (without VAT for a shop that gets it back). No shopper ever sees it: the margin below and the profit of each order are worked out from it."),
            <form method="post" action=(href!(cost::cost, slug: slug.clone(), product_id: product_id.clone())) data-costs="">
                <fieldset disabled=(!editable) class="flex flex-col gap-4">
                    if margin.has_variants {
                        field(
                            attrs: attributes! { class="max-w-xl" },
                            field_label(attrs: attributes! { for="cost-every" }, "One cost for every combination")
                            field_description(attrs: attributes! { id="cost-every-hint" }, "Fill it in to give them all the same cost; leave it empty to set each below.")
                            input(attrs: attributes! {
                                id="cost-every" name="every" type="text" inputmode="decimal" class="w-40"
                                aria-describedby="cost-every-hint"
                            })
                        )
                        table(
                            attrs: attributes! { data-variant-costs="" },
                            table_header(
                                table_row(
                                    table_head("Combination")
                                    table_head("Cost of one (" (currency) ")")
                                )
                            )
                            table_body(
                                for row in &margin.rows {
                                    table_row(
                                        attrs: attributes! { data-variant=(&row.id) },
                                        table_cell(
                                            (&row.label)
                                            if !row.on_sale {
                                                <span class="text-muted-foreground">" (off sale)"</span>
                                            }
                                        )
                                        table_cell(
                                            <label class="sr-only" for=(format!("cost-{}", row.id))>"Cost of " (&row.label)</label>
                                            input(attrs: attributes! {
                                                id=(format!("cost-{}", row.id)) name=(format!("{COST_FIELD_PREFIX}{}", row.id))
                                                type="text" inputmode="decimal" class="h-8 w-32 px-2" value=(&row.cost)
                                            })
                                        )
                                    )
                                }
                            )
                        )
                    } else {
                        for row in &margin.rows {
                            field(
                                attrs: attributes! { class="max-w-xl" },
                                field_label(attrs: attributes! { for="cost-own" }, "Cost of one (" (currency) ")")
                                field_description(attrs: attributes! { id="cost-own-hint" }, "Leave it empty while it is not known.")
                                input(attrs: attributes! {
                                    id="cost-own" name="cost" type="text" inputmode="decimal" class="w-40"
                                    aria-describedby="cost-own-hint" value=(&row.cost)
                                })
                            )
                        }
                    }
                    if editable {
                        <div>button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Record what it costs")</div>
                    }
                </fieldset>
            </form>
        )

        section_card(
            title: Some("Sending and importing it"),
            description: Some("Only where this product differs from the rest of the shop: a supplier who sends it apart, goods already in the EU that pay nothing at the border. Left empty, it counts what the shop's Costs page says."),
            <form method="post" action=(href!(own_costs::own_costs, slug: slug.clone(), product_id: product_id.clone())) data-own-costs="">
                <fieldset disabled=(!editable) class="flex max-w-xl flex-col gap-4">
                    field(
                        field_label(attrs: attributes! { for="own-shipping" }, "Sending one (" (currency) ")")
                        field_description(attrs: attributes! { id="own-shipping-hint" }, "The shop's: " (&margin.shop_shipping) ".")
                        input(attrs: attributes! {
                            id="own-shipping" name="shipping" type="text" inputmode="decimal" class="w-40"
                            aria-describedby="own-shipping-hint" value=(&margin.own_shipping)
                        })
                    )
                    if margin.shipped_inside {
                        <p class="text-sm text-muted-foreground" data-shipped-inside="">"Its supplier ships it from inside the country it goes to: no border is crossed, and the tax the supplier adds there, which the shop's Costs page says, is counted in its place, whatever the two fields below say. They count again if a later read finds it shipped from abroad."</p>
                    } else if margin.border_free {
                        <p class="text-sm text-muted-foreground" data-border-free="">"Its supplier ships it from inside the country it goes to, or charges the order duty paid: nothing is counted at the border, whatever the two fields below say. They count again if a later read finds otherwise."</p>
                    }
                    field(
                        field_label(attrs: attributes! { for="own-import-share" }, "At the border, in % of what it costs")
                        field_description(attrs: attributes! { id="own-import-share-hint" }, "The shop's: " (&margin.shop_import) ". The customs rate of this kind of goods, where it is not the shop's usual. This field and the next go together: one filled in alone leaves the other at nothing.")
                        input(attrs: attributes! {
                            id="own-import-share" name="import_share" type="text" inputmode="decimal" class="w-40"
                            aria-describedby="own-import-share-hint" value=(&margin.own_import_share)
                        })
                    )
                    field(
                        field_label(attrs: attributes! { for="own-import" }, "At the border (" (currency) ")")
                        field_description(attrs: attributes! { id="own-import-hint" }, "A fixed amount, whatever it is worth. Enter 0 for goods that pay nothing there.")
                        input(attrs: attributes! {
                            id="own-import" name="import" type="text" inputmode="decimal" class="w-40"
                            aria-describedby="own-import-hint" value=(&margin.own_import)
                        })
                    )
                    if margin.supplied {
                        <p class="text-sm text-muted-foreground" data-origin-supplied="">"Where it leaves from is what its supplier's reads say: from outside the EU, unless one found it shipped from inside or charged duty paid. A company registered with the Import One-Stop Shop invoices goods sent from outside the EU to a buyer inside it with the VAT of the buyer's country."</p>
                    } else {
                        <input type="hidden" name="origin_asked" value="1" />
                        <div class="flex flex-col gap-1">
                            <label class="flex items-center gap-2 text-sm">
                                checkbox(attrs: attributes! {
                                    name="outside" value="1" checked=(margin.sent_from_outside)
                                    aria-describedby="own-outside-hint" data-sent-from-outside=""
                                })
                                "The shop sends it from outside the EU"
                            </label>
                            <p class="text-sm text-muted-foreground" id="own-outside-hint">"Tick it for goods that reach a buyer in the EU from a country outside it. A company registered with the Import One-Stop Shop invoices them with the VAT of the buyer's country, or with none in a parcel of them worth more than 150 €, taxed when it is imported. It changes nothing for any other company."</p>
                        </div>
                    }
                    if editable {
                        <div>button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Record these")</div>
                    }
                </fieldset>
            </form>
        )

        section_card(
            title: Some("What a sale leaves"),
            description: Some(margin.read_for),
            attrs: attributes! { data-margins="" },
            if let Some(other) = &margin.other_currency {
                <p class="mb-4 text-sm text-destructive-text" data-margin-other-currency="">
                    "The shop's costs are in " (other) " and this product is priced in " (currency) ": no margin can be told. Change one of them on the "
                    <a class=(LINK) href=(&costs_page)>"Costs"</a> " page."
                </p>
            }
            facts(
                for (term, value) in &margin.shared {
                    fact(term: term, (value))
                }
            )
            <p class="mt-2 text-sm text-muted-foreground">
                "The shop's own costs are set on the " <a class=(LINK) href=(&costs_page)>"Costs"</a> " page."
            </p>
            <form method="get" class="mt-4 flex flex-wrap items-end gap-2" data-what-if="">
                <input type="hidden" name="tab" value=(Tab::Margin.key().unwrap_or_default()) />
                field(
                    field_label(attrs: attributes! { for="what-if" }, "What if it sold at (" (currency) ")")
                    input(attrs: attributes! {
                        id="what-if" name="what_if" type="text" inputmode="decimal" class="w-40" value=(&margin.what_if)
                    })
                )
                button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Work it out")
            </form>
            if !margin.what_if.is_empty() {
                <p class="mt-2 text-sm text-muted-foreground" data-what-if-shown="">"Worked out as if everything below sold at " (&margin.what_if) " " (currency) "."</p>
            }
            table(
                attrs: attributes! { class="mt-4" data-margin-rows="" },
                table_header(
                    table_row(
                        table_head("Sold")
                        table_head(attrs: attributes! { class="text-right" }, "Price")
                        table_head(attrs: attributes! { class="text-right" }, "VAT")
                        table_head(attrs: attributes! { class="text-right" }, "Cost")
                        table_head(attrs: attributes! { class="text-right" }, "Sale costs")
                        table_head(attrs: attributes! { class="text-right" }, "Margin")
                        table_head(attrs: attributes! { class="text-right" }, "Of the price")
                        table_head(attrs: attributes! { class="text-right" }, "Break-even return")
                        table_head("Tier")
                    )
                )
                table_body(
                    for row in &margin.rows {
                        table_row(
                            attrs: attributes! { data-margin-row=(&row.id) data-tier=(row.tier) },
                            table_cell(
                                (&row.label)
                                if !row.on_sale {
                                    <span class="text-muted-foreground">" (off sale)"</span>
                                }
                            )
                            if let Some(sale) = &row.margin {
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_money(sale.price_cents, currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_money(sale.vat_cents, currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_money(sale.cost_cents, currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_money(sale.sale_costs_cents(), currency)))
                                table_cell(attrs: attributes! { class="text-right font-medium tabular-nums" data-margin=(sale.margin_cents()) }, (signed_money(sale.margin_cents(), currency)))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" }, (sale.rate_bps().map(share_label).unwrap_or_default()))
                                table_cell(attrs: attributes! { class="text-right tabular-nums" data-break-even="" },
                                    if let Some(roas) = sale.break_even_roas() {
                                        (roas_label(roas))
                                    } else {
                                        "None: it loses money"
                                    }
                                )
                                table_cell((row.tier))
                            } else {
                                <td class="p-3 text-muted-foreground" colspan="8">
                                    if margin.other_currency.is_some() {
                                        "Not told: another currency than the shop's costs."
                                    } else if row.cost.is_empty() {
                                        "Not told: its cost is not known."
                                    } else {
                                        "Not told: it has no price yet."
                                    }
                                </td>
                            }
                        )
                    }
                )
            )
        )

        if !margin.countries.is_empty() {
            section_card(
                title: Some("What a sale leaves in each country"),
                description: Some("The countries the shop prices apart, and those where a sale costs something else: each thing at its price there, less the VAT of a sale there and what a sale there costs. Amounts are in the product's currency; a price paid in another is read at the European Central Bank's reference rate of the day."),
                attrs: attributes! { data-country-margins="" },
                <p class="text-sm text-muted-foreground">
                    "A country's costs are set on the " <a class=(LINK) href=(&costs_page)>"Costs"</a> " page."
                </p>
                for there in &margin.countries {
                    <div class="mt-6" data-country-margin=(&there.country)>
                        <h3 class="text-sm font-medium">(&there.name)</h3>
                        <p class="mt-1 text-sm text-muted-foreground" data-country-read-with="">(&there.read_with)</p>
                        table(
                            attrs: attributes! { class="mt-2" },
                            table_header(
                                table_row(
                                    table_head("Sold")
                                    table_head(attrs: attributes! { class="text-right" }, "Price there")
                                    table_head(attrs: attributes! { class="text-right" }, "VAT")
                                    table_head(attrs: attributes! { class="text-right" }, "Cost")
                                    table_head(attrs: attributes! { class="text-right" }, "Sale costs")
                                    table_head(attrs: attributes! { class="text-right" }, "Margin")
                                    table_head(attrs: attributes! { class="text-right" }, "Of the price")
                                    table_head(attrs: attributes! { class="text-right" }, "Break-even return")
                                    table_head("Tier")
                                )
                            )
                            table_body(
                                for row in &there.rows {
                                    table_row(
                                        attrs: attributes! { data-country-margin-row=(&row.id) data-tier=(row.tier) },
                                        table_cell((&row.label))
                                        if let Some(sale) = &row.margin {
                                            table_cell(attrs: attributes! { class="text-right tabular-nums" data-price-there="" }, (row.price.as_deref().unwrap_or_default()))
                                            table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_money(sale.vat_cents, currency)))
                                            table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_money(sale.cost_cents, currency)))
                                            table_cell(attrs: attributes! { class="text-right tabular-nums" }, (format_money(sale.sale_costs_cents(), currency)))
                                            table_cell(attrs: attributes! { class="text-right font-medium tabular-nums" data-margin=(sale.margin_cents()) }, (signed_money(sale.margin_cents(), currency)))
                                            table_cell(attrs: attributes! { class="text-right tabular-nums" }, (sale.rate_bps().map(share_label).unwrap_or_default()))
                                            table_cell(attrs: attributes! { class="text-right tabular-nums" data-break-even="" },
                                                if let Some(roas) = sale.break_even_roas() {
                                                    (roas_label(roas))
                                                } else {
                                                    "None: it loses money"
                                                }
                                            )
                                            table_cell((row.tier))
                                        } else {
                                            <td class="p-3 text-muted-foreground" colspan="8">
                                                if row.price.is_none() {
                                                    "Not told: it has no price there yet."
                                                } else if there.no_rate {
                                                    "Not told: no rate for its currency today."
                                                } else if margin.other_currency.is_some() {
                                                    "Not told: another currency than the shop's costs."
                                                } else {
                                                    "Not told: its cost is not known."
                                                }
                                            </td>
                                        }
                                    )
                                }
                            )
                        )
                    </div>
                }
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_read_as_a_merchant_writes_them() {
        assert_eq!(signed_money(-320, "EUR"), "-3.20 €");
        assert_eq!(signed_money(2385, "EUR"), "23.85 €");
        assert_eq!(share_label(3_975), "39.7 %");
        assert_eq!(share_label(-250), "-2.5 %");
        assert_eq!(share_label(0), "0.0 %");
        assert_eq!(roas_label(252), "2.52");
        assert_eq!(roas_label(1_000), "10.00");
        assert_eq!(rate_label(1_153_349), "1.1533");
        assert_eq!(rate_label(1_153_350), "1.1534");
        assert_eq!(rate_label(999_960), "1.0000");
    }
}
