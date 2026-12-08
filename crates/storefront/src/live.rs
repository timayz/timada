//! What tells a shopper's open page that their order, or the payment they
//! wait on, has moved, without the page asking again and again.
//!
//! The dashboard keeps a response open and writes an event each time the
//! order or the cart no longer stands as the page was drawn
//! (`GET /store/orders/{order_id}/live`, `GET /store/carts/{cart_id}/live`,
//! with the key, as for the carts: see [`crate::cart`]). The page was drawn
//! with a mark ([`timada_orders::order_mark`], [`timada_orders::cart_mark`]),
//! which goes along: if the dashboard's is already another, it says so at
//! once. The host answers its own page with the stream this gives.

use std::time::Duration;

use anyhow::Context as _;
use futures_util::Stream;
use topcoat_core::{context::Cx, error::Result};

use crate::context::store;
use crate::error::{into_error, reach};
use crate::store::Store;

/// How long one such response is kept: the page's browser asks for another
/// when it ends, so a connection the dashboard forgot is not kept for ever.
const KEPT_FOR: Duration = Duration::from_secs(600);

impl Store {
    /// See [`order_moves`].
    pub async fn order_moves(
        &self,
        order_id: &str,
        seen: &str,
    ) -> anyhow::Result<impl Stream<Item = ()> + Send + use<>> {
        self.moves(&format!("orders/{order_id}/live"), &[("seen", seen)])
            .await
    }

    /// See [`payment_moves`].
    pub async fn payment_moves(
        &self,
        cart_id: &str,
        request_id: &str,
        seen: &str,
    ) -> anyhow::Result<impl Stream<Item = ()> + Send + use<>> {
        self.moves(
            &format!("carts/{cart_id}/live"),
            &[("request", request_id), ("seen", seen)],
        )
        .await
    }

    /// The events of the dashboard's `/store/{path}`, one item each, until
    /// the response ends or breaks.
    async fn moves(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<impl Stream<Item = ()> + Send + use<>> {
        let api = self
            .api()
            .context("no dashboard address: set StoreConfig::api_url to sell")?;
        let response = reach(
            api.client
                .get(format!("{}/store/{path}", api.url))
                .query(query)
                .bearer_auth(&api.token)
                .timeout(KEPT_FOR)
                .send()
                .await,
        )?;
        anyhow::ensure!(
            response.status().is_success(),
            "the dashboard answered {} to /store/{path}",
            response.status()
        );
        Ok(futures_util::stream::unfold(
            (response, Vec::new()),
            |(mut response, mut read)| async move {
                loop {
                    if let Some(moved) = take_event(&mut read) {
                        if moved {
                            return Some(((), (response, read)));
                        }
                        continue;
                    }
                    // Ended, or broken: either way the page asks again.
                    let chunk = response.chunk().await.ok()??;
                    read.extend_from_slice(&chunk);
                }
            },
        ))
    }
}

/// Takes the next whole event off what was read so far: `Some(true)` for
/// one that carries data, `Some(false)` for a comment sent to keep the
/// response open, `None` while no event is whole yet.
fn take_event(read: &mut Vec<u8>) -> Option<bool> {
    let end = read.windows(2).position(|pair| pair == b"\n\n")?;
    let event: Vec<u8> = read.drain(..end + 2).collect();
    Some(
        event
            .split(|byte| *byte == b'\n')
            .any(|line| line.starts_with(b"data:")),
    )
}

/// An item each time the order no longer stands as `seen` says, the mark
/// its page was drawn with ([`timada_orders::order_mark`]): at once if it
/// already does not. For the host's own response to the page.
pub async fn order_moves(
    cx: &Cx,
    order_id: &str,
    seen: &str,
) -> Result<impl Stream<Item = ()> + Send + use<>> {
    store(cx)
        .order_moves(order_id, seen)
        .await
        .map_err(into_error)
}

/// The same for the payment `request_id` of a cart the shopper waits on
/// ([`timada_orders::cart_mark`]).
pub async fn payment_moves(
    cx: &Cx,
    cart_id: &str,
    request_id: &str,
    seen: &str,
) -> Result<impl Stream<Item = ()> + Send + use<>> {
    store(cx)
        .payment_moves(cart_id, request_id, seen)
        .await
        .map_err(into_error)
}

#[cfg(test)]
mod tests {
    use super::take_event;

    #[test]
    fn events_are_taken_whole_and_comments_told_apart() {
        let mut read = b":\n\ndata: paid/1\n\ndata: pa".to_vec();
        assert_eq!(take_event(&mut read), Some(false), "a comment");
        assert_eq!(take_event(&mut read), Some(true));
        assert_eq!(take_event(&mut read), None, "not whole yet");
        read.extend_from_slice(b"id/2\n\n");
        assert_eq!(take_event(&mut read), Some(true));
        assert!(read.is_empty());
    }
}
