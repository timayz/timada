//! Which build of the storefront this is, as it states it to the
//! dashboard.
//!
//! The dashboard deploys no storefront and is told nothing when one is
//! deployed. So every call the storefront makes to it carries the build
//! in the header [`BUILD_HEADER`], and the shop makes one of its own when
//! it starts and every few minutes after ([`keep_stating`]), for a shop
//! nobody visits. The dashboard checks the shop's markets again when the
//! build changes, once the new one is still stated after its deployment had
//! the time to take the place of the old: a shop rebuilt from a later
//! release, or with other pages of its own, may answer other addresses,
//! other currencies, other texts.
//!
//! The build is the library's version and the first bytes of the SHA-256
//! of the program that runs ([`of_this_program`]): what is deployed, with
//! nothing for the host to set, the same on every replica of one image,
//! and another after any rebuild. A host that would rather name its
//! builds itself (a tag, a commit) says so with
//! [`StoreConfig::build`](crate::StoreConfig::build).
//!
//! A debug build states nothing unless the host names it: it is a shop run
//! on somebody's machine, with the key of the live shop at times, and no
//! deployment of it. Nor is its program read, which takes half a minute for
//! a gigabyte of debug build that hashes unoptimised.

use std::io::Read as _;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Context as _;
use sha2::{Digest, Sha256};

/// The header the build is stated in.
pub const BUILD_HEADER: &str = "x-storefront-build";

/// The header the shop's own address is stated in beside its build
/// ([`StoreConfig::public_url`](crate::StoreConfig::public_url)), when it
/// has one: a shop run somewhere else with the live shop's key, its next
/// image tried on a staging host say, is no deployment of it.
pub const ADDRESS_HEADER: &str = "x-storefront-address";

/// The longest build the dashboard keeps.
const MAX_LEN: usize = 80;

/// How often the shop says which build it runs. The dashboard takes a
/// deployment as over once its build is still stated ten minutes after its
/// first word (`timada_launch::BUILD_ROLL_SECS`), and a build gone back to
/// as a deployment of its own after the same time. A shop nobody visits has
/// no other word to give, so one of these comes half a minute past: one on
/// the very minute would be heard a hair too early, and the next one
/// minutes late.
const STATED_EVERY: Duration = Duration::from_secs(210);

/// How long the shop waits before it says it again when the dashboard did
/// not answer.
const ASKED_AGAIN_IN: Duration = Duration::from_secs(30);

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

/// The build the shop states: the one the host names (`named`), else the
/// program's own; none for a `debug` build the host does not name.
pub(crate) async fn of_the_shop(
    named: Option<&str>,
    debug: bool,
) -> anyhow::Result<Option<String>> {
    if let Some(named) = named {
        return Ok(Some(named.to_owned()));
    }
    if debug {
        return Ok(None);
    }
    // The program's file is read for it, off the runtime's threads.
    let build = tokio::task::spawn_blocking(of_this_program)
        .await
        .context("cannot read which build this is")?;
    Ok(Some(build.to_owned()))
}

/// The shop saying which build it runs for as long as it does: it stops
/// with this.
pub(crate) struct Stating(tokio::task::JoinHandle<()>);

