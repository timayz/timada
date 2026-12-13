use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, route,
    },
};

#[derive(serde::Deserialize)]
pub struct RenameForm {
    name: String,
}

#[route(POST)]
pub async fn rename(cx: &Cx, Form(form): Form<RenameForm>) -> Result<SeeOther> {
    let id = super::study_id(cx).to_owned();
    let _ = form.name;
    Ok(see_other(
        href!(super::index, super::study_id: id).resolve(cx),
    ))
}
