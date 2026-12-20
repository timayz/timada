//! How far a parcel is, read from what its carrier said. A carrier gives
//! steps in words and no status beside them, so the status is read from the
//! wording each step is kept in, when it is shown and never when it is
//! recorded: a wording first met on a real parcel is taught here, and every
//! journey already recorded reads right from then on.
//!
//! That wording is English until the parcel reaches the country it goes to,
//! where the carrier of the last leg tells its steps in its own language
//! whatever language was asked for (`Distribué`, from La Poste, on a real
//! parcel of 2026-12): French is read beside English.

use crate::value_object::ParcelStep;

/// How far a parcel is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParcelStatus {
    /// The carrier knows of the parcel and does not hold it yet.
    InfoReceived,
    /// With the courier who brings it to the door.
    OutForDelivery,
    /// Waiting for the shopper at a pick-up point.
    ToCollect,
    /// At the door, or in the shopper's hands.
    Delivered,
    /// The courier came and could not hand it over.
    FailedAttempt,
    /// Going back, lost, damaged or held: it will not arrive as it stands.
    Exception,
    /// On its way: what a wording not known here is taken for, and so is a
    /// status a storefront older than the dashboard has not heard of.
    #[default]
    #[serde(other)]
    InTransit,
}

impl ParcelStatus {
    pub const ALL: [Self; 7] = [
        Self::InfoReceived,
        Self::InTransit,
        Self::OutForDelivery,
        Self::ToCollect,
        Self::Delivered,
        Self::FailedAttempt,
        Self::Exception,
    ];

    /// Its name in an address, a template or a page's markup.
    pub fn key(self) -> &'static str {
        match self {
            Self::InfoReceived => "info_received",
            Self::InTransit => "in_transit",
            Self::OutForDelivery => "out_for_delivery",
            Self::ToCollect => "to_collect",
            Self::Delivered => "delivered",
            Self::FailedAttempt => "failed_attempt",
            Self::Exception => "exception",
        }
    }

    /// How many legs of the journey are behind a parcel this far.
    pub const STAGES: u8 = 4;

    /// How far along the journey this is, of [`STAGES`](Self::STAGES):
    /// announced, on its way, at the last leg, delivered. A parcel in
    /// trouble is nowhere along it by itself: the steps before say how far
    /// it got ([`stage_of`]).
    pub fn stage(self) -> u8 {
        match self {
            Self::InfoReceived => 1,
            Self::InTransit => 2,
            Self::OutForDelivery | Self::ToCollect | Self::FailedAttempt => 3,
            Self::Delivered => 4,
            Self::Exception => 0,
        }
    }

    /// Whether the parcel needs the shopper or the shop to do something.
    pub fn is_trouble(self) -> bool {
        matches!(self, Self::FailedAttempt | Self::Exception)
    }

    /// What one step says. The first of these its wording fits: going back
    /// or lost, waiting at a pick-up point, held, not handed over, out for
    /// delivery, delivered, announced; anything else is on its way.
    pub fn of_step(step: &ParcelStep) -> Self {
        let said = Said::of(&[&step.name, &step.description]);
        if said.any(&[
            "return",
            "lost",
            "damaged",
            "destroyed",
            "seized",
            "confiscated",
            "refused",
            "rejected",
            "cancel",
            "undeliverable",
            "retour à l",
            "retour expéditeur",
            "retourné",
            "renvoyé",
            "renvoi",
            "perdu",
            "endommagé",
            "détruit",
            "refusé",
        ]) {
            return Self::Exception;
        }
        if said.any(&[
            "ready for pickup",
            "ready for pick up",
            "ready for collection",
            "ready to be collected",
            "ready to collect",
            "available for pickup",
            "available for pick up",
            "available for collection",
            "awaiting collection",
            "pickup point",
            "pick up point",
            "collection point",
            "parcel locker",
            "point de retrait",
            "point relais",
            "à retirer",
            "en attente de retrait",
            "disponible en",
            "disponible au",
            "disponible dans",
            "mis à disposition",
            "mise à disposition",
        ]) {
            return Self::ToCollect;
        }
        if said.any(&["held", "detained", "clearance fail", "retenu", "bloqué"]) {
            return Self::Exception;
        }
        if said.any(&[
            "not delivered",
            "undelivered",
            "unsuccessful",
            "fail",
            "attempt",
            "absent",
            "nobody",
            "not home",
            "unable to deliver",
            "could not be delivered",
            "non distribu",
            "non livré",
            "pas pu être",
            "n a pu être",
            "tentative",
            "échec",
            "avisé",
        ]) {
            return Self::FailedAttempt;
        }
        if said.any(&[
            "out for delivery",
            "being delivered",
            "delivering",
            "delivery in progress",
            "with the courier",
            "en cours de livraison",
            "en cours de distribution",
            "en livraison",
            "sera livré",
            "sera distribué",
            "va être livré",
            "va être distribué",
        ]) {
            return Self::OutForDelivery;
        }
        if said.any(&[
            "delivered",
            "signed",
            "distribué",
            "livré",
            "remis au destinataire",
            "remis contre signature",
        ]) || said.handed_over()
        {
            return Self::Delivered;
        }
        if said.any(&[
            "information received",
            "info received",
            "label created",
            "shipping label",
            "electronic information",
            "étiquette",
            "informations reçues",
            "en attente de prise en charge",
        ]) {
            return Self::InfoReceived;
        }
        Self::InTransit
    }

    /// What a journey says, its steps oldest first: what its last step
    /// says. A parcel with no step yet is only announced.
    pub fn of(steps: &[ParcelStep]) -> Self {
        steps.last().map_or(Self::InfoReceived, Self::of_step)
    }
}

