//! Which state of the United States a parcel goes to, told from its ZIP
//! code: a sale is counted in the state it is delivered in, and the
//! checkout asks for no state of its own unless the shop shows a list.
//!
//! The first three digits of a ZIP code name a sorting area of the postal
//! service, and each area lies in one state but for a handful of towns on
//! a border. The table below is the postal service's own split, with the
//! numbers it gives no area folded into the state around them. An address
//! whose ZIP code says nothing falls back on the region the shopper picked,
//! when it names a state.

/// The states, the federal district, the territories and the three military
/// mail regions a ZIP code may name: the two letters the postal service
/// writes, and the name.
pub const US_STATES: [(&str, &str); 59] = [
    ("AA", "Armed Forces Americas"),
    ("AE", "Armed Forces Europe"),
    ("AK", "Alaska"),
    ("AL", "Alabama"),
    ("AP", "Armed Forces Pacific"),
    ("AR", "Arkansas"),
    ("AS", "American Samoa"),
    ("AZ", "Arizona"),
    ("CA", "California"),
    ("CO", "Colorado"),
    ("CT", "Connecticut"),
    ("DC", "District of Columbia"),
    ("DE", "Delaware"),
    ("FL", "Florida"),
    ("GA", "Georgia"),
    ("GU", "Guam"),
    ("HI", "Hawaii"),
    ("IA", "Iowa"),
    ("ID", "Idaho"),
    ("IL", "Illinois"),
    ("IN", "Indiana"),
    ("KS", "Kansas"),
    ("KY", "Kentucky"),
    ("LA", "Louisiana"),
    ("MA", "Massachusetts"),
    ("MD", "Maryland"),
    ("ME", "Maine"),
    ("MI", "Michigan"),
    ("MN", "Minnesota"),
    ("MO", "Missouri"),
    ("MP", "Northern Mariana Islands"),
    ("MS", "Mississippi"),
    ("MT", "Montana"),
    ("NC", "North Carolina"),
    ("ND", "North Dakota"),
    ("NE", "Nebraska"),
    ("NH", "New Hampshire"),
    ("NJ", "New Jersey"),
    ("NM", "New Mexico"),
    ("NV", "Nevada"),
    ("NY", "New York"),
    ("OH", "Ohio"),
    ("OK", "Oklahoma"),
    ("OR", "Oregon"),
    ("PA", "Pennsylvania"),
    ("PR", "Puerto Rico"),
    ("RI", "Rhode Island"),
    ("SC", "South Carolina"),
    ("SD", "South Dakota"),
    ("TN", "Tennessee"),
    ("TX", "Texas"),
    ("UT", "Utah"),
    ("VA", "Virginia"),
    ("VI", "U.S. Virgin Islands"),
    ("VT", "Vermont"),
    ("WA", "Washington"),
    ("WI", "Wisconsin"),
    ("WV", "West Virginia"),
    ("WY", "Wyoming"),
];

/// The sorting areas of each state: the first three digits of its ZIP
/// codes, from the first number to the last, both included, in order.
const ZIP_AREAS: [(u16, u16, &str); 69] = [
    (5, 5, "NY"),
    (6, 7, "PR"),
    (8, 8, "VI"),
    (9, 9, "PR"),
    (10, 27, "MA"),
    (28, 29, "RI"),
    (30, 38, "NH"),
    (39, 49, "ME"),
    (50, 54, "VT"),
    (55, 55, "MA"),
    (56, 59, "VT"),
    (60, 69, "CT"),
    (70, 89, "NJ"),
    (90, 99, "AE"),
    (100, 149, "NY"),
    (150, 196, "PA"),
    (197, 199, "DE"),
    (200, 200, "DC"),
    (201, 201, "VA"),
    (202, 205, "DC"),
    (206, 219, "MD"),
    (220, 246, "VA"),
    (247, 268, "WV"),
    (270, 289, "NC"),
    (290, 299, "SC"),
    (300, 319, "GA"),
    (320, 339, "FL"),
    (340, 340, "AA"),
    (341, 349, "FL"),
    (350, 369, "AL"),
    (370, 385, "TN"),
    (386, 397, "MS"),
    (398, 399, "GA"),
    (400, 427, "KY"),
    (430, 459, "OH"),
    (460, 479, "IN"),
    (480, 499, "MI"),
    (500, 528, "IA"),
    (530, 549, "WI"),
    (550, 567, "MN"),
    (569, 569, "DC"),
    (570, 577, "SD"),
    (580, 588, "ND"),
    (590, 599, "MT"),
    (600, 629, "IL"),
    (630, 658, "MO"),
    (660, 679, "KS"),
    (680, 693, "NE"),
    (700, 714, "LA"),
    (716, 729, "AR"),
    (730, 732, "OK"),
    (733, 733, "TX"),
    (734, 749, "OK"),
    (750, 799, "TX"),
    (800, 816, "CO"),
    (820, 831, "WY"),
    (832, 838, "ID"),
    (840, 847, "UT"),
    (850, 865, "AZ"),
    (870, 884, "NM"),
    (885, 885, "TX"),
    (889, 898, "NV"),
    (900, 961, "CA"),
    (962, 966, "AP"),
    (967, 968, "HI"),
    (969, 969, "GU"),
    (970, 979, "OR"),
    (980, 994, "WA"),
    (995, 999, "AK"),
];

