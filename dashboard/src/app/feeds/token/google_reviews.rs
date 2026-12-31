//! `GET /feeds/{token}/google-reviews`: a shop's published reviews as
//! Google's product reviews feed reads them, so its Shopping listings show
//! their stars. Whole each time; answers 404 as the shopping feed does.

use topcoat::{Result, context::Cx, router::response::IntoResponse, router::route};

use super::reviews;

#[route(GET)]
pub async fn google_reviews(cx: &Cx) -> Result<impl IntoResponse> {
    reviews(cx, None).await
}
