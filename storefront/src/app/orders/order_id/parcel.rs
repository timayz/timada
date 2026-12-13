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
}

/// A card per parcel with news, each with its progress bar and its steps,
/// latest first. A step reads in the carrier's words when it has them in
/// the visitor's language, else as how far it says the parcel is. `late`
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
                    let said = match parcel.wording_in(step, &language) {
                        Some(said) => said.to_owned(),
                        None => parcel_status(step.status).resolve(cx).into_owned(),
                    };
                    Step {
                        status: step.status.key(),
                        day,
                        said,
                    }
                })
                .collect();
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
