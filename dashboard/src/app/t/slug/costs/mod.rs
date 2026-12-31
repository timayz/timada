//! `/t/{slug}/costs`: what a sale costs the shop beyond the goods, and how
//! its margins are graded, for members with `products:read`; those with
//! `products:manage` change them. Read from the tenant's own stream, so a
//! change shows at once. What each product costs is said on its own page,
//! where its margin is worked out from both. A country where a sale costs
//! something else says so here too (#970): `?country=GB` opens its form on
//! what it said.

pub mod country;
pub mod set;
pub mod tiers;

use timada_catalog::{
    CURRENCIES, CountryCosts, FEED_LABELS, ShopCosts, format_money, parse_amount,
};
use timada_tenancy::{PERMISSION_PRODUCTS_MANAGE, PERMISSION_PRODUCTS_READ};
use topcoat::{
    Result,
    context::Cx,
    router::{href, page, query_params},
    view::{View, attributes, view},
};

use super::products::catalog;
use super::{TenantAccess, TenantNav, require_tenant, slug};
use crate::app::auth::Flash;
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::field::{field, field_description, field_label};
use crate::components::input::input;
use crate::components::select::select;
use crate::ui::{LINK, Shell, document, notice, page_header, section_card};

#[topcoat::router::query_params(error = bad_request)]
struct CostsQuery {
    error: Option<String>,
    message: Option<String>,
    /// The country whose costs the form opens on.
    country: Option<String>,
}

/// A country's costs as its line says them: what differs from the shop's
/// usual, in words.
struct CountryLine {
    code: String,
    name: String,
    says: Vec<String>,
}

impl CountryLine {
    fn of(code: &str, there: &CountryCosts, shop: &ShopCosts) -> Self {
        let money = |cents: u64| format_money(cents, &shop.currency);
        let percent = |bps: u32| timada_core::format_amount(u64::from(bps));
        let mut says = Vec::new();
        if let Some(cents) = there.shipping_cents {
            says.push(format!("sending a parcel {}", money(cents)));
        }
        if there.import_cents.is_some() || there.import_bps.is_some() {
            let border = shop.in_country(there).border();
            says.push(match (border.bps, border.cents) {
                (0, 0) => "nothing at the border".to_owned(),
                (0, cents) => format!("{} at the border", money(cents)),
                (bps, 0) => format!("{} % of the goods at the border", percent(bps)),
                (bps, cents) => format!(
                    "{} % of the goods and {} at the border",
                    percent(bps),
                    money(cents)
                ),
            });
        }
        if there.payment_fee_bps.is_some() || there.payment_fee_cents.is_some() {
            let costs = shop.in_country(there);
            says.push(format!(
                "payment fee {} % and {}",
                percent(costs.payment_fee_bps),
                money(costs.payment_fee_cents)
            ));
        }
        if there.conversion_bps > 0 {
            says.push(format!(
                "{} % to turn the payment into {}",
                percent(there.conversion_bps),
                shop.currency
            ));
        }
        Self {
            code: code.to_owned(),
            name: timada_core::languages::country_name(code).to_owned(),
            says,
        }
    }
}

/// The page, with a flash error code or message.
pub fn costs_url(cx: &Cx, slug: &str, error: Option<&str>, message: Option<&str>) -> String {
    href!(index, slug: slug.to_owned())
        .query(Flash { error, message })
        .resolve(cx)
}

/// What opens the page on a country's costs.
#[derive(serde::Serialize)]
struct OpenCountry<'a> {
    country: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
}

/// The page with its form open on what `country` said, and a word above.
pub fn country_costs_url(cx: &Cx, slug: &str, country: &str, message: &str) -> String {
    href!(index, slug: slug.to_owned())
        .query(OpenCountry {
            country,
            message: Some(message),
        })
        .resolve(cx)
}

