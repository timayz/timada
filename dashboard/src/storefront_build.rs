//! Which storefront a shop runs, as the storefront states it on its calls
//! (#1222).
//!
//! The dashboard does not deploy a merchant's storefront and is told
//! nothing when one is. So the storefront says which build it is, in the
//! header [`HEADER`] of every call it makes to `/store/*`, and while
//! nobody visits it, in a call of its own it makes when it starts and every
//! few minutes after (`POST /store/build`). A storefront built from a
//! library older than this states nothing, nor does one run from a debug
//! build, and nothing is done for it. Beside its build it says the address
//! it is run at ([`ADDRESS_HEADER`]): one run elsewhere than where the shop
//! says its shoppers find it, a staging host with the live shop's key say,
//! is no deployment of it, and is not heard.
//!
//! Each call is heard here, and waits on nothing of it: it is a shopper's.
//! What the shop's own stream last answered about a build is kept in
//! memory with until when it holds, so a call that states the same again
//! costs a look in a map. Past that the stream is asked again
//! (`timada_launch`'s `state_storefront_build`), off the call, in this
//! node's own copy first: another node may have heard another build since.
//! The stream decides: another build than the one that stands is a new one
//! (`Storefront::BuildStated`), and a new one still stated once its
//! deployment had ten minutes to roll is the one that answers shoppers
//! (`Storefront::BuildSettled`). The saga of the market checks then asks
//! for each country's again ([`crate::market_check`]).
//!
//! While a deployment rolls, the instances it takes the place of call
//! beside the new ones: their word is no deployment back
//! ([`timada_launch::BUILD_ROLL_SECS`]). Past that, it is.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use timada_launch::{BUILD_ROLL_SECS, BuildHeard, Heard};

use crate::cluster::{Executor, LocalReads};

/// The header a storefront states its build in.
pub const HEADER: &str = "x-storefront-build";

/// The header a storefront states its own address in, when it has one.
pub const ADDRESS_HEADER: &str = "x-storefront-address";

/// How long a build is left alone while its stream is asked about it, and
/// after the store could not answer: one question at a time, and a node cut
/// off from the others does not ask with every call.
const ASKED: Duration = Duration::from_secs(30);

/// The most builds of one shop a node has in mind at a time: the ones of a
/// deployment that rolls, and no more questions than that.
const IN_MIND: usize = 16;

/// What a storefront states with a call: its build, and the address it is
/// run at when it says one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stated {
    build: String,
    address: Option<String>,
}

/// What is stated of one shop that says nothing new, each with until when.
type Quiet = Vec<(Stated, Instant)>;

/// What each shop states that says nothing new, by shop. A process's own.
static QUIET: LazyLock<Mutex<HashMap<String, Quiet>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The longest address looked at: no shop's is longer.
const MAX_ADDRESS_LEN: usize = 300;

/// What to ask the shop's stream about, when `build`, stated at `now` by a
/// storefront run at `address`, is worth it: not while an answer about it
/// holds. Taken by one call, for [`ASKED`].
fn to_ask(tenant_id: &str, build: &str, address: Option<&str>, now: Instant) -> Option<Stated> {
    let stated = Stated {
        build: timada_launch::normalize_build(build)?,
        address: address
            .map(str::trim)
            .filter(|address| !address.is_empty() && address.len() <= MAX_ADDRESS_LEN)
            .map(str::to_owned),
    };
    let mut quiet = QUIET.lock().expect("quiet poisoned");
    let builds = quiet.entry(tenant_id.to_owned()).or_default();
    builds.retain(|(_, until)| *until > now);
    if builds.len() >= IN_MIND || builds.iter().any(|(held, _)| *held == stated) {
        return None;
    }
    builds.push((stated.clone(), now + ASKED));
    Some(stated)
}

/// Whether the address a storefront says it is run at is another than the
/// one the shop says its shoppers find it at: another host, `www.` aside.
/// An address that is none says nothing.
fn is_elsewhere(stated: &str, shop: &str) -> bool {
    let host = |address: &str| {
        let url = reqwest::Url::parse(address).ok()?;
        let host = url.host_str()?.to_ascii_lowercase();
        let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
        Some((host, url.port_or_known_default()))
    };
    matches!((host(stated), host(shop)), (Some(stated), Some(shop)) if stated != shop)
}

/// Leaves what is `stated` alone until `until`.
fn quiet_until(tenant_id: &str, stated: &Stated, until: Instant) {
    let mut quiet = QUIET.lock().expect("quiet poisoned");
    let builds = quiet.entry(tenant_id.to_owned()).or_default();
    builds.retain(|(held, _)| held != stated);
    builds.push((stated.clone(), until));
}