/// How long after a parcel was handed over its delivery is still news to
/// its shopper, in seconds: three days.
pub const DELIVERY_NEWS_SECS: u64 = 3 * 24 * 60 * 60;

/// Whether these steps tell of a delivery that was no longer news when it
/// was recorded, at `recorded_at` (unix seconds): the parcel was handed over
/// more than [`DELIVERY_NEWS_SECS`] before. A journey first read long after
/// its end (a shop that could not ask its supplier for a while, a parcel its
/// supplier came to name by another number) is shown and owes its shopper
/// nothing more: no mail, nothing started. A last step with no time is
/// taken as news.
pub fn delivered_long_before(steps: &[ParcelStep], recorded_at: u64) -> bool {
    ParcelStatus::of(steps) == ParcelStatus::Delivered
        && steps
            .last()
            .is_some_and(|step| step.at > 0 && step.at + DELIVERY_NEWS_SECS < recorded_at)
}

/// A step's wording, made to be searched: lower case, every run of anything
/// but letters and digits one space, a space before the first word.
struct Said(String);

impl Said {
    fn of(parts: &[&str]) -> Self {
        let mut said = String::from(" ");
        for part in parts {
            for word in part
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
            {
                said.push_str(&word.to_lowercase());
                said.push(' ');
            }
        }
        Self(said)
    }

    /// Whether it holds `phrase` at the start of a word: `signed` is in
    /// `signed by recipient` and not in `assigned to a courier`, `return`
    /// is in `returned to sender`.
    fn has(&self, phrase: &str) -> bool {
        self.0.contains(&format!(" {phrase}"))
    }

    fn any(&self, phrases: &[&str]) -> bool {
        phrases.iter().any(|phrase| self.has(phrase))
    }

