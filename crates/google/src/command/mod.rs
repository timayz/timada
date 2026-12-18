//! Write side: the command gateway and the strict write model it loads.
//!
//! The write model folds *all* events of a connection (`strict()`), so the
//! version it observes, and `write()` sends as `original_version`, never
//! goes stale. It is not snapshotted: a connection is a handful of events.
//!
//! A connection's stream is written by the merchant and by the host at the
//! same time (a site chosen while a pass notices the grant lapsed), so a
//! write that lost to another is no verdict: every command loads the
//! connection again and decides again ([`WRITE_ATTEMPTS`] times).

mod ads;
mod campaign;
mod merchant;
mod search;
mod tuning;

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};

use crate::aggregator::{
    AdsAccountChosen, Connected, Connection, Disconnected, Lapsed, MerchantAccountChosen,
    SiteChosen, WithdrawalLeft, WithdrawalRequested, Withdrawn,
};
use crate::error::GoogleError;
use crate::value_object::{
    ACCESS_ADS, ACCESS_MERCHANT_CENTER, ACCESS_SEARCH_CONSOLE, ACCESSES, MAX_ACCOUNT_LEN,
    MAX_ADS_NAME_LEN, MAX_REASON_LEN, connection_id, normalize_customer_id,
    normalize_merchant_account, normalize_site,
};

pub use ads::*;
pub use campaign::*;
pub use merchant::*;
pub use search::*;
pub use tuning::*;

/// The command gateway over the platform's streams. Cheap to clone when `E`
/// is (the dashboard's executor is an `Arc` wrapper).
pub struct Command<E: Executor>(pub E);

/// How many times a command decides again when another write to the
/// connection came in between its load and its write.
const WRITE_ATTEMPTS: usize = 5;

/// A Google Ads account, as a shop's connection keeps the one chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdsAccount {
    /// The account's number, digits only.
    pub customer_id: String,
    /// The manager account it is reached through; `None` for one the grant
    /// reaches by itself.
    pub login_customer_id: Option<String>,
    pub name: String,
    /// The currency it is billed and reports in (`EUR`).
    pub currency: String,
    /// The time zone its days are counted in (`Europe/Paris`).
    pub time_zone: String,
}

/// A Merchant Center account, as a shop's connection keeps the one chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MerchantAccount {
    /// The account's number, digits only.
    pub account_id: String,
    pub name: String,
}

/// The write model of a shop's connection.
#[evento::projection(id = id, name = "timada-google/ConnectionState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq)]
pub struct ConnectionState {
    pub id: String,
    /// The shop.
    pub tenant_id: String,
    /// Whether a grant is held to read Google through: `false` once the
    /// merchant took it off, or once the shop was deleted.
    pub connected: bool,
    /// What renews the access, sealed by the host; empty when not
    /// connected, unless the grant is being withdrawn.
    pub refresh_token_sealed: Vec<u8>,
    /// The Google account that granted it.
    pub account: String,
    /// The kinds of access it covers.
    pub accesses: Vec<String>,
    /// The shop's Search Console site, once chosen.
    pub site: Option<String>,
    /// The shop's Google Ads account, once chosen.
    pub ads: Option<AdsAccount>,
    /// The shop's Merchant Center account, once chosen.
    pub merchant: Option<MerchantAccount>,
    /// Google no longer honours the grant: the merchant has to connect
    /// again.
    pub lapsed: bool,
    /// Unix seconds of the grant held.
    pub connected_at: u64,
    /// The shop is deleted and the host has not yet said how withdrawing
    /// the grant at Google went: the grant is still held, for that alone.
    pub withdrawing: bool,
    /// Google withdrew the grant at the host's asking.
    pub withdrawn: bool,
    /// Why the grant was not withdrawn at Google, when it was not.
    pub withdrawal_left: Option<String>,
}

impl ConnectionState {
    /// Whether the grant covers `access` (one of [`ACCESSES`]).
    pub fn covers(&self, access: &str) -> bool {
        self.connected && self.accesses.iter().any(|held| held == access)
    }

    /// Whether Google can be read through the grant for `access`: held,
    /// covering it, and not lapsed.
    pub fn reads(&self, access: &str) -> bool {
        self.covers(access) && !self.lapsed
    }
}

pub fn connection_projection<E: Executor>() -> Projection<E, ConnectionState> {
    Projection::new::<Connection>()
        .handler(on_connected())
        .handler(on_site_chosen())
        .handler(on_lapsed())
        .handler(on_ads_account_chosen())
        .handler(on_merchant_account_chosen())
        .handler(on_disconnected())
        .handler(on_withdrawal_requested())
        .handler(on_withdrawn())
        .handler(on_withdrawal_left())
        .strict()
}

