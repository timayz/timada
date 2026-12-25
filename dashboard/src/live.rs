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
//! The read models say themselves how far they got, as they acknowledge
//! (`Subscription::handled_through`): waiting for them reads nothing from
//! the store, where asking each how far behind it was read it twice a
//! time, again and again while a shop was busy (#854). And only a change
//! some open page is told of is waited for: what is written to a shop
//! nobody has a page of open, or under a topic no open page shows, costs
//! the node nothing more than hearing it.
//!
//! A page that loads right after a change may have been rendered before
//! the read models showed it, and starts listening after it was sent, or
//! when nobody listened. So a response that opens within [`LATELY`] of a
//! change its page asked for first waits for the read models, then tells
//! the page to read everything again.
//!
//! With several nodes, the node a page listens on is not the one that
//! answers when it asks for itself again, and that one may be a moment
//! behind: the page would be handed what it already shows, or less. So a
//! page is told up to which event the telling node has shown the store
//! ([`Told::after`]), says so when it asks again, and the node that
//! answers first waits until it has shown as much ([`Hub::shown_after`]).
//!
//! A page is told that something changed and under which topic, never
//! what: it then asks for itself again, as the member it is signed in as.
//! And it is told only of what is its own: a shop's page of that shop's
//! streams, a user's page of their own and of their shops'. A stream of no
//! shop (a tenant, an invitation, a key, a study, what is read of Google)
//! says whose it is in its first event ([`owner_of`]); one that does not
//! is told to the administrators alone.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use evento::cursor::Args;
use evento::subscription::{Context, Handler, SubscriptionBuilder};
use evento::{AggregateEvent, EventFilter, RoutingKey, TenantFilter};
use futures_util::Stream;
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::Instant;

use crate::workers::Workers;

/// The key of [`subscription`]: a label, nothing is kept under it.
const SUBSCRIPTION: &str = "timada-dashboard/live";

/// What a page is told when it may have missed changes: everything it shows
/// is to be read again.
pub const EVERYTHING: &str = "*";

/// How long the writes of a burst are gathered before the subscription
/// reads them: one pass for the burst.
const GATHER: Duration = Duration::from_millis(50);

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

/// How long a page asking for itself again is kept waiting for this node
/// to show what another node told it of, at most. Past it the page is
/// answered with what the node has; it is told again while the node's
/// read models stay behind.
const WAIT_TO_SHOW: Duration = Duration::from_secs(3);

/// A page that says it was told of an event stamped further ahead of this
/// node's clock than this is not kept waiting: no node told it that.
const AHEAD_AT_MOST: Duration = Duration::from_secs(60);

/// How many streams of no shop are remembered with whose they are, before
/// the list is started again.
const OWNERS_KEPT: usize = 8192;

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
/// and its name (`timada-orders/Order` is `orders/Order`).
fn topic_of(aggregate_type: &str) -> Option<&str> {
    aggregate_type
        .strip_prefix("timada-")
        .filter(|topic| topic.contains('/'))
}

/// Whether a page that asked for `asked` is told of a change under `topic`:
/// it named the topic, or the part of the platform alone (`orders`) for
/// every stream of it. A page that shows a shop's orders is not read again
/// for every cart when it asks for `orders/Order`.
fn covers(asked: &str, topic: &str) -> bool {
    topic
        .strip_prefix(asked)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whose a stream is: a shop's, a user's, both (a tenant is its shop's and
/// the user's who made it), or nobody's, each empty when it is not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Whose {
    pub tenant: Arc<str>,
    pub user: Arc<str>,
}

impl Whose {
    fn shop(tenant_id: &str) -> Self {
        Self {
            tenant: tenant_id.into(),
            user: "".into(),
        }
    }

    fn user(user_id: &str) -> Self {
        Self {
            tenant: "".into(),
            user: user_id.into(),
        }
    }
}

/// Something changed under `topic`, in a stream of `whose`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Change {
    pub whose: Whose,
    pub topic: &'static str,
}

/// What an event says of whose its stream is, when it says it.
type Owner = fn(&evento::Event) -> Option<Whose>;

/// The event as a `D`, if that is what it is.
fn data<D>(event: &evento::Event) -> Option<D>
where
    D: AggregateEvent,
    for<'a> evento::metadata::Event<'a, D>: TryFrom<&'a evento::Event>,
{
    if event.name != D::event_name() {
        return None;
    }
    evento::metadata::Event::<D>::try_from(event)
        .ok()
        .map(|event| event.data)
}

/// The shop named by an event that is one of these.
macro_rules! shop_named_by {
    ($($event:ty),+ $(,)?) => {
        |event: &evento::Event| {
            None$(.or_else(|| data::<$event>(event).map(|data| Whose::shop(&data.tenant_id))))+
        }
    };
}

