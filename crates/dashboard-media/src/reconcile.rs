//! The picture files against what the store knows, once a day (#468).
//!
//! The files and the store drift apart in a few known ways: an upload whose
//! commit failed, or a node that died between storing and recording, leaves
//! files nobody references; a disk restored from an old copy lacks files the
//! store knows, or holds older bytes under a picture's id. The subscription
//! only sees events, so a timer lists the storage instead: for each tenant
//! it lists the files and the rows of `media_files`, and deletes the files
//! the store does not know once they are a day old (an upload in flight is
//! younger than that). What a run did is logged.
//!
//! On a disk every node compares its own files, and puts those the store
//! knows and the disk lacks, or holds at another size, on its wanted list
//! for the [`Fetcher`] to take from a peer.
//!
//! In a bucket there is one copy of each file, so one node comparing is
//! enough, and what it deletes is gone for all: each node takes its part of
//! the tenants ([`Reconcile::sharing`]), and compares only while its read
//! model is up with the store, since a node that is still catching up does
//! not know yet the pictures it would delete. A file the store knows and
//! the bucket lacks, or holds at another size, has no other copy to be
//! taken from: it is reported, and left as it is.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use futures_util::TryStreamExt;
use object_store::path::Path as FilePath;
use object_store::{ObjectStore, ObjectStoreExt};
use timada_core::{RENDITION_EXT, Rendition, Share};
use tokio::task::JoinHandle;

use super::read_model::Known;
use super::{Fetcher, Media};
use crate::peers::is_id;

/// How old a file the store does not know must be before it is an orphan:
/// an upload is stored before it is recorded, and a commit takes seconds,
/// not a day.
pub const ORPHAN_AFTER_SECS: u64 = 24 * 60 * 60;

/// The most the read model of the pictures may trail the store for a node
/// to compare a bucket with it, in seconds: far less than the day a file
/// must have before it is taken for an orphan, so the picture of every file
/// old enough to be judged has been handled.
pub const SETTLED_WITHIN_SECS: i64 = 60 * 60;

/// This node's part of the tenants, at the moment of asking.
pub type ShareNow = Arc<dyn Fn() -> Share + Send + Sync>;

/// How far behind the store this node's read model of the pictures is, in
/// seconds; `None` when it cannot be told.
pub type LagNow = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<i64>> + Send>> + Send + Sync>;

/// What one run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    pub tenants: usize,
    /// Files the store knows and that are as recorded.
    pub kept: usize,
    /// Files the store does not know, deleted.
    pub orphans_removed: usize,
    /// Files the store does not know yet, too young to be orphans.
    pub orphans_young: usize,
    /// Files held at another size than recorded: on a disk, deleted and
    /// wanted again.
    pub wrong_size: usize,
    /// Files the store knows and the storage lacks: on a disk, wanted.
    pub missing: usize,
}

/// A file of the storage below a tenant's directory.
struct Listed {
    location: FilePath,
    rendition: Rendition,
    /// The picture's id, or the whole name of a file that is no rendition's.
    image_id: String,
    size: u64,
    /// Unix seconds.
    modified: u64,
}

/// Lists the files of one tenant's two rendition directories.
async fn list_files(files: &dyn ObjectStore, tenant_id: &str) -> Result<Vec<Listed>> {
    let mut listed = Vec::new();
    for rendition in Rendition::ALL {
        let dir = FilePath::from(format!("{tenant_id}/{}", rendition.dir()));
        let mut entries = files.list(Some(&dir));
        while let Some(entry) = entries.try_next().await? {
            // What is right in the directory; anything deeper is not ours.
            let name = {
                let Some(mut below) = entry.location.prefix_match(&dir) else {
                    continue;
                };
                match (below.next(), below.next()) {
                    (Some(name), None) => name.as_ref().to_owned(),
                    _ => continue,
                }
            };
            // A rendition's file. Anything else, a temporary file a write
            // left behind included, keeps its own name, which the store
            // never knows.
            let image_id = name
                .strip_suffix(&format!(".{RENDITION_EXT}"))
                .filter(|id| is_id(id))
                .unwrap_or(&name);
            listed.push(Listed {
                rendition,
                image_id: image_id.to_owned(),
                size: entry.size,
                modified: u64::try_from(entry.last_modified.timestamp()).unwrap_or(0),
                location: entry.location,
            });
        }
    }
    Ok(listed)
}

