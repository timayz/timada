//! The event the catalog subscription is held at.
//!
//! The subscription tries an event that fails again and again, thirty times
//! over many minutes, before its worker says it is restarting; until then
//! evento calls it running, and the copy of the shop does not go on. Each
//! handler of the subscription is wrapped here ([`Watched`]) and notes the
//! event it failed on ([`Held`]), so the status says so at the first
//! failure, and which event it is (#1131).
//!
//! An event of a kind this library does not know, which a dashboard newer
//! than the shop wrote, is not such a failure: the wrapper passes over it,
//! notes it in the local database ([`PassedOver`]) for the status to say,
//! and the copy goes on with what it can read.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use evento::subscription::{Context, Handler};
use evento::{AggregateEvents, Executor, FromEventError};
use timada_core::db::Db;

/// The event the copy of the shop does not get past.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HeldEvent {
    /// The aggregate and the event, as the store names them
    /// (`timada-pages/Languages::LanguagesSet`).
    pub event: String,
    /// The event's own id.
    pub id: String,
    /// The stream it belongs to, and its version there.
    pub stream: String,
    pub version: u16,
    /// Why the last try failed.
    pub error: String,
    /// Unix seconds of the first try that failed.
    pub since: u64,
    /// How many tries failed so far.
    pub attempts: u32,
}

/// What the handlers last said: the event one of them failed on, until that
/// event, or one after it, goes through.
#[derive(Clone, Default)]
pub(crate) struct Held(Arc<Mutex<Option<(HeldEvent, u64)>>>);

impl Held {
    /// The event the subscription is held at, if it is.
    pub(crate) fn at(&self) -> Option<HeldEvent> {
        self.lock().as_ref().map(|(held, _)| held.clone())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<(HeldEvent, u64)>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn failed(&self, event: &evento::Event, error: &anyhow::Error) {
        let mut held = self.lock();
        let id = event.id.to_string();
        let error = format!("{error:#}");
        match held.as_mut() {
            Some((held, _)) if held.id == id => {
                held.error = error;
                held.attempts += 1;
            }
            _ => {
                *held = Some((
                    HeldEvent {
                        event: format!("{}::{}", event.aggregate_type, event.name),
                        id,
                        stream: event.aggregate_id.clone(),
                        version: event.version,
                        error,
                        since: timada_core::unix_now(),
                        attempts: 1,
                    },
                    event.timestamp_micros(),
                ));
            }
        }
    }

    /// The event went through. A pass tried again starts before the event
    /// it failed on: one that came earlier going through once more says
    /// nothing of it, so the note stays, and with it when the trouble
    /// began.
    fn passed(&self, event: &evento::Event) {
        let mut held = self.lock();
        let Some((at, stamp)) = held.as_ref() else {
            return;
        };
        if at.id == event.id.to_string() || event.timestamp_micros() > *stamp {
            *held = None;
        }
    }
}

/// A kind of event the copy passed over: one its library has no handler
/// for, written by a dashboard newer than the shop.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PassedOver {
    /// The aggregate and the event, as the store names them.
    pub event: String,
    /// How many of them were passed over since the copy last started again.
    pub count: i64,
    /// The stream of the last one, and its version there.
    pub stream: String,
    pub version: i64,
    /// Unix seconds of the first and of the last.
    pub since: i64,
    pub last_at: i64,
}

/// The kinds of event the copy passed over, by name; empty for a shop that
/// knows all it was told.
pub(crate) async fn passed_over(db: &Db) -> anyhow::Result<Vec<PassedOver>> {
    let rows: Vec<(String, i64, String, i64, i64, i64)> = db
        .fetch_all(
            "SELECT event, count, stream, version, since, last_at FROM storefront_passed_over
             ORDER BY event",
            (),
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(
            |(event, count, stream, version, since, last_at)| PassedOver {
                event,
                count,
                stream,
                version,
                since,
                last_at,
            },
        )
        .collect())
}

/// Whether the library knows the event's kind: `false` only for a name no
/// variant of `A` has. A payload that does not decode is another matter,
/// left to the handler.
fn knows<A: AggregateEvents>(event: &evento::Event) -> bool {
    !matches!(
        A::Events::try_from(event),
        Err(FromEventError::UnknownEvent { .. })
    )
}

/// One stream the copy follows: its handler, and how to tell an event of
/// a kind the library does not know.
pub(crate) struct Followed<E: Executor> {
    handler: Box<dyn Handler<E>>,
    knows: fn(&evento::Event) -> bool,
}

impl<E: Executor> Followed<E> {
    pub(crate) fn new<A: AggregateEvents>(handler: impl Handler<E> + 'static) -> Self {
        // What tells an event it does not know reads the handler's own
        // aggregate.
        assert_eq!(A::aggregate_type(), handler.aggregate_type());
        Followed {
            handler: Box::new(handler),
            knows: knows::<A>,
        }
    }