#[evento::handler]
async fn on_connected(
    event: Event<Connected>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    connection.id = event.aggregate_id.to_owned();
    connection.tenant_id = event.data.tenant_id.to_owned();
    // Another account sees other sites, and a grant without Search Console
    // sees none: the site chosen goes with either.
    let keeps_site = connection.connected
        && connection.account == event.data.account
        && event
            .data
            .accesses
            .iter()
            .any(|access| access == ACCESS_SEARCH_CONSOLE);
    if !keeps_site {
        connection.site = None;
    }
    // The same goes for the Google Ads account chosen.
    let keeps_ads = connection.connected
        && connection.account == event.data.account
        && event
            .data
            .accesses
            .iter()
            .any(|access| access == ACCESS_ADS);
    if !keeps_ads {
        connection.ads = None;
    }
    // And for the Merchant Center account.
    let keeps_merchant = connection.connected
        && connection.account == event.data.account
        && event
            .data
            .accesses
            .iter()
            .any(|access| access == ACCESS_MERCHANT_CENTER);
    if !keeps_merchant {
        connection.merchant = None;
    }
    connection.connected = true;
    connection.refresh_token_sealed = event.data.refresh_token_sealed.to_owned();
    connection.account = event.data.account.to_owned();
    connection.accesses = event.data.accesses.to_owned();
    connection.lapsed = false;
    connection.connected_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_site_chosen(
    event: Event<SiteChosen>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    connection.site = Some(event.data.site.to_owned());
    Ok(())
}

#[evento::handler]
async fn on_lapsed(event: Event<Lapsed>, connection: &mut ConnectionState) -> anyhow::Result<()> {
    let _ = event;
    connection.lapsed = true;
    Ok(())
}

#[evento::handler]
async fn on_ads_account_chosen(
    event: Event<AdsAccountChosen>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    connection.ads = Some(AdsAccount {
        customer_id: event.data.customer_id.to_owned(),
        login_customer_id: event.data.login_customer_id.to_owned(),
        name: event.data.name.to_owned(),
        currency: event.data.currency.to_owned(),
        time_zone: event.data.time_zone.to_owned(),
    });
    Ok(())
}

#[evento::handler]
async fn on_merchant_account_chosen(
    event: Event<MerchantAccountChosen>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    connection.merchant = Some(MerchantAccount {
        account_id: event.data.account_id.to_owned(),
        name: event.data.name.to_owned(),
    });
    Ok(())
}

#[evento::handler]
async fn on_disconnected(
    event: Event<Disconnected>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    *connection = ConnectionState {
        id: event.aggregate_id.to_owned(),
        tenant_id: connection.tenant_id.clone(),
        aggregate_version: connection.aggregate_version,
        ..ConnectionState::default()
    };
    Ok(())
}

#[evento::handler]
async fn on_withdrawal_requested(
    event: Event<WithdrawalRequested>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    let _ = event;
    // Nothing reads through it any more; the grant and its account stay
    // for the host to withdraw it with.
    connection.connected = false;
    connection.withdrawing = true;
    Ok(())
}

/// What is left of a connection whose grant is forgotten after its shop
/// was deleted.
fn ended(connection: &ConnectionState) -> ConnectionState {
    ConnectionState {
        id: connection.id.clone(),
        tenant_id: connection.tenant_id.clone(),
        aggregate_version: connection.aggregate_version,
        ..ConnectionState::default()
    }
}

#[evento::handler]
async fn on_withdrawn(
    event: Event<Withdrawn>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    let _ = event;
    *connection = ConnectionState {
        withdrawn: true,
        ..ended(connection)
    };
    Ok(())
}

#[evento::handler]
async fn on_withdrawal_left(
    event: Event<WithdrawalLeft>,
    connection: &mut ConnectionState,
) -> anyhow::Result<()> {
    *connection = ConnectionState {
        withdrawal_left: Some(event.data.reason.to_owned()),
        ..ended(connection)
    };
    Ok(())
}

/// What a Google account granted, as the host got it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    /// What renews the access, sealed by the host for the shop.
    pub refresh_token_sealed: Vec<u8>,
    /// The account's e-mail address.
    pub account: String,
    /// The kinds of access the account granted.
    pub accesses: Vec<String>,
}