impl Drop for Stating {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Says to the dashboard which build the shop runs (`POST /store/build`;
/// `client` states the build with every call), now and every
/// [`STATED_EVERY`]. Nobody waits on it: a dashboard that does not answer
/// is asked again a little later. One that refuses the key, or is older
/// than the call, is not asked again: the build goes with the calls a
/// shopper's visit makes.
pub(crate) fn keep_stating(client: reqwest::Client, url: &str, token: &str) -> Stating {
    stating_every(client, url, token, STATED_EVERY, ASKED_AGAIN_IN)
}

fn stating_every(
    client: reqwest::Client,
    url: &str,
    token: &str,
    every: Duration,
    again: Duration,
) -> Stating {
    let (url, token) = (format!("{url}/store/build"), token.to_owned());
    Stating(tokio::spawn(async move {
        loop {
            let wait = match client.post(&url).bearer_auth(&token).send().await {
                Ok(answer) if answer.status().is_server_error() => {
                    tracing::debug!(status = %answer.status(), "the dashboard did not take the shop's build");
                    again
                }
                Ok(answer) if matches!(answer.status().as_u16(), 401 | 403 | 404 | 405) => {
                    tracing::debug!(status = %answer.status(), "the dashboard is not told the shop's build");
                    return;
                }
                Ok(_) => every,
                Err(err) => {
                    tracing::debug!(%err, "the dashboard was not told the shop's build");
                    again
                }
            };
            tokio::time::sleep(wait).await;
        }
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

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

    /// A shop run from a debug build is somebody's machine, with the live
    /// shop's key at times: it states nothing its host did not name.
    #[tokio::test]
    async fn a_debug_build_states_nothing_unless_the_host_names_it() {
        let of = async |named: Option<&str>, debug: bool| of_the_shop(named, debug).await.unwrap();
        assert_eq!(of(None, true).await, None);
        assert_eq!(of(Some("v12"), true).await.as_deref(), Some("v12"));
        assert_eq!(of(Some("v12"), false).await.as_deref(), Some("v12"));
        assert_eq!(of(None, false).await.as_deref(), Some(of_this_program()));
    }

    /// One of the shop's words comes soon after its deployment had the time
    /// to roll, and not at that very moment.
    #[test]
    fn a_word_comes_just_past_the_time_a_deployment_has_to_roll() {
        let roll = Duration::from_secs(600);
        let past = (1..)
            .map(|nth| STATED_EVERY * nth)
            .find(|at| *at >= roll)
            .unwrap()
            - roll;
        assert!(past >= Duration::from_secs(15), "{past:?}");
        assert!(past <= Duration::from_secs(60), "{past:?}");
    }

    /// A dashboard that answers each `POST /store/build` with the next of
    /// `statuses`, then 204 for good: its address, and the calls it heard.
    async fn dashboard(statuses: &'static [u16]) -> (String, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let heard = Arc::new(Mutex::new(Vec::new()));
        let calls = heard.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).await.unwrap();
                    head.push(byte[0]);
                }
                let nth = {
                    let mut calls = calls.lock().unwrap();
                    calls.push(String::from_utf8(head).unwrap().to_lowercase());
                    calls.len() - 1
                };
                let status = statuses.get(nth).copied().unwrap_or(204);
                let answer = format!(
                    "HTTP/1.1 {status} x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        (url, heard)
    }

    fn client() -> reqwest::Client {
        let api = crate::reviews::Api::new(
            "http://unused",
            "tk_1",
            Duration::from_secs(5),
            Some(("v12", Some("https://acme.example"))),
        );
        api.unwrap().client
    }

    /// The shop says which build it runs when it starts, again when the
    /// dashboard could not take it, and every so often while it runs.
    #[tokio::test]
    async fn a_shop_says_its_build_for_as_long_as_it_runs() {
        let (url, heard) = dashboard(&[503]).await;
        let calls = || heard.lock().unwrap().len();
        let (every, again) = (Duration::from_millis(200), Duration::from_millis(20));
        let stating = stating_every(client(), &url, "tk_1", every, again);
        let started = std::time::Instant::now();
        while calls() < 4 {
            assert!(started.elapsed() < Duration::from_secs(30), "{}", calls());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The one refused is said again soon, the others take their time.
        assert!(started.elapsed() >= every * 2, "{:?}", started.elapsed());
        let first = heard.lock().unwrap()[0].clone();
        assert!(first.starts_with("post /store/build http/1.1"), "{first}");
        assert!(first.contains("x-storefront-build: v12"), "{first}");
        assert!(
            first.contains("x-storefront-address: https://acme.example"),
            "{first}"
        );
        assert!(first.contains("authorization: bearer tk_1"), "{first}");
        // The shop stopped: nothing is said any more.
        drop(stating);
        tokio::time::sleep(every / 2).await;
        let told = calls();
        tokio::time::sleep(every * 2).await;
        assert_eq!(calls(), told);
    }

    /// A key refused, or a dashboard older than the call: once is enough.
    #[tokio::test]
    async fn a_dashboard_that_has_no_such_call_is_not_asked_again() {
        for status in [&[401u16] as &'static [u16], &[403], &[404]] {
            let (url, heard) = dashboard(status).await;
            let soon = Duration::from_millis(10);
            let stating = stating_every(client(), &url, "tk_1", soon, soon);
            let started = std::time::Instant::now();
            while !stating.0.is_finished() {
                assert!(started.elapsed() < Duration::from_secs(30));
                tokio::time::sleep(soon).await;
            }
            assert_eq!(heard.lock().unwrap().len(), 1, "{status:?}");
        }
    }
}