/// How a stream of no shop says whose it is, by aggregate type: in its
/// first event at least, which is read when a later one does not say.
/// `None` for the streams that are nobody's but the platform's (the
/// accounts and their sessions, the claims on a slug or a number): those
/// are told to the administrators alone.
fn owner_of(aggregate_type: &str) -> Option<Owner> {
    use timada_google::aggregator as google;
    use timada_invoicing::aggregator::ledger;
    use timada_research::aggregator as research;
    use timada_tenancy::aggregator as tenancy;

    let owner: Owner = match aggregate_type {
        // Its shop's, and the user's who made it: their own pages list it.
        "timada-tenancy/Tenant" => |event| {
            data::<tenancy::Created>(event).map(|created| Whose {
                tenant: event.aggregate_id.as_str().into(),
                user: created.created_by.as_str().into(),
            })
        },
        "timada-tenancy/Invitation" => shop_named_by!(tenancy::Sent),
        // The user's who registered it: the pages that list their companies.
        "timada-tenancy/Company" => |event| {
            data::<tenancy::company::Created>(event).map(|created| Whose::user(&created.created_by))
        },
        // A company's ledger is no shop's; each sale counted in it is one's.
        "timada-invoicing/DistanceLedger" => {
            shop_named_by!(ledger::Counted, ledger::Converted)
        }
        "timada-tenancy/ApiKey" => shop_named_by!(tenancy::api_key::Created),
        "timada-tenancy/AgentKeys" => {
            |event| data::<tenancy::agent::Minted>(event).map(|minted| Whose::user(&minted.user_id))
        }
        "timada-google/Connection" => shop_named_by!(google::Connected),
        "timada-google/SearchDay" => shop_named_by!(google::DayFetched),
        "timada-google/SearchWatch" => {
            shop_named_by!(google::SearchChecked, google::SearchCheckFailed)
        }
        "timada-google/AdsDay" => shop_named_by!(google::AdsDayFetched),
        "timada-google/AdsWatch" => shop_named_by!(google::AdsChecked, google::AdsCheckFailed),
        "timada-google/MerchantFeed" => {
            shop_named_by!(google::MerchantRead, google::MerchantCountriesRead)
        }
        "timada-google/MerchantWatch" => {
            shop_named_by!(google::MerchantChecked, google::MerchantCheckFailed)
        }
        "timada-google/MerchantNotice" => shop_named_by!(google::Owed),
        "timada-orders/SalesTaxNotice" => {
            shop_named_by!(timada_orders::aggregator::sales_tax::Owed)
        }
        "timada-google/Campaign" => shop_named_by!(google::CampaignCreated),
        "timada-google/Tuning" => shop_named_by!(
            google::TuningSet,
            google::RoundRequested,
            google::RoundPrepared,
            google::RoundFailed,
        ),
        "timada-research/Study" => {
            |event| data::<research::Created>(event).map(|created| Whose::user(&created.created_by))
        }
        "timada-research/SpendDay" => |event| {
            data::<research::Held>(event)
                .map(|held| Whose::user(&held.user_id))
                .or_else(|| {
                    data::<research::Charged>(event).map(|charged| Whose::user(&charged.user_id))
                })
        },
        _ => return None,
    };
    Some(owner)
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
    /// Whose each stream of no shop met so far is, by aggregate type and id.
    owners: Mutex<HashMap<(&'static str, String), Whose>>,
    /// What each open response asked for ([`Hub::changes`]), by the number
    /// it was given.
    pages: Mutex<HashMap<u64, Wanted>>,
    opened: AtomicU64,
    /// The node's read models and the file they read, once they run
    /// ([`settle`]).
    read_models: OnceLock<ReadModels>,
    changes: broadcast::Sender<Change>,
    /// The stamp of the newest event heard (unix microseconds).
    heard_up_to: watch::Sender<u64>,
    /// The stamp up to which the read models were last found to show the
    /// store ([`Hub::shown`]): they never go back from it.
    shown_up_to: AtomicU64,
    /// How many times the read models were waited for so far, and how many
    /// of those ended with one still behind ([`Hub::shown`]).
    waits: AtomicU64,
    late: AtomicU64,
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
            owners: Mutex::default(),
            pages: Mutex::default(),
            opened: AtomicU64::new(0),
            read_models: OnceLock::new(),
            changes: broadcast::channel(BACKLOG).0,
            heard_up_to: watch::channel(0).0,
            shown_up_to: AtomicU64::new(0),
            waits: AtomicU64::new(0),
            late: AtomicU64::new(0),
            closed: watch::channel(false).0,
            since_micros: since,
        }))
    }

    /// Notes a change to send once the read models show it. One that no
    /// page open on this node is told of is only remembered as heard, and
    /// the read models are not waited for.
    fn hear(&self, whose: Whose, topic: &'static str) {
        let change = Change { whose, topic };
        {
            let now = Instant::now();
            let mut lately = lock(&self.0.lately);
            if lately.len() >= REMEMBERED {
                lately.retain(|_, heard| now.duration_since(*heard) < LATELY);
            }
            lately.insert(change.clone(), now);
        }
        tracing::trace!(
            tenant = %change.whose.tenant,
            user = %change.whose.user,
            topic,
            pages = lock(&self.0.pages).len(),
            "heard"
        );
        if !self.wanted(&change) {
            return;
        }
        let new = lock(&self.0.heard).insert(change);
        if new {
            self.0.wake.notify_one();
        }
    }

    /// Whether a page open on this node is told of `change`.
    fn wanted(&self, change: &Change) -> bool {
        lock(&self.0.pages)
            .values()
            .any(|wanted| wanted.keeps(change))
    }

    /// How many responses are open on this node.
    pub fn pages(&self) -> usize {
        lock(&self.0.pages).len()
    }

    /// How often the read models were waited for since the node started.
    pub fn waited(&self) -> Waited {
        Waited {
            waits: self.0.waits.load(Ordering::Relaxed),
            late: self.0.late.load(Ordering::Relaxed),
        }
    }

    /// Whose the stream of `event`, an event of no shop, is: what the event
    /// says, else what an earlier one said, else what the stream's first
    /// event says, read from `executor`. Nobody's when none says, or the
    /// store cannot be read: such a change is told to the administrators
    /// alone, which is the safe side.
    async fn owner<E: evento::Executor>(
        &self,
        executor: &E,
        aggregate_type: &'static str,
        event: &evento::Event,
    ) -> Whose {
        let Some(owner) = owner_of(aggregate_type) else {
            return Whose::default();
        };
        let key = (aggregate_type, event.aggregate_id.clone());
        let known = owner(event).or_else(|| lock(&self.0.owners).get(&key).cloned());
        let whose = match known {
            Some(whose) => whose,
            None => {
                let first = executor
                    .read(
                        Some(Arc::from([EventFilter {
                            aggregate_type: aggregate_type.to_owned(),
                            aggregate_id: Some(event.aggregate_id.clone()),
                            name: None,
                        }])),
                        Some(RoutingKey::All),
                        TenantFilter::Only(String::new()),
                        Args::forward(1, None),
                        None,
                    )
                    .await;
                match first {
                    Ok(first) => first
                        .edges
                        .first()
                        .and_then(|edge| owner(&edge.node))
                        .unwrap_or_default(),
                    Err(err) => {
                        tracing::debug!(
                            error = %format!("{err:#}"),
                            aggregate_type,
                            "cannot read whose a stream is: its change is told to the administrators alone"
                        );
                        return Whose::default();
                    }
                }
            }
        };
        let mut owners = lock(&self.0.owners);
        if owners.len() >= OWNERS_KEPT {
            owners.clear();
        }
        owners.insert(key, whose.clone());
        whose
    }

    /// Waits, [`WAIT_TO_SHOW`] at most, until this node's read models show
    /// the store up to the event stamped `micros`, which another node told
    /// a page of: until the event was heard here, then until the read
    /// models have handled it. At once when this node already showed as
    /// much.
    pub async fn shown_after(&self, micros: u64) {
        if self.0.shown_up_to.load(Ordering::Acquire) >= micros {
            return;
        }
        let ahead = SystemTime::now()
            .checked_add(AHEAD_AT_MOST)
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map_or(u64::MAX, |at| {
                u64::try_from(at.as_micros()).unwrap_or(u64::MAX)
            });
        if micros > ahead {
            return;
        }
        let shown = async {
            let mut heard = self.0.heard_up_to.subscribe();
            if heard.wait_for(|heard| *heard >= micros).await.is_ok() {
                self.shown(micros).await;
            }
        };
        if tokio::time::timeout(WAIT_TO_SHOW, shown).await.is_err() {
            tracing::debug!(
                micros,
                "a page is answered before this node shows what it was told of"
            );
        }
    }

    /// Waits, [`SETTLE_WITHIN`] at most, until what this node's store holds
    /// now is in its read models' tables: until they have handled its
    /// newest event, which is one read of the file. For an answer made
    /// outside a page (an assistant's call), which was told of nothing and
    /// cannot say what it was shown: it first reads the stream it is about
    /// through the cluster, so that this node's store holds it, then waits
    /// here before it reads the tables.
    pub async fn shown_now(&self) {
        use evento::Executor as _;

        let Some(read_models) = self.0.read_models.get() else {
            return;
        };
        let newest = read_models
            .store
            .read(
                None,
                Some(RoutingKey::All),
                TenantFilter::All,
                Args::backward(1, None),
                None,
            )
            .await;
        match newest {
            Ok(newest) => {
                if let Some(edge) = newest.edges.first() {
                    self.shown(edge.node.timestamp_micros()).await;
                }
            }
            Err(err) => tracing::debug!(
                error = %format!("{err:#}"),
                "cannot read the store's newest event: the read models are not waited for"
            ),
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

    /// Waits, [`SETTLE_WITHIN`] at most, until the read models that run
    /// have handled every event stamped `micros` or before: what was heard
    /// up to there is in their tables. `false` when the wait ended with one
    /// still behind, or because the node stops.
    ///
    /// Each read model is waited for on its own word, told as it
    /// acknowledges, so nothing is read from the store however many wait
    /// and however long: one that follows no event up to `micros` is past
    /// it as soon as the store says none can still come before it. A
    /// worker that does not run, or stops meanwhile, is not waited for.
    async fn shown(&self, micros: u64) -> bool {
        let Some(read_models) = self.0.read_models.get() else {
            return true;
        };
        if self.0.shown_up_to.load(Ordering::Acquire) >= micros {
            return true;
        }
        self.0.waits.fetch_add(1, Ordering::Relaxed);
        let mut closed = self.0.closed.subscribe();
        let give_up = Instant::now() + SETTLE_WITHIN;
        let running = read_models.workers.running();
        let all = futures_util::future::join_all(running.iter().map(|worker| async move {
            tokio::time::timeout_at(give_up, worker.handled_through(micros))
                .await
                .is_err()
                .then(|| worker.name())
        }));
        let behind: Vec<&str> = tokio::select! {
            _ = closed.wait_for(|closed| *closed) => return false,
            behind = all => behind.into_iter().flatten().collect(),
        };
        if behind.is_empty() {
            self.0.shown_up_to.fetch_max(micros, Ordering::AcqRel);
            return true;
        }
        self.0.late.fetch_add(1, Ordering::Relaxed);
        tracing::debug!(
            behind = %behind.join(", "),
            "the read models are not waited for any longer: still behind"
        );
        false
    }

    /// What a page is told now: `topic` changed, and this node has heard
    /// the store up to the newest event so far.
    fn told(&self, topic: &'static str) -> Told {
        Told {
            topic,
            after: *self.0.heard_up_to.borrow(),
        }
    }

    /// The changes from now on that `wanted` keeps ([`EVERYTHING`] for a
    /// topic when some may have been missed), for a response that stays
    /// open. It ends when the node stops.
    pub fn changes(&self, wanted: Wanted) -> impl Stream<Item = Told> + Send + use<> {
        // Listening before looking back: a change heard in between is told
        // one way or the other.
        let changes = self.0.changes.subscribe();
        let closed = self.0.closed.subscribe();
        let page = self.0.opened.fetch_add(1, Ordering::Relaxed);
        lock(&self.0.pages).insert(page, wanted.clone());
        let open = Open {
            hub: self.clone(),
            page,
        };
        // How many more times the page is told to read everything, for
        // what it may have been rendered without.
        let catch_up = if self.heard_lately(&wanted) {
            TOLD_AGAIN
        } else {
            0
        };
        let hub = self.clone();
        futures_util::stream::unfold(
            (changes, closed, wanted, catch_up, open),
            move |(mut changes, mut closed, wanted, catch_up, open)| {
                let hub = hub.clone();
                async move {
                    if catch_up > 0 {
                        let heard = *hub.0.heard_up_to.borrow();
                        let shown = tokio::select! {
                            _ = closed.wait_for(|closed| *closed) => return None,
                            shown = hub.shown(heard) => shown,
                        };
                        let left = if shown { 0 } else { catch_up - 1 };
                        return Some((hub.told(EVERYTHING), (changes, closed, wanted, left, open)));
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
                        return Some((hub.told(topic), (changes, closed, wanted, 0, open)));
                    }
                }
            },
        )
    }
}

/// An open response among those the hub hears changes for, until it ends.
struct Open {
    hub: Hub,
    page: u64,
}

impl Drop for Open {
    fn drop(&mut self) {
        lock(&self.hub.0.pages).remove(&self.page);
    }
}

/// The node's read models, and the file they read.
struct ReadModels {
    store: crate::cluster::Executor,
    workers: Workers,
}

/// How often the read models were waited for ([`Hub::shown`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Waited {
    /// The times something waited to know they had handled an event: a
    /// change to tell, a page that opened or asked for itself again, an
    /// assistant's call. Not the times the answer was already known.
    pub waits: u64,
    /// Those that ended with a read model still behind.
    pub late: u64,
}

