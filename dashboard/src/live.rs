//! What tells an open page that something it shows has changed (#834).
//!
//! A page reads the read models, which trail the store, and much of what it
//! shows is done off the page: an import, a mail, an invoice, a read of
//! Google. Without this the user reloads to see any of it.
//!
//! One subscription per node hears every event written, whichever node
//! took the write ([`subscription`]). It claims nothing and keeps its cursor
//! in memory, from the head of the store. Never one per open page: a
//! subscription is its own reader of the store, and with one per page every
//! write would wake every page's.
//!
//! What it hears is not sent as it comes. The read models get the same
//! event at the same moment and take a while over it, so a page told at
//! once would read what it already shows. A change waits until this node's
//! read models have gone past it ([`settle`]), then goes to every open
//! response ([`Hub::changes`]), each keeping what its page asked for.
//!
//! A page that loads right after a change may have been rendered before
//! the read models showed it, and starts listening after it was sent, or
//! when nobody listened. So a response that opens within [`LATELY`] of a
//! change its page asked for first waits for the read models, then tells
//! the page to read everything again.
//!
//! A page is told that something changed and under which topic, never
//! what: it then asks for itself again, as the member it is signed in as.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use evento::subscription::{Context, Handler, SubscriptionBuilder};
use futures_util::Stream;
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::Instant;

use crate::workers::{Worker, Workers};

/// The key of [`subscription`]: a label, nothing is kept under it.
const SUBSCRIPTION: &str = "timada-dashboard/live";

/// What a page is told when it may have missed changes: everything it shows
/// is to be read again.
pub const EVERYTHING: &str = "*";

/// How long the writes of a burst are gathered before the subscription
/// reads them: one pass for the burst.
const GATHER: Duration = Duration::from_millis(50);

/// How often the read models still behind a change are asked again.
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// How long a change waits for the read models at most. One that stays
/// behind (a long import, a worker in trouble) does not hold the others'
/// news for longer: the pages are told, and told again each time this long
/// passed until the read models have caught up ([`TOLD_AGAIN`]).
const SETTLE_WITHIN: Duration = Duration::from_secs(2);

/// How many times a change is told again while the read models stay
/// behind it: a minute in all. A worker that never gets there does not
/// have the pages read themselves for ever.
const TOLD_AGAIN: u32 = 30;

/// How many changes an open response may fall behind by before it is told
/// to read everything again instead.
const BACKLOG: usize = 256;

/// The events written this long before the subscription started are still
/// told: the clocks of two nodes differ by less.
const START_MARGIN: Duration = Duration::from_secs(5);

/// For how long after a change a page that starts listening is taken to
/// have been rendered before the read models showed it.
const LATELY: Duration = Duration::from_secs(10);

/// How many changes are remembered as heard lately before the old ones are
/// dropped: a pair per shop and topic written to within [`LATELY`].
const REMEMBERED: usize = 4096;

/// The topics of every stream the store holds, by aggregate type, from the
/// frozen list of the events ever written (`events.lock`): a new aggregate
/// is followed the day its first event is added there.
fn followed() -> &'static [(&'static str, &'static str)] {
    static FOLLOWED: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    FOLLOWED.get_or_init(|| followed_in(include_str!("../../events.lock")))
}

fn followed_in(lock: &'static str) -> Vec<(&'static str, &'static str)> {
    let mut seen = HashSet::new();
    lock.lines()
        .filter_map(|line| line.strip_prefix("event "))
        .filter_map(|event| event.split_once("::"))
        .filter(|(aggregate_type, _)| seen.insert(*aggregate_type))
        .filter_map(|(aggregate_type, _)| Some((aggregate_type, topic_of(aggregate_type)?)))
        .collect()
}

/// The topic of an aggregate type: the part of the platform it belongs to
/// (`timada-orders/Order` is `orders`).
fn topic_of(aggregate_type: &str) -> Option<&str> {
    aggregate_type
        .strip_prefix("timada-")?
        .split_once('/')
        .map(|(topic, _)| topic)
}

