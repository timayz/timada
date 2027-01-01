//! Which build of the storefront this is, as it states it to the
//! dashboard.
//!
//! The dashboard deploys no storefront and is told nothing when one is
//! deployed. So every call the storefront makes to it carries the build
//! in the header [`BUILD_HEADER`], and one is made when the shop starts
//! ([`announce`]), for a shop nobody visits yet. The dashboard checks the
//! shop's markets again when the build changes: a shop rebuilt from a
//! later release, or with other pages of its own, may answer other
//! addresses, other currencies, other texts.
//!
//! The build is the library's version and the first bytes of the SHA-256
//! of the program that runs ([`of_this_program`]): what is deployed, with
//! nothing for the host to set, the same on every replica of one image,
//! and another after any rebuild. A host that would rather name its
//! builds itself (a tag, a commit) says so with
//! [`StoreConfig::build`](crate::StoreConfig::build).

use std::io::Read as _;
use std::sync::OnceLock;
use std::time::Duration;

use sha2::{Digest, Sha256};

/// The header the build is stated in.
pub const BUILD_HEADER: &str = "x-storefront-build";

/// The longest build the dashboard keeps.
const MAX_LEN: usize = 80;

/// How long the shop waits before it says again that it started, when
/// the dashboard did not answer: three tries in all.
const ANNOUNCE_DELAYS: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(60)];

/// The build of the program that runs: the library's version, then the
/// first twelve hexadecimal digits of the SHA-256 of the program's file
/// (`0.3.2+3fa9c1d2e07b`); the version alone where the file cannot be
/// read. Read once a process: a hundred megabytes take a fraction of a
/// second.
pub fn of_this_program() -> &'static str {
    static BUILD: OnceLock<String> = OnceLock::new();
    BUILD.get_or_init(|| {
        let version = env!("CARGO_PKG_VERSION");
        match program_digest() {
            Ok(digest) => format!("{version}+{digest}"),
            Err(err) => {
                tracing::debug!(%err, "the program's file is not read: the build is the library's version");
                version.to_owned()
            }
        }
    })
}

fn program_digest() -> std::io::Result<String> {
    let mut file = std::fs::File::open(std::env::current_exe()?)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// A build as it is stated: trimmed, printable ASCII without spaces, at
/// most eighty characters; `None` for anything else, which is not stated.
pub(crate) fn stated(build: &str) -> Option<String> {
    let build = build.trim();
    (!build.is_empty() && build.len() <= MAX_LEN && build.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| build.to_owned())
}

/// Says to the dashboard that the shop started (`POST /store/build`; the
/// client states the build with every call). Nobody waits on it: a
/// dashboard that does not answer is asked twice more, and one older than
/// the call (404) not again. Whatever becomes of it, the build goes with
/// the first call a shopper's visit makes.
pub(crate) fn announce(client: reqwest::Client, url: String, token: String) {
    tokio::spawn(async move {
        let mut delays = ANNOUNCE_DELAYS.into_iter();
        loop {
            let answer = client
                .post(format!("{url}/store/build"))
                .bearer_auth(&token)
                .send()
                .await;
            match answer {
                Ok(response) if response.status().is_server_error() => {
                    tracing::debug!(status = %response.status(), "the dashboard did not take the shop's build");
                }
                // Taken, or refused for good (a key, a dashboard that has
                // no such call).
                Ok(_) => return,
                Err(err) => {
                    tracing::debug!(%err, "the dashboard was not told the shop's build");
                }
            }
            match delays.next() {
                Some(delay) => tokio::time::sleep(delay).await,
                None => return,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_is_the_version_and_the_programs_digest() {
        let build = of_this_program();
        let (version, digest) = build.split_once('+').expect("a digest");
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
        assert_eq!(digest.len(), 12);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        // The same again: what is stated does not move while it runs.
        assert_eq!(of_this_program(), build);
        assert_eq!(stated(build).as_deref(), Some(build));
    }

    #[test]
    fn a_build_of_the_hosts_own_is_stated_as_it_is_or_not_at_all() {
        assert_eq!(stated(" v12-3fa9c1d ").as_deref(), Some("v12-3fa9c1d"));
        assert_eq!(stated(""), None);
        assert_eq!(stated("two words"), None);
        assert_eq!(stated("é"), None);
        assert_eq!(stated(&"x".repeat(81)), None);
    }
}