/// How often one thing a storefront follows is read again over a store
/// that does not say when it is written to. The node's own file does.
const MARK_EVERY: Duration = Duration::from_secs(1);

/// How one thing a storefront follows stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stands {
    /// As one word (`timada_orders::order_mark`, `cart_mark`).
    pub mark: String,
    /// The streams the word was read from beyond those first named, known
    /// only once it is read: the credit notes of an order's refunds.
    pub also: Vec<EventFilter>,
}

impl From<String> for Stands {
    fn from(mark: String) -> Self {
        Self {
            mark,
            also: Vec::new(),
        }
    }
}

/// Follows one thing for a storefront's shopper: an order, or a cart being
/// paid for. `read` says how it stands now in `local`, this node's file;
/// the stream gives its word each time it is no longer `seen`, the one the
/// shopper's page was drawn with: at once if it already is not, then each
/// time one of `streams`, the `tenant`'s streams it is read from, is
/// written to and the word moved with it. The shopper is told of their own
/// order and nothing of the shop's others. It ends when the node stops.
///
/// It is woken by the file's own write signal, not by what the pages hear
/// ([`Hub::changes`]): that comes from a subscription, which is handed an
/// event only once no earlier one can still arrive, a second after it was
/// written, and then waits for the read models, which `read` does not
/// read. A page that asked again every two seconds would have shown the
/// order sooner than that (#855).
pub fn marks<F, Fut>(
    hub: &Hub,
    local: crate::cluster::Executor,
    tenant: String,
    streams: Vec<EventFilter>,
    seen: String,
    read: F,
) -> impl Stream<Item = String> + Send + use<F, Fut>
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Option<Stands>> + Send,
{
    use evento::Executor as _;

    struct Following<F> {
        local: crate::cluster::Executor,
        tenant: String,
        streams: Vec<EventFilter>,
        also: Vec<EventFilter>,
        written: Option<watch::Receiver<u64>>,
        closed: watch::Receiver<bool>,
        seen: String,
        read: F,
        /// The next look waits for no write.
        look: bool,
    }

    impl<F> Following<F> {
        fn watch(&mut self) {
            let filters = self.streams.iter().chain(&self.also).cloned().collect();
            self.written = self.local.write_watch_for(&evento::WriteInterest {
                filters: Some(filters),
                routing_key: None,
                tenant: TenantFilter::Only(self.tenant.clone()),
            });
        }
    }

    let mut following = Following {
        local,
        tenant,
        streams,
        also: Vec::new(),
        written: None,
        closed: hub.0.closed.subscribe(),
        seen,
        read,
        look: true,
    };
    // Watched before the first look: a write in between wakes the second.
    following.watch();
    futures_util::stream::unfold(following, |mut following| async move {
        loop {
            if !std::mem::take(&mut following.look) {
                let written = async {
                    let told = match following.written.as_mut() {
                        Some(written) => written.changed().await.is_ok(),
                        None => false,
                    };
                    if !told {
                        tokio::time::sleep(MARK_EVERY).await;
                    }
                };
                tokio::select! {
                    _ = following.closed.wait_for(|closed| *closed) => return None,
                    () = written => {}
                }
            } else if *following.closed.borrow() {
                return None;
            }
            let stands = (following.read)().await;
            tracing::trace!(?stands, seen = following.seen, "a shopper's mark is read");
            let Some(stands) = stands else {
                continue;
            };
            if stands.also != following.also {
                // More streams to watch: watched first, then read again,
                // for what was written to them in between.
                following.also = stands.also;
                following.watch();
                following.look = true;
                continue;
            }
            if stands.mark != following.seen {
                following.seen.clone_from(&stands.mark);
                return Some((stands.mark, following));
            }
        }
    })
}