/// Something changed under `topic` for `tenant` (empty for what belongs to
/// no shop: the accounts, the tenants and their members, the studies).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Change {
    pub tenant: Arc<str>,
    pub topic: &'static str,
}

/// Where the node's changes are gathered and the open pages listen.
#[derive(Clone)]
pub struct Hub(Arc<Inner>);

struct Inner {
    /// The changes heard and not sent yet.
    heard: Mutex<HashSet<Change>>,
    wake: Notify,
    /// When each change was last heard, for the pages that start listening
    /// a moment later.
    lately: Mutex<HashMap<Change, Instant>>,
    /// The node's read models, once they run ([`settle`]).
    read_models: OnceLock<Workers>,
    changes: broadcast::Sender<Change>,
    /// Set once, when the node stops: every open response ends.
    closed: watch::Sender<bool>,
    /// An event stamped before this (unix microseconds) is not told.
    since_micros: u64,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        let since = SystemTime::now()
            .checked_sub(START_MARGIN)
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |at| u64::try_from(at.as_micros()).unwrap_or(u64::MAX));
        Self(Arc::new(Inner {
            heard: Mutex::default(),
            wake: Notify::new(),
            lately: Mutex::default(),
            read_models: OnceLock::new(),
            changes: broadcast::channel(BACKLOG).0,
            closed: watch::channel(false).0,
            since_micros: since,
        }))
    }

    /// Notes a change to send once the read models show it. With no page
    /// open on this node it is only remembered as heard, and nothing is
    /// asked of the read models.
    fn hear(&self, tenant: &str, topic: &'static str) {
        let change = Change {
            tenant: tenant.into(),
            topic,
        };
        {
            let now = Instant::now();
            let mut lately = lock(&self.0.lately);
            if lately.len() >= REMEMBERED {
                lately.retain(|_, heard| now.duration_since(*heard) < LATELY);
            }
            lately.insert(change.clone(), now);
        }
        tracing::trace!(
            tenant,
            topic,
            pages = self.0.changes.receiver_count(),
            "heard"
        );
        if self.0.changes.receiver_count() == 0 {
            return;
        }
        let new = lock(&self.0.heard).insert(change);
        if new {
            self.0.wake.notify_one();
        }
    }

    fn take_heard(&self) -> HashSet<Change> {
        std::mem::take(&mut *lock(&self.0.heard))
    }

    /// Ends every open response, now and from here on: the node is
    /// stopping, and a response that never ends would hold its connection
    /// until the grace period ran out.
    pub fn close(&self) {
        self.0.closed.send_replace(true);
    }

    /// Whether something `wanted` keeps was heard within [`LATELY`].
    fn heard_lately(&self, wanted: &Wanted) -> bool {
        let now = Instant::now();
        lock(&self.0.lately)
            .iter()
            .any(|(change, heard)| now.duration_since(*heard) < LATELY && wanted.keeps(change))
    }

    /// Waits until the read models that run have nothing left to handle:
    /// what was heard before is in their tables. Each one still behind is
    /// asked again every [`LOOK_EVERY`], for [`SETTLE_WITHIN`] at most; a
    /// worker that does not run is not waited for. `false` when the wait
    /// ended with one still behind.
    async fn shown(&self) -> bool {
        let Some(read_models) = self.0.read_models.get() else {
            return true;
        };
        let mut behind: Vec<Arc<Worker>> = read_models.running();
        let give_up = Instant::now() + SETTLE_WITHIN;
        loop {
            let mut still = Vec::with_capacity(behind.len());
            for worker in behind {
                if !worker.caught_up().await {
                    still.push(worker);
                }
            }
            behind = still;
            if behind.is_empty() {
                return true;
            }
            if Instant::now() >= give_up {
                tracing::debug!(
                    behind = %behind.iter().map(|worker| worker.name()).collect::<Vec<_>>().join(", "),
                    "the open pages are told before the read models caught up"
                );
                return false;
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    /// The topics of the changes from now on that `wanted` keeps
    /// ([`EVERYTHING`] when some may have been missed), for a response that
    /// stays open. It ends when the node stops.
    pub fn changes(&self, wanted: Wanted) -> impl Stream<Item = &'static str> + Send + use<> {
        // Listening before looking back: a change heard in between is told
        // one way or the other.
        let changes = self.0.changes.subscribe();
        let closed = self.0.closed.subscribe();
        // How many more times the page is told to read everything, for
        // what it may have been rendered without.
        let catch_up = if self.heard_lately(&wanted) {
            TOLD_AGAIN
        } else {
            0
        };
        let hub = self.clone();
        futures_util::stream::unfold(
            (changes, closed, wanted, catch_up),
            move |(mut changes, mut closed, wanted, catch_up)| {
                let hub = hub.clone();
                async move {
                    if catch_up > 0 {
                        let shown = tokio::select! {
                            _ = closed.wait_for(|closed| *closed) => return None,
                            shown = hub.shown() => shown,
                        };
                        let left = if shown { 0 } else { catch_up - 1 };
                        return Some((EVERYTHING, (changes, closed, wanted, left)));
                    }
                    loop {
                        let topic = tokio::select! {
                            _ = closed.wait_for(|closed| *closed) => return None,
                            change = changes.recv() => match change {
                                Ok(change) if wanted.keeps(&change) => change.topic,
                                Ok(_) => continue,
                                Err(broadcast::error::RecvError::Lagged(_)) => EVERYTHING,
                                Err(broadcast::error::RecvError::Closed) => return None,
                            },
                        };
                        return Some((topic, (changes, closed, wanted, 0)));
                    }
                }
            },
        )
    }
}

/// What one open page asked to be told of.
#[derive(Clone, Debug)]
pub struct Wanted {
    /// The shop the page is of, if it is of one. What belongs to no shop is
    /// told to every page.
    tenant: Option<String>,
    topics: Vec<String>,
}

impl Wanted {
    /// The topics named in `asked` (separated by commas), of `tenant`'s
    /// shop when the page is of one. The accounts' own streams say who
    /// signs in and when: they are told to an administrator only.
    pub fn new(tenant: Option<String>, asked: &str, admin: bool) -> Self {
        let topics = asked
            .split(',')
            .map(str::trim)
            .filter(|topic| !topic.is_empty() && (admin || *topic != "identity"))
            .map(str::to_owned)
            .collect();
        Self { tenant, topics }
    }

    fn keeps(&self, change: &Change) -> bool {
        (change.tenant.is_empty() || self.tenant.as_deref() == Some(&*change.tenant))
            && self.topics.iter().any(|topic| topic == change.topic)
    }
}

/// Hears every event of one aggregate type, whatever its name.
struct Follow {
    aggregate_type: &'static str,
    topic: &'static str,
    hub: Hub,
}

impl<E: evento::Executor> Handler<E> for Follow {
    fn handle<'a>(
        &'a self,
        _context: &'a Context<'a, E>,
        event: &'a evento::Event,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        if event.timestamp_micros() >= self.hub.0.since_micros {
            self.hub.hear(&event.tenant, self.topic);
        }
        Box::pin(std::future::ready(Ok(())))
    }

    fn aggregate_type(&self) -> &'static str {
        self.aggregate_type
    }

    /// The name evento reads as "every event of the type".
    fn event_name(&self) -> &'static str {
        "all"
    }
}