    /// The aggregate the handler says it follows.
    #[cfg(test)]
    pub(crate) fn handles(&self) -> &'static str {
        self.handler.aggregate_type()
    }
}

/// A handler of the catalog subscription, the note of the event it fails
/// on, and what it passes over.
pub(crate) struct Watched<E: Executor> {
    followed: Followed<E>,
    held: Held,
    /// The names already asked about: an event is decoded to tell only the
    /// first time its name is met.
    known: Mutex<HashMap<String, bool>>,
}

impl<E: Executor> Watched<E> {
    pub(crate) fn new(followed: Followed<E>, held: &Held) -> Self {
        Watched {
            followed,
            held: held.clone(),
            known: Mutex::default(),
        }
    }

    fn knows(&self, event: &evento::Event) -> bool {
        let mut known = self
            .known
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(known) = known.get(&event.name) {
            return *known;
        }
        let knows = (self.followed.knows)(event);
        known.insert(event.name.clone(), knows);
        knows
    }
}

/// Notes one more event of a kind the library does not know. Delivered
/// twice, it is counted twice: the count says how much, not exactly.
async fn pass_over(db: &Db, event: &evento::Event) -> anyhow::Result<()> {
    let now = i64::try_from(timada_core::unix_now()).unwrap_or(i64::MAX);
    db.execute(
        "INSERT INTO storefront_passed_over (event, count, stream, version, since, last_at)
         VALUES (?1, 1, ?2, ?3, ?4, ?4)
         ON CONFLICT (event) DO UPDATE SET count = count + 1, stream = excluded.stream,
            version = excluded.version, last_at = excluded.last_at",
        (
            format!("{}::{}", event.aggregate_type, event.name),
            event.aggregate_id.as_str(),
            i64::from(event.version),
            now,
        ),
    )
    .await?;
    Ok(())
}

impl<E: Executor> Handler<E> for Watched<E> {
    fn handle<'a>(
        &'a self,
        context: &'a Context<'a, E>,
        event: &'a evento::Event,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let handled = if self.knows(event) {
                self.followed.handler.handle(context, event).await
            } else {
                // Nothing of it can be read: the rows stay as the events
                // the library knows left them, and the next of those on
                // the stream writes them again.
                tracing::warn!(
                    event = %format!("{}::{}", event.aggregate_type, event.name),
                    stream = %event.aggregate_id,
                    version = event.version,
                    "an event this library does not know is passed over: the dashboard is \
                     newer than the shop"
                );
                let db: Db = context.extract();
                pass_over(&db, event).await
            };
            match handled {
                Ok(()) => {
                    self.held.passed(event);
                    Ok(())
                }
                Err(error) => {
                    self.held.failed(event, &error);
                    Err(error)
                }
            }
        })
    }

    fn upcasters(&self) -> &'static [evento::Upcaster] {
        self.followed.handler.upcasters()
    }

    fn aggregate_type(&self) -> &'static str {
        self.followed.handler.aggregate_type()
    }

    fn event_name(&self) -> &'static str {
        self.followed.handler.event_name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: u128, at: u64) -> evento::Event {
        evento::Event {
            id: ulid::Ulid::from(id),
            aggregate_id: "languages".to_owned(),
            aggregate_type: "timada-pages/Languages".to_owned(),
            name: "LaterSaid".to_owned(),
            version: 2,
            timestamp: at,
            ..Default::default()
        }
    }

    #[test]
    fn the_event_that_fails_is_noted_until_the_copy_is_past_it() {
        let held = Held::default();
        assert_eq!(held.at(), None);
        let failing = event(2, 20);
        held.failed(&failing, &anyhow::anyhow!("no handler"));
        let at = held.at().unwrap();
        assert_eq!(at.event, "timada-pages/Languages::LaterSaid");
        assert_eq!((at.stream.as_str(), at.version), ("languages", 2));
        assert_eq!((at.error.as_str(), at.attempts), ("no handler", 1));

        // The pass is tried again from before it: what came earlier goes
        // through once more, and the event fails again.
        held.passed(&event(1, 10));
        held.failed(&failing, &anyhow::anyhow!("no handler, again"));
        let again = held.at().unwrap();
        assert_eq!(
            (again.error.as_str(), again.attempts),
            ("no handler, again", 2)
        );
        assert_eq!(again.since, at.since);

        // It goes through at last.
        held.passed(&failing);
        assert_eq!(held.at(), None);

        // Or the copy is past it: a later event went through.
        held.failed(&failing, &anyhow::anyhow!("no handler"));
        held.passed(&event(3, 30));
        assert_eq!(held.at(), None);
    }
}