/// What a page is told: something changed under `topic`, and the node that
/// says so has heard the store up to the event stamped `after` (unix
/// microseconds), which the page hands to the node it asks again
/// ([`Hub::shown_after`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Told {
    pub topic: &'static str,
    pub after: u64,
}

/// What one open page asked to be told of, and what it may be told.
#[derive(Clone, Debug)]
pub struct Wanted {
    /// The shops whose changes the page is told.
    shops: Vec<String>,
    /// The user whose own changes the page is told, on a page of no shop.
    user: Option<String>,
    /// An administrator on a page of no shop: told of every stream.
    all: bool,
    topics: Vec<String>,
}

impl Wanted {
    /// A page of the shop `tenant_id`: that shop's changes under the topics
    /// named in `asked` (separated by commas, each a part of the platform
    /// or one kind of stream in it), and nothing else.
    pub fn shop(tenant_id: String, asked: &str) -> Self {
        Self {
            shops: vec![tenant_id],
            user: None,
            all: false,
            topics: topics(asked),
        }
    }

    /// A page of no shop, of the user `user_id`: what is their own and
    /// what is of their `shops`; of everything for an administrator, whose
    /// pages show every tenant, user and study.
    pub fn user(user_id: String, shops: Vec<String>, admin: bool, asked: &str) -> Self {
        Self {
            shops,
            user: Some(user_id),
            all: admin,
            topics: topics(asked),
        }
    }

