//! Answers one proposal: approved, with the values the member changed, or
//! refused, with why. An approval the shop would not take comes back as
//! the page itself, with the reason and what was typed.

use std::collections::HashMap;

use serde::Deserialize;
use timada_tenancy::PERMISSION_PROPOSALS_APPROVE;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page},
    view::{View, view},
};

use super::{AFTER_PREFIX, proposal_page, proposal_url, require_proposal};
use crate::app::t::slug::proposals::{Answered, approve_one, refuse_one};
use crate::app::t::slug::require_tenant;

#[derive(Deserialize)]
pub struct AnswerForm {
    /// `approve` or `refuse`.
    verdict: String,
    #[serde(default)]
    reason: String,
    /// The values, among anything else posted.
    #[serde(flatten)]
    fields: HashMap<String, String>,
}

/// A text as it compares whatever line ends the browser posted it with.
fn lines(value: &str) -> String {
    value.replace("\r\n", "\n")
}

#[page(POST)]
pub async fn answer(cx: &Cx, Form(form): Form<AnswerForm>) -> Result<impl View> {
    let access = require_tenant(cx).await?;
    access
        .require_permission(cx, PERMISSION_PROPOSALS_APPROVE)
        .await?;
    let proposal = require_proposal(cx, &access).await?;
    let slug = access.tenant.slug.clone();
    let approving = form.verdict == "approve";
    let (answered, message) = if approving {
        // What the member changed: a value posted as it was shown is none.
        let edits = proposal
            .changes
            .iter()
            .filter_map(|change| {
                let posted = form
                    .fields
                    .get(&format!("{AFTER_PREFIX}{}", change.field))?;
                (lines(posted).trim() != lines(&change.after).trim())
                    .then(|| (change.field.clone(), posted.clone()))
            })
            .collect();
        (
            approve_one(cx, &access, &proposal, edits).await?,
            "Approved: the change is being made.",
        )
    } else {
        (
            refuse_one(&access, &proposal.id, &form.reason).await?,
            "Refused.",
        )
    };
    let back = |error, message| {
        topcoat::Error::from(see_other(proposal_url(
            cx,
            &slug,
            &proposal.id,
            error,
            message,
        )))
    };
    // An approval left as it was is answered with the page, so nothing
    // typed is lost; anything else goes back to it.
    let (error, refused) = match answered {
        Answered::Done => return Err(back(None, Some(message))),
        Answered::OutOfDate => return Err(back(Some("proposal_out_of_date"), None)),
        Answered::Left(code) if !approving => return Err(back(Some(code), None)),
        Answered::Left(code) => (Some(code), None),
        Answered::Refused(why) => (None, Some(why)),
    };
    Ok(view! {
        proposal_page(error: error, refused: refused.as_deref(), typed: &form.fields)
    })
}