/// The tenants with a directory in the storage.
async fn list_tenants(files: &dyn ObjectStore) -> Result<Vec<String>> {
    let top = files.list_with_delimiter(None).await?;
    let mut tenants: Vec<String> = top
        .common_prefixes
        .iter()
        .filter_map(|dir| dir.filename())
        .filter(|name| is_id(name))
        .map(str::to_owned)
        .collect();
    tenants.sort();
    Ok(tenants)
}

/// The daily comparison.
pub struct Reconcile {
    media: Arc<Media>,
    fetcher: Arc<Fetcher>,
    /// This node's part of the tenants, among the nodes of a bucket.
    share: ShareNow,
    /// What says whether this node knows the pictures well enough to
    /// delete from a bucket.
    lag: Option<LagNow>,
}

impl Reconcile {
    /// Over this node's own files. Over a bucket, see
    /// [`sharing`](Self::sharing): without it nothing is compared.
    pub fn new(media: Arc<Media>, fetcher: Arc<Fetcher>) -> Self {
        Self {
            media,
            fetcher,
            share: Arc::new(|| Share::ALONE),
            lag: None,
        }
    }

    /// Among the nodes of a bucket: this node compares the tenants of
    /// `share`, while `lag` says its read model of the pictures is up with
    /// the store ([`SETTLED_WITHIN_SECS`]).
    pub fn sharing(mut self, share: ShareNow, lag: LagNow) -> Self {
        self.share = share;
        self.lag = Some(lag);
        self
    }