    /// Whether it says the shopper took it: `picked up by the recipient`.
    /// A parcel picked up or collected by anyone else is with a carrier.
    fn handed_over(&self) -> bool {
        const WHO: [&str; 6] = [
            "recipient",
            "receiver",
            "addressee",
            "customer",
            "consignee",
            "buyer",
        ];
        ["picked up by ", "collected by "].iter().any(|taken| {
            WHO.iter().any(|who| {
                self.has(&format!("{taken}{who}")) || self.has(&format!("{taken}the {who}"))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_delivery_is_news_for_three_days() {
        use super::{DELIVERY_NEWS_SECS, delivered_long_before};
        let at = 1_796_665_279;
        let steps = |said: &str, at: u64| {
            vec![ParcelStep {
                at,
                description: said.to_owned(),
                ..ParcelStep::default()
            }]
        };
        let delivered = steps("Package delivered.", at);
        assert!(!delivered_long_before(&delivered, at));
        assert!(!delivered_long_before(&delivered, at + DELIVERY_NEWS_SECS));
        assert!(delivered_long_before(
            &delivered,
            at + DELIVERY_NEWS_SECS + 1
        ));
        // Recorded twelve days after, as a real parcel was (2026-12).
        assert!(delivered_long_before(&delivered, at + 12 * 24 * 60 * 60));
        // On its way however long ago, and a delivery with no time: news.
        let moving = steps("Package left carrier facility", at);
        assert!(!delivered_long_before(&moving, at + 30 * 24 * 60 * 60));
        assert!(!delivered_long_before(&steps("Delivered", 0), at));
        assert!(!delivered_long_before(&[], at));
    }

    use super::*;

    fn step(name: &str, description: &str) -> ParcelStep {
        ParcelStep {
            name: name.to_owned(),
            description: description.to_owned(),
            ..ParcelStep::default()
        }
    }

    #[test]
    fn a_step_says_how_far_the_parcel_is() {
        use ParcelStatus::*;
        for (name, description, status) in [
            ("", "Shipping label created", InfoReceived),
            ("", "Shipment information received", InfoReceived),
            ("", "Shipment accepted by carrier", InTransit),
            ("", "Departed from origin country", InTransit),
            ("", "Customs clearance completed", InTransit),
            ("", "Package collected by carrier", InTransit),
            ("", "Assigned to a courier", InTransit),
            (
                "Delivery update",
                "Arrived at the delivery depot",
                InTransit,
            ),
            ("", "Out for delivery", OutForDelivery),
            ("", "The courier is delivering your package", OutForDelivery),
            ("", "Ready for pickup", ToCollect),
            ("", "Delivered to pickup point", ToCollect),
            ("", "Delivered", Delivered),
            ("Delivery update", "Package delivered", Delivered),
            ("Delivered", "", Delivered),
            ("", "Signed by recipient", Delivered),
            ("", "Picked up by the customer", Delivered),
            ("", "Not delivered: addressee absent", FailedAttempt),
            ("", "Delivery failed", FailedAttempt),
            ("", "Unsuccessful delivery attempt", FailedAttempt),
            ("", "Returned to sender", Exception),
            ("", "Delivery refused, package returning", Exception),
            ("", "Held at customs", Exception),
            ("", "Customs clearance failed", Exception),
            ("", "Package lost", Exception),
            (
                "",
                "Not collected from the pickup point, returned to sender",
                Exception,
            ),
            // The carrier of the last leg, in its own words: the first six
            // are a real parcel's (La Poste, 2026-12).
            ("", "Distribué", Delivered),
            ("", "Affecté au bordereau", InTransit),
            ("", "Arrivé", InTransit),
            ("", "Trié", InTransit),
            ("", "Arrivé au bureau d'échange d'import", InTransit),
            ("", "Pris en charge", InTransit),
            ("", "Votre colis a été livré", Delivered),
            ("", "Colis remis au destinataire", Delivered),
            ("", "Arrivé sur le site de distribution", InTransit),
            ("", "Votre colis est en cours de livraison", OutForDelivery),
            ("", "Votre colis sera livré demain", OutForDelivery),
            ("", "Disponible en point de retrait", ToCollect),
            ("", "Mis à disposition en bureau de poste", ToCollect),
            (
                "",
                "Colis non distribué : destinataire absent",
                FailedAttempt,
            ),
            ("", "Le colis n'a pu être livré", FailedAttempt),
            ("", "Retour à l'expéditeur", Exception),
            ("", "Colis refusé par le destinataire", Exception),
            ("", "Retenu en douane", Exception),
        ] {
            assert_eq!(
                ParcelStatus::of_step(&step(name, description)),
                status,
                "{name} / {description}"
            );
        }
    }

    #[test]
    fn a_journey_is_as_far_as_its_last_step() {
        assert_eq!(ParcelStatus::of(&[]), ParcelStatus::InfoReceived);
        assert_eq!(
            ParcelStatus::of(&[step("", "Out for delivery"), step("", "Delivered")]),
            ParcelStatus::Delivered
        );
        assert_eq!(
            ParcelStatus::of(&[step("", "Delivered"), step("", "Returned to sender")]),
            ParcelStatus::Exception
        );
    }

    #[test]
    fn every_status_has_a_key_of_its_own() {
        let mut keys: Vec<_> = ParcelStatus::ALL
            .iter()
            .map(|status| status.key())
            .collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), ParcelStatus::ALL.len());
    }
}
