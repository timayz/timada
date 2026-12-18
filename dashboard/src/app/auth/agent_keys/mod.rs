//! `/auth/agent-keys`: the keys the signed-in user gave to agents, for the
//! dashboard's MCP server. A key is made for the shops and the permissions
//! the user ticks, never more than they hold; its token is shown once. The
//! page lists each key with what it covers, when it was last used and what
//! it last asked for, changes what one covers (its token stays) and
//! withdraws one. 404 while the server is off.

pub mod change;
pub mod mint;
pub mod withdraw;

use std::collections::{BTreeMap, HashMap, HashSet};

use timada_tenancy::{PERMISSIONS, tenants_of_user};
use topcoat::{
    Result,
    context::{Cx, context},
    icon::icon,
    router::{error::not_found, href, page, query_params},
    view::{View, attributes, view},
};

use crate::app::auth::Flash;
use crate::app::tenants::tenancy;
use crate::auth::cookies::{ApiKeyReveal, agent_key_reveal, is_fresh};
use crate::auth::{now, require_user};
use crate::components::alert::{AlertVariant, alert, alert_description};
use crate::components::button::{ButtonSize, ButtonVariant, button};
use crate::components::checkbox::checkbox;
use crate::components::field::{field, field_label};
use crate::components::input::input;
use crate::components::label::label;
use crate::config::Config;
use crate::db::Db;
use crate::ui::{
    Shell, describe_permission, document, format_time, icons, notice, page_header, section_card,
};

/// How many of a key's last calls the page lists.
const CALLS_LISTED: usize = 20;

#[topcoat::router::query_params(error = bad_request)]
struct KeysQuery {
    error: Option<String>,
    message: Option<String>,
}

/// The page, with a flash error code or message.
pub fn agent_keys_url(cx: &Cx, error: Option<&str>, message: Option<&str>) -> String {
    href!(index).query(Flash { error, message }).resolve(cx)
}

/// What the checkbox of a permission in a shop is named: the shop's id and
/// the permission follow.
pub const GRANT_PREFIX: &str = "grant:";

/// What the box that lets a key spend is named.
pub const SPENDS: &str = "spends";

/// The shops a form ticked, each with its permissions: one
/// `grant:{shop}:{permission}` field a ticked box.
fn grants_of(form: &HashMap<String, String>) -> Vec<(String, Vec<String>)> {
    let mut shops: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in form.keys() {
        if let Some((shop, permission)) = name
            .strip_prefix(GRANT_PREFIX)
            .and_then(|grant| grant.split_once(':'))
        {
            shops
                .entry(shop.to_owned())
                .or_default()
                .push(permission.to_owned());
        }
    }
    shops.into_iter().collect()
}

/// The token just made, read once: the cookie is removed whether or not
/// it is still fresh.
fn take_reveal(cx: &Cx) -> Option<ApiKeyReveal> {
    let store = agent_key_reveal(cx).parse().ok().flatten()?;
    let reveal = store.get();
    store.remove();
    is_fresh(reveal.issued_at, now()).then_some(reveal)
}

/// A shop the user may cover with a key, with what they hold there.
struct Shop {
    id: String,
    name: String,
    permissions: Vec<&'static str>,
}

/// A call of a key's log.
struct Call {
    tool: String,
    shop: String,
    ok: bool,
    /// What it cost, as `$0.13`; empty for a call that spent nothing.
    cost: String,
    at: u64,
}

/// A key as the page shows it.
struct Key {
    id: String,
    label: String,
    hint: String,
    /// Each shop it covers, by name, with its permissions there.
    covers: Vec<(String, String)>,
    minted_at: u64,
    /// When what it covers was last changed.
    changed_at: Option<u64>,
    withdrawn_at: Option<u64>,
    /// What it holds, as `{shop}:{permission}`: the boxes its form shows
    /// ticked.
    holds: HashSet<String>,
    /// What it covers that its user can no longer give, as `Shop:
    /// permission`: a change leaves these out.
    lost: Vec<String>,
    /// Whether it may ask for what costs money.
    spends: bool,
    /// The last day it was used on, and how many calls it made then.
    last_day: Option<(String, u32)>,
    /// What its calls of that day cost, as `$0.13`; empty for nothing.
    spent: String,
    calls: Vec<Call>,
}

