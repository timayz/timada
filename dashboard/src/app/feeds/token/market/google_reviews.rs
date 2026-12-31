//! `GET /feeds/{token}/{market}/google-reviews`: a shop's published
//! reviews for one country and language as Google's product reviews feed
//! reads them. The reviews are the shop's own, all of them; each names its
//! product by the page that country's shopping feed leads to, so the stars
//! show on the country's listings (#1119).

use topcoat::{Result, context::Cx, router::response::IntoResponse, router::route};

use super::market;
use crate::app::feeds::token::reviews;

#[route(GET)]
pub async fn google_reviews(cx: &Cx) -> Result<impl IntoResponse> {
    reviews(cx, Some(market(cx))).await
}
