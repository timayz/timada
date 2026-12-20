//! Where an order's parcels are ([`Shipment`](crate::aggregator::Shipment)):
//! the dashboard records what the carrier said, the storefront shows it.

use evento::{Executor, Projection, ProjectionAggregate, metadata::Event};

use crate::aggregator::{ParcelFollowed, Shipment};
use crate::error::OrderError;
use crate::parcel::ParcelStatus;
use crate::value_object::{ParcelStep, shipment_id};

/// What a carrier says of one parcel: its journey so far, whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParcelNews {
    pub number: String,
    /// Who carries it (`YunExpress`), when told.
    pub carrier: String,
    /// When it should arrive, in unix seconds; `0` when no one said.
    pub expected_at: u64,
    /// The language (`fr`) of the steps' second wording; empty when they
    /// are in English alone.
    pub language: String,
    /// Oldest first.
    pub steps: Vec<ParcelStep>,
}

impl ParcelNews {
    /// Whether it tells what `known` already holds, whatever language
    /// either is also worded in: the same carrier, the same day of
    /// arrival, the same steps in English.
    pub fn tells_the_same(&self, known: &ParcelState) -> bool {
        self.carrier == known.carrier
            && self.expected_at == known.expected_at.unwrap_or_default()
            && self.steps.len() == known.steps.len()
            && self.steps.iter().zip(&known.steps).all(|(told, held)| {
                told.at == held.at && told.name == held.name && told.description == held.description
            })
    }

    /// Takes each step's wording in `language` from `local`, the same
    /// journey as the carrier tells it in that language: a step is the one
    /// at the same place when both tell as many, else the first one of the
    /// same time not yet taken. A step `local` has no wording for keeps its
    /// English alone.
    pub fn worded(&mut self, language: &str, local: &ParcelNews) {
        self.language = language.to_owned();
        let aligned = self.steps.len() == local.steps.len()
            && self
                .steps
                .iter()
                .zip(&local.steps)
                .all(|(step, other)| step.at == other.at);
        let mut taken = vec![false; local.steps.len()];
        for (index, step) in self.steps.iter_mut().enumerate() {
            let found = if aligned {
                Some(index)
            } else {
                (0..local.steps.len()).find(|&at| !taken[at] && local.steps[at].at == step.at)
            };
            let Some(found) = found else { continue };
            taken[found] = true;
            step.local_name = local.steps[found].name.clone();
            step.local_description = local.steps[found].description.clone();
        }
    }
}

/// One parcel of the order, its journey as last read.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ParcelState {
    pub number: String,
    /// Who carries it, when told: for the merchant, never the shopper, as
    /// a carrier's name can tell where the goods come from.
    pub carrier: String,
    /// When it should arrive, in unix seconds, when the carrier said.
    pub expected_at: Option<u64>,
    /// The language (`fr`) of the steps' second wording; empty when they
    /// are in English alone.
    pub language: String,
    /// In the order they happened, oldest first.
    pub steps: Vec<ParcelStep>,
    /// Unix seconds of the last read that found something new.
    pub updated_at: u64,
    /// Recorded before a parcel's news named its order
    /// (`ParcelTracked`): kept until news that does comes.
    #[serde(default)]
    pub before_order: bool,
}

impl ParcelState {
    /// How far it is, from its last step.
    pub fn status(&self) -> ParcelStatus {
        ParcelStatus::of(&self.steps)
    }
}

/// The parcels of one order ([`shipment_id`] of the order's id).
#[evento::projection(id = id, name = "timada-orders/ShipmentState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShipmentState {
    pub id: String,
    pub parcels: Vec<ParcelState>,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

pub fn shipment_projection<E: Executor>() -> Projection<E, ShipmentState> {
    Projection::new::<Shipment>()
        .handler(on_parcel_followed())
        .strict()
}

#[evento::handler]
async fn on_parcel_followed(
    event: Event<ParcelFollowed>,
    state: &mut ShipmentState,
) -> anyhow::Result<()> {
    state.id = event.aggregate_id.to_owned();
    let at = event.timestamp;
    let data = event.data;
    // The journeys recorded before news named its order were read from
    // another call, which named a parcel by another number
    // (`CNG00100251615322` then, `LZ992103935FR` since, for one real parcel
    // of 2026-12): matched by number, the same parcel would be told twice.
    // The first news that names the order holds every parcel its supplier
    // tells of, and takes their place.
    let before_order = data.order_id.is_empty();
    if !before_order {
        state.parcels.retain(|parcel| !parcel.before_order);
    }
    let read = ParcelState {
        number: data.number,
        carrier: data.carrier,
        expected_at: (data.expected_at > 0).then_some(data.expected_at),
        language: data.language,
        steps: data.steps,
        updated_at: at,
        before_order,
    };
    match state
        .parcels
        .iter_mut()
        .find(|parcel| parcel.number == read.number)
    {
        Some(parcel) => *parcel = read,
        None => state.parcels.push(read),
    }
    state.updated_at = at;
    Ok(())
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// The order's parcels as last read; `None` while none was followed.
    pub async fn load_shipment(&self, order_id: &str) -> anyhow::Result<Option<ShipmentState>> {
        shipment_projection()
            .load(shipment_id(order_id))
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// Records the journey of one of the order's parcels as the carrier
    /// gives it, whole. The same news as last recorded writes nothing:
    /// `Ok(false)`. Nothing is recorded of a parcel with no step yet, so the
    /// stream starts with the first news.
    pub async fn record_parcel_tracking(
        &self,
        actor: &str,
        order_id: &str,
        news: ParcelNews,
        routing_key: Option<String>,
    ) -> Result<bool, OrderError> {
        let number = news.number.trim();
        if number.is_empty() {
            return Err(OrderError::InvalidTracking);
        }
        let state = self.load_shipment(order_id).await?;
        let known = state
            .as_ref()
            .and_then(|state| state.parcels.iter().find(|parcel| parcel.number == number));
        match known {
            Some(parcel)
                if news.tells_the_same(parcel)
                    && news.language == parcel.language
                    && news.steps == parcel.steps =>
            {
                return Ok(false);
            }
            None if news.steps.is_empty() => return Ok(false),
            _ => {}
        }
        let mut write = match &state {
            Some(state) => state.write()?,
            None => {
                let mut write = evento::append(shipment_id(order_id));
                write.original_version(0);
                write
            }
        };
        write.routing_key_opt(routing_key);
        write.event(&ParcelFollowed {
            order_id: order_id.to_owned(),
            number: number.to_owned(),
            carrier: news.carrier,
            expected_at: news.expected_at,
            language: news.language,
            steps: news.steps,
            tracked_by: actor.to_owned(),
        });
        write.tenant(&self.tenant).commit(&self.executor).await?;
        Ok(true)
    }
}
