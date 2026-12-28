//! Guards the streams a released storefront reads.
//!
//! A shop is an application of its own, built on the library at a release's
//! tag, and is not rebuilt when the dashboard is. It follows its shop with
//! one subscription and loads each stream whole, with a projection that
//! fails on an event it does not know: one more event on such a stream stops
//! every shop built before it, for good (#1131). What a storefront must
//! learn after a release goes in a stream of its own, which an earlier shop
//! never asks for (`timada-catalog/CountryDelivery`,
//! `timada-pages/LanguageCountries`).
//!
//! This test fails when `events.lock` holds an event the last release's did
//! not, on an aggregate a storefront's key reads
//! (`read_only_store::catalog_reads`) and that the release already had. An
//! aggregate born since the release may still grow: no shop reads it yet.
//!
//! The last release is the nearest `v*` tag behind `HEAD`, asked of git.
//! Outside a git checkout (an export, an image's build) there is no release
//! to compare with and the test passes; in a checkout without its tags it
//! fails and says so: `git fetch --tags`.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

#[allow(dead_code)]
#[path = "../src/read_only_store.rs"]
mod read_only_store;

/// The events of each aggregate a lock records: `event <aggregate>::<Name> …`.
fn events_of(lock: &str) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut events: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for line in lock.lines() {
        let Some(event) = line.strip_prefix("event ") else {
            continue;
        };
        let name = event.split_whitespace().next().unwrap_or_default();
        if let Some((aggregate, event)) = name.split_once("::") {
            events.entry(aggregate).or_default().insert(event);
        }
    }
    events
}

/// The events `lock` holds and `released` does not, on the aggregates of
/// `reads` that `released` already had: `<aggregate>::<Name>`, sorted.
fn gained(released: &str, lock: &str, reads: &[&str]) -> Vec<String> {
    let released = events_of(released);
    let now = events_of(lock);
    let mut gained = Vec::new();
    for aggregate in reads {
        let (Some(had), Some(has)) = (released.get(aggregate), now.get(aggregate)) else {
            continue;
        };
        gained.extend(
            has.difference(had)
                .map(|event| format!("{aggregate}::{event}")),
        );
    }
    gained.sort();
    gained
}

/// What `git` answers in the workspace, trimmed; `None` when it fails or is
/// not there.
fn git(root: &str, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[test]
fn a_stream_a_released_storefront_reads_gains_no_event() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    // An export or an image's build has no history: nothing to compare with.
    if git(root, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true") {
        return;
    }
    let tag = git(
        root,
        &["describe", "--tags", "--abbrev=0", "--match", "v[0-9]*"],
    )
    .expect("no release tag behind HEAD: fetch them (`git fetch --tags`)");
    let released = git(root, &["show", &format!("{tag}:events.lock")])
        .unwrap_or_else(|| panic!("{tag} has no events.lock"));
    let lock = std::fs::read_to_string(format!("{root}/events.lock")).unwrap();

    let gained = gained(&released, &lock, &read_only_store::catalog_reads());
    assert!(
        gained.is_empty(),
        "a storefront built from {tag} reads these streams whole and stops for good at an event \
         it does not know:\n  {}\nPut what is new in a stream of its own, as \
         `timada-catalog/CountryDelivery` and `timada-pages/LanguageCountries` are (see \
         docs/storefront.md, « What a released storefront reads »).",
        gained.join("\n  ")
    );
}

#[test]
fn an_event_more_on_a_released_stream_is_found() {
    let released = "\
# Shapes persisted by evento.
event timada-pages/Languages::LanguagesSet { main: String, others: Vec<String>, set_by: String }
event timada-pages/Translation::Dropped { dropped_by: String }
event timada-catalog/Translation::Named { name: String }
event timada-orders/Order::Placed unit
type timada-pages/Thing { a: String }
";
    let lock = "\
event timada-pages/Languages::CountriesSet { countries: Vec<String>, set_by: String }
event timada-pages/Languages::LanguagesSet { main: String, others: Vec<String>, set_by: String }
event timada-pages/Translation::Dropped { dropped_by: String }
event timada-pages/Translation::PlaceholderMarked { marked_by: String }
event timada-catalog/Translation::AiWritingDeclared { name: bool }
event timada-catalog/Translation::Named { name: String }
event timada-catalog/CountryDelivery::CountryDaysSet { country: String }
event timada-orders/Order::Placed unit
event timada-orders/Order::PaidWith { method: String }
";
    let reads = [
        "timada-pages/Languages",
        "timada-pages/Translation",
        "timada-catalog/Translation",
        // Born since the release: no shop built before reads it.
        "timada-catalog/CountryDelivery",
    ];
    // The three of #1131, and nothing of a stream no storefront reads.
    assert_eq!(
        gained(released, lock, &reads),
        [
            "timada-catalog/Translation::AiWritingDeclared",
            "timada-pages/Languages::CountriesSet",
            "timada-pages/Translation::PlaceholderMarked",
        ]
    );
    assert!(gained(released, released, &reads).is_empty());
}
