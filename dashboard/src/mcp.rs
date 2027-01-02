//! The dashboard's MCP server: what an assistant reads of a shop and what
//! it may prepare, over HTTP, for whoever presents an agent key.
//!
//! One address takes JSON-RPC 2.0 requests (`POST /mcp`), one a request,
//! answered in the response's own body: `initialize`, `ping`,
//! `tools/list` and `tools/call`. A notification is taken and answered
//! with nothing. No session is kept and nothing is streamed: every call
//! stands by itself, on whichever node takes it.
//!
//! A key (`timada-tenancy`'s agent keys) is made by a user on their
//! account page, for the shops and permissions they choose. A call acts as
//! that user, within what the key covers and what the user still holds in
//! the shop when the call comes: a member who lost a permission, or left
//! the shop, takes the key's reach with them.
//!
//! The reading tools answer from what the pages read. The writing tools
//! each end in a proposal a person approves ([`crate::proposals`]),
//! prepared under the user's name with the key as its source: nothing an
//! agent asks for is published, priced or sent anywhere by itself. What
//! stays out altogether: approving, publishing, refunds, payments and
//! secrets.
//!
//! Every call is logged on the key's stream of the day, which its user
//! reads, and counted against a limit a key ([`CALLS_A_MINUTE`]).

mod ads;
mod bulk;
mod catalog;
mod drafts;
mod imports;
mod markets;
mod orders;
mod products;
mod promotions;
mod proposals;
mod shop;
mod studies;
mod supplier;
mod tools;
mod translations;

use std::time::Duration;

use serde_json::{Value, json};
use timada_tenancy::{AgentKeyState, TenantState};

use crate::cluster::Executor;
use crate::db::Db;
use crate::rate_limit::RateLimiter;

pub use tools::TOOLS;

/// The revision of the protocol the server speaks when the client names
/// none it knows.
pub const PROTOCOL: &str = "2025-06-18";

/// The revisions it answers in, as a client asks.
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// How many calls a key may make in a minute, every node together.
pub const CALLS_A_MINUTE: u32 = 30;

/// What the source of a proposal an agent prepared starts with; the key's
/// label follows.
const AGENT_SOURCE: &str = "agent ";

/// Whether a proposal that says `source` prepared it came through an agent
/// key: what it writes of a product's name or description, a machine
/// wrote.
pub fn is_agent_source(source: &str) -> bool {
    source.starts_with(AGENT_SOURCE)
}

/// What the server tells a client of itself.
const INSTRUCTIONS: &str = "Reads what a merchant's shops hold on timada (catalog, margins, sales, ads, offers and discounts, Search Console, Merchant Center, launch path, checkpoints, niche studies) and prepares changes as proposals. Nothing you prepare is applied until a person approves it on the dashboard. Start with list_shops: a tool about a shop takes its slug. search_supplier searches AliExpress for products the shop could import, within the day's calls the shop's searches have. Four tools cost money (fetch_keywords, fetch_first_results, draft_text, draft_translation): they work only with a key its user let spend, stay within the daily caps, and say what each call cost. fetch_keywords with country_of and no seeds pays the writer for a draft of what that country searches, and fetches nothing. What a shop says in its other languages is listed by list_untranslated and proposed by propose_translations, which costs nothing: the words are yours.";

/// Why a call was not answered.
#[derive(Debug)]
pub enum Refused {
    /// The key does not let the call through, or what it asks for is not
    /// there: told to the agent as the tool's own answer.
    Tool(String),
    /// The arguments do not fit the tool.
    Arguments(String),
    /// The store or a read model failed.
    Fault(anyhow::Error),
}

impl From<anyhow::Error> for Refused {
    fn from(err: anyhow::Error) -> Self {
        Self::Fault(err)
    }
}

/// What the tools reach beyond the store and its read models: each is
/// `None` where the platform has none.
#[derive(Clone, Copy, Default)]
pub struct Deps<'a> {
    /// The platform's AliExpress app, to read an item to import.
    pub aliexpress: Option<&'a crate::aliexpress::Aliexpress>,
    /// The keyword source, and what its fetches may spend in a day.
    pub keywords: Option<&'a crate::keywords::Keywords>,
    pub research: Option<crate::research::Spending>,
    /// The writer, and what its drafts may spend in a day.
    pub writers: Option<&'a crate::writer::Writers>,
    pub writing: Option<crate::writer::Spending>,
    /// Where the shops' pictures are loaded from.
    pub media: Option<&'a crate::media::Media>,
    /// What knows how far this node's read models are behind its store.
    pub live: Option<&'a crate::live::Hub>,
    /// The euro reference rates, to count a sale in another currency.
    pub rates: Option<&'a dyn crate::ecb::EuroRates>,
}

