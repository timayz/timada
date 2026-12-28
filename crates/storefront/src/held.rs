//! The event the catalog subscription is held at.
//!
//! The subscription tries an event that fails again and again, thirty times
//! over many minutes, before its worker says it is restarting; until then
//! evento calls it running, and the copy of the shop does not go on. Each
//! handler of the subscription is wrapped here ([`Watched`]) and notes the
//! event it failed on ([`Held`]), so the status says so at the first
//! failure, and which event it is (#1131).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use evento::Executor;
use evento::subscription::{Context, Handler};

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

/// A handler of the catalog subscription, and the note of the event it
/// fails on.
pub(crate) struct Watched<E: Executor> {
    handler: Box<dyn Handler<E>>,
    held: Held,
}

impl<E: Executor> Watched<E> {
    pub(crate) fn new(handler: Box<dyn Handler<E>>, held: &Held) -> Self {
        Watched {
            handler,
            held: held.clone(),
        }
    }
}

impl<E: Executor> Handler<E> for Watched<E> {
    fn handle<'a>(
        &'a self,
        context: &'a Context<'a, E>,
        event: &'a evento::Event,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            match self.handler.handle(context, event).await {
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
        self.handler.upcasters()
    }

    fn aggregate_type(&self) -> &'static str {
        self.handler.aggregate_type()
    }

    fn event_name(&self) -> &'static str {
        self.handler.event_name()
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