/// What a call cost, for the page: nothing said of a call that was free.
fn cost_of(usd_micros: u64) -> String {
    match usd_micros {
        0 => String::new(),
        cost => crate::research::format_usd(cost),
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    if !context::<Config>(cx).mcp.enabled {
        return Err(not_found().into());
    }
    let query = query_params::<KeysQuery>(cx)?;
    let reveal = take_reveal(cx);
    let failed = topcoat::Error::from_anyhow;
    let tenancy = tenancy(cx);
    let mut shops = Vec::new();
    let mut names = HashMap::new();
    for membership in tenants_of_user(context::<Db>(cx), &user.id)
        .await
        .map_err(failed)?
    {
        names.insert(membership.tenant_id.clone(), membership.name.clone());
        if membership.is_offline() {
            continue;
        }
        // What the user holds is read from the shop itself, not the list.
        let Some(tenant) = tenancy
            .load_tenant(&membership.tenant_id)
            .await
            .map_err(failed)?
        else {
            continue;
        };
        let held: Vec<&'static str> = PERMISSIONS
            .iter()
            .copied()
            .filter(|permission| tenant.can(&user.id, permission))
            .collect();
        if !held.is_empty() {
            shops.push(Shop {
                id: tenant.id,
                name: tenant.name,
                permissions: held,
            });
        }
    }
    let held = tenancy.load_agent_keys(&user.id).await.map_err(failed)?;
    let mut keys = Vec::new();
    for key in held.iter().flat_map(|held| held.keys.iter().rev()) {
        let day = tenancy.agent_key_last_day(&key.id).await.map_err(failed)?;
        let log = match &day {
            Some(day) => tenancy
                .load_agent_calls(&key.id, day)
                .await
                .map_err(failed)?,
            None => None,
        };
        keys.push(Key {
            id: key.id.clone(),
            label: key.label.clone(),
            hint: key.hint.clone(),
            covers: key
                .shops
                .iter()
                .map(|shop| {
                    (
                        names
                            .get(&shop.tenant_id)
                            .cloned()
                            .unwrap_or_else(|| shop.tenant_id.clone()),
                        shop.permissions.join(", "),
                    )
                })
                .collect(),
            minted_at: key.minted_at,
            changed_at: key.changed_at,
            withdrawn_at: key.withdrawn_at,
            holds: key
                .shops
                .iter()
                .flat_map(|shop| {
                    shop.permissions
                        .iter()
                        .map(move |permission| format!("{}:{permission}", shop.tenant_id))
                })
                .collect(),
            lost: key
                .shops
                .iter()
                .flat_map(|covered| {
                    let offered = shops.iter().find(|shop| shop.id == covered.tenant_id);
                    let name = names.get(&covered.tenant_id).unwrap_or(&covered.tenant_id);
                    covered
                        .permissions
                        .iter()
                        .filter(move |permission| {
                            offered
                                .is_none_or(|shop| !shop.permissions.contains(&permission.as_str()))
                        })
                        .map(move |permission| format!("{name}: {permission}"))
                })
                .collect(),
            spends: key.spends,
            spent: cost_of(log.as_ref().map_or(0, |log| log.cost_usd_micros)),
            last_day: day.zip(log.as_ref().map(|log| log.count)),
            calls: log
                .iter()
                .flat_map(|log| log.last.iter().rev().take(CALLS_LISTED))
                .map(|call| Call {
                    tool: call.tool.clone(),
                    shop: names.get(&call.tenant_id).cloned().unwrap_or_default(),
                    ok: call.ok,
                    cost: cost_of(call.cost_usd_micros),
                    at: call.at,
                })
                .collect(),
        });
    }
    let address = href!(crate::app::mcp::mcp).resolve(cx);
    let mint_url = href!(mint::mint).resolve(cx);
    let withdraw_url = href!(withdraw::withdraw).resolve(cx);
    let change_url = href!(change::change).resolve(cx);

    Ok(view! {
        document(
            title: "Agent keys",
            shell: Shell::page("account"),
            page_header(
                title: "Agent keys",
                subtitle: Some("A key lets an assistant read your shops and prepare changes through timada's MCP server, as you, within the shops and permissions you give it. What it prepares waits for a person: an agent never approves, publishes, refunds or touches payments."),
            )
            notice(error: query.error.as_deref(), message: query.message.as_deref())

            if let Some(reveal) = &reveal {
                <section class="mb-6" data-agent-key-reveal=(&reveal.key_id)>
                    alert(
                        variant: AlertVariant::Warning,
                        icon(data: icons::API_KEYS)
                        <h2 class="col-start-2 font-medium tracking-tight">"Your new key " <q>(&reveal.label)</q></h2>
                        alert_description(
                            <p>"Copy it now: this is the only time it is shown. The assistant presents it as " <code>"Authorization: Bearer …"</code> "."</p>
                            <code class="mt-3 block select-all break-all rounded-md border border-warning/40 bg-card px-3 py-2 font-mono text-sm text-foreground" data-agent-key-token="">(&reveal.token)</code>
                        )
                    )
                </section>
            }

            section_card(
                title: Some("Where an assistant connects"),
                <p class="text-sm">"The MCP server answers at " <code data-mcp-address="">(&address)</code> " on this dashboard's own address, over HTTP."</p>
            )

            // The keys and the shops alone are kept current (`live.js`):
            // reading the whole page again would take away the token shown
            // once above.
            <div data-follows="tenancy">
            section_card(
                title: Some("Your keys"),
                if keys.is_empty() {
                    <p class="text-sm text-muted-foreground">"No key yet."</p>
                }
                <ul class="flex flex-col gap-6">
                    for key in &keys {
                        <li data-agent-key=(&key.id) data-agent-key-state=(if key.withdrawn_at.is_some() { "withdrawn" } else { "active" })>
                            <h3 class="font-medium">
                                (&key.label) " " <code class="text-sm text-muted-foreground">(&key.hint)</code>
                            </h3>
                            <ul class="mt-1 text-sm text-muted-foreground" data-agent-key-covers="">
                                for (shop, permissions) in &key.covers {
                                    <li>(shop) ": " (permissions)</li>
                                }
                            </ul>
                            <p class="mt-1 text-sm text-muted-foreground">
                                "Made " <time datetime=(key.minted_at)>(format_time(key.minted_at))</time>
                                if let Some(at) = key.changed_at {
                                    " · changed " <time datetime=(at) data-agent-key-changed="">(format_time(at))</time>
                                }
                                if let Some(at) = key.withdrawn_at {
                                    " · withdrawn " <time datetime=(at)>(format_time(at))</time>
                                }
                                if let Some((day, count)) = &key.last_day {
                                    " · last used on " <span data-agent-key-last-day="">(day)</span> ", " <span data-agent-key-calls=(count)>(count) " calls"</span>
                                    if !key.spent.is_empty() {
                                        ", " <span data-agent-key-spent="">(&key.spent)</span> " spent"
                                    }
                                } else {
                                    " · never used"
                                }
                            </p>
                            <p class="mt-1 text-sm text-muted-foreground" data-agent-key-spends=(if key.spends { "yes" } else { "no" })>
                                if key.spends {
                                    "May spend: keyword fetches and text drafts, within the daily caps."
                                } else {
                                    "May not spend."
                                }
                            </p>
                            if !key.calls.is_empty() {
                                <details class="mt-2 text-sm">
                                    <summary class="cursor-pointer">"Its last calls"</summary>
                                    <ul class="mt-2 flex flex-col gap-1 text-muted-foreground" data-agent-key-log="">
                                        for call in &key.calls {
                                            <li>
                                                <time datetime=(call.at)>(format_time(call.at))</time> " · " (&call.tool)
                                                if !call.shop.is_empty() { " · " (&call.shop) }
                                                if !call.ok { " · refused" }
                                                if !call.cost.is_empty() { " · " <span data-agent-call-cost="">(&call.cost)</span> }
                                            </li>
                                        }
                                    </ul>
                                </details>
                            }
                            if key.withdrawn_at.is_none() && !shops.is_empty() {
                                <details class="mt-2 text-sm">
                                    <summary class="cursor-pointer">"Change what it may do"</summary>
                                    <form method="post" action=(&change_url) class="mt-3 flex max-w-3xl flex-col gap-5" data-agent-key-change="">
                                        <input type="hidden" name="key_id" value=(&key.id) />
                                        <p class="text-muted-foreground">"The token stays the same: the assistant keeps it, and its next call reads the change."</p>
                                        if !key.lost.is_empty() {
                                            <p class="text-muted-foreground" data-agent-key-lost="">"Saving leaves out what you can no longer give: " (key.lost.join(", ")) "."</p>
                                        }
                                        for shop in &shops {
                                            <fieldset class="flex flex-col gap-2" data-agent-key-shop=(&shop.id)>
                                                <legend class="mb-1 font-medium">(&shop.name)</legend>
                                                for permission in &shop.permissions {
                                                    label(
                                                        checkbox(attrs: attributes! { name=(format!("{GRANT_PREFIX}{}:{permission}", shop.id)) value="on" checked=(key.holds.contains(&format!("{}:{permission}", shop.id))) })
                                                        <span><code>(permission)</code> " " <span class="text-muted-foreground">(describe_permission(permission))</span></span>
                                                    )
                                                }
                                            </fieldset>
                                        }
                                        <fieldset class="flex flex-col gap-2">
                                            <legend class="mb-1 font-medium">"Spending"</legend>
                                            label(
                                                checkbox(attrs: attributes! { name=(SPENDS) value="on" checked=(key.spends) })
                                                <span>"This key may spend " <span class="text-muted-foreground">"Keyword fetches and text drafts, within the daily caps."</span></span>
                                            )
                                        </fieldset>
                                        <div>button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" }, "Save changes")</div>
                                    </form>
                                </details>
                            }
                            if key.withdrawn_at.is_none() {
                                <form method="post" action=(&withdraw_url) class="mt-3">
                                    <input type="hidden" name="key_id" value=(&key.id) />
                                    button(variant: ButtonVariant::Outline, size: ButtonSize::Sm, attrs: attributes! { type="submit" class="text-destructive-text" }, "Withdraw")
                                </form>
                            }
                        </li>
                    }
                </ul>
            )

            section_card(
                title: Some("Make a key"),
                description: Some("Tick what the assistant may do in each shop. A key never covers more than you hold there, and loses what you lose. What it covers can be changed later, without a new token."),
                if shops.is_empty() {
                    <p class="text-sm text-muted-foreground">"You are a member of no shop yet."</p>
                } else {
                    <form method="post" action=(&mint_url) class="flex max-w-3xl flex-col gap-5" data-agent-key-form="">
                        field(
                            field_label(attrs: attributes! { for="agent-key-label" }, "Label")
                            input(attrs: attributes! { id="agent-key-label" name="label" type="text" required="" maxlength="40" placeholder="Claude on my laptop" })
                        )
                        for shop in &shops {
                            <fieldset class="flex flex-col gap-2" data-agent-key-shop=(&shop.id)>
                                <legend class="mb-1 font-medium">(&shop.name)</legend>
                                for permission in &shop.permissions {
                                    label(
                                        checkbox(attrs: attributes! { name=(format!("{GRANT_PREFIX}{}:{permission}", shop.id)) value="on" })
                                        <span><code>(permission)</code> " " <span class="text-muted-foreground">(describe_permission(permission))</span></span>
                                    )
                                }
                            </fieldset>
                        }
                        <fieldset class="flex flex-col gap-2">
                            <legend class="mb-1 font-medium">"Spending"</legend>
                            label(
                                checkbox(attrs: attributes! { name=(SPENDS) value="on" })
                                <span>"This key may spend " <span class="text-muted-foreground">"Keyword fetches for your niche studies and text drafts for these shops cost money. They stay within your daily cap, the shop's and the platform's, and each call's cost is logged here."</span></span>
                            )
                        </fieldset>
                        <div>button(attrs: attributes! { type="submit" }, "Make the key")</div>
                    </form>
                }
            )
            </div>
        )
    })
}
