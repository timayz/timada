//! Write side of placing a shop's paid orders on AliExpress, and of reading
//! them again until they ship.

use evento::{Executor, Projection, ProjectionAggregate, WriteError, metadata::Event};

use super::claim_ae_order;
use crate::aggregator::forward::{
    AlsoPlaced, Asking, Billed, Checked, Done, Dropped, Failed, Forward, ForwardItem, Placed,
    Requested, Started,
};
use crate::error::AliexpressError;
use crate::model::{AeBill, AeOrderItem};
use crate::value_object::{
    ALIEXPRESS_ACTOR, FORWARD_RETRY_DELAYS_SECS, FORWARD_STALL_SECS, forward_id,
    replacement_forward_id,
};

/// Where placing an order on AliExpress stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ForwardStatus {
    /// Asked for, not taken on yet.
    #[default]
    Requested,
    /// A node took it on and has not said how it went: if it stopped, the
    /// order may or may not be on AliExpress.
    Started,
    /// AliExpress took it; read again until it ships.
    Placed,
    /// Nothing was placed.
    Failed,
    /// No longer read again.
    Done,
}

impl ForwardStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::Started => "started",
            Self::Placed => "placed",
            Self::Failed => "failed",
            Self::Done => "done",
        }
    }
}

/// One AliExpress order of a forward, as last read.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AeOrderState {
    pub id: String,
    /// Empty until read.
    pub status: String,
    pub logistics_status: String,
    pub tracking: Vec<String>,
    /// AliExpress closed it without shipping it.
    pub closed: bool,
    /// What AliExpress asks for it, once a read said.
    #[serde(default)]
    pub bill: Option<AeBill>,
    /// The items of the forward it held, once it closed and that is known:
    /// they are no longer to come. `None` for an order still open, and for
    /// one closed whose items nobody could tell.
    #[serde(default)]
    pub lost: Option<Vec<ForwardItem>>,
}

/// A shop's order on AliExpress. Serialized whole into its read-model row,
/// for the order's page.
#[evento::projection(id = id, name = "timada-aliexpress/ForwardState")]
#[evento::snapshot(none)]
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ForwardState {
    pub id: String,
    pub order_id: String,
    pub status: ForwardStatus,
    pub requested_by: String,
    /// Unix seconds of the last `Requested`.
    pub requested_at: u64,
    pub items: Vec<ForwardItem>,
    pub ae_orders: Vec<AeOrderState>,
    /// AliExpress was asked to charge the account.
    pub pay_requested: bool,
    /// Every line of the shop's order was bought on AliExpress.
    pub complete: bool,
    /// Unix seconds AliExpress took it.
    pub placed_at: Option<u64>,
    /// Why the last attempt placed nothing.
    pub last_error: Option<String>,
    /// The last attempt bought nothing and is to be tried again on its own
    /// ([`Self::retry_at`]).
    pub retry: bool,
    /// The attempts in a row that bought nothing and were to be tried again,
    /// since a member last asked for it.
    pub failures: u32,
    /// Unix seconds of the last failure.
    pub failed_at: Option<u64>,
    /// The company whose account the last attempt asked AliExpress on, and
    /// when (unix seconds): what paces that account's orders.
    pub company_id: Option<String>,
    pub asked_at: Option<u64>,
    /// The tracking the shop's order was fulfilled with, if it was.
    pub fulfilled_tracking: Option<String>,
    /// AliExpress orders of an attempt that overlapped the one recorded: the
    /// order was bought twice, and these are to cancel there.
    pub also_placed: Vec<String>,
    /// Unix seconds of the last event.
    pub updated_at: u64,
}

impl ForwardState {
    /// Every parcel number AliExpress gave, in order.
    pub fn tracking(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for number in self.ae_orders.iter().flat_map(|order| &order.tracking) {
            if !all.contains(number) {
                all.push(number.clone());
            }
        }
        all
    }

    /// Whether every AliExpress order has a parcel number.
    pub fn all_shipped(&self) -> bool {
        !self.ae_orders.is_empty()
            && self
                .ae_orders
                .iter()
                .all(|order| !order.tracking.is_empty())
    }

