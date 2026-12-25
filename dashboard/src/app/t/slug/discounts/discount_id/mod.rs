//! `/t/{slug}/discounts/{discount_id}`: one discount, read from its own
//! stream (so an edit shows at once), with the forms that change it.

pub mod amount;
pub mod archive;
pub mod deactivate;
pub mod reactivate;

use timada_core::money::{format_amount, format_money};
use timada_discounts::{DiscountState, DiscountStatus, unix_now};
use timada_tenancy::{PERMISSION_DISCOUNTS_MANAGE, PERMISSION_DISCOUNTS_READ};
use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{SeeOther, not_found, see_other},
        href, module_param, page, query_params,
    },
    view::{View, attributes, view},
};

use super::{describe_limits, describe_window, discounts, discounts_url, error_code};
use crate::app::auth::Flash;
use crate::app::t::slug::{TenantAccess, TenantNav, require_tenant, slug};
use crate::auth::user_labels;
use crate::components::button::{ButtonSize, ButtonVariant, button, button_variants};
use crate::components::input::input;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::ui::{
    Shell, Tone, document, fact, facts, format_time, notice, page_header, section_card,
    status_badge,
};

module_param!(pub discount_id);

#[topcoat::router::query_params(error = bad_request)]
struct DiscountQuery {
    error: Option<String>,
    message: Option<String>,
}

pub fn discount_url(
    cx: &Cx,
    slug: &str,
    discount_id: &str,
    error: Option<&str>,
    message: Option<&str>,
) -> String {
    href!(
        index,
        slug: slug.to_owned(),
        discount_id: discount_id.to_owned()
    )
    .query(Flash { error, message })
    .resolve(cx)
}

/// The discount named in the URL, or 404.
async fn require_discount(cx: &Cx, access: &TenantAccess) -> Result<DiscountState> {
    let id = discount_id(cx);
    discounts(access)?
        .load_discount(id)
        .await
        .map_err(topcoat::Error::from_anyhow)?
        .ok_or_else(|| not_found().into())
}