/// The subscription that hears every event for `hub`. It runs on every
/// node, follows every routing key and every tenant, and writes nothing.
/// Right after a whole cluster restarts the store does not know its head
/// yet and the subscription reads from the beginning: what was written
/// before it started is passed over ([`START_MARGIN`]).
pub fn subscription<E: evento::Executor>(hub: &Hub) -> SubscriptionBuilder<E> {
    let mut builder = SubscriptionBuilder::new(SUBSCRIPTION);
    for &(aggregate_type, topic) in followed() {
        builder = builder.handler(Follow {
            aggregate_type,
            topic,
            hub: hub.clone(),
        });
    }
    builder
        .any_routing_key()
        .coalesce(GATHER)
        .ephemeral()
        .start_from_latest()
}

/// Sends what `hub` hears once `read_models` show it ([`Hub::shown`]),
/// until the node stops. What is heard while a round waits goes out with
/// the next one. A round that ended with a read model still behind is sent
/// all the same, and again with the next round, until they have caught up
/// or it was told [`TOLD_AGAIN`] times.
pub async fn settle(hub: Hub, read_models: Workers) {
    let _ = hub.0.read_models.set(read_models);
    let mut closed = hub.0.closed.subscribe();
    // What was told before the read models showed it, and how many times.
    let mut early: HashSet<Change> = HashSet::new();
    let mut told = 0;
    loop {
        if early.is_empty() {
            tokio::select! {
                _ = closed.wait_for(|closed| *closed) => return,
                () = hub.0.wake.notified() => {}
            }
        } else if *closed.borrow() {
            return;
        }
        let mut heard = hub.take_heard();
        heard.extend(early.drain());
        if heard.is_empty() {
            continue;
        }
        let shown = hub.shown().await;
        for change in &heard {
            tracing::trace!(tenant = %change.tenant, topic = change.topic, shown, "told to the open pages");
            // No page open any more is no failure.
            let _ = hub.0.changes.send(change.clone());
        }
        told = if shown { 0 } else { told + 1 };
        if !shown && told < TOLD_AGAIN && hub.0.changes.receiver_count() > 0 {
            early = heard;
        } else {
            told = 0;
        }
    }
}