    /// Whether AliExpress closed every one of its orders, shipping none.
    pub fn all_closed(&self) -> bool {
        !self.ae_orders.is_empty() && self.ae_orders.iter().all(|order| order.closed)
    }

    /// What AliExpress is still to send of what was bought: the items, less
    /// those of the orders it closed.
    pub fn coming(&self) -> Vec<ForwardItem> {
        let mut coming = self.items.clone();
        for lost in self
            .ae_orders
            .iter()
            .filter_map(|order| order.lost.as_ref())
        {
            coming.retain(|item| !lost.iter().any(|gone| gone.is(item)));
        }
        coming
    }

    /// Whether what every closed order held is known: the goods that are no
    /// longer to come can then be told from those that are.
    pub fn closures_known(&self) -> bool {
        self.ae_orders
            .iter()
            .all(|order| !order.closed || order.lost.is_some())
    }

    /// Whether every order AliExpress did not close has a parcel number:
    /// nothing more is awaited of this forward.
    pub fn open_orders_shipped(&self) -> bool {
        self.ae_orders
            .iter()
            .all(|order| order.closed || !order.tracking.is_empty())
    }

    /// The items of the forward its closed order `ae_order_id` held, when
    /// that can be told: those AliExpress lists in it (`listed`, empty
    /// when it does not say), else all that is still to come when no other
    /// order of the forward could hold any of it (it is the only one, or
    /// what every other one held is known and they are closed too).
    /// `None` when nobody can tell: the merchant does.
    pub fn held_by(&self, ae_order_id: &str, listed: &[AeOrderItem]) -> Option<Vec<ForwardItem>> {
        let coming = self.coming();
        if !listed.is_empty() {
            let held: Vec<ForwardItem> = coming
                .iter()
                .filter(|item| {
                    listed.iter().any(|line| {
                        line.ae_product_id == item.ae_product_id
                            && (line.sku_id.is_empty() || line.sku_id == item.sku_id)
                    })
                })
                .cloned()
                .collect();
            // Listed, and none of it is the forward's: not for here to say.
            return (!held.is_empty()).then_some(held);
        }
        let alone = self
            .ae_orders
            .iter()
            .filter(|order| order.id != ae_order_id)
            .all(|order| order.closed && order.lost.is_some());
        alone.then_some(coming)
    }

    /// Whether AliExpress still waits to be paid for one of its orders: one
    /// it took and did not close, that it has not said paid since.
    pub fn unpaid(&self) -> bool {
        self.status == ForwardStatus::Placed
            && self.ae_orders.iter().any(|order| {
                !order.closed && (order.status.is_empty() || order.status == "PLACE_ORDER_SUCCESS")
            })
    }

    /// When the sweep places it again on its own (unix seconds): after an
    /// attempt that bought nothing, a while after the failure
    /// ([`FORWARD_RETRY_DELAYS_SECS`]), until the tries run out. `None` for
    /// one placed, being placed, or failed for the merchant to decide.
    pub fn retry_at(&self) -> Option<u64> {
        if self.status != ForwardStatus::Failed || !self.retry {
            return None;
        }
        let delay = FORWARD_RETRY_DELAYS_SECS.get(self.failures.checked_sub(1)? as usize)?;
        Some(self.failed_at?.saturating_add(*delay))
    }
}

pub fn forward_projection<E: Executor>() -> Projection<E, ForwardState> {
    Projection::new::<Forward>()
        .handler(on_requested())
        .handler(on_started())
        .handler(on_asking())
        .handler(on_placed())
        .handler(on_also_placed())
        .handler(on_failed())
        .handler(on_checked())
        .handler(on_done())
        .handler(on_billed())
        .handler(on_dropped())
        .strict()
}