/// Who calls, and what a tool reads with.
pub struct Caller<'a> {
    pub store: &'a Executor,
    pub db: &'a Db,
    pub deps: Deps<'a>,
    pub user_id: &'a str,
    pub key: &'a AgentKeyState,
    pub now: u64,
    /// What the call cost so far, in millionths of a US dollar: logged
    /// with it once it is answered.
    pub spent: std::sync::atomic::AtomicU64,
}

impl Caller<'_> {
    /// Counts `usd_micros` as spent by the call.
    pub fn spend(&self, usd_micros: u64) {
        self.spent
            .fetch_add(usd_micros, std::sync::atomic::Ordering::Relaxed);
    }

    /// What the call cost so far.
    pub fn spent(&self) -> u64 {
        self.spent.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Waits a moment, at most, until this node's read models show what its
    /// store holds ([`crate::live::Hub::shown_now`]). A call says nothing
    /// of what its agent was last answered, and any node takes it: a tool
    /// that answers with a stream and with the rows the read models keep of
    /// it loads the stream through the cluster first, then waits here, or
    /// the two halves of its answer may be of different moments.
    pub async fn read_models_shown(&self) {
        if let Some(live) = self.deps.live {
            live.shown_now().await;
        }
    }

    /// Refuses a tool that spends for a key its user did not let spend.
    pub fn may_spend(&self) -> Result<(), Refused> {
        if self.key.spends {
            return Ok(());
        }
        Err(Refused::Tool(
            "This key may not spend. Its user makes one that may on Account → Agent keys, by ticking « This key may spend »."
                .to_owned(),
        ))
    }

    /// What a proposal the key prepares says prepared it: the key, beside
    /// the user the proposal is prepared under.
    pub fn source(&self) -> String {
        format!("{AGENT_SOURCE}{}", self.key.label)
            .chars()
            .take(timada_proposals::MAX_SOURCE_LEN)
            .collect()
    }

    /// The shops the key covers that are there, not suspended, and that
    /// the user is still a member of.
    pub async fn shops(&self) -> anyhow::Result<Vec<TenantState>> {
        let tenancy = timada_tenancy::Command(self.store.clone());
        let mut shops = Vec::with_capacity(self.key.shops.len());
        for shop in &self.key.shops {
            if let Some(tenant) = tenancy.load_tenant(&shop.tenant_id).await?
                && !tenant.is_offline()
                && tenant.members.contains_key(self.user_id)
            {
                shops.push(tenant);
            }
        }
        Ok(shops)
    }

    /// The shop at `slug`, when the key covers `permissions` there and the
    /// user holds them now.
    pub async fn shop(&self, slug: &str, permissions: &[&str]) -> Result<TenantState, Refused> {
        let shop = self
            .shops()
            .await?
            .into_iter()
            // The slug it left is still its name for a while (#922), so an
            // agent set up before the shop moved keeps working.
            .find(|shop| shop.answers_at(slug, self.now))
            .ok_or_else(|| {
                Refused::Tool(format!(
                    "The key covers no shop « {slug} ». list_shops names the ones it does."
                ))
            })?;
        for permission in permissions {
            self.holds(&shop, permission)?;
        }
        Ok(shop)
    }

    /// Refuses unless the key covers `permission` in `shop` and its user
    /// holds it now: what a tool asks when what it needs depends on what
    /// it is asked about.
    pub fn holds(&self, shop: &TenantState, permission: &str) -> Result<(), Refused> {
        let slug = &shop.slug;
        if !self.key.allows(&shop.id, permission) {
            return Err(Refused::Tool(format!(
                "The key does not cover {permission} in « {slug} »."
            )));
        }
        if !shop.can(self.user_id, permission) {
            return Err(Refused::Tool(format!(
                "The key's user no longer holds {permission} in « {slug} »."
            )));
        }
        Ok(())
    }
}

/// An answer to send back: the HTTP status, and the body when there is one.
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub body: Option<Value>,
}

impl Answer {
    fn result(id: &Value, result: Value) -> Self {
        Self {
            status: 200,
            body: Some(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
        }
    }

    fn error(status: u16, id: &Value, code: i64, message: &str) -> Self {
        Self {
            status,
            body: Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": message },
            })),
        }
    }
}

