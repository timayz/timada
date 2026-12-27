//! What every bounded context shares: the refusal codes of a write the
//! store did not take, the reading of a shopper's language and
//! time zone, the keys personal data is sealed under ([`keys`]), what a
//! stream keeps of a mailed code or link ([`codes`]) and where its mail
//! stands ([`sending`]), when a claim on a slug or a code may be taken over
//! ([`claim`]), which of the nodes up takes a piece of work ([`share`]),
//! and the small rules every
//! context would otherwise write for itself: the canonical form of an
//! e-mail address ([`email`]), of a slug ([`slug`]), of a currency
//! ([`currency`]) and of what a page tells search engines ([`seo`]), the clock ([`time`]), calendar dates ([`civil`]), an
//! amount for a person to read ([`money`]), the languages a shop words itself in ([`languages`]) and a `LIKE` pattern ([`sql`]),
//! and the database the read models share with the store ([`db`]). No web
//! framework: contexts depend on this crate and on evento, nothing more
//! between them.

pub mod civil;
pub mod claim;
pub mod codes;
pub mod currency;
pub mod db;
pub mod email;
pub mod keys;
pub mod languages;
pub mod money;
pub mod page;
pub mod picture;
pub mod sending;
pub mod seo;
pub mod share;
pub mod slug;
pub mod sql;
pub mod time;
pub mod xml;

use evento::WriteError;

pub use codes::{CodeVerifier, HmacCodeVerifier, TokenDeriver, keyed_mark, new_nonce};
pub use currency::{
    CURRENCIES, PAYMENTS_LEFT_OUT, currency_of_country, min_charge_cents, normalize_currency,
};
pub use email::{MAX_EMAIL_LEN, normalize_email};
pub use keys::{Key, Keys};
pub use money::{
    currency_symbol, format_amount, format_money, format_money_range, write_money,
    write_money_range, write_rate,
};
pub use picture::{
    MAX_PICTURE_PIXELS, Picture, RENDITION_EXT, RENDITION_MIME, Rendition, RenditionFile,
    is_picture_file,
};
pub use sending::{
    Claim, Claimant, LEASE_SECS, Outcome as MailOutcome, RETRY_DELAYS_SECS, Record as MailRecord,
    Sending, Status as MailStatus,
};
pub use seo::{MAX_META_DESCRIPTION_LEN, MAX_META_TITLE_LEN, normalize_seo};
pub use share::{Share, shard_of};
pub use slug::{
    FormerSlug, MAX_FORMER_SLUGS, MIN_SLUG_LEN, SLUG_SUFFIX_LEN, leave_slug, normalize_slug,
    slugify, suffixed_slug, truncate_slug,
};
pub use sql::like_contains;
pub use time::unix_now;

/// The id of the root account: the one the host's configuration defines,
/// above every other. Never a generated id, so no registration can take it.
/// Shared here because several contexts know it: identity keeps its stream,
/// and a tenant lets it in as an owner.
pub const ROOT_USER_ID: &str = "root";

/// The refusal code pages and the store API carry when a tenant is not
/// taking writes for the moment: a node of the cluster is away and the
/// tenant keeps its writes for it up to the backlog, or this node is being
/// copied back from a peer. Nothing about the request is wrong; it goes
/// through again once the node is back or given up.
pub const WRITES_PAUSED: &str = "writes_paused";

/// The refusal code pages and the store API carry when the store did not
/// take one write, though it takes writes: too few of the cluster's nodes
/// held it in time (evento's
/// [`Invalidated`](evento::cluster::Invalidated)), at each of the attempts
/// evento makes before it gives up. Every node may be up, and nothing was
/// written: sent again, the request very likely goes through.
pub const WRITE_NOT_TAKEN: &str = "write_not_taken";

/// The refusal code of a write the store refused for the moment
/// ([`WriteError::Unavailable`]): [`WRITE_NOT_TAKEN`] when too few nodes
/// held it in time, [`WRITES_PAUSED`] for any other cause. `None` for any
/// other write failure.
pub fn write_refusal(err: &WriteError) -> Option<&'static str> {
    match err {
        WriteError::Unavailable(cause) if not_taken(cause) => Some(WRITE_NOT_TAKEN),
        WriteError::Unavailable(_) => Some(WRITES_PAUSED),
        _ => None,
    }
}

/// Whether `code` is one of [`write_refusal`]'s: the store's doing, not the
/// request's, so the store API answers it with a 503 rather than a 422.
pub fn is_write_refusal(code: &str) -> bool {
    code == WRITES_PAUSED || code == WRITE_NOT_TAKEN
}