/// Hears the storefront of the shop `tenant_id`, run at `address` when it
/// says so, state `build` with a call.
/// The call waits on nothing and is answered whatever becomes of this; a
/// statement the store would not take is heard again with a later one.
pub fn hear(
    local: &LocalReads,
    store: &Executor,
    tenant_id: &str,
    build: &str,
    address: Option<&str>,
) {
    let Some(stated) = to_ask(tenant_id, build, address, Instant::now()) else {
        return;
    };
    let (local, store, tenant_id) = (local.clone(), store.clone(), tenant_id.to_owned());
    tokio::spawn(async move {
        keep(&local, &store, &tenant_id, &stated, crate::auth::now()).await;
    });
}

/// Asks the stream of the shop about the build `stated` at `now` (unix
/// seconds), and keeps how long the answer holds.
async fn keep(local: &LocalReads, store: &Executor, tenant_id: &str, stated: &Stated, now: u64) {
    let build = stated.build.as_str();
    let heard = match asked(local, store, tenant_id, stated, now).await {
        Ok(heard) => heard,
        Err(err) => {
            tracing::warn!(tenant = %tenant_id, %err, "a storefront's build was not kept");
            return;
        }
    };
    match heard.what {
        BuildHeard::Kept => {
            tracing::info!(tenant = %tenant_id, %build, "a storefront states a new build: its deployment begins");
        }
        BuildHeard::Settled => {
            tracing::info!(tenant = %tenant_id, %build, "a storefront's new build stands alone: its markets are checked again");
        }
        BuildHeard::TooMany => {
            tracing::warn!(tenant = %tenant_id, %build, "a storefront states more builds than a day keeps: its replicas may not be one build");
        }
        BuildHeard::Known => {}
    }
    let holds = heard.again_at.saturating_sub(now).clamp(1, BUILD_ROLL_SECS);
    quiet_until(
        tenant_id,
        stated,
        Instant::now() + Duration::from_secs(holds),
    );
}