    fn keeps(&self, change: &Change) -> bool {
        let whose = &change.whose;
        self.topics.iter().any(|topic| covers(topic, change.topic))
            && (self.all
                || (!whose.tenant.is_empty()
                    && self.shops.iter().any(|shop| **shop == *whose.tenant))
                || (!whose.user.is_empty() && self.user.as_deref() == Some(&*whose.user)))
    }
}

fn topics(asked: &str) -> Vec<String> {
    asked
        .split(',')
        .map(str::trim)
        .filter(|topic| !topic.is_empty())
        .map(str::to_owned)
        .collect()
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
        context: &'a Context<'a, E>,
        event: &'a evento::Event,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let stamp = event.timestamp_micros();
            self.hub.0.heard_up_to.send_if_modified(|heard| {
                let newer = stamp > *heard;
                if newer {
                    *heard = stamp;
                }
                newer
            });
            if stamp < self.hub.0.since_micros {
                return Ok(());
            }
            // A shop's stream is in the shop's tenant; one of no shop says
            // whose it is itself.
            let whose = if event.tenant.is_empty() {
                self.hub
                    .owner(context.executor, self.aggregate_type, event)
                    .await
            } else {
                Whose::shop(&event.tenant)
            };
            self.hub.hear(whose, self.topic);
            Ok(())
        })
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
/// before it started is passed over ([`START_MARGIN`]). It is woken by
/// the writes alone and does not also look at the store now and then: one
/// it missed would be told with the next.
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
        .no_fallback_poll()
}

/// Sends what `hub` hears once `read_models`, which read `store`, this
/// node's file, show it ([`Hub::shown`]), until the node stops. What is
/// heard while a round waits goes out with the next one. A round that ended
/// with a read model still behind is sent all the same, and again with the
/// next round, until they have caught up or it was told [`TOLD_AGAIN`]
/// times.
pub async fn settle(hub: Hub, store: crate::cluster::Executor, read_models: Workers) {
    let _ = hub.0.read_models.set(ReadModels {
        store,
        workers: read_models,
    });
    send(&hub).await;
}