/// A lock a panic elsewhere left poisoned still guards a set of plain
/// values: it is used as it stands.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use evento::metadata::Event as Stored;
    use evento::{Evento, Turso};
    use futures_util::StreamExt;
    use timada_tenancy::aggregator::Created;
    use timada_tenancy::{Command, CreateTenant};

    use super::*;
    use crate::cluster::Executor;

    #[test]
    fn every_stream_has_a_topic() {
        let lock = include_str!("../../events.lock");
        let types: HashSet<&str> = lock
            .lines()
            .filter_map(|line| line.strip_prefix("event "))
            .filter_map(|event| event.split_once("::"))
            .map(|(aggregate_type, _)| aggregate_type)
            .collect();
        assert!(types.len() > 100, "{} aggregate types read", types.len());
        let followed = followed();
        assert_eq!(
            followed.len(),
            types.len(),
            "an aggregate type has no topic"
        );
        assert!(followed.contains(&("timada-orders/Order", "orders")));
        assert!(followed.contains(&("timada-tenancy/Tenant", "tenancy")));
    }

    #[test]
    fn a_page_keeps_its_shop_and_what_belongs_to_none() {
        let change = |tenant: &str, topic| Change {
            tenant: tenant.into(),
            topic,
        };
        let shop = Wanted::new(Some("shop-1".into()), "orders, invoicing,identity", false);
        assert!(shop.keeps(&change("shop-1", "orders")));
        assert!(shop.keeps(&change("shop-1", "invoicing")));
        assert!(!shop.keeps(&change("shop-2", "orders")), "another shop's");
        assert!(!shop.keeps(&change("shop-1", "catalog")), "not asked for");
        assert!(!shop.keeps(&change("", "identity")), "the accounts' own");

        let account = Wanted::new(None, "tenancy", false);
        assert!(account.keeps(&change("", "tenancy")));
        assert!(!account.keeps(&change("shop-1", "tenancy")));

        let admin = Wanted::new(None, "identity", true);
        assert!(admin.keeps(&change("", "identity")));
    }

    async fn create(store: &Evento, name: &str) {
        Command(store.clone())
            .create_tenant(CreateTenant {
                name: name.into(),
                owner_user_id: "alice".into(),
            })
            .await
            .unwrap();
    }

    /// A read model that takes its time, and says when it is done.
    #[derive(Clone, Default)]
    struct Slow(Arc<AtomicBool>);

    #[evento::subscription]
    async fn on_created<E: evento::Executor>(
        context: &Context<'_, E>,
        _event: Stored<Created>,
    ) -> anyhow::Result<()> {
        let slow: Slow = context.extract();
        tokio::time::sleep(Duration::from_millis(300)).await;
        slow.0.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn next(
        changes: &mut (impl Stream<Item = &'static str> + Unpin),
    ) -> Option<&'static str> {
        tokio::time::timeout(Duration::from_secs(10), changes.next())
            .await
            .expect("a change is told")
    }

    /// The page is told once the read model has handled the event, not
    /// when the event is written, and only of what it asked for.
    #[tokio::test]
    async fn a_change_is_told_once_the_read_models_show_it() {
        let store: Executor = Evento::new(Turso::in_memory_concurrent().await.unwrap());
        let slow = Slow::default();
        let read_model = crate::workers::start(
            "slow",
            SubscriptionBuilder::new("test/slow")
                .data(slow.clone())
                .handler(on_created())
                .any_routing_key(),
            &store,
        )
        .await
        .unwrap();
        let hub = Hub::new();
        let live = crate::workers::start("live", subscription(&hub), &store)
            .await
            .unwrap();
        tokio::spawn(settle(hub.clone(), Workers::new(vec![read_model.clone()])));

        let mut wanted = Box::pin(hub.changes(Wanted::new(None, "tenancy", false)));
        let mut other = Box::pin(hub.changes(Wanted::new(None, "orders", false)));
        create(&store, "Acme").await;
        assert_eq!(next(&mut wanted).await, Some("tenancy"));
        assert!(
            slow.0.load(Ordering::SeqCst),
            "told before the read model had the event"
        );

        // Nothing for the page that asked for something else, and both end
        // when the node stops.
        hub.close();
        assert_eq!(next(&mut other).await, None);
        assert_eq!(next(&mut wanted).await, None);
        for worker in [live, read_model] {
            worker.stop();
            worker.stopped().await;
        }
    }

    /// A page rendered before the read model had the change starts
    /// listening after the event was heard, with nobody listening then: it
    /// is told to read everything again, once the read model shows it.
    #[tokio::test]
    async fn a_page_that_starts_listening_late_reads_everything_again() {
        let store: Executor = Evento::new(Turso::in_memory_concurrent().await.unwrap());
        let slow = Slow::default();
        let read_model = crate::workers::start(
            "slow",
            SubscriptionBuilder::new("test/slow")
                .data(slow.clone())
                .handler(on_created())
                .any_routing_key(),
            &store,
        )
        .await
        .unwrap();
        let hub = Hub::new();
        let live = crate::workers::start("live", subscription(&hub), &store)
            .await
            .unwrap();
        tokio::spawn(settle(hub.clone(), Workers::new(vec![read_model.clone()])));

        create(&store, "Acme").await;
        let heard = Wanted::new(None, "tenancy", false);
        tokio::time::timeout(Duration::from_secs(10), async {
            while !hub.heard_lately(&heard) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the change is heard");
        assert!(
            !slow.0.load(Ordering::SeqCst),
            "the read model is still at it"
        );

        let mut late = Box::pin(hub.changes(heard));
        let mut other = Box::pin(hub.changes(Wanted::new(None, "orders", false)));
        assert_eq!(next(&mut late).await, Some(EVERYTHING));
        assert!(
            slow.0.load(Ordering::SeqCst),
            "told before the read model had the event"
        );

        hub.close();
        assert_eq!(next(&mut other).await, None, "nothing it asked for changed");
        for worker in [live, read_model] {
            worker.stop();
            worker.stopped().await;
        }
    }

    /// A response that fell too far behind reads everything again.
    #[tokio::test]
    async fn a_page_that_missed_changes_is_told_to_read_everything() {
        let hub = Hub::new();
        let mut page = Box::pin(hub.changes(Wanted::new(None, "tenancy", false)));
        for _ in 0..=BACKLOG {
            hub.0
                .changes
                .send(Change {
                    tenant: "".into(),
                    topic: "orders",
                })
                .unwrap();
        }
        assert_eq!(next(&mut page).await, Some(EVERYTHING));
    }
}