#[evento::handler]
async fn on_asking(event: Event<Asking>, forward: &mut ForwardState) -> anyhow::Result<()> {
    forward.company_id = Some(event.data.company_id.to_owned());
    forward.asked_at = Some(event.timestamp);
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_also_placed(
    event: Event<AlsoPlaced>,
    forward: &mut ForwardState,
) -> anyhow::Result<()> {
    for id in &event.data.ae_order_ids {
        if !forward.also_placed.contains(id) {
            forward.also_placed.push(id.to_owned());
        }
    }
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_requested(event: Event<Requested>, forward: &mut ForwardState) -> anyhow::Result<()> {
    forward.id = event.aggregate_id.to_owned();
    forward.order_id = event.data.order_id.to_owned();
    forward.status = ForwardStatus::Requested;
    forward.requested_by = event.data.requested_by.to_owned();
    forward.requested_at = event.timestamp;
    forward.last_error = None;
    forward.retry = false;
    // A member asking starts the tries over; the dashboard's own request
    // (the order coming in, or the sweep trying again) counts on.
    if event.data.requested_by != ALIEXPRESS_ACTOR {
        forward.failures = 0;
    }
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_started(event: Event<Started>, forward: &mut ForwardState) -> anyhow::Result<()> {
    forward.status = ForwardStatus::Started;
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_dropped(event: Event<Dropped>, forward: &mut ForwardState) -> anyhow::Result<()> {
    if let Some(order) = forward
        .ae_orders
        .iter_mut()
        .find(|order| order.id == event.data.ae_order_id)
    {
        order.lost = Some(event.data.items.to_owned());
    }
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_placed(event: Event<Placed>, forward: &mut ForwardState) -> anyhow::Result<()> {
    forward.status = ForwardStatus::Placed;
    forward.items = event.data.items.to_owned();
    forward.ae_orders = event
        .data
        .ae_order_ids
        .iter()
        .map(|id| AeOrderState {
            id: id.to_owned(),
            ..Default::default()
        })
        .collect();
    forward.pay_requested = event.data.pay_requested;
    forward.complete = event.data.complete;
    forward.placed_at = Some(event.timestamp);
    forward.last_error = None;
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_failed(event: Event<Failed>, forward: &mut ForwardState) -> anyhow::Result<()> {
    forward.status = ForwardStatus::Failed;
    forward.last_error = Some(event.data.reason.to_owned());
    forward.retry = event.data.retry;
    if event.data.retry {
        forward.failures += 1;
    }
    forward.failed_at = Some(event.timestamp);
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_checked(event: Event<Checked>, forward: &mut ForwardState) -> anyhow::Result<()> {
    let data = &event.data;
    if let Some(order) = forward
        .ae_orders
        .iter_mut()
        .find(|order| order.id == data.ae_order_id)
    {
        order.status = data.status.to_owned();
        order.logistics_status = data.logistics_status.to_owned();
        order.tracking = data.tracking.to_owned();
        order.closed = data.closed;
    }
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_done(event: Event<Done>, forward: &mut ForwardState) -> anyhow::Result<()> {
    forward.status = ForwardStatus::Done;
    if event.data.fulfilled {
        forward.fulfilled_tracking = event.data.tracking.to_owned();
    }
    forward.updated_at = event.timestamp;
    Ok(())
}

#[evento::handler]
async fn on_billed(event: Event<Billed>, forward: &mut ForwardState) -> anyhow::Result<()> {
    let data = &event.data;
    if let Some(order) = forward
        .ae_orders
        .iter_mut()
        .find(|order| order.id == data.ae_order_id)
    {
        order.bill = Some(AeBill {
            currency: data.currency.to_owned(),
            total_cents: data.total_cents,
            shipping_cents: data.shipping_cents,
            tax_cents: data.tax_cents,
        });
    }
    forward.updated_at = event.timestamp;
    Ok(())
}

/// What a placement recorded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Placement {
    pub ae_order_ids: Vec<String>,
    pub items: Vec<ForwardItem>,
    pub pay_requested: bool,
    pub complete: bool,
}

/// What recording the orders AliExpress took came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacedRecord {
    /// The forward is placed as these orders (now, or already).
    Placed,
    /// The forward was placed as other orders, by an attempt that overlapped
    /// this one: these are recorded beside them (`AlsoPlaced`), for the
    /// merchant to cancel on AliExpress (now, or already).
    AlsoPlaced,
}

#[evento::command]
impl<E: Executor> super::Command<E> {
    /// Asks for `order_id` to be placed on AliExpress; the forward's id. A
    /// placed one is `AlreadyForwarded`. One asked for or taken on is
    /// `Forwarding` unless `again`: a node that stopped half-way leaves no
    /// word of whether AliExpress took it, so only the merchant, having
    /// looked there, asks again. A failed one is asked for again.
    pub async fn request_forward(
        &self,
        actor: &str,
        order_id: &str,
        again: bool,
        routing_key: Option<String>,
    ) -> Result<String, AliexpressError> {
        self.request_forward_as_opt(actor, order_id, forward_id(order_id), again, routing_key)
            .await
    }

    /// Asks for what a shopper took in place of goods AliExpress closed its
    /// order for to be bought there: the answer written at the version
    /// `answered_at_version` of the order `order_id`, and nothing else of
    /// the order. The forward's id; refused as
    /// [`request_forward`](Self::request_forward) refuses, each answer
    /// being bought once.
    pub async fn request_replacement_forward(
        &self,
        actor: &str,
        order_id: &str,
        answered_at_version: u16,
        again: bool,
        routing_key: Option<String>,
    ) -> Result<String, AliexpressError> {
        self.request_forward_as_opt(
            actor,
            order_id,
            replacement_forward_id(order_id, answered_at_version),
            again,
            routing_key,
        )
        .await
    }

    /// Asks again for the forward `forward_id`, the order's own or one that
    /// buys a replacement, whichever it is: what the sweep does for one
    /// whose attempt bought nothing. The forward's id; refused as
    /// [`request_forward`](Self::request_forward) refuses.
    pub async fn request_forward_by_id(
        &self,
        actor: &str,
        forward_id: &str,
        again: bool,
        routing_key: Option<String>,
    ) -> Result<String, AliexpressError> {
        let forward = self.require_forward(forward_id).await?;
        self.request_forward_as_opt(
            actor,
            &forward.order_id,
            forward.id.clone(),
            again,
            routing_key,
        )
        .await
    }

    async fn request_forward_as(
        &self,
        actor: &str,
        order_id: &str,
        id: String,
        again: bool,
        routing_key: Option<String>,
    ) -> Result<String, AliexpressError> {
        let requested = Requested {
            order_id: order_id.to_owned(),
            requested_by: actor.to_owned(),
        };
        let lost = |err: WriteError| match err {
            WriteError::InvalidOriginalVersion => AliexpressError::Forwarding,
            other => other.into(),
        };
        match self.load_forward_by_id(&id).await? {
            None => {
                evento::append(&id)
                    .original_version(0)
                    .routing_key_opt(routing_key)
                    .event(&requested)
                    .tenant(&self.tenant)
                    .commit(&self.executor)
                    .await
                    .map_err(lost)?;
            }
            Some(forward) => {
                match forward.status {
                    ForwardStatus::Placed | ForwardStatus::Done => {
                        return Err(AliexpressError::AlreadyForwarded);
                    }
                    ForwardStatus::Requested | ForwardStatus::Started if !again => {
                        return Err(AliexpressError::Forwarding);
                    }
                    _ => {}
                }
                forward
                    .write()?
                    .routing_key_opt(routing_key)
                    .event(&requested)
                    .tenant(&self.tenant)
                    .commit(&self.executor)
                    .await
                    .map_err(lost)?;
            }
        }
        Ok(id)
    }

    /// Takes a requested forward on; `false` when another node did first
    /// (or it is no longer to place).
    pub async fn start_forward(
        &self,
        actor: &str,
        forward_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, AliexpressError> {
        let Some(forward) = self.load_forward_by_id(forward_id).await? else {
            return Ok(false);
        };
        if forward.status != ForwardStatus::Requested {
            return Ok(false);
        }
        let written = forward
            .write()?
            .routing_key_opt(routing_key)
            .event(&Started {
                started_by: actor.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        match written {
            Ok(_) => Ok(true),
            Err(WriteError::InvalidOriginalVersion) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Fences the forward right before AliExpress is asked for it: written
    /// at `version`, the one the attempt took it on at, so an attempt
    /// overtaken in between (asked for again, given up as stalled, placed by
    /// another) asks nothing. Whether this attempt may ask.
    pub async fn begin_asking(
        &self,
        actor: &str,
        forward_id: &str,
        version: u16,
        company_id: &str,
        routing_key: Option<String>,
    ) -> Result<bool, AliexpressError> {
        let written = evento::append(forward_id)
            .original_version(version)
            .routing_key_opt(routing_key)
            .event(&Asking {
                asked_by: actor.to_owned(),
                company_id: company_id.to_owned(),
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        match written {
            Ok(_) => Ok(true),
            Err(WriteError::InvalidOriginalVersion) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Records the orders AliExpress took, then each in the platform's
    /// streams ([`claim_ae_order`]), so a push naming one finds the forward.
    /// AliExpress has them whatever the forward says meanwhile: another write
    /// in between is read again and written over, and a forward given up as
    /// stalled is placed after all. Recorded already (a retry after a write
    /// that landed), only what is left of the platform's record is written.
    /// A forward placed as other orders, by an attempt that overlapped this
    /// one, gets these beside them ([`PlacedRecord::AlsoPlaced`]): AliExpress
    /// bought it twice, and the merchant cancels these there. An order the
    /// platform holds for another forward refuses its record
    /// (`ClaimedElsewhere`), after the forward and the others are recorded.
    pub async fn record_placed(
        &self,
        actor: &str,
        forward_id: &str,
        placement: Placement,
        routing_key: Option<String>,
    ) -> Result<PlacedRecord, AliexpressError> {
        let placed = Placed {
            ae_order_ids: placement.ae_order_ids,
            items: placement.items,
            pay_requested: placement.pay_requested,
            complete: placement.complete,
            placed_by: actor.to_owned(),
        };
        let mut record = PlacedRecord::Placed;
        for attempt in 1..=super::WRITE_ATTEMPTS {
            let forward = self.require_forward(forward_id).await?;
            let mut write = forward.write()?;
            write.routing_key_opt(routing_key.clone());
            if matches!(forward.status, ForwardStatus::Placed | ForwardStatus::Done) {
                let same = forward
                    .ae_orders
                    .iter()
                    .map(|order| &order.id)
                    .eq(placed.ae_order_ids.iter());
                if same {
                    break;
                }
                record = PlacedRecord::AlsoPlaced;
                let known = placed
                    .ae_order_ids
                    .iter()
                    .all(|id| forward.also_placed.contains(id));
                if known {
                    break;
                }
                write.event(&AlsoPlaced {
                    ae_order_ids: placed.ae_order_ids.clone(),
                    placed_by: actor.to_owned(),
                });
            } else {
                write.event(&placed);
            }
            match write.tenant(&self.tenant).commit(&self.executor).await {
                Ok(_) => break,
                Err(WriteError::InvalidOriginalVersion) if attempt < super::WRITE_ATTEMPTS => {
                    record = PlacedRecord::Placed;
                }
                Err(err) => return Err(err.into()),
            }
        }
        let mut elsewhere = None;
        for ae_order_id in &placed.ae_order_ids {
            match claim_ae_order(&self.executor, ae_order_id, &self.tenant, forward_id).await {
                Ok(()) => {}
                Err(err @ AliexpressError::ClaimedElsewhere { .. }) => elsewhere = Some(err),
                Err(err) => return Err(err),
            }
        }
        match elsewhere {
            Some(err) => Err(err),
            None => Ok(record),
        }
    }

    /// Says AliExpress may have the order of a forward taken on and not
    /// heard of for [`FORWARD_STALL_SECS`] before `now` (unix seconds): the
    /// node placing it stopped, or could not record what AliExpress
    /// answered. `reason` is what the merchant reads, who looks there before
    /// placing it again. Whether it was said: `false` for a forward that
    /// moved on meanwhile, or not stalled yet.
    pub async fn fail_stalled_forward(
        &self,
        actor: &str,
        forward_id: &str,
        reason: &str,
        now: u64,
        routing_key: Option<String>,
    ) -> Result<bool, AliexpressError> {
        let Some(forward) = self.load_forward_by_id(forward_id).await? else {
            return Ok(false);
        };
        let stalled = forward.status == ForwardStatus::Started
            && now.saturating_sub(forward.updated_at) > FORWARD_STALL_SECS;
        if !stalled {
            return Ok(false);
        }
        let written = forward
            .write()?
            .routing_key_opt(routing_key)
            .event(&Failed {
                reason: reason.chars().take(500).collect(),
                failed_by: actor.to_owned(),
                retry: false,
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await;
        match written {
            Ok(_) => Ok(true),
            Err(WriteError::InvalidOriginalVersion) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Records why nothing was placed; `retry` when nothing could have been
    /// bought, so the sweep places it again ([`ForwardState::retry_at`]).
    pub async fn record_forward_failure(
        &self,
        actor: &str,
        forward_id: &str,
        reason: &str,
        retry: bool,
        routing_key: Option<String>,
    ) -> Result<(), AliexpressError> {
        let forward = self.require_forward(forward_id).await?;
        forward
            .write()?
            .routing_key_opt(routing_key)
            .event(&Failed {
                reason: reason.chars().take(500).collect(),
                failed_by: actor.to_owned(),
                retry,
            })
            .tenant(&self.tenant)
            .commit(&self.executor)
            .await?;
        Ok(())
    }

    /// Records what reading the forward's AliExpress orders again changed
    /// (`checked`: one per order read), then `done` when it is no longer to
    /// read; written against `version`, the one the read started from, so
    /// another node's read in between wins (`Write(InvalidOriginalVersion)`).
    /// Returns the version the forward is at afterwards.
    pub async fn record_checked(
        &self,
        forward_id: &str,
        version: u16,
        checked: Vec<Checked>,
        done: Option<Done>,
        routing_key: Option<String>,
    ) -> Result<u16, AliexpressError> {
        self.record_read_opt(
            forward_id,
            version,
            checked,
            Vec::new(),
            Vec::new(),
            done,
            routing_key,
        )
        .await
    }

    /// [`Self::record_checked`], with what the orders AliExpress closed
    /// held (`dropped`, those it is newly known of) and what AliExpress
    /// asks for the orders read (`billed`, those whose bill changed), in
    /// the same write.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_read(
        &self,
        forward_id: &str,
        version: u16,
        checked: Vec<Checked>,
        dropped: Vec<Dropped>,
        billed: Vec<Billed>,
        done: Option<Done>,
        routing_key: Option<String>,
    ) -> Result<u16, AliexpressError> {
        if checked.is_empty() && dropped.is_empty() && billed.is_empty() && done.is_none() {
            return Ok(version);
        }
        let mut write = evento::append(forward_id);
        write.original_version(version).routing_key_opt(routing_key);
        for read in &checked {
            write.event(read);
        }
        for drop in &dropped {
            write.event(drop);
        }
        for bill in &billed {
            write.event(bill);
        }
        if let Some(done) = &done {
            write.event(done);
        }
        write.tenant(&self.tenant).commit(&self.executor).await?;
        Ok(version
            + (checked.len() + dropped.len() + billed.len()) as u16
            + u16::from(done.is_some()))
    }
}

impl<E: Executor> super::Command<E> {
    /// The forward of a shop's order, if it was ever asked for.
    pub async fn load_forward(&self, order_id: &str) -> anyhow::Result<Option<ForwardState>> {
        self.load_forward_by_id(&forward_id(order_id)).await
    }

    /// The forward that buys what a shopper took in the answer written at
    /// that version of the order's stream, if it was ever asked for.
    pub async fn load_replacement_forward(
        &self,
        order_id: &str,
        answered_at_version: u16,
    ) -> anyhow::Result<Option<ForwardState>> {
        self.load_forward_by_id(&replacement_forward_id(order_id, answered_at_version))
            .await
    }

    pub async fn load_forward_by_id(
        &self,
        forward_id: &str,
    ) -> anyhow::Result<Option<ForwardState>> {
        forward_projection()
            .load(forward_id)
            .tenant(&self.tenant)
            .execute(&self.executor)
            .await
    }

    /// The forward and the version it was read at.
    pub async fn load_forward_versioned(
        &self,
        forward_id: &str,
    ) -> anyhow::Result<Option<(ForwardState, u16)>> {
        let Some(forward) = self.load_forward_by_id(forward_id).await? else {
            return Ok(None);
        };
        let version = forward.aggregate_version()?;
        Ok(Some((forward, version)))
    }

    async fn require_forward(&self, forward_id: &str) -> Result<ForwardState, AliexpressError> {
        self.load_forward_by_id(forward_id)
            .await?
            .ok_or(AliexpressError::NotFound)
    }
}
