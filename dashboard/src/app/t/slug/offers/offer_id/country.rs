use serde::Deserialize;
use timada_catalog::parse_amount;
use timada_discounts::DiscountError;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::SeeOther, route},
};

use super::act;

/// What an offer costs in a country, as its row posts it.
#[derive(Deserialize)]
pub struct CountryForm {
    country: String,
    /// Empty leaves the country to the price worked out.
    #[serde(default)]
    price: String,
}

impl CountryForm {
    fn cents(&self) -> std::result::Result<Option<u64>, DiscountError> {
        match self.price.trim() {
            "" => Ok(None),
            typed => parse_amount(typed)
                .map(Some)
                .map_err(|_| DiscountError::InvalidOfferPrice),
        }
    }
}

/// Types what the offer costs in a country the shop prices apart, or
/// leaves it to the country's rule again.
#[route(POST)]
pub async fn country(cx: &Cx, Form(form): Form<CountryForm>) -> Result<SeeOther> {
    act(cx, "Offer price saved.", async |discounts, actor, id| {
        let cents = form.cents()?;
        discounts
            .set_offer_country_price(actor, id, &form.country, cents)
            .await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_price_goes_back_to_the_one_worked_out() {
        let form = |typed: &str| CountryForm {
            country: "GB".to_owned(),
            price: typed.to_owned(),
        };
        assert_eq!(form(" ").cents().unwrap(), None);
        assert_eq!(form("10,99").cents().unwrap(), Some(1099));
        assert!(matches!(
            form("ten").cents(),
            Err(DiscountError::InvalidOfferPrice)
        ));
    }
}
