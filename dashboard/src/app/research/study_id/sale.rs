use topcoat::{
    Result,
    context::{Cx, context},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        route,
    },
};

use super::{require_owned, study_url};
use crate::app::research::{error_code, research};
use crate::ecb::EuroRates;
use crate::research::usd_worth;

#[derive(serde::Deserialize)]
pub struct SaleForm {
    /// `take` to take the sale suggested; anything else dismisses it.
    verdict: String,
}

/// Answers the sale an agent suggested for the study. Taken, it replaces
/// the one the study is scored from, with the day's rate of its currency
/// as the form that sets a sale by hand gives it; the brands, the words
/// excluded and the count of products stay.
#[route(POST)]
pub async fn sale(cx: &Cx, Form(form): Form<SaleForm>) -> Result<SeeOther> {
    let (study, user_id) = require_owned(cx).await?;
    let (answered, message) = if form.verdict == "take" {
        let usd_micros = match &study.suggested_sale {
            Some(suggested) => {
                let rates = context::<std::sync::Arc<dyn EuroRates>>(cx);
                let day = timada_core::civil::format_date(crate::auth::now());
                usd_worth(rates.as_ref(), &suggested.sale.currency, &day).await
            }
            None => None,
        };
        (
            research(cx)
                .take_sale(&user_id, &study.id, usd_micros)
                .await,
            "Taken: the study is scored from this sale.",
        )
    } else {
        (
            research(cx).dismiss_sale(&user_id, &study.id).await,
            "Dismissed.",
        )
    };
    match answered {
        Ok(()) => Ok(see_other(format!(
            "{}#score",
            study_url(cx, &study.id, None, Some(message))
        ))),
        Err(err) if err.is_user_facing() => Ok(see_other(study_url(
            cx,
            &study.id,
            Some(error_code(&err)),
            None,
        ))),
        Err(err) => Err(err.into()),
    }
}
