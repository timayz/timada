pub mod rename;

use topcoat::{
    Result,
    context::Cx,
    router::{href, module_param, page},
    view::{View, view},
};

module_param!(pub study_id);

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let id = study_id(cx).to_owned();
    Ok(view! {
        <main class="text-[#ab12cd]">
            <h1>"spike study " (id.clone())</h1>
            <form method="post" action=(href!(rename::rename, study_id: id.clone()))>
                <input name="name" />
                <button>"rename"</button>
            </form>
            <a id="back" href=(href!(super::index))>"back"</a>
        </main>
    })
}