/// The write error a code of [`write_refusal`] stands for, `None` for any
/// other code: what a client of the dashboard makes of a refusal that came
/// back over HTTP, so that its pages word it as the dashboard's own would.
pub fn refused_write(code: &str) -> Option<WriteError> {
    match code {
        WRITES_PAUSED => Some(WriteError::Unavailable(anyhow::anyhow!(
            "the shop is not taking writes right now"
        ))),
        WRITE_NOT_TAKEN => Some(WriteError::Unavailable(NotTaken.into())),
        _ => None,
    }
}

/// The cause [`refused_write`] gives a [`WRITE_NOT_TAKEN`] that came back
/// over HTTP, where evento's own does not travel.
#[derive(Debug)]
struct NotTaken;

impl std::fmt::Display for NotTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("too few nodes held the write in time, and nothing was written")
    }
}

impl std::error::Error for NotTaken {}

/// Whether `cause`, of a [`WriteError::Unavailable`], is a write too few
/// nodes held in time, as evento or [`refused_write`] tells it.
fn not_taken(cause: &anyhow::Error) -> bool {
    cause.is::<evento::cluster::Invalidated>() || cause.is::<NotTaken>()
}

/// Whether a write failed because of the store rather than because of the
/// write: the store is not taking writes for the moment, or did not take
/// this one ([`WriteError::Unavailable`]), or the write kept losing to
/// another on the same stream past the command's own retries
/// ([`WriteError::InvalidOriginalVersion`]). Both pass once the store is back
/// or the other writer is done, so a saga fails its pass on them and tries
/// again: nothing else would progress either. Every other write error is the
/// write's own (nothing to commit, a version overflow, a tenant no store
/// keeps): asked again the same way, the store answers the same, so a saga
/// records it on the stream and moves on.
pub fn is_store_write_fault(err: &WriteError) -> bool {
    matches!(
        err,
        WriteError::Unavailable(_) | WriteError::InvalidOriginalVersion
    )
}

/// Whether `err` is a read the store could not confirm for the moment
/// (evento's [`ReadUnconfirmed`](evento::cluster::ReadUnconfirmed)): this
/// node reaches no majority of the cluster, is just back from being cut
/// off, or is joining. The read's counterpart of a refused write
/// ([`write_refusal`]): nothing is wrong with what was asked, and asked
/// again in a moment, or of another node, it is answered. Anything else a
/// read fails with is a failure.
///
/// Looked for along `err`'s sources, where it stays in sight behind the
/// domain errors that carry a read's failure transparently.
pub fn is_read_unconfirmed(err: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(err), |err| err.source())
        .any(|err| err.is::<evento::cluster::ReadUnconfirmed>())
}

/// The primary subtag of a language tag or of an `Accept-Language` value,
/// lowercased: `"fr-FR,fr;q=0.9,en;q=0.8"` and `"EN_us"` give `"fr"` and
/// `"en"`. Only the first entry counts, and only when it is two or three
/// ASCII letters (ISO 639): `"*"`, a blank or a private tag give `None`.
pub fn primary_language(value: &str) -> Option<String> {
    let first = value.split(',').next()?;
    let tag = first.split(';').next()?.trim();
    let primary = tag.split(['-', '_']).next()?;
    let ok = (2..=3).contains(&primary.len()) && primary.bytes().all(|b| b.is_ascii_alphabetic());
    ok.then(|| primary.to_ascii_lowercase())
}

/// The longest time zone name kept, in bytes (the longest IANA name is 32).
pub const MAX_TIME_ZONE_LEN: usize = 64;

/// A time zone name from the IANA database, as the database spells it:
/// `" europe/paris "` gives `"Europe/Paris"`. Anything the database does not
/// name (a blank, an offset, garbage) gives `None`.
pub fn time_zone(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > MAX_TIME_ZONE_LEN {
        return None;
    }
    let zone = jiff::tz::TimeZone::get(value).ok()?;
    let name = zone.iana_name()?;
    // Fixed offsets and POSIX rules have no IANA name.
    Some(name.to_owned())
}