/// The sending half of [`settle`].
async fn send(hub: &Hub) {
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
        // Read after the changes are taken: an event's stamp is noted
        // before its change is, so none taken is of a later event.
        let up_to = *hub.0.heard_up_to.borrow();
        heard.extend(early.drain());
        if heard.is_empty() {
            continue;
        }
        let shown = hub.shown(up_to).await;
        for change in &heard {
            tracing::trace!(
                tenant = %change.whose.tenant,
                user = %change.whose.user,
                topic = change.topic,
                shown,
                "told to the open pages"
            );
            // No page open any more is no failure.
            let _ = hub.0.changes.send(change.clone());
        }
        told = if shown { 0 } else { told + 1 };
        if !shown && told < TOLD_AGAIN {
            // Told again to those still there to be told.
            heard.retain(|change| hub.wanted(change));
            early = heard;
        }
        if early.is_empty() {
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
    use std::sync::atomic::AtomicBool;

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
        assert!(followed.contains(&("timada-orders/Order", "orders/Order")));
        assert!(followed.contains(&("timada-tenancy/Tenant", "tenancy/Tenant")));
    }

    #[test]
    fn a_page_is_told_of_what_is_its_own() {
        let of = |tenant: &str, user: &str, topic| Change {
            whose: Whose {
                tenant: tenant.into(),
                user: user.into(),
            },
            topic,
        };
        let shop = Wanted::shop("shop-1".into(), "orders, tenancy,identity");
        assert!(shop.keeps(&of("shop-1", "", "orders/Order")));
        assert!(shop.keeps(&of("shop-1", "", "orders/Cart")));
        assert!(shop.keeps(&of("shop-1", "alice", "tenancy/Tenant")));
        assert!(
            !shop.keeps(&of("shop-2", "", "orders/Order")),
            "another shop's"
        );
        assert!(
            !shop.keeps(&of("shop-1", "", "catalog/Product")),
            "not asked for"
        );
        assert!(!shop.keeps(&of("", "", "identity/User")), "nobody's");
        assert!(
            !shop.keeps(&of("", "alice", "tenancy/Tenant")),
            "a user's own"
        );

        // One kind of stream alone: the shop's carts move without it.
        let orders = Wanted::shop("shop-1".into(), "orders/Order,catalog");
        assert!(orders.keeps(&of("shop-1", "", "orders/Order")));
        assert!(!orders.keeps(&of("shop-1", "", "orders/Cart")), "a cart");
        assert!(
            !orders.keeps(&of("shop-1", "", "orders/OrderMail")),
            "a name that only starts the same"
        );
        assert!(orders.keeps(&of("shop-1", "", "catalog/Product")));

        let alice = Wanted::user(
            "alice".into(),
            vec!["shop-1".into()],
            false,
            "tenancy,research",
        );
        assert!(alice.keeps(&of("", "alice", "research/Study")));
        assert!(
            alice.keeps(&of("shop-1", "", "tenancy/Tenant")),
            "one of her shops"
        );
        assert!(
            alice.keeps(&of("shop-9", "alice", "tenancy/Tenant")),
            "a shop she just made"
        );
        assert!(
            !alice.keeps(&of("", "bob", "research/Study")),
            "another user's"
        );
        assert!(
            !alice.keeps(&of("shop-2", "bob", "tenancy/Tenant")),
            "another's shop"
        );
        assert!(!alice.keeps(&of("", "", "tenancy/ApiKey")), "nobody's");

        let admin = Wanted::user("root".into(), Vec::new(), true, "identity,tenancy");
        assert!(admin.keeps(&of("", "", "identity/User")));
        assert!(admin.keeps(&of("shop-2", "bob", "tenancy/Tenant")));
        assert!(!admin.keeps(&of("", "", "orders/Order")), "not asked for");
    }

    /// Every topic a page names is one a stream is told under: a misspelt
    /// one would be asked for and never told.
    #[test]
    fn every_topic_a_page_follows_exists() {
        fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    found.push(path);
                }
            }
        }
        let mut files = Vec::new();
        sources(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app"),
            &mut files,
        );
        let mut named = 0;
        for file in files {
            let source = std::fs::read_to_string(&file).unwrap();
            for marker in [".follows(\"", "data-follows=\""] {
                for found in source.split(marker).skip(1) {
                    let asked = found.split('"').next().unwrap();
                    for topic in asked.split_whitespace() {
                        named += 1;
                        assert!(
                            followed().iter().any(|(_, told)| covers(topic, told)),
                            "{}: no stream is told under `{topic}`",
                            file.display()
                        );
                    }
                }
            }
        }
        assert!(named > 60, "{named} topics read");
    }

    /// Every stream said to say whose it is exists, and under a platform
    /// context: a shop's own streams are in its tenant and need no such
    /// reading.
    #[test]
    fn the_streams_that_say_whose_they_are_exist() {
        let named: Vec<&str> = followed()
            .iter()
            .map(|(aggregate_type, _)| *aggregate_type)
            .filter(|aggregate_type| owner_of(aggregate_type).is_some())
            .collect();
        assert_eq!(named.len(), 19, "{named:?}");
        for aggregate_type in named {
            let topic = topic_of(aggregate_type).unwrap();
            // The orders' one stream that is the platform's: the notice of
            // a state's sales tax threshold.
            assert!(
                [
                    "tenancy",
                    "google",
                    "research",
                    "invoicing",
                    "orders/SalesTaxNotice"
                ]
                .iter()
                .any(|part| covers(part, topic)),
                "{aggregate_type}"
            );
        }
        assert!(owner_of("timada-identity/Session").is_none());
        assert!(owner_of("timada-orders/Order").is_none());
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

    /// A read model that never gets through an event.
    #[evento::subscription]
    async fn on_created_never<E: evento::Executor>(
        _context: &Context<'_, E>,
        _event: Stored<Created>,
    ) -> anyhow::Result<()> {
        std::future::pending().await
    }

    /// The stamp of the newest event `store` holds.
    async fn newest(store: &Executor) -> u64 {
        use evento::Executor as _;

        store
            .read(
                None,
                Some(RoutingKey::All),
                TenantFilter::All,
                Args::backward(1, None),
                None,
            )
            .await
            .unwrap()
            .edges
            .first()
            .expect("the store holds an event")
            .node
            .timestamp_micros()
    }

    async fn next(changes: &mut (impl Stream<Item = Told> + Unpin)) -> Option<&'static str> {
        told(changes).await.map(|told| told.topic)
    }

    async fn told(changes: &mut (impl Stream<Item = Told> + Unpin)) -> Option<Told> {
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
        tokio::spawn(settle(
            hub.clone(),
            store.clone(),
            Workers::new(vec![read_model.clone()]),
        ));

        let mut wanted =
            Box::pin(hub.changes(Wanted::user("alice".into(), Vec::new(), false, "tenancy")));
        let mut other =
            Box::pin(hub.changes(Wanted::user("alice".into(), Vec::new(), false, "orders")));
        create(&store, "Acme").await;
        let first = told(&mut wanted).await.expect("the change is told");
        assert_eq!(first.topic, "tenancy/Tenant");
        assert!(
            slow.0.load(Ordering::SeqCst),
            "told before the read model had the event"
        );
        // The page asks this node again: it has shown that much, no wait.
        assert!(first.after > 0);
        tokio::time::timeout(Duration::from_millis(100), hub.shown_after(first.after))
            .await
            .expect("the node that told shows it");

        // Another node, which has not heard the event yet, keeps the page
        // until it has; one that never does answers all the same.
        let behind = Hub::new();
        let waiting = tokio::spawn({
            let behind = behind.clone();
            async move { behind.shown_after(first.after).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waiting.is_finished(),
            "answered before the event was heard"
        );
        behind.0.heard_up_to.send_replace(first.after);
        tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .expect("answered once the event is heard")
            .unwrap();
        // A stamp no node can have told is not waited for.
        tokio::time::timeout(Duration::from_millis(100), Hub::new().shown_after(u64::MAX))
            .await
            .expect("no wait for a stamp far ahead");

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

    /// However many wait to know whether the read models hold an event,
    /// all are answered once they do, and nothing is asked of the store:
    /// the read model says it itself.
    #[tokio::test]
    async fn all_who_wait_are_answered_once_the_read_models_hold_the_event() {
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
        tokio::spawn(settle(
            hub.clone(),
            store.clone(),
            Workers::new(vec![read_model.clone()]),
        ));
        // Once the hub has its read models.
        while hub.0.read_models.get().is_none() {
            tokio::task::yield_now().await;
        }

        create(&store, "Acme").await;
        let written = newest(&store).await;
        let waiting: Vec<_> = (0..200)
            .map(|_| {
                let hub = hub.clone();
                tokio::spawn(async move { hub.shown(written).await })
            })
            .collect();
        for waiter in waiting {
            assert!(waiter.await.unwrap(), "answered while still behind");
        }
        assert!(
            slow.0.load(Ordering::SeqCst),
            "answered before the read model had the event"
        );
        let waited = hub.waited();
        assert_eq!(waited.late, 0);
        assert!(waited.waits <= 200, "{waited:?}");

        // What was shown stays shown: no wait for it, nor for less.
        assert!(hub.shown(written).await);
        assert!(hub.shown(written - 1).await);
        assert_eq!(hub.waited(), waited);

        // What the store holds now is that event: an assistant's call is
        // answered at once too.
        tokio::time::timeout(Duration::from_millis(500), hub.shown_now())
            .await
            .expect("no wait for what is shown");

        // An event the read model does not follow is passed as soon as
        // none it follows can still come before it.
        let later = written + 1;
        assert!(
            tokio::time::timeout(Duration::from_secs(1), hub.shown(later))
                .await
                .expect("a read model at rest is past a later stamp"),
        );

        // A node that stops answers whoever still waits.
        create(&store, "Later").await;
        let last = newest(&store).await;
        let waiting = tokio::spawn({
            let hub = hub.clone();
            async move { hub.shown(last).await }
        });
        tokio::task::yield_now().await;
        hub.close();
        assert!(!waiting.await.unwrap());
        read_model.stop();
        read_model.stopped().await;
    }

    /// A read model that does not get to an event in time is not waited
    /// for any longer, and the wait says so.
    #[tokio::test]
    async fn a_read_model_still_behind_is_not_waited_for_for_ever() {
        let store: Executor = Evento::new(Turso::in_memory_concurrent().await.unwrap());
        let read_model = crate::workers::start(
            "stuck",
            SubscriptionBuilder::new("test/stuck")
                .handler(on_created_never())
                .any_routing_key(),
            &store,
        )
        .await
        .unwrap();
        let hub = Hub::new();
        tokio::spawn(settle(
            hub.clone(),
            store.clone(),
            Workers::new(vec![read_model.clone()]),
        ));
        while hub.0.read_models.get().is_none() {
            tokio::task::yield_now().await;
        }
        create(&store, "Acme").await;
        let written = newest(&store).await;
        let started = Instant::now();
        assert!(
            !hub.shown(written).await,
            "said shown by a stuck read model"
        );
        assert!(started.elapsed() >= SETTLE_WITHIN);
        assert_eq!(hub.waited(), Waited { waits: 1, late: 1 });
    }

    /// A page rendered before the read model had the change starts
    /// listening after the event was heard, with nobody listening then: it
    /// is told to read everything again, once the read model shows it.
    #[tokio::test]
    async fn the_read_models_are_waited_for_what_an_open_page_shows_alone() {
        let store: Executor = Evento::new(Turso::in_memory_concurrent().await.unwrap());
        let read_model = crate::workers::start(
            "slow",
            SubscriptionBuilder::new("test/slow")
                .data(Slow::default())
                .handler(on_created())
                .any_routing_key(),
            &store,
        )
        .await
        .unwrap();
        let hub = Hub::new();
        tokio::spawn(settle(
            hub.clone(),
            store.clone(),
            Workers::new(vec![read_model.clone()]),
        ));
        while hub.0.read_models.get().is_none() {
            tokio::task::yield_now().await;
        }
        let mut page = Box::pin(hub.changes(Wanted::shop("shop-1".into(), "orders/Order")));
        assert_eq!(hub.pages(), 1);

        // Another shop's order, and this shop's cart: heard, and that is all.
        hub.hear(Whose::shop("shop-2"), "orders/Order");
        hub.hear(Whose::shop("shop-1"), "orders/Cart");
        assert!(
            lock(&hub.0.heard).is_empty(),
            "kept for a page that is not told"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            hub.waited(),
            Waited::default(),
            "waited for what no page shows"
        );

        // The shop's order, of an event the read model follows: waited
        // for, then told.
        create(&store, "Acme").await;
        hub.0.heard_up_to.send_replace(newest(&store).await);
        hub.hear(Whose::shop("shop-1"), "orders/Order");
        assert_eq!(next(&mut page).await, Some("orders/Order"));
        assert_eq!(hub.waited(), Waited { waits: 1, late: 0 });

        // A page that opens after a change it shows was passed over reads
        // everything, once the read models show it: they already do.
        let mut late = Box::pin(hub.changes(Wanted::shop("shop-2".into(), "orders")));
        assert_eq!(next(&mut late).await, Some(EVERYTHING));
        assert_eq!(hub.waited().waits, 1);

        // Once the pages are gone nothing is kept for them.
        drop(page);
        drop(late);
        assert_eq!(hub.pages(), 0);
        hub.hear(Whose::shop("shop-1"), "orders/Order");
        assert!(lock(&hub.0.heard).is_empty());

        hub.close();
        read_model.stop();
        read_model.stopped().await;
    }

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
        tokio::spawn(settle(
            hub.clone(),
            store.clone(),
            Workers::new(vec![read_model.clone()]),
        ));

        create(&store, "Acme").await;
        let heard = Wanted::user("alice".into(), Vec::new(), false, "tenancy");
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
        let mut other =
            Box::pin(hub.changes(Wanted::user("alice".into(), Vec::new(), false, "orders")));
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

    /// A storefront's shopper is told when their own order is no longer
    /// as their page showed it, at once if it already is not, the moment
    /// one of its streams is written to, and nothing of the shop's other
    /// changes.
    #[tokio::test]
    async fn a_shopper_is_told_of_their_own_order_only() {
        let store: Executor = Evento::new(Turso::in_memory_concurrent().await.unwrap());
        let hub = Hub::new();
        let stands = Arc::new(Mutex::new(Stands::from("paid/0".to_owned())));
        let looks = Arc::new(AtomicU64::new(0));
        let read = {
            let (stands, looks) = (stands.clone(), looks.clone());
            move || {
                looks.fetch_add(1, Ordering::SeqCst);
                let now = stands.lock().unwrap().clone();
                async move { Some(now) }
            }
        };
        // Streams of the shop's orders: the shopper's, and another's.
        let write = |id: &str| {
            let store = store.clone();
            let id = id.to_owned();
            async move {
                evento::append(id)
                    .tenant("shop-1")
                    .original_version(0)
                    .event(&timada_orders::aggregator::Fulfilled {
                        tracking: None,
                        tracking_url: None,
                        fulfilled_by: "dashboard".into(),
                    })
                    .commit(&store)
                    .await
                    .unwrap();
            }
        };
        let stream = |id: &str| EventFilter::by_id::<timada_orders::aggregator::Order>(id);
        let follow = |seen: &str| {
            Box::pin(marks(
                &hub,
                store.clone(),
                "shop-1".into(),
                vec![stream("order-1")],
                seen.into(),
                read.clone(),
            ))
        };

        // Drawn before the order was paid: told at once.
        let mut late = follow("authorized/0");
        assert_eq!(late.next().await.as_deref(), Some("paid/0"));

        let mut page = follow("paid/0");
        let quiet = Duration::from_millis(300);
        assert!(
            tokio::time::timeout(quiet, page.next()).await.is_err(),
            "told of an order that stands as its page shows it"
        );
        // Another order of the shop changed: this one is not even read.
        let before = looks.load(Ordering::SeqCst);
        write("order-2").await;
        assert!(tokio::time::timeout(quiet, page.next()).await.is_err());
        assert_eq!(looks.load(Ordering::SeqCst), before, "read for another's");

        // It is refunded: the credit note to come is in a stream of its own,
        // which is followed from then on.
        *stands.lock().unwrap() = Stands {
            mark: "refunded/0".into(),
            also: vec![stream("credit-note-1")],
        };
        write("order-1").await;
        assert_eq!(told_mark(&mut page).await.as_deref(), Some("refunded/0"));
        stands.lock().unwrap().mark = "refunded/1".into();
        write("credit-note-1").await;
        assert_eq!(told_mark(&mut page).await.as_deref(), Some("refunded/1"));

        hub.close();
        assert_eq!(page.next().await, None);
    }

    /// Well within what a store that says nothing of its writes would take
    /// ([`MARK_EVERY`]): the write itself woke the response.
    async fn told_mark(page: &mut (impl Stream<Item = String> + Unpin)) -> Option<String> {
        tokio::time::timeout(MARK_EVERY / 2, page.next())
            .await
            .expect("told as soon as written")
    }

    /// A response that fell too far behind reads everything again.
    #[tokio::test]
    async fn a_page_that_missed_changes_is_told_to_read_everything() {
        let hub = Hub::new();
        let mut page =
            Box::pin(hub.changes(Wanted::user("alice".into(), Vec::new(), false, "tenancy")));
        for _ in 0..=BACKLOG {
            hub.0
                .changes
                .send(Change {
                    whose: Whose::default(),
                    topic: "orders/Order",
                })
                .unwrap();
        }
        assert_eq!(next(&mut page).await, Some(EVERYTHING));
    }
}