impl<E: Executor> Command<E> {
    /// A shop's connection as it stands; `None` for a shop that never had
    /// one. One taken off reads as not connected.
    pub async fn load_connection(
        &self,
        tenant_id: &str,
    ) -> anyhow::Result<Option<ConnectionState>> {
        connection_projection()
            .load(connection_id(tenant_id))
            .execute(&self.0)
            .await
    }

    /// Loads the connection, lets `decide` say what to write, and writes
    /// it; again when another write came in between. `decide` returns
    /// `None` when there is nothing to write.
    async fn settle<F>(
        &self,
        tenant_id: &str,
        routing_key: Option<String>,
        decide: F,
    ) -> Result<bool, GoogleError>
    where
        F: Fn(Option<&ConnectionState>, &mut evento::WriteBuilder) -> Result<bool, GoogleError>,
    {
        for _ in 0..WRITE_ATTEMPTS {
            let loaded = self.load_connection(tenant_id).await?;
            let mut write = match &loaded {
                Some(connection) => connection.write()?,
                None => {
                    let mut write = evento::append(connection_id(tenant_id));
                    write.original_version(0);
                    write
                }
            };
            if !decide(loaded.as_ref(), &mut write)? {
                return Ok(false);
            }
            write.routing_key_opt(routing_key.clone());
            match write.commit(&self.0).await {
                Ok(_) => return Ok(true),
                Err(WriteError::InvalidOriginalVersion) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(WriteError::InvalidOriginalVersion.into())
    }
}

#[evento::command]
impl<E: Executor> Command<E> {
    /// Records what a Google account granted the shop, in place of the
    /// grant held before. The site chosen stays when the same account
    /// grants Search Console again.
    pub async fn connect(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        cmd: Connect,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        if cmd.accesses.is_empty() {
            return Err(GoogleError::NothingGranted);
        }
        if cmd
            .accesses
            .iter()
            .any(|access| !ACCESSES.contains(&access.as_str()))
        {
            return Err(GoogleError::UnknownAccess);
        }
        let connected = Connected {
            tenant_id: tenant_id.to_owned(),
            refresh_token_sealed: cmd.refresh_token_sealed,
            account: cmd.account.trim().chars().take(MAX_ACCOUNT_LEN).collect(),
            accesses: ACCESSES
                .into_iter()
                .filter(|access| cmd.accesses.iter().any(|asked| asked == access))
                .map(str::to_owned)
                .collect(),
            connected_by: actor_user_id.to_owned(),
        };
        self.settle(tenant_id, routing_key, |_, write| {
            write.event(&connected);
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Says which of the account's Search Console sites is the shop's; the
    /// same again is a no-op. The host checks beforehand that the account
    /// sees it.
    pub async fn choose_site(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        site: &str,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        let site = normalize_site(site)?;
        self.settle(tenant_id, routing_key, |connection, write| {
            let connection = connection
                .filter(|connection| connection.connected)
                .ok_or(GoogleError::NotConnected)?;
            if connection.lapsed {
                return Err(GoogleError::Lapsed);
            }
            if !connection.covers(ACCESS_SEARCH_CONSOLE) {
                return Err(GoogleError::NoSearchConsole);
            }
            if connection.site.as_deref() == Some(site.as_str()) {
                return Ok(false);
            }
            write.event(&SiteChosen {
                site: site.clone(),
                chosen_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Says which of the Google Ads accounts the grant reaches is the
    /// shop's; the same again is a no-op. The host checks beforehand that
    /// the grant reaches it, and says what Google Ads calls it, the
    /// currency it reports in and the time zone its days are counted in.
    pub async fn choose_ads_account(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        account: AdsAccount,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        let customer_id = normalize_customer_id(&account.customer_id)?;
        let login_customer_id = account
            .login_customer_id
            .as_deref()
            .map(normalize_customer_id)
            .transpose()?
            .filter(|login| *login != customer_id);
        let currency = account.currency.trim().to_ascii_uppercase();
        // Any currency Google Ads bills in, not only the ones shops price in.
        if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase()) {
            return Err(GoogleError::InvalidAdsAccount);
        }
        let chosen = AdsAccount {
            customer_id,
            login_customer_id,
            name: account.name.trim().chars().take(MAX_ADS_NAME_LEN).collect(),
            currency,
            // A zone the database does not name counts its days in UTC.
            time_zone: timada_core::time_zone(&account.time_zone).unwrap_or_default(),
        };
        self.settle(tenant_id, routing_key, |connection, write| {
            let connection = connection
                .filter(|connection| connection.connected)
                .ok_or(GoogleError::NotConnected)?;
            if connection.lapsed {
                return Err(GoogleError::Lapsed);
            }
            if !connection.covers(ACCESS_ADS) {
                return Err(GoogleError::NoAds);
            }
            if connection.ads.as_ref() == Some(&chosen) {
                return Ok(false);
            }
            write.event(&AdsAccountChosen {
                customer_id: chosen.customer_id.clone(),
                login_customer_id: chosen.login_customer_id.clone(),
                name: chosen.name.clone(),
                currency: chosen.currency.clone(),
                time_zone: chosen.time_zone.clone(),
                chosen_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Says which of the Merchant Center accounts the grant reaches is the
    /// shop's; the same again is a no-op. The host checks beforehand that
    /// the grant reaches it, and says what Merchant Center calls it.
    pub async fn choose_merchant_account(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        account: MerchantAccount,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        let chosen = MerchantAccount {
            account_id: normalize_merchant_account(&account.account_id)?,
            name: account.name.trim().chars().take(MAX_ADS_NAME_LEN).collect(),
        };
        self.settle(tenant_id, routing_key, |connection, write| {
            let connection = connection
                .filter(|connection| connection.connected)
                .ok_or(GoogleError::NotConnected)?;
            if connection.lapsed {
                return Err(GoogleError::Lapsed);
            }
            if !connection.covers(ACCESS_MERCHANT_CENTER) {
                return Err(GoogleError::NoMerchantCenter);
            }
            if connection.merchant.as_ref() == Some(&chosen) {
                return Ok(false);
            }
            write.event(&MerchantAccountChosen {
                account_id: chosen.account_id.clone(),
                name: chosen.name.clone(),
                chosen_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Records that Google refused to renew the access under
    /// `refresh_token_sealed`. Whether it was written: a grant replaced
    /// since, taken off, or known as lapsed already is left alone.
    pub async fn note_lapsed(
        &self,
        actor: &str,
        tenant_id: &str,
        refresh_token_sealed: &[u8],
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        self.settle(tenant_id, routing_key, |connection, write| {
            let current = connection.is_some_and(|connection| {
                connection.connected
                    && !connection.lapsed
                    && connection.refresh_token_sealed == refresh_token_sealed
            });
            if !current {
                return Ok(false);
            }
            write.event(&Lapsed {
                noticed_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Forgets the shop's grant; none is a no-op.
    pub async fn disconnect(
        &self,
        actor_user_id: &str,
        tenant_id: &str,
        routing_key: Option<String>,
    ) -> Result<(), GoogleError> {
        self.settle(tenant_id, routing_key, |connection, write| {
            if !connection.is_some_and(|connection| connection.connected) {
                return Ok(false);
            }
            write.event(&Disconnected {
                disconnected_by: actor_user_id.to_owned(),
            });
            Ok(true)
        })
        .await?;
        Ok(())
    }

    /// Asks for the grant of a deleted shop to be withdrawn at Google: the
    /// host then tells Google. Nothing reads through the grant from here
    /// on. Whether it was written: a shop with no grant, or one whose
    /// withdrawal is asked already, is left alone.
    pub async fn request_withdrawal(
        &self,
        actor: &str,
        tenant_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        self.settle(tenant_id, routing_key, |connection, write| {
            if !connection.is_some_and(|connection| connection.connected) {
                return Ok(false);
            }
            write.event(&WithdrawalRequested {
                requested_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that Google withdrew the grant, or no longer knew it, and
    /// forgets it. Whether it was written: a withdrawal nobody asked for,
    /// or answered already, is left alone.
    pub async fn record_withdrawn(
        &self,
        actor: &str,
        tenant_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        self.settle(tenant_id, routing_key, |connection, write| {
            if !connection.is_some_and(|connection| connection.withdrawing) {
                return Ok(false);
            }
            write.event(&Withdrawn {
                withdrawn_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }

    /// Records that the grant was not withdrawn at Google, and why, and
    /// forgets it. Whether it was written, as for
    /// [`record_withdrawn`](Self::record_withdrawn).
    pub async fn record_withdrawal_left(
        &self,
        actor: &str,
        tenant_id: &str,
        reason: &str,
        routing_key: Option<String>,
    ) -> Result<bool, GoogleError> {
        let reason: String = reason.trim().chars().take(MAX_REASON_LEN).collect();
        self.settle(tenant_id, routing_key, |connection, write| {
            if !connection.is_some_and(|connection| connection.withdrawing) {
                return Ok(false);
            }
            write.event(&WithdrawalLeft {
                reason: reason.clone(),
                left_by: actor.to_owned(),
            });
            Ok(true)
        })
        .await
    }
}
