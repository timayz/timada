//! Which storefront a shop runs, as the storefront states it on its calls
//! (#1222).
//!
//! The dashboard does not deploy a merchant's storefront and is told
//! nothing when one is. So the storefront says which build it is, in the
//! header [`HEADER`] of every call it makes to `/store/*`, and once when
//! it starts (`POST /store/build`): a call nobody waits on, so a shop
//! with no visitor is heard too. A storefront built from a library older
//! than this states nothing, and nothing is done for it.
//!
//! Each call is heard here. What this node heard last from a shop is kept
//! in memory, so a call that states the same again costs a look in a map
//! and no read of the store. Another build goes to the shop's own stream
//! (`timada_launch`'s `state_storefront_build`), which decides whether it
//! is a new one: an event then (`Storefront::BuildStated`), and the saga
//! of the market checks asks for each country's again
//! ([`crate::market_check`]).
//!
//! While a deployment rolls, the instances of the old build call beside
//! the new ones for a moment. The build before the one that stands is
//! therefore not taken as a new one for ten minutes
//! (`timada_launch::BUILD_RETURN_SECS`), here as on the stream: it is no
//! deployment back. Past that, it is.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use timada_launch::{BUILD_RETURN_SECS, BuildHeard};

use crate::cluster::Executor;

/// The header a storefront states its build in.
pub const HEADER: &str = "x-storefront-build";

/// What this node heard from a shop: the build that stands, and the one
/// before it with when it was replaced.
struct Heard {
    build: String,
    before: Option<(String, Instant)>,
}

impl Heard {
    /// Whether `build` is nothing new at `now`: the one that stands, or
    /// the one before still calling while a deployment rolls.
    fn knows(&self, build: &str, now: Instant) -> bool {
        self.build == build
            || self.before.as_ref().is_some_and(|(before, at)| {
                before == build && now.duration_since(*at) < Duration::from_secs(BUILD_RETURN_SECS)
            })
    }
}

/// What this node heard last, by shop. A process's own: another node asks
/// the shop's stream once, the first time it hears the shop.
static HEARD: LazyLock<Mutex<HashMap<String, Heard>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Hears the storefront of the shop `tenant_id` state `build`. Never an
/// error: the call it came with is a shopper's, and is answered whatever
/// becomes of this; a statement the store would not take is heard again
/// with the next call.
pub async fn heard(store: &Executor, tenant_id: &str, build: &str) {
    let Some(build) = timada_launch::normalize_build(build) else {
        return;
    };
    let now = Instant::now();
    if HEARD
        .lock()
        .expect("heard poisoned")
        .get(tenant_id)
        .is_some_and(|heard| heard.knows(&build, now))
    {
        return;
    }
    let launches = timada_launch::Command::new(store.clone(), tenant_id);
    let kept = match launches
        .state_storefront_build(&build, crate::auth::now())
        .await
    {
        Ok(kept) => kept,
        Err(err) => {
            tracing::warn!(tenant = %tenant_id, %err, "a storefront's build was not kept");
            return;
        }
    };
    let mut all = HEARD.lock().expect("heard poisoned");
    let standing = all.remove(tenant_id);
    let heard = match kept {
        BuildHeard::Kept | BuildHeard::Known => {
            if kept == BuildHeard::Kept {
                tracing::info!(tenant = %tenant_id, %build, "a storefront stated a new build");
            }
            let before = standing
                .filter(|heard| heard.build != build)
                .map(|heard| (heard.build, now));
            Heard { build, before }
        }
        // Left out for now: not asked of the stream again with every call,
        // and stated again once the time a build before is known for has
        // passed.
        BuildHeard::TooMany => {
            tracing::warn!(tenant = %tenant_id, %build, "a storefront states more builds than a day keeps: its replicas may not be one build");
            Heard {
                build: standing.map(|heard| heard.build).unwrap_or_default(),
                before: Some((build, now)),
            }
        }
    };
    all.insert(tenant_id.to_owned(), heard);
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

    #[test]
    fn the_build_before_is_nothing_new_while_a_deployment_rolls() {
        let now = Instant::now();
        let heard = Heard {
            build: "0.4.0+bbbb".to_owned(),
            before: Some(("0.4.0+aaaa".to_owned(), now)),
        };
        assert!(heard.knows("0.4.0+bbbb", now));
        assert!(heard.knows("0.4.0+aaaa", now + Duration::from_secs(60)));
        // Past ten minutes, the build before coming back is a deployment.
        assert!(!heard.knows("0.4.0+aaaa", now + Duration::from_secs(BUILD_RETURN_SECS)));
        assert!(!heard.knows("0.4.0+cccc", now));
    }
}
