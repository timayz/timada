//! Spike: a page of this crate links to a page of another crate by type.

use timada_pages_spike::app::spike::study_id;
use topcoat::{
    Result,
    context::Cx,
    router::{href, page},
    view::{View, view},
};

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <a id="typed" href=(href!(study_id::index, study_id::study_id: "from-dashboard"))>"typed link"</a>
    })
}