/// What every action on a discount shares: the member may manage discounts,
/// and the outcome goes back to the discount page (to the list once it is
/// archived, since an archived discount has nothing left to show).
async fn act<F>(cx: &Cx, message: &'static str, run: F) -> Result<SeeOther>
where
    F: AsyncFnOnce(
        &timada_discounts::Command<crate::cluster::Executor>,
        &str,
        &str,
    ) -> std::result::Result<(), timada_discounts::DiscountError>,
{
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_DISCOUNTS_MANAGE)
        .await?;
    let discount_id = discount_id(cx).to_owned();
    let slug = access.tenant.slug.clone();
    let gateway = discounts(&access)?;
    match run(&gateway, &access.user_id, &discount_id).await {
        Ok(()) => Ok(see_other(discount_url(
            cx,
            &slug,
            &discount_id,
            None,
            Some(message),
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(discount_url(
            cx,
            &slug,
            &discount_id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(topcoat::Error::from_anyhow(err.into())),
    }
}

/// What a fixed amount is worth in one other currency, as its row shows.
#[derive(Debug, PartialEq, Eq)]
struct OtherAmount {
    currency: String,
    /// What shoppers who pay in it get off; `None` while it is worked out,
    /// or where no rate is published and nobody typed one.
    worth: Option<String>,
    /// Where the amount comes from, in words.
    set: String,
    /// The amount typed, to fill its field again.
    typed: String,
}

/// The rows of a fixed-amount discount: the currencies of the shop's
/// markets, then those an amount is held for without a market left, its own
/// currency aside. Empty for a percentage.
fn other_amounts(discount: &DiscountState, market_currencies: &[String]) -> Vec<OtherAmount> {
    let Some(own) = discount.currency() else {
        return Vec::new();
    };
    let mut currencies: Vec<&str> = Vec::new();
    let held = discount.amounts.iter().map(|held| held.currency.as_str());
    for currency in market_currencies.iter().map(String::as_str).chain(held) {
        if currency != own && !currencies.contains(&currency) {
            currencies.push(currency);
        }
    }
    currencies
        .into_iter()
        .map(|currency| {
            let held = discount.amount_in(currency);
            let worked = held.and_then(|held| held.worked.as_ref());
            let by_hand = held.and_then(|held| held.by_hand);
            OtherAmount {
                currency: currency.to_owned(),
                worth: held
                    .and_then(|held| held.cents())
                    .map(|cents| format_money(cents, currency)),
                set: match (by_hand, worked) {
                    (Some(_), _) => "By hand".to_owned(),
                    (None, Some(worked)) => {
                        format!("Worked out at the rate of {}", worked.rate_day)
                    }
                    (None, None) => "Not yet".to_owned(),
                },
                typed: by_hand.map(format_amount).unwrap_or_default(),
            }
        })
        .collect()
}

/// Where a discount stands, in words.
fn describe_status(discount: &DiscountState, now: u64) -> &'static str {
    match discount.status {
        DiscountStatus::Archived => "Archived",
        DiscountStatus::Inactive => "Deactivated",
        DiscountStatus::Active if discount.starts_at.is_some_and(|start| now < start) => {
            "Not started yet"
        }
        DiscountStatus::Active if discount.ends_at.is_some_and(|end| end <= now) => "Over",
        DiscountStatus::Active => "Active",
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_DISCOUNTS_READ)
        .await?;
    let can_manage = access.can(cx, PERMISSION_DISCOUNTS_MANAGE).await?;
    let query = query_params::<DiscountQuery>(cx)?;
    let nav = TenantNav::of(cx, &access).await?;
    let discount = require_discount(cx, &access).await?;
    let now = unix_now();
    // How much of the cap is gone: the uses orders spent, and the ones
    // checkouts hold while their shoppers pay.
    let usage = match discount.max_uses {
        Some(_) => discounts(&access)?
            .load_usage(&discount.id)
            .await
            .map_err(topcoat::Error::from_anyhow)?
            .map(|usage| {
                let spent = usage.consumed_count as usize;
                (spent, usage.taken_at(now) - spent)
            }),
        None => None,
    };
    // The currencies the shop sells in besides the discount's own.
    let market_currencies: Vec<String> = match discount.currency() {
        Some(_) => timada_catalog::Command::new(access.executor()?.clone(), access.tenant_id())
            .load_markets()
            .await
            .map_err(topcoat::Error::from_anyhow)?
            .into_iter()
            .map(|market| market.currency)
            .collect(),
        None => Vec::new(),
    };
    let others = other_amounts(&discount, &market_currencies);
    let labels = user_labels(cx, std::slice::from_ref(&discount.created_by)).await?;
    let created_by = labels
        .get(&discount.created_by)
        .cloned()
        .unwrap_or_else(|| discount.created_by.clone());
    let TenantAccess { tenant, .. } = access;
    let slug = tenant.slug.clone();
    let id = discount.id.clone();
    let title = format!("{} · Discounts · {}", discount.code, tenant.name);
    let status = describe_status(&discount, now);
    let window = describe_window(discount.starts_at, discount.ends_at);
    let limits = describe_limits(discount.max_uses, discount.once_per_email);
    let value = discount.value.to_string();
    let editable = can_manage && !discount.is_archived();
    let (spent, held) = usage.unwrap_or_default();
    let back = discounts_url(cx, &slug, None, None);

    Ok(view! {
        document(
            title: &title,
            shell: Shell::tenant(&tenant, &nav, "discounts"),
            page_header(
                title: &discount.code,
                subtitle: Some("One discount code, read from its own record."),
                h1_attrs: attributes! { data-discount-code="" },
                <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href=(back)>"All discounts"</a>
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            section_card(
                facts(
                    fact(
                        term: "Status",
                        attrs: attributes! { data-discount-status=(discount.status.as_str()) },
                        status_badge(tone: status_tone(&discount, status), (status))
                    )
                    fact(term: "Takes off", attrs: attributes! { data-discount-value="" }, (value) " of the items")
                    fact(term: "When", (window))
                    fact(term: "Limits", (limits))
                    if let Some(max) = discount.max_uses {
                        fact(
                            term: "Used",
                            attrs: attributes! { data-discount-used=(spent) },
                            (spent) " of " (max)
                            if held > 0 {
                                <span class="text-muted-foreground">" (" (held) " held by checkouts being paid)"</span>
                            }
                        )
                    }
                    fact(term: "Created", (format_time(discount.created_at)) " by " (created_by))
                )
            )

            if !others.is_empty() {
                section_card(
                    title: Some("In other currencies"),
                    description: Some("What the code takes off a cart paid in another currency the shop sells in. An amount left empty is worked out from the discount's own at the day's rate, to a whole number, once, and kept: it does not follow the rate. A currency without an amount refuses the code."),
                    attrs: attributes! { data-discount-amounts="" },
                    table(
                        table_header(
                            table_row(
                                table_head("Currency")
                                table_head(attrs: attributes! { class="text-right" }, "Takes off")
                                table_head("Set")
                                if editable {
                                    table_head("Typed amount")
                                }
                            )
                        )
                        table_body(
                            for other in &others {
                                table_row(
                                    attrs: attributes! { data-discount-amount=(&other.currency) },
                                    table_cell((&other.currency))
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" data-discount-worth="" },
                                        if let Some(worth) = &other.worth {
                                            (worth)
                                        } else {
                                            <span class="text-muted-foreground">"No amount"</span>
                                        }
                                    )
                                    table_cell(attrs: attributes! { data-discount-set="" }, (&other.set))
                                    if editable {
                                        table_cell(
                                            <form method="post" action=(href!(amount::amount, slug: slug.clone(), discount_id: id.clone())) class="flex items-center gap-2">
                                                <input type="hidden" name="currency" value=(&other.currency) />
                                                input(attrs: attributes! {
                                                    name="amount" type="text" inputmode="decimal" class="w-32"
                                                    aria-label=(format!("Amount off in {}", other.currency)) value=(&other.typed)
                                                })
                                                button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Save " (&other.currency))
                                            </form>
                                        )
                                    }
                                )
                            }
                        )
                    )
                )
            }

            if editable {
                section_card(
                    title: Some("Actions"),
                    description: Some("Archiving frees the code for a new discount. A checkout already being paid keeps the discount it was shown."),
                    <div class="flex flex-wrap gap-3">
                        if discount.status == DiscountStatus::Active {
                            <form method="post" action=(href!(deactivate::deactivate, slug: slug.clone(), discount_id: id.clone()))>
                                button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Deactivate")
                            </form>
                        } else {
                            <form method="post" action=(href!(reactivate::reactivate, slug: slug.clone(), discount_id: id.clone()))>
                                button(variant: ButtonVariant::Outline, attrs: attributes! { type="submit" }, "Reactivate")
                            </form>
                        }
                        <form method="post" action=(href!(archive::archive, slug: slug.clone(), discount_id: id.clone()))>
                            button(variant: ButtonVariant::Destructive, attrs: attributes! { type="submit" }, "Archive")
                        </form>
                    </div>
                )
            }
        )
    })
}

/// The colour of where a discount stands.
fn status_tone(discount: &DiscountState, status: &str) -> Tone {
    match discount.status {
        DiscountStatus::Archived => Tone::Neutral,
        DiscountStatus::Inactive => Tone::Warning,
        DiscountStatus::Active if status == "Active" => Tone::Success,
        DiscountStatus::Active => Tone::Info,
    }
}

#[cfg(test)]
mod tests {
    use timada_discounts::{AmountIn, DiscountValue, WorkedAmount};

    use super::*;

    fn five_euros() -> DiscountState {
        DiscountState {
            value: DiscountValue::Amount {
                cents: 500,
                currency: "EUR".to_owned(),
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_fixed_amount_lists_the_currencies_sold_in_and_those_held() {
        let mut discount = five_euros();
        discount.amounts = vec![
            AmountIn {
                currency: "USD".to_owned(),
                worked: None,
                by_hand: Some(650),
            },
            AmountIn {
                currency: "GBP".to_owned(),
                worked: Some(WorkedAmount {
                    currency: "GBP".to_owned(),
                    amount_cents: 400,
                    rate_micros: 867_100,
                    rate_day: "2026-06-15".to_owned(),
                }),
                by_hand: None,
            },
        ];
        let markets = ["GBP", "EUR", "SEK", "GBP"].map(str::to_owned);
        let rows = other_amounts(&discount, &markets);
        let shown: Vec<(&str, Option<&str>, &str, &str)> = rows
            .iter()
            .map(|row| {
                (
                    row.currency.as_str(),
                    row.worth.as_deref(),
                    row.set.as_str(),
                    row.typed.as_str(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            vec![
                (
                    "GBP",
                    Some("4.00 £"),
                    "Worked out at the rate of 2026-06-15",
                    ""
                ),
                ("SEK", None, "Not yet", ""),
                ("USD", Some("6.50 $"), "By hand", "6.50"),
            ]
        );
    }

    #[test]
    fn a_percentage_has_no_other_amounts() {
        let discount = DiscountState {
            value: DiscountValue::Percent(1000),
            ..Default::default()
        };
        assert!(other_amounts(&discount, &["GBP".to_owned()]).is_empty());
    }
}