/// What the shop's stream makes of the build `stated`: this node's copy
/// says most of the time that it is nothing new, which costs the cluster
/// nothing. One of a storefront run elsewhere than the shop's address is
/// nothing either.
async fn asked(
    local: &LocalReads,
    store: &Executor,
    tenant_id: &str,
    stated: &Stated,
    now: u64,
) -> Result<Heard, timada_launch::LaunchError> {
    let build = stated.build.as_str();
    let known = timada_launch::Command::new(local.0.clone(), tenant_id)
        .load_storefront()
        .await?
        .map(|standing| standing.hears(build, now));
    match known {
        Some(heard) if matches!(heard.what, BuildHeard::Known | BuildHeard::TooMany) => Ok(heard),
        _ => {
            if let Some(address) = &stated.address {
                let shop = timada_orders::Command::new(store.clone(), tenant_id)
                    .storefront_address()
                    .await?;
                if let Some(shop) = shop.filter(|shop| is_elsewhere(address, shop)) {
                    // Said aloud, every ten minutes at most: were it the
                    // live shop with another `public_url` than the address
                    // the shop gives, its deployments would go unheard and
                    // its markets unchecked, with nothing to show for it.
                    tracing::warn!(tenant = %tenant_id, %build, stated = %address, shop = %shop, "a storefront run at another address than the shop's states a build: not taken as a deployment. If it is the live shop, its public_url and the shop's storefront address disagree");
                    return Ok(Heard {
                        what: BuildHeard::Known,
                        again_at: now + BUILD_ROLL_SECS,
                    });
                }
            }
            timada_launch::Command::new(store.clone(), tenant_id)
                .state_storefront_build(build, now)
                .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The header the library states its build in is the one heard here:
    /// the two crates share no constant.
    #[test]
    fn the_header_is_the_one_the_library_states_its_build_in() {
        assert_eq!(HEADER, timada_storefront::BUILD_HEADER);
        assert_eq!(ADDRESS_HEADER, timada_storefront::ADDRESS_HEADER);
        let build = timada_storefront::build_of_this_program();
        assert_eq!(
            timada_launch::normalize_build(build).as_deref(),
            Some(build)
        );
    }

    /// One call asks about a build, and no other while the answer holds.
    #[test]
    fn a_build_is_asked_about_once_while_the_answer_holds() {
        let now = Instant::now();
        let asks = |build: &str, at: Instant| to_ask("shop-quiet", build, None, at).is_some();
        assert!(asks(" 0.4.0+aaaa ", now));
        // The question under way, or the store that did not answer.
        assert!(!asks("0.4.0+aaaa", now + ASKED / 2));
        assert!(asks("0.4.0+bbbb", now));
        assert!(asks("0.4.0+aaaa", now + ASKED));
        let aaaa = Stated {
            build: "0.4.0+aaaa".to_owned(),
            address: None,
        };
        quiet_until("shop-quiet", &aaaa, now + Duration::from_secs(600));
        assert!(!asks("0.4.0+aaaa", now + Duration::from_secs(599)));
        assert!(asks("0.4.0+aaaa", now + Duration::from_secs(600)));
        // Another shop, and a word that is no build.
        assert!(to_ask("shop-other", "0.4.0+aaaa", None, now).is_some());
        assert!(!asks("two words", now));
        // A shop whose calls each state another build asks so many
        // questions and no more.
        let asked = (0..100).filter(|n| to_ask("shop-many", &format!("b{n}"), None, now).is_some());
        assert_eq!(asked.count(), IN_MIND);
    }

    /// A shop that goes back to the build before while a deployment rolls:
    /// nothing new at that moment, and a deployment back once the time to
    /// roll is over, on this node as on the stream.
    #[tokio::test]
    async fn a_shop_gone_back_to_the_build_before_is_heard_once_the_roll_is_over() {
        let turso = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&turso).await.unwrap();
        let store = Executor::new(turso);
        let local = LocalReads(store.clone());
        let tenant = "shop-back";
        let launches = timada_launch::Command::new(store.clone(), tenant);
        let stands = async || launches.load_storefront().await.unwrap().unwrap();
        let hears = async |build: &str, now: u64| {
            let build = to_ask(tenant, build, None, Instant::now())?;
            keep(&local, &store, tenant, &build, now).await;
            Some(stands().await.build)
        };
        let now = crate::auth::now();
        assert_eq!(hears("0.4.0+aaaa", now).await.unwrap(), "0.4.0+aaaa");
        assert_eq!(hears("0.4.0+bbbb", now).await.unwrap(), "0.4.0+bbbb");
        // A question asked a moment ago holds.
        assert_eq!(hears("0.4.0+aaaa", now).await, None);

        // Another node, or this one restarted: it has nothing in mind, and
        // learns that the first build is one the second takes the place of.
        QUIET.lock().unwrap().remove(tenant);
        let back = stands().await.stated_at + 300;
        assert_eq!(hears("0.4.0+aaaa", back).await.unwrap(), "0.4.0+bbbb");
        // That answer holds until the deployment is over, and no longer.
        let holds = QUIET.lock().unwrap()[tenant][0].1;
        let left = holds.saturating_duration_since(Instant::now());
        assert!(left <= Duration::from_secs(300), "{left:?}");
        assert!(to_ask(tenant, "0.4.0+aaaa", None, holds).is_some());
        QUIET.lock().unwrap().remove(tenant);
        let over = stands().await.stated_at + BUILD_ROLL_SECS;
        assert_eq!(hears("0.4.0+aaaa", over).await.unwrap(), "0.4.0+aaaa");
        assert_eq!(stands().await.previous, "0.4.0+bbbb");
    }

    /// The next image tried on a staging host with the live shop's key: it
    /// is no deployment of the shop, whose own address says so.
    #[tokio::test]
    async fn a_storefront_run_elsewhere_is_no_deployment() {
        let turso = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&turso).await.unwrap();
        let store = Executor::new(turso);
        let local = LocalReads(store.clone());
        let tenant = "shop-elsewhere";
        timada_orders::Command::new(store.clone(), tenant)
            .set_storefront_address("alice", Some("https://acme.example"))
            .await
            .unwrap();
        let launches = timada_launch::Command::new(store.clone(), tenant);
        let hears = async |address: Option<&str>| {
            let stated = to_ask(tenant, "0.4.0+aaaa", address, Instant::now()).unwrap();
            keep(&local, &store, tenant, &stated, crate::auth::now()).await;
            launches.load_storefront().await.unwrap().is_some()
        };
        assert!(!hears(Some("https://staging.acme.example")).await);
        // The live one, a moment later, with the same image: heard.
        assert!(hears(Some("https://www.acme.example/")).await);
        assert!(!is_elsewhere("not an address", "https://acme.example"));
        assert!(is_elsewhere(
            "https://acme.example:8443",
            "https://acme.example"
        ));
    }
}
