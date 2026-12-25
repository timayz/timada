use serde::Deserialize;
use timada_catalog::parse_amount;
use timada_discounts::DiscountError;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, route},
};

use super::act;

/// What a fixed amount is worth in another currency, as its row posts it.
#[derive(Deserialize)]
pub struct AmountForm {
    currency: String,
    /// Empty leaves the currency to the amount worked out.
    #[serde(default)]
    amount: String,
}

impl AmountForm {
    fn cents(&self) -> std::result::Result<Option<u64>, DiscountError> {
        match self.amount.trim() {
            "" => Ok(None),
            typed => parse_amount(typed)
                .map(Some)
                .map_err(|_| DiscountError::InvalidAmount),
        }
    }
}

/// Types what the discount is worth in a currency, or leaves it to the
/// amount worked out again.
#[route(POST)]
pub async fn amount(cx: &Cx, Form(form): Form<AmountForm>) -> Result<SeeOther> {
    act(cx, "Amount saved.", async |discounts, actor, id| {
        let cents = form.cents()?;
        discounts
            .set_discount_amount(actor, id, &form.currency, cents)
            .await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_amount_goes_back_to_the_one_worked_out() {
        let form = |typed: &str| AmountForm {
            currency: "GBP".to_owned(),
            amount: typed.to_owned(),
        };
        assert_eq!(form(" ").cents().unwrap(), None);
        assert_eq!(form("4,50").cents().unwrap(), Some(450));
        assert!(matches!(
            form("four").cents(),
            Err(DiscountError::InvalidAmount)
        ));
    }
}