/// A share typed as a percentage (`1.5`), in basis points; `None` for
/// what is not a number with at most two decimals.
pub fn parse_percent(text: &str) -> Option<u32> {
    parse_amount(text)
        .ok()
        .and_then(|bps| u32::try_from(bps).ok())
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PRODUCTS_READ)
        .await?;
    let can_manage = access.can(cx, PERMISSION_PRODUCTS_MANAGE).await?;
    let query = query_params::<CostsQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let state = catalog(&access)?
        .load_sale_costs()
        .await
        .map_err(topcoat::Error::from_anyhow)?;
    let tiers = state.tiers();
    let said = state.costs.is_some();
    let lines: Vec<CountryLine> = state
        .costs
        .iter()
        .flat_map(|shop| {
            state
                .countries
                .iter()
                .map(|(code, there)| CountryLine::of(code, there, shop))
        })
        .collect();
    // The country the form opens on, and what it said.
    let opened = query
        .country
        .as_deref()
        .map(|country| country.trim().to_ascii_uppercase())
        .filter(|country| country.len() == 2);
    let there = opened
        .as_deref()
        .and_then(|country| state.countries.get(country))
        .copied()
        .unwrap_or_default();
    let typed = |cents: Option<u64>| cents.map(timada_core::format_amount).unwrap_or_default();
    let typed_share = |bps: Option<u32>| typed(bps.map(u64::from));
    let there_shipping = typed(there.shipping_cents);
    let there_import = typed(there.import_cents);
    let there_import_share = typed_share(there.import_bps);
    let there_fee_percent = typed_share(there.payment_fee_bps);
    let there_fee_fixed = typed(there.payment_fee_cents);
    let there_conversion = typed_share(Some(there.conversion_bps).filter(|bps| *bps > 0));
    let countries = timada_core::languages::countries();
    let costs = state.costs.unwrap_or_default();
    let amount = timada_core::format_amount;
    let currency = if costs.currency.is_empty() {
        CURRENCIES[0].to_owned()
    } else {
        costs.currency.clone()
    };
    let shipping = amount(costs.shipping_cents);
    let import = amount(costs.import_cents);
    let import_share = amount(u64::from(costs.import_bps));
    let supplier_tax = amount(u64::from(costs.supplier_tax_bps));
    let fixed = amount(costs.fixed_cents);
    let fee_percent = amount(u64::from(costs.payment_fee_bps));
    let fee_fixed = amount(costs.payment_fee_cents);
    let medium_from = amount(u64::from(tiers.medium_from_bps));
    let high_from = amount(u64::from(tiers.high_from_bps));
    let feed_label = tiers.feed_label.map(usize::from);
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let title = format!("Costs · {}", tenant.name);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "costs"),
            page_header(
                title: "Costs",
                subtitle: Some("What a sale costs the shop beyond the goods. With what each product costs, said on its own page, it tells what a sale leaves: the margin of every product, and the profit of every order from now on."),
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                title: Some("What a sale costs"),
                description: Some("Counted for every sale in this currency. A product that is sent or imported another way says so on its own page."),
                <form method="post" action=(href!(set::set, slug: slug.clone())) data-sale-costs="">
                    <fieldset disabled=(!can_manage) class="flex max-w-xl flex-col gap-4">
                        field(
                            field_label(attrs: attributes! { for="costs-currency" }, "Currency")
                            select(
                                attrs: attributes! { id="costs-currency" name="currency" class="w-32" },
                                for code in CURRENCIES {
                                    <option value=(*code) selected=(*code == currency)>(*code)</option>
                                }
                            )
                        )
                        field(
                            field_label(attrs: attributes! { for="costs-shipping" }, "Sending a parcel")
                            field_description(attrs: attributes! { id="costs-shipping-hint" }, "What the carrier or the supplier charges the shop, whatever the shopper pays for delivery.")
                            input(attrs: attributes! {
                                id="costs-shipping" name="shipping" type="text" inputmode="decimal" class="w-40"
                                aria-describedby="costs-shipping-hint" value=(&shipping)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="costs-import-share" }, "At the border, in % of what the goods cost")
                            field_description(attrs: attributes! { id="costs-import-share-hint" }, "Where the border takes a share of the goods' value, as the United States do on every parcel from abroad, whatever it is worth: the customs rate of what the shop mostly sells. It hangs on the kind of goods and where they are made, and changes often: a customs broker or the country's tariff schedule tells it. A product that pays another rate says so on its own page. Leave 0 where the border charges a fixed amount (the EU), or nothing.")
                            input(attrs: attributes! {
                                id="costs-import-share" name="import_share" type="text" inputmode="decimal" class="w-40"
                                aria-describedby="costs-import-share-hint" value=(&import_share)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="costs-import" }, "At the border, for each kind of item")
                            field_description(attrs: attributes! { id="costs-import-hint" }, "A fixed amount, whatever the goods are worth. Goods shipped from outside the EU to a private buyer pay a customs duty of 3.00 € for each kind of item in a parcel worth up to 150 € (since July 2026) and a processing fee of 2.00 € (since November 2026): 5.00 € where the supplier passes both on. Elsewhere, the fee a carrier or a broker charges to clear a parcel. Leave 0 for goods that are in the country already.")
                            input(attrs: attributes! {
                                id="costs-import" name="import" type="text" inputmode="decimal" class="w-40"
                                aria-describedby="costs-import-hint" value=(&import)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="costs-supplier-tax" }, "Supplier's tax on goods already in the country, in % of what they cost")
                            field_description(attrs: attributes! { id="costs-supplier-tax-hint" }, "For a shop that buys for a country outside the EU. Goods a supplier ships from a warehouse inside that country cross no border, but the supplier adds the country's tax to the order, which the price it shows does not hold: AliExpress adds the sales tax to an order sent from inside the United States, about 8 % seen in December 2026. The real rate follows where the buyer is; give a usual one. It counts in place of the border for those goods, and a price rule prices from it. Leave 0 inside the EU, where the price shown holds the VAT.")
                            input(attrs: attributes! {
                                id="costs-supplier-tax" name="supplier_tax" type="text" inputmode="decimal" class="w-40"
                                aria-describedby="costs-supplier-tax-hint" value=(&supplier_tax)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="costs-fixed" }, "Fixed costs, for each sale")
                            field_description(attrs: attributes! { id="costs-fixed-hint" }, "The share of what the shop pays whatever it sells (subscriptions, accounting, packaging): a month of them over a month's orders.")
                            input(attrs: attributes! {
                                id="costs-fixed" name="fixed" type="text" inputmode="decimal" class="w-40"
                                aria-describedby="costs-fixed-hint" value=(&fixed)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="costs-fee-percent" }, "Payment fee, in % of the amount paid")
                            input(attrs: attributes! {
                                id="costs-fee-percent" name="fee_percent" type="text" inputmode="decimal" class="w-40"
                                value=(&fee_percent)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="costs-fee-fixed" }, "Payment fee, for each payment")
                            input(attrs: attributes! {
                                id="costs-fee-fixed" name="fee_fixed" type="text" inputmode="decimal" class="w-40"
                                value=(&fee_fixed)
                            })
                        )
                        if can_manage {
                            <div>button(attrs: attributes! { type="submit" }, "Save costs")</div>
                        }
                    </fieldset>
                </form>
            )

            section_card(
                title: Some("What a sale costs in a country"),
                description: Some("Only where a country differs from the above: a card from abroad costs more to take, a parcel costs more or less to send there, the border there charges its own way, a payment in another currency costs something to turn into the shop's. A field left empty counts the shop's usual. The margins of that country, the tiers of its feed and the profit of an order delivered there are worked out from it. A country recorded here is also one every product imported from AliExpress is read for, as delivered there, to know what its supplier asks for it there: two more calls a product at each read, out of the day's calls to AliExpress."),
                attrs: attributes! { data-country-costs="" },
                if !said {
                    <p class="text-sm text-muted-foreground" data-country-costs-wait="">"Save what a sale costs the shop first: a country's costs are read against them."</p>
                } else {
                    if !lines.is_empty() {
                        <ul class="mb-6 flex max-w-2xl flex-col gap-3" data-country-lines="">
                            for line in &lines {
                                <li class="flex flex-wrap items-center justify-between gap-2 text-sm" data-country-line=(&line.code)>
                                    <span>
                                        <span class="font-medium">(&line.name)</span>
                                        ": " (line.says.join(", ")) "."
                                    </span>
                                    <span class="flex items-center gap-3">
                                        <a class=(LINK) href=(href!(index, slug: slug.clone()).query(OpenCountry { country: &line.code, message: None }).resolve(cx))>
                                            "Change" <span class="sr-only">" the costs of " (&line.name)</span>
                                        </a>
                                        if can_manage {
                                            <form method="post" action=(href!(country::country, slug: slug.clone()))>
                                                <input type="hidden" name="country" value=(&line.code) />
                                                button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" },
                                                    "Back to the shop's usual" <span class="sr-only">" in " (&line.name)</span>
                                                )
                                            </form>
                                        }
                                    </span>
                                </li>
                            }
                        </ul>
                    }
                    <form method="post" action=(href!(country::country, slug: slug.clone())) data-country-costs-form="">
                        <fieldset disabled=(!can_manage) class="flex max-w-xl flex-col gap-4">
                            if let Some(opened) = &opened {
                                <input type="hidden" name="opened" value=(opened) />
                            }
                            field(
                                field_label(attrs: attributes! { for="there-country" }, "Country")
                                select(
                                    attrs: attributes! { id="there-country" name="country" class="w-64" required="" },
                                    <option value="" selected=(opened.is_none())>"Choose a country"</option>
                                    for (code, name) in &countries {
                                        <option value=(*code) selected=(opened.as_deref() == Some(*code))>(*name)</option>
                                    }
                                )
                            )
                            field(
                                field_label(attrs: attributes! { for="there-shipping" }, "A parcel sent there (" (&currency) ")")
                                field_description(attrs: attributes! { id="there-shipping-hint" }, "The shop's: " (&shipping) ".")
                                input(attrs: attributes! {
                                    id="there-shipping" name="shipping" type="text" inputmode="decimal" class="w-40"
                                    aria-describedby="there-shipping-hint" value=(&there_shipping)
                                })
                            )
                            field(
                                field_label(attrs: attributes! { for="there-import-share" }, "At the border there, in % of what the goods cost")
                                field_description(attrs: attributes! { id="there-import-share-hint" }, "The shop's: " (&import_share) " %. This field and the next go together: one filled in alone leaves the other at nothing.")
                                input(attrs: attributes! {
                                    id="there-import-share" name="import_share" type="text" inputmode="decimal" class="w-40"
                                    aria-describedby="there-import-share-hint" value=(&there_import_share)
                                })
                            )
                            field(
                                field_label(attrs: attributes! { for="there-import" }, "At the border there, for each kind of item (" (&currency) ")")
                                field_description(attrs: attributes! { id="there-import-hint" }, "The shop's: " (&import) ". Enter 0 where the border charges nothing for each parcel, as the United Kingdom does under 135 £.")
                                input(attrs: attributes! {
                                    id="there-import" name="import" type="text" inputmode="decimal" class="w-40"
                                    aria-describedby="there-import-hint" value=(&there_import)
                                })
                            )
                            field(
                                field_label(attrs: attributes! { for="there-fee-percent" }, "Payment fee there, in % of the amount paid")
                                field_description(attrs: attributes! { id="there-fee-percent-hint" }, "The shop's: " (&fee_percent) " %. A card issued in another country than the shop's costs more to take.")
                                input(attrs: attributes! {
                                    id="there-fee-percent" name="fee_percent" type="text" inputmode="decimal" class="w-40"
                                    aria-describedby="there-fee-percent-hint" value=(&there_fee_percent)
                                })
                            )
                            field(
                                field_label(attrs: attributes! { for="there-fee-fixed" }, "Payment fee there, for each payment (" (&currency) ")")
                                field_description(attrs: attributes! { id="there-fee-fixed-hint" }, "The shop's: " (&fee_fixed) ".")
                                input(attrs: attributes! {
                                    id="there-fee-fixed" name="fee_fixed" type="text" inputmode="decimal" class="w-40"
                                    aria-describedby="there-fee-fixed-hint" value=(&there_fee_fixed)
                                })
                            )
                            field(
                                field_label(attrs: attributes! { for="there-conversion" }, "Turning the payment into " (&currency) ", in % of the amount paid")
                                field_description(attrs: attributes! { id="there-conversion-hint" }, "What the payment provider keeps to turn what a shopper there pays into the shop's currency. Leave it empty where the country pays in " (&currency) ".")
                                input(attrs: attributes! {
                                    id="there-conversion" name="conversion" type="text" inputmode="decimal" class="w-40"
                                    aria-describedby="there-conversion-hint" value=(&there_conversion)
                                })
                            )
                            if can_manage {
                                <div>button(attrs: attributes! { type="submit" }, "Record this country")</div>
                            }
                        </fieldset>
                    </form>
                }
            )

            section_card(
                title: Some("Margin tiers"),
                description: Some("A product's margin is graded by the share of its price a sale leaves: loss when it leaves nothing, then low, medium and high. One of the shopping feed's labels can say the tier, so ad campaigns bid by it."),
                <form method="post" action=(href!(tiers::tiers, slug: slug.clone())) data-margin-tiers="">
                    <fieldset disabled=(!can_manage) class="flex max-w-xl flex-col gap-4">
                        field(
                            field_label(attrs: attributes! { for="tiers-medium" }, "Medium from, in % of the price")
                            input(attrs: attributes! {
                                id="tiers-medium" name="medium_from" type="text" inputmode="decimal" class="w-40"
                                value=(&medium_from)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="tiers-high" }, "High from, in % of the price")
                            input(attrs: attributes! {
                                id="tiers-high" name="high_from" type="text" inputmode="decimal" class="w-40"
                                value=(&high_from)
                            })
                        )
                        field(
                            field_label(attrs: attributes! { for="tiers-label" }, "Feed label that says the tier")
                            field_description(attrs: attributes! { id="tiers-label-hint" },
                                "The feed then writes loss, low, medium or high there for every item whose cost is known, in place of what the product's own "
                                <a class=(LINK) href=(href!(super::feed::index, slug: slug.clone()))>"Shopping feed"</a>
                                " tab says for that label."
                            )
                            select(
                                attrs: attributes! { id="tiers-label" name="feed_label" class="w-40" aria-describedby="tiers-label-hint" },
                                <option value="" selected=(feed_label.is_none())>"None"</option>
                                for n in 0..FEED_LABELS {
                                    <option value=(n) selected=(feed_label == Some(n))>"Label " (n)</option>
                                }
                            )
                        )
                        if can_manage {
                            <div>button(attrs: attributes! { type="submit" }, "Save tiers")</div>
                        }
                    </fieldset>
                </form>
            )
        )
    })
}