/// Every time zone name the database knows, sorted, for a form to offer.
pub fn time_zones() -> Vec<String> {
    let mut names: Vec<String> = jiff::tz::db()
        .available()
        .map(|name| name.to_string())
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_primary_language_is_the_first_tags_first_subtag() {
        assert_eq!(primary_language("fr").as_deref(), Some("fr"));
        assert_eq!(
            primary_language("fr-FR,fr;q=0.9,en;q=0.8").as_deref(),
            Some("fr")
        );
        assert_eq!(primary_language(" EN-us ").as_deref(), Some("en"));
        assert_eq!(primary_language("EN_us").as_deref(), Some("en"));
        assert_eq!(primary_language("zh-Hant-TW").as_deref(), Some("zh"));
        assert_eq!(primary_language("ast").as_deref(), Some("ast"));
        assert_eq!(primary_language("de;q=0.5").as_deref(), Some("de"));
    }

    #[test]
    fn anything_but_a_language_reads_as_none() {
        for value in [
            "",
            "   ",
            "*",
            "*;q=0.1",
            "i-klingon",
            "abcd",
            "f",
            "1234",
            "fr1",
        ] {
            assert_eq!(primary_language(value), None, "{value:?}");
        }
    }

    #[test]
    fn a_time_zone_is_spelled_as_the_database_does() {
        assert_eq!(time_zone("Europe/Paris").as_deref(), Some("Europe/Paris"));
        assert_eq!(time_zone(" europe/paris ").as_deref(), Some("Europe/Paris"));
        assert_eq!(time_zone("UTC").as_deref(), Some("UTC"));
        for value in ["", "  ", "Mars/Olympus", "+02:00", "../../etc/passwd"] {
            assert_eq!(time_zone(value), None, "{value:?}");
        }
        assert!(time_zones().iter().any(|name| name == "America/New_York"));
    }

    #[test]
    fn only_a_paused_store_is_a_refusal() {
        let paused = WriteError::Unavailable(anyhow::anyhow!("backlog at cap"));
        assert_eq!(write_refusal(&paused), Some(WRITES_PAUSED));
        assert!(is_store_write_fault(&paused));
        assert!(is_store_write_fault(&WriteError::InvalidOriginalVersion));
        assert!(!is_store_write_fault(&WriteError::MissingData));
        assert!(!is_store_write_fault(&WriteError::VersionOverflow));
        let broken = WriteError::Unknown(anyhow::anyhow!("disk gone"));
        assert_eq!(write_refusal(&broken), None);
        assert_eq!(write_refusal(&WriteError::InvalidOriginalVersion), None);
    }

    /// A write too few nodes held in time is not a paused store: it has a
    /// code of its own, which sagas retry like any store fault.
    #[test]
    fn a_write_too_few_nodes_held_is_not_taken_not_paused() {
        use evento::cluster::Invalidated;
        use evento::cluster::protocol::{Timestamp, TxnId};

        let invalidated = WriteError::Unavailable(
            Invalidated {
                txn: TxnId(Timestamp::MIN),
            }
            .into(),
        );
        assert_eq!(write_refusal(&invalidated), Some(WRITE_NOT_TAKEN));
        assert!(is_store_write_fault(&invalidated));
        assert!(is_write_refusal(WRITE_NOT_TAKEN));
        assert!(is_write_refusal(WRITES_PAUSED));
        assert!(!is_write_refusal("failed"));
    }

    /// A refusal code that came back over HTTP is the write error the
    /// dashboard gave it from, as far as [`write_refusal`] tells.
    #[test]
    fn a_refusal_code_comes_back_as_its_write_error() {
        for code in [WRITES_PAUSED, WRITE_NOT_TAKEN] {
            let err = refused_write(code).expect(code);
            assert_eq!(write_refusal(&err), Some(code));
        }
        assert!(refused_write("failed").is_none());
    }

    /// A domain error over a read's failure, as `#[error(transparent)]`
    /// makes it: its sources are the wrapped error's, not the error itself.
    #[derive(Debug)]
    struct Domain(anyhow::Error);

    impl std::fmt::Display for Domain {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            self.0.fmt(f)
        }
    }

    impl std::error::Error for Domain {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.0.source()
        }
    }

    /// A read the node could not confirm is told from a failure, on the
    /// error the store gave and behind what a domain made of it.
    #[test]
    fn a_read_the_node_cannot_confirm_is_told_from_a_failure() {
        use evento::cluster::ReadUnconfirmed;

        let unconfirmed = || {
            anyhow::Error::new(ReadUnconfirmed::NoQuorum)
                .context("read barrier quorum not reached for Key(\"acme\")")
        };
        assert!(is_read_unconfirmed(unconfirmed().as_ref()));
        assert!(is_read_unconfirmed(&Domain(unconfirmed())));
        let through_a_page = anyhow::Error::new(Domain(unconfirmed())).context("loading the page");
        assert!(is_read_unconfirmed(through_a_page.as_ref()));

        let broken = anyhow::anyhow!("database is locked");
        assert!(!is_read_unconfirmed(broken.as_ref()));
        assert!(!is_read_unconfirmed(&Domain(broken)));
    }
}
