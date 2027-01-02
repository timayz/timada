//! Which storefront a shop runs, as the storefront states it on its calls
//! (#1222).
//!
//! The dashboard does not deploy a merchant's storefront and is told
//! nothing when one is. So the storefront says which build it is, in the
//! header [`HEADER`] of every call it makes to `/store/*`, and while
//! nobody visits it, in a call of its own it makes when it starts and every
//! few minutes after (`POST /store/build`). A storefront built from a
//! library older than this states nothing, nor does one run from a debug
//! build, and nothing is done for it.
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

/// How long a build is left alone while its stream is asked about it, and
/// after the store could not answer: one question at a time, and a node cut
/// off from the others does not ask with every call.
const ASKED: Duration = Duration::from_secs(30);

/// The most builds of one shop a node has in mind at a time: the ones of a
/// deployment that rolls, and no more questions than that.
const IN_MIND: usize = 16;

/// The builds of one shop that say nothing new, each with until when.
type Quiet = Vec<(String, Instant)>;

/// What each shop states that says nothing new, by shop. A process's own.
static QUIET: LazyLock<Mutex<HashMap<String, Quiet>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The build to ask the shop's stream about, when `build`, stated at `now`,
/// is worth it: not while an answer about it holds. Taken by one call, for
/// [`ASKED`].
fn to_ask(tenant_id: &str, build: &str, now: Instant) -> Option<String> {
    let build = timada_launch::normalize_build(build)?;
    let mut quiet = QUIET.lock().expect("quiet poisoned");
    let builds = quiet.entry(tenant_id.to_owned()).or_default();
    builds.retain(|(_, until)| *until > now);
    if builds.len() >= IN_MIND || builds.iter().any(|(held, _)| *held == build) {
        return None;
    }
    builds.push((build.clone(), now + ASKED));
    Some(build)
}

/// Leaves `build` alone until `until`.
fn quiet_until(tenant_id: &str, build: &str, until: Instant) {
    let mut quiet = QUIET.lock().expect("quiet poisoned");
    let builds = quiet.entry(tenant_id.to_owned()).or_default();
    builds.retain(|(held, _)| held != build);
    builds.push((build.to_owned(), until));
}

/// Hears the storefront of the shop `tenant_id` state `build` with a call.
/// The call waits on nothing and is answered whatever becomes of this; a
/// statement the store would not take is heard again with a later one.
pub fn hear(local: &LocalReads, store: &Executor, tenant_id: &str, build: &str) {
    let Some(build) = to_ask(tenant_id, build, Instant::now()) else {
        return;
    };
    let (local, store, tenant_id) = (local.clone(), store.clone(), tenant_id.to_owned());
    tokio::spawn(async move {
        keep(&local, &store, &tenant_id, &build, crate::auth::now()).await;
    });
}

/// Asks the stream of the shop about `build`, stated at `now` (unix
/// seconds), and keeps how long the answer holds.
async fn keep(local: &LocalReads, store: &Executor, tenant_id: &str, build: &str, now: u64) {
    let heard = match asked(local, store, tenant_id, build, now).await {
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
        build,
        Instant::now() + Duration::from_secs(holds),
    );
}

/// What the shop's stream makes of `build`: this node's copy says most of
/// the time that it is nothing new, which costs the cluster nothing.
async fn asked(
    local: &LocalReads,
    store: &Executor,
    tenant_id: &str,
    build: &str,
    now: u64,
) -> Result<Heard, timada_launch::LaunchError> {
    let known = timada_launch::Command::new(local.0.clone(), tenant_id)
        .load_storefront()
        .await?
        .map(|standing| standing.hears(build, now));
    match known {
        Some(heard) if matches!(heard.what, BuildHeard::Known | BuildHeard::TooMany) => Ok(heard),
        _ => {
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
        let asks = |build: &str, at: Instant| to_ask("shop-quiet", build, at).is_some();
        assert!(asks(" 0.4.0+aaaa ", now));
        // The question under way, or the store that did not answer.
        assert!(!asks("0.4.0+aaaa", now + ASKED / 2));
        assert!(asks("0.4.0+bbbb", now));
        assert!(asks("0.4.0+aaaa", now + ASKED));
        quiet_until("shop-quiet", "0.4.0+aaaa", now + Duration::from_secs(600));
        assert!(!asks("0.4.0+aaaa", now + Duration::from_secs(599)));
        assert!(asks("0.4.0+aaaa", now + Duration::from_secs(600)));
        // Another shop, and a word that is no build.
        assert!(to_ask("shop-other", "0.4.0+aaaa", now).is_some());
        assert!(!asks("two words", now));
        // A shop whose calls each state another build asks so many
        // questions and no more.
        let asked = (0..100).filter(|n| to_ask("shop-many", &format!("b{n}"), now).is_some());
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
            let build = to_ask(tenant, build, Instant::now())?;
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
        assert!(to_ask(tenant, "0.4.0+aaaa", holds).is_some());
        QUIET.lock().unwrap().remove(tenant);
        let over = stands().await.stated_at + BUILD_ROLL_SECS;
        assert_eq!(hears("0.4.0+aaaa", over).await.unwrap(), "0.4.0+aaaa");
        assert_eq!(stands().await.previous, "0.4.0+bbbb");
    }
}