    /// Runs every `every`, the first time right away.
    pub fn start(self, every: Duration) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                match self.pass(timada_dashboard_kernel::auth::now()).await {
                    Ok(Some(report)) => {
                        tracing::info!(?report, "picture files reconciled with the store")
                    }
                    Ok(None) => tracing::info!(
                        "picture files not compared with the store: this node's read model of the pictures is behind it"
                    ),
                    Err(err) => {
                        tracing::error!(error = %format!("{err:#}"), "picture files not reconciled")
                    }
                }
            }
        })
    }

    /// One run at `now`, when this node may judge the files: always its own
    /// disk's, and a bucket's only while its read model of the pictures is
    /// up with the store. `None` when it may not.
    pub async fn pass(&self, now: u64) -> Result<Option<Report>> {
        if self.media.is_shared() {
            let lag = match &self.lag {
                Some(lag) => lag().await,
                None => None,
            };
            if !lag.is_some_and(|lag| lag <= SETTLED_WITHIN_SECS) {
                return Ok(None);
            }
        }
        self.run(now).await.map(Some)
    }

    /// One run at `now` (unix seconds): every tenant with a directory, then
    /// every tenant the store knows files of and the storage has nothing
    /// for; in a bucket, those of them that are this node's part.
    pub async fn run(&self, now: u64) -> Result<Report> {
        let files = self.media.files.as_ref();
        let mut tenants = list_tenants(files)
            .await
            .context("cannot list the tenants' picture directories")?;
        let known_tenants: Vec<(String,)> = self
            .fetcher
            .db
            .fetch_all("SELECT DISTINCT tenant_id FROM media_files", ())
            .await?;
        for (tenant_id,) in known_tenants {
            if !tenants.contains(&tenant_id) {
                tenants.push(tenant_id);
            }
        }
        if self.media.is_shared() {
            let share = (self.share)();
            tenants.retain(|tenant_id| share.owns(tenant_id));
        }
        let mut report = Report::default();
        for tenant_id in tenants {
            match self.run_tenant(&tenant_id, now).await {
                Ok(part) => {
                    report.tenants += 1;
                    report.kept += part.kept;
                    report.orphans_removed += part.orphans_removed;
                    report.orphans_young += part.orphans_young;
                    report.wrong_size += part.wrong_size;
                    report.missing += part.missing;
                }
                Err(err) => {
                    tracing::error!(tenant = %tenant_id, error = %format!("{err:#}"), "a tenant's picture files were not reconciled");
                }
            }
        }
        Ok(report)
    }

    async fn run_tenant(&self, tenant_id: &str, now: u64) -> Result<Report> {
        let shared = self.media.is_shared();
        let stored = list_files(self.media.files.as_ref(), tenant_id)
            .await
            .context("cannot list the picture files")?;
        let known: Vec<Known> = self
            .fetcher
            .db
            .fetch_all(
                "SELECT tenant_id, image_id, rendition, size, sha256, source, source_id, added_at
                 FROM media_files WHERE tenant_id = ?1",
                (tenant_id,),
            )
            .await?;
        let mut expected: HashMap<(String, Rendition), &Known> = known
            .iter()
            .filter_map(|row| {
                Some((
                    (row.image_id.clone(), Rendition::from_dir(&row.rendition)?),
                    row,
                ))
            })
            .collect();
        let mut report = Report::default();
        let mut wanted: Vec<&Known> = Vec::new();
        for file in &stored {
            match expected.remove(&(file.image_id.clone(), file.rendition)) {
                Some(row) if row.size as u64 == file.size => report.kept += 1,
                Some(row) if shared => {
                    // The one copy there is: nothing to take a better one
                    // from, and deleting it would help nobody.
                    tracing::error!(tenant = %tenant_id, image = %file.image_id, rendition = %file.rendition.dir(), stored = file.size, recorded = row.size, "a picture file in the bucket is not the size recorded");
                    report.wrong_size += 1;
                }
                Some(row) => {
                    // Not the file recorded: gone, and fetched again.
                    tracing::warn!(tenant = %tenant_id, image = %file.image_id, rendition = %file.rendition.dir(), on_disk = file.size, recorded = row.size, "a picture file is not the size recorded: fetched again");
                    self.remove(file).await;
                    wanted.push(row);
                    report.wrong_size += 1;
                }
                None if now.saturating_sub(file.modified) >= ORPHAN_AFTER_SECS => {
                    tracing::info!(tenant = %tenant_id, image = %file.image_id, rendition = %file.rendition.dir(), "a picture file nobody references: deleted");
                    self.remove(file).await;
                    report.orphans_removed += 1;
                }
                None => report.orphans_young += 1,
            }
        }
        // What the store knows and the storage has not got.
        report.missing = expected.len();
        if shared {
            for (image_id, rendition) in expected.keys() {
                tracing::error!(tenant = %tenant_id, image = %image_id, rendition = %rendition.dir(), "the store knows a picture file the bucket lacks");
            }
            return Ok(report);
        }
        wanted.extend(expected.into_values());
        if !wanted.is_empty() {
            self.fetcher.want_known(&wanted, now).await?;
        }
        Ok(report)
    }

    /// Deletes one file listed: a rendition, or whatever else sits in a
    /// tenant's rendition directory, which nobody references.
    async fn remove(&self, file: &Listed) {
        match self.media.files.delete(&file.location).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => {}
            Err(err) => {
                tracing::warn!(path = %file.location, %err, "cannot delete a picture file")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fetcher::tests::{fetcher_over, fetcher_sharing, wanted};
    use super::super::read_model::Source;
    use super::super::test_support::media_in;
    use super::super::test_support::{png, rendered};
    use super::*;

    /// A file the store knows and the disk holds as recorded stays; one
    /// held at another size goes and is wanted again; one the disk lacks is
    /// wanted; one the store does not know goes once it is a day old.
    #[tokio::test]
    async fn files_are_judged_by_what_the_store_knows() {
        let (media, dir) = media_in(None);
        let (_store, fetcher) = fetcher_over(media).await;
        let reconcile = Reconcile::new(fetcher.media.clone(), fetcher.clone());
        let upload = rendered(&png(900, 600, [4, 5, 6, 255]));
        let media = &fetcher.media;
        // Known, both files present: i1. Known, listing wrong, page missing: i2.
        for id in ["i1", "i2"] {
            fetcher
                .record("acme", id, &upload.picture, Source::Product, "mat", 1)
                .await
                .unwrap();
        }
        media
            .store("acme", Rendition::Listing, "i1", upload.listing.clone())
            .await
            .unwrap();
        media
            .store("acme", Rendition::Page, "i1", upload.page.clone())
            .await
            .unwrap();
        let short = bytes::Bytes::from_static(b"RIFF....WEBPshort");
        media
            .store("acme", Rendition::Listing, "i2", short)
            .await
            .unwrap();
        // Unknown to the store: an orphan, fresh.
        media
            .store("acme", Rendition::Page, "orphan", upload.page.clone())
            .await
            .unwrap();
        // A temporary file a write left behind next to a file kept: a stray
        // of its own, whatever its name starts with.
        let i1_listing = dir.join("acme/400/i1.webp");
        let leftover = timada_dashboard_kernel::disk::write_partial(&i1_listing, b"half").unwrap();
        // The wanted rows the recording left: cleared, so the run's own show.
        fetcher
            .db
            .execute("DELETE FROM media_wanted", ())
            .await
            .unwrap();

        let now = timada_dashboard_kernel::auth::now();
        // A node's own disk is compared whatever its read model says.
        let report = reconcile.pass(now).await.unwrap().expect("compared");
        assert_eq!(
            report,
            Report {
                tenants: 1,
                kept: 2,
                orphans_removed: 0,
                orphans_young: 2,
                wrong_size: 1,
                missing: 1,
            }
        );
        assert_eq!(media.held("acme", Rendition::Listing, "i2").await, None);
        assert!(
            media
                .held("acme", Rendition::Page, "orphan")
                .await
                .is_some()
        );
        let rows = wanted(&fetcher.db).await;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.image_id == "i2"));

        // A day later the orphan and the leftover go, the file kept beside
        // it stays; what is wanted stays wanted.
        let report = reconcile.run(now + ORPHAN_AFTER_SECS + 1).await.unwrap();
        assert_eq!(report.orphans_removed, 2);
        assert_eq!(report.orphans_young, 0);
        assert!(!leftover.exists());
        assert!(i1_listing.exists());
        assert_eq!(report.missing, 2, "i2's two files, still lacking");
        assert_eq!(media.held("acme", Rendition::Page, "orphan").await, None);
        assert!(media.held("acme", Rendition::Page, "i1").await.is_some());
    }

    fn lag(seconds: Option<i64>) -> LagNow {
        Arc::new(move || Box::pin(async move { seconds }))
    }

    fn share(index: u64, of: u64) -> ShareNow {
        Arc::new(move || Share { index, of })
    }

    /// A bucket is compared by the node whose part the tenant is, and only
    /// while that node's read model is up with the store: an orphan goes
    /// once it is a day old, and what the bucket lacks or holds wrong is
    /// reported, with nothing deleted and nothing wanted.
    #[tokio::test]
    async fn a_bucket_is_judged_by_one_node_that_knows_the_pictures() {
        let bucket = Arc::new(object_store::memory::InMemory::new());
        let (_store, fetcher) = fetcher_sharing(bucket.clone()).await;
        let media = fetcher.media.clone();
        let upload = rendered(&png(900, 600, [4, 5, 6, 255]));
        // Known and held: i1. Known, listing wrong, page lacking: i2.
        for id in ["i1", "i2"] {
            fetcher
                .record("acme", id, &upload.picture, Source::Product, "mat", 1)
                .await
                .unwrap();
        }
        media.keep("acme", "i1", upload.clone()).await.unwrap();
        let short = bytes::Bytes::from_static(b"RIFF....WEBPshort");
        media
            .store("acme", Rendition::Listing, "i2", short.clone())
            .await
            .unwrap();
        // An upload whose write came back as an error: left by the handler.
        media.keep("acme", "orphan", upload.clone()).await.unwrap();
        media.discard("acme", "orphan").await;
        let later = timada_dashboard_kernel::auth::now() + ORPHAN_AFTER_SECS + 1;
        let orphan = || media.held("acme", Rendition::Page, "orphan");

        // Told nothing of its read model, or behind the store, a node
        // judges nothing: the orphan may be a picture it has yet to hear of.
        let untold = Reconcile::new(media.clone(), fetcher.clone());
        assert_eq!(untold.pass(later).await.unwrap(), None);
        for behind in [None, Some(SETTLED_WITHIN_SECS + 1)] {
            let reconcile =
                Reconcile::new(media.clone(), fetcher.clone()).sharing(share(0, 1), lag(behind));
            assert_eq!(reconcile.pass(later).await.unwrap(), None, "{behind:?}");
        }
        assert!(orphan().await.is_some());

        // Up with the store, the node whose part the tenant is not leaves
        // it to the other.
        let mine = u64::from(timada_core::shard_of("acme")) % 2;
        let not_mine = Reconcile::new(media.clone(), fetcher.clone())
            .sharing(share(1 - mine, 2), lag(Some(0)));
        let report = not_mine.pass(later).await.unwrap().expect("compared");
        assert_eq!(report, Report::default());
        assert!(orphan().await.is_some());

        let reconcile =
            Reconcile::new(media.clone(), fetcher.clone()).sharing(share(mine, 2), lag(Some(2)));
        // Fresh, the orphan stays.
        let report = reconcile
            .pass(timada_dashboard_kernel::auth::now())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((report.orphans_young, report.orphans_removed), (2, 0));
        let report = reconcile.pass(later).await.unwrap().expect("compared");
        assert_eq!(
            report,
            Report {
                tenants: 1,
                kept: 2,
                orphans_removed: 2,
                orphans_young: 0,
                wrong_size: 1,
                missing: 1,
            }
        );
        assert_eq!(orphan().await, None);
        assert_eq!(
            media.held("acme", Rendition::Listing, "i2").await,
            Some(short),
            "the one copy there is stays"
        );
        assert!(media.held("acme", Rendition::Page, "i1").await.is_some());
        assert!(wanted(&fetcher.db).await.is_empty(), "nobody to fetch from");
    }
}