/// The token of an `Authorization: Bearer …` header.
pub fn bearer(authorization: Option<&str>) -> Option<&str> {
    let (scheme, token) = authorization?.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
        .filter(|token| !token.is_empty())
}

/// Answers one request to the server: `body` as it came, under the key
/// `authorization` presents. Nothing is answered without a key that
/// stands.
pub async fn handle(
    store: &Executor,
    db: &Db,
    limits: &RateLimiter,
    deps: Deps<'_>,
    authorization: Option<&str>,
    body: &[u8],
    now: u64,
) -> anyhow::Result<Answer> {
    let tenancy = timada_tenancy::Command(store.clone());
    let key = match bearer(authorization) {
        Some(token) => tenancy.agent_key_of(token).await?,
        None => None,
    };
    let Some((user_id, key)) = key else {
        return Ok(Answer::error(
            401,
            &Value::Null,
            -32001,
            "Present an agent key: Authorization: Bearer mk_…",
        ));
    };
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return Ok(Answer::error(400, &Value::Null, -32700, "Not JSON."));
    };
    // One request a call: batches left the protocol.
    let Some(method) = request["method"].as_str() else {
        return Ok(Answer::error(
            400,
            &Value::Null,
            -32600,
            "Not a JSON-RPC request.",
        ));
    };
    let Some(id) = request.get("id").filter(|id| !id.is_null()) else {
        // A notification: taken, and nothing to say.
        return Ok(Answer {
            status: 202,
            body: None,
        });
    };
    let params = &request["params"];
    match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let speaks = PROTOCOLS
                .into_iter()
                .find(|known| *known == asked)
                .unwrap_or(PROTOCOL);
            Ok(Answer::result(
                id,
                json!({
                    "protocolVersion": speaks,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "timada", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            ))
        }
        "ping" => Ok(Answer::result(id, json!({}))),
        "tools/list" => Ok(Answer::result(
            id,
            json!({ "tools": TOOLS.iter().map(tools::Tool::listed).collect::<Vec<_>>() }),
        )),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if !TOOLS.iter().any(|tool| tool.name == name) {
                return Ok(Answer::error(200, id, -32602, "No such tool."));
            }
            let window = Duration::from_secs(60);
            if !limits
                .check(&format!("mcp:{}", key.id), CALLS_A_MINUTE, window)
                .await
            {
                return Ok(Answer::error(
                    429,
                    id,
                    -32002,
                    "Too many calls with this key: wait a minute.",
                ));
            }
            let empty = json!({});
            let arguments = match &params["arguments"] {
                Value::Null => &empty,
                arguments => arguments,
            };
            let caller = Caller {
                store,
                db,
                deps,
                user_id: &user_id,
                key: &key,
                now,
                spent: Default::default(),
            };
            // Kept off the stack: one future holds the answer of every
            // tool, and grows with each.
            let outcome = Box::pin(tools::call(&caller, name, arguments)).await;
            // Which shop it was about, for the log, when it named one the
            // key covers.
            let about = match arguments["shop"].as_str() {
                Some(slug) => caller
                    .shops()
                    .await?
                    .into_iter()
                    .find(|shop| shop.answers_at(slug, now))
                    .map(|shop| shop.id)
                    .unwrap_or_default(),
                None => String::new(),
            };
            let logged = tenancy
                .log_agent_call(
                    &key.id,
                    timada_tenancy::LoggedCall {
                        tool: name,
                        tenant_id: &about,
                        ok: outcome.is_ok(),
                        cost_usd_micros: caller.spent(),
                    },
                    now,
                )
                .await;
            if let Err(err) = logged {
                // The call was answered; a log the store did not take is
                // said, not made the agent's problem.
                tracing::warn!(key = %key.id, %err, "an agent's call was not logged");
            }
            let text = |text: String, failed: bool| json!({ "content": [{ "type": "text", "text": text }], "isError": failed });
            match outcome {
                Ok(value) => Ok(Answer::result(id, text(value.to_string(), false))),
                Err(Refused::Tool(why)) => Ok(Answer::result(id, text(why, true))),
                Err(Refused::Arguments(why)) => Ok(Answer::error(200, id, -32602, &why)),
                Err(Refused::Fault(err)) => {
                    tracing::error!(key = %key.id, tool = %name, error = %err, "an agent's call failed");
                    Ok(Answer::error(200, id, -32603, "The server failed."))
                }
            }
        }
        _ => Ok(Answer::error(200, id, -32601, "No such method.")),
    }
}

#[cfg(test)]
mod tests;