/// The few ZIP codes whose area is mostly another state's or territory's,
/// from the first to the last, both included.
const ZIP_CODES: [(u32, u32, &str); 3] = [
    (6390, 6390, "NY"),
    (96799, 96799, "AS"),
    (96950, 96952, "MP"),
];

/// The name of the state `code` stands for (`CA`: California).
pub fn us_state_name(code: &str) -> Option<&'static str> {
    US_STATES
        .binary_search_by(|(known, _)| known.cmp(&code))
        .ok()
        .map(|found| US_STATES[found].1)
}

/// The state a parcel for the United States goes to, as its two letters:
/// what its ZIP code says (`94105`, `94105-1234`), else the `region` the
/// shopper picked when it is a state's name or letters. `None` when neither
/// tells.
pub fn us_state(postal_code: &str, region: Option<&str>) -> Option<&'static str> {
    of_zip(postal_code).or_else(|| region.and_then(of_name))
}

fn of_zip(postal_code: &str) -> Option<&'static str> {
    let code = postal_code.trim();
    let digits = code.get(..5)?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit())
        || code[5..].starts_with(|next: char| next.is_ascii_digit())
    {
        return None;
    }
    let zip: u32 = digits.parse().ok()?;
    if let Some((_, _, state)) = ZIP_CODES
        .iter()
        .find(|(first, last, _)| (*first..=*last).contains(&zip))
    {
        return Some(state);
    }
    let area = u16::try_from(zip / 100).ok()?;
    ZIP_AREAS
        .iter()
        .find(|(first, last, _)| (*first..=*last).contains(&area))
        .map(|(_, _, state)| *state)
}

fn of_name(region: &str) -> Option<&'static str> {
    let region = region.trim();
    US_STATES
        .iter()
        .find(|(code, name)| region.eq_ignore_ascii_case(code) || region.eq_ignore_ascii_case(name))
        .map(|(code, _)| *code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zip_code_names_its_state() {
        for (zip, state) in [
            ("94105", "CA"),
            ("94105-1234", "CA"),
            (" 10001 ", "NY"),
            ("00501", "NY"),
            ("06390", "NY"),
            ("06510", "CT"),
            ("02108", "MA"),
            ("05501", "MA"),
            ("05401", "VT"),
            ("20001", "DC"),
            ("20101", "VA"),
            ("20601", "MD"),
            ("33101", "FL"),
            ("34002", "AA"),
            ("39901", "GA"),
            ("60601", "IL"),
            ("73301", "TX"),
            ("73101", "OK"),
            ("75201", "TX"),
            ("79901", "TX"),
            ("88501", "TX"),
            ("88001", "NM"),
            ("89101", "NV"),
            ("96201", "AP"),
            ("96799", "AS"),
            ("96801", "HI"),
            ("96910", "GU"),
            ("96950", "MP"),
            ("97201", "OR"),
            ("98101", "WA"),
            ("99501", "AK"),
            ("00901", "PR"),
            ("00801", "VI"),
            ("09001", "AE"),
        ] {
            assert_eq!(us_state(zip, None), Some(state), "{zip}");
        }
    }

    #[test]
    fn a_code_that_is_no_zip_code_falls_back_on_the_region() {
        // No area: numbers the postal service gives no one.
        for zip in ["00100", "42900", "", "9410", "941055", "ABCDE", "75 002"] {
            assert_eq!(us_state(zip, None), None, "{zip}");
        }
        assert_eq!(us_state("", Some("California")), Some("CA"));
        assert_eq!(us_state("n/a", Some(" new york ")), Some("NY"));
        assert_eq!(us_state("", Some("tx")), Some("TX"));
        assert_eq!(us_state("", Some("Bavaria")), None);
        // The ZIP code is believed over the region.
        assert_eq!(us_state("10001", Some("California")), Some("NY"));
    }

    #[test]
    fn the_tables_are_in_order() {
        assert!(US_STATES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(
            ZIP_AREAS
                .windows(2)
                .all(|pair| pair[0].1 < pair[1].0 && pair[0].0 <= pair[0].1)
        );
        let codes = ZIP_CODES.iter().map(|(_, _, state)| state);
        for state in ZIP_AREAS.iter().map(|(_, _, state)| state).chain(codes) {
            assert!(us_state_name(state).is_some(), "{state}");
        }
        assert_eq!(us_state_name("CA"), Some("California"));
        assert_eq!(us_state_name("ZZ"), None);
    }
}
