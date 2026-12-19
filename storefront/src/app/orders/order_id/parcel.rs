//! An order's parcels as its pages show them: how far each is along its
//! journey, when it should arrive, and its steps.

use timada_storefront::{ParcelAnswer, ParcelStatus, format_date};
use topcoat::{
    Result,
    context::Cx,
    view::{View, view},
};

use crate::app::blog::long_date;
use crate::app::words::{Worded, t};
use timada_storefront::spoken;

/// The legs of a parcel's journey, as the progress bar names them.
const LEGS: [ParcelStatus; ParcelStatus::STAGES as usize] = [
    ParcelStatus::InfoReceived,
    ParcelStatus::InTransit,
    ParcelStatus::OutForDelivery,
    ParcelStatus::Delivered,
];

/// One parcel, worded for the visitor.
struct Card {
    number: String,
    status: &'static str,
    headline: Worded<'static>,
    /// How many of [`LEGS`] it has behind it, and that said in words.
    stage: u8,
    progress: String,
    /// Each leg: its name, whether it is behind, whether the parcel is on it.
    legs: Vec<(Worded<'static>, bool, bool)>,
    trouble: bool,
    late: bool,
    expected: Option<String>,
    /// Latest first.
    steps: Vec<Step>,
}

/// One step of a parcel's journey.
struct Step {
    /// What it says of how far the parcel is.
    status: &'static str,
    /// Its day, for a machine and for the visitor.
    day: Option<(String, String)>,
    said: String,
    /// Whether `said` is the carrier's own words, rather than the status.
    worded: bool,
}

/// The steps to show, latest first: those with only a status to say that
/// follow one another saying the same are one line, at the day of the
/// latest. A journey the carrier did not word in the visitor's language
/// would say « En route » a dozen times otherwise.
fn told_once(mut steps: Vec<Step>) -> Vec<Step> {
    steps.dedup_by(|earlier, later| {
        !earlier.worded && !later.worded && earlier.status == later.status
    });
    steps
}

/// A card per parcel with news, each with its progress bar and its steps,
/// latest first. A step reads in the carrier's words when it has them in
/// the visitor's language, else as how far it says the parcel is, once for
/// the steps in a row that say the same ([`told_once`]). `late`
/// marks the parcels still not delivered as overdue.
#[topcoat::view::component]
pub async fn parcel_cards(
    cx: &Cx,
    parcels: &[ParcelAnswer],
    #[default] late: bool,
) -> Result<impl View> {
    let language = spoken(cx);
    let cards: Vec<Card> = parcels
        .iter()
        .filter(|parcel| !parcel.steps.is_empty())
        .map(|parcel| {
            let delivered = parcel.status == ParcelStatus::Delivered;
            let stage = parcel.stage();
            let steps = parcel
                .steps
                .iter()
                .rev()
                .map(|step| {
                    let day = (step.at > 0).then(|| {
                        (
                            format_date(step.at),
                            long_date(cx, i64::try_from(step.at).unwrap_or_default()),
                        )
                    });
                    let carrier = parcel.wording_in(step, &language);
                    let said = match carrier {
                        Some(said) => said.to_owned(),
                        None => parcel_status(step.status).resolve(cx).into_owned(),
                    };
                    Step {
                        status: step.status.key(),
                        day,
                        said,
                        worded: carrier.is_some(),
                    }
                })
                .collect();
            let steps = told_once(steps);
            Card {
                number: parcel.number.clone(),
                status: parcel.status.key(),
                headline: parcel_status(parcel.status),
                stage,
                progress: t!(order_parcel_progress, stage: stage, of: ParcelStatus::STAGES)
                    .resolve(cx)
                    .into_owned(),
                legs: LEGS
                    .iter()
                    .map(|leg| {
                        (
                            parcel_status(*leg),
                            leg.stage() <= stage,
                            leg.stage() == stage,
                        )
                    })
                    .collect(),
                trouble: parcel.status.is_trouble(),
                late: late && !delivered,
                expected: parcel
                    .expected_at
                    .filter(|_| !delivered)
                    .map(|at| long_date(cx, i64::try_from(at).unwrap_or_default()))
                    .map(|date| {
                        t!(order_parcel_expected, date: date)
                            .resolve(cx)
                            .into_owned()
                    }),
                steps,
            }
        })
        .collect();

    Ok(view! {
        for card in &cards {
            <section class="parcel" data-order-parcel=(&card.number) data-parcel-status=(card.status)>
                <h2>(t!(order_parcel, number: &card.number))</h2>
                <p class="parcel-status">
                    <strong>(card.headline.clone())</strong>
                    if card.late {
                        " · " <span data-parcel-late="">(t!(order_parcel_late))</span>
                    }
                    if let Some(expected) = &card.expected {
                        " · " <span data-parcel-expected="">(expected)</span>
                    }
                </p>
                <ol class="parcel-progress" aria-label=(&card.progress) data-parcel-progress=(card.stage) data-parcel-trouble=(card.trouble.then_some(""))>
                    for (name, behind, here) in &card.legs {
                        <li data-leg-done=(behind.then_some("")) aria-current=(here.then_some("step"))>(name.clone())</li>
                    }
                </ol>
                <ol class="parcel-steps">
                    for step in &card.steps {
                        <li data-step-status=(step.status)>
                            if let Some((machine, day)) = &step.day {
                                <time datetime=(machine)>(day)</time> " · "
                            }
                            (&step.said)
                        </li>
                    }
                </ol>
            </section>
        }
    })
}

/// How far a parcel is, or what one of its steps says of it, in the
/// visitor's language.
pub fn parcel_status(status: ParcelStatus) -> Worded<'static> {
    match status {
        ParcelStatus::InfoReceived => t!(order_parcel_info_received),
        ParcelStatus::InTransit => t!(order_parcel_in_transit),
        ParcelStatus::OutForDelivery => t!(order_parcel_out_for_delivery),
        ParcelStatus::ToCollect => t!(order_parcel_to_collect),
        ParcelStatus::Delivered => t!(order_parcel_delivered),
        ParcelStatus::FailedAttempt => t!(order_parcel_failed_attempt),
        ParcelStatus::Exception => t!(order_parcel_exception),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(status: &'static str, said: &str, worded: bool) -> Step {
        Step {
            status,
            day: None,
            said: said.to_owned(),
            worded,
        }
    }

    #[test]
    fn steps_with_only_the_same_status_to_say_are_told_once() {
        let steps = told_once(vec![
            step("delivered", "Livré", false),
            step("in_transit", "En route", false),
            step("in_transit", "En route", false),
            step("in_transit", "Départ du pays d'origine", true),
            step("in_transit", "Arrivé au centre de tri", true),
            step("in_transit", "En route", false),
            step("info_received", "Annoncé au transporteur", false),
        ]);
        let said: Vec<&str> = steps.iter().map(|step| step.said.as_str()).collect();
        assert_eq!(
            said,
            [
                "Livré",
                "En route",
                "Départ du pays d'origine",
                "Arrivé au centre de tri",
                "En route",
                "Annoncé au transporteur",
            ]
        );
    }
}
