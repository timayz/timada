//! The pictures merchants upload for their products.
//!
//! The event store records what a picture is (`timada_core::Picture`: its
//! upload's dimensions and its two renditions, each with its size and the
//! digest of its bytes); the bytes are files in the storage the
//! configuration names: this node's disk and the other nodes' (`media.dir`,
//! [`Media::on_disk`]), or a bucket of an S3-compatible service every node
//! reads and writes (`[media.bucket]`, [`Media::shared`], [`bucket`]). They
//! are written, read, listed and removed through `object_store`, under the
//! same names wherever they are kept: one directory per tenant and one per
//! rendition below it, named after the picture's id,
//! `<tenant>/400/<id>.webp` for listings and `<tenant>/1200/<id>.webp` for
//! the page. So a library moves from a disk to a bucket by a copy of the
//! directory. They are served from `/media/...` ([`media_route`]), with no
//! authentication: an id is an unguessable ULID, and a shopper's browser
//! has no session on this node.
//!
//! The upload itself is not kept. Whoever takes one decodes it, bounds it to
//! each rendition's size and encodes it as WebP ([`Media::render`]), so what
//! is stored is a few tens of kilobytes per picture whatever the merchant
//! uploaded, and what a listing sends a browser is the small one.
//!
//! Storing before committing and deleting after means a failure leaves an
//! unreferenced file rather than a product pointing at nothing.
//!
//! On the disk, a file is written in full under another name and synced
//! before it takes its own, and its name is synced after it: a reader never
//! sees half of one, and a power cut may take a file back but never leave
//! its name over an empty file, which would be served as a picture a cache
//! keeps for a year. With several nodes every node keeps every picture, so
//! one that goes down takes none with it. An upload copies the renditions
//! to the other nodes and is only recorded once a majority of nodes hold
//! them, the same majority a commit needs: a picture the catalog knows
//! survives whatever the events survive. Each node also follows the
//! catalog's stream ([`subscription`], [`read_model`]): it records every
//! picture's files in a read model and on its own list of files to fetch,
//! which the [`Fetcher`] works off the cursor, taking from a peer what the
//! node lacks (a node that was down during an upload, or a new one) and
//! checking each copy against the size and digest the event recorded; and
//! it deletes the files of the pictures taken off a product. A miss on
//! `/media` for a file the store knows fetches it the same way before
//! answering.
//!
//! In a bucket every node reads and writes the one copy: a file the bucket
//! took is held by all of them, so nothing is copied to a peer, no majority
//! is waited for, no node has a list of files to fetch, and the nodes' port
//! answers nothing about pictures. Each node still follows the streams into
//! its read model, and asks for the deletion of the files of a picture
//! taken off; all but the first find nothing left. What one node deletes is
//! gone for all of them, so only what the store says is deleted there
//! ([`Media::discard`]).
//!
//! A shop's mail logo is kept the same way too. Its uploads are recorded in the
//! platform's stream rather than a tenant's, so [`logo_subscription`] follows
//! that one.
//!
//! The photos shoppers attach to their reviews are kept the same way, next to
//! the product pictures: a rejected review, or a photo the merchant takes
//! off one, takes its files with it.
//!
//! So are the pictures of the shop's pages (`timada_pages`): a picture taken
//! off a page, or a page deleted, takes its files with it.
//!
//! Every file name is checked before it touches the storage
//! ([`Media::path_of`]): the ids come from events and from addresses, so a
//! name is never trusted to stay inside the tenant's directory.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::Context as _;
use bytes::Bytes;
use httpdate::HttpDate;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader, imageops::FilterType};
use object_store::local::LocalFileSystem;
use object_store::path::Path as FilePath;
use object_store::{ObjectStore, ObjectStoreExt};
use sha2::{Digest, Sha256};
use timada_catalog::MAX_IMAGE_BYTES;
use timada_core::{
    MAX_PICTURE_PIXELS, Picture, RENDITION_EXT, RENDITION_MIME, Rendition, RenditionFile,
};
use tokio::sync::Semaphore;

use topcoat::context::{Cx, context};
use topcoat::router::{
    Body, HeaderValue, Method, RouteFuture, StatusCode,
    header::{
        CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, IF_MODIFIED_SINCE, IF_NONE_MATCH,
        LAST_MODIFIED,
    },
    request::{headers, method, original_uri},
    response::Response,
};

use crate::config::MediaConfig;
use crate::db::Db;
use crate::peers::{Peers, is_id};

mod bucket;
pub mod fetcher;
pub mod quota;
pub mod read_model;
pub mod reconcile;
mod schema;

pub use fetcher::Fetcher;
pub use quota::{Quota, Room, STORAGE_FULL};
pub use read_model::{logo_subscription, subscription};
pub use reconcile::Reconcile;
pub use schema::{LOGO_SUBSCRIPTION, MIGRATIONS, NODE_MIGRATIONS, SUBSCRIPTION, TABLES};

/// The route a node takes a copy of a picture on, below `/cluster/media`.
pub const PEER_ROUTE: &str = "/cluster/media";

/// The most a rendition may weigh. A 1200 px WebP of a photograph is a few
/// hundred kilobytes at most; a copy heavier than this is not one of ours.
pub const MAX_RENDITION_BYTES: u64 = 2 * 1024 * 1024;

/// How many uploads this node renders at once. Decoding a 25-megapixel
/// upload takes a hundred megabytes, and a merchant uploading a gallery
/// sends its pictures together.
const RENDERS_AT_ONCE: usize = 2;

/// How many renditions this node asks the peers for at once: the fetcher's
/// lanes and the misses on `/media` together. A new node pulling a shop's
/// pictures takes them this many at a time.
pub const FETCHES_AT_ONCE: usize = 8;

/// The WebP quality of each rendition, out of 100: the page one is looked
/// at, the listing one is small anyway.
const PAGE_QUALITY: f32 = 82.0;
const LISTING_QUALITY: f32 = 80.0;

/// Where the files are and the address they are served from.
pub struct Media {
    files: Arc<dyn ObjectStore>,
    public_url: String,
    /// The other nodes, when there are any and each keeps the files on a
    /// disk of its own.
    peers: Option<Arc<Peers>>,
    /// Whether every node reads and writes the same files.
    shared: bool,
    renders: Semaphore,
    /// How many pictures are being asked of the peers at once.
    fetches: Semaphore,
}

/// What a picture turned out to be, once its first bytes were read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SniffedImage {
    /// Lowercase, no dot.
    pub ext: &'static str,
    pub mime: &'static str,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Why an upload is not taken: what a page tells the merchant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not a JPEG, PNG, WebP or GIF, or one that cannot be decoded.
    NotAPicture,
    /// Over [`MAX_IMAGE_BYTES`].
    TooLarge,
    /// Over [`MAX_PICTURE_PIXELS`].
    TooManyPixels,
}

impl Refusal {
    /// The error code the pages word (`crate::ui::say`).
    pub fn code(self) -> &'static str {
        match self {
            Self::NotAPicture => "unsupported_image",
            Self::TooLarge => "image_too_large",
            Self::TooManyPixels => "image_too_big",
        }
    }
}

/// An upload rendered into what the shop keeps, not yet stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub picture: Picture,
    listing: Bytes,
    page: Bytes,
}

impl Rendered {
    fn bytes(&self, rendition: Rendition) -> &Bytes {
        match rendition {
            Rendition::Listing => &self.listing,
            Rendition::Page => &self.page,
        }
    }
}

/// What asking the peers for a rendition came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetch {
    /// This node had it already.
    Held,
    /// Taken from a peer and stored.
    Fetched,
    /// Every peer that could be asked said it has no copy (or holds one that
    /// is not the file recorded), and none was out of reach: the file is
    /// gone for good, and so is asking again.
    Gone,
    /// Some peer could not be asked (down, or not serving), so a copy may
    /// still be had later; why, for the log.
    Unreachable(String),
}

/// One rendition as the storage holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub bytes: Bytes,
    /// When the storage took the file.
    pub stored_at: SystemTime,
}

impl Media {
    /// The pictures of this node, as its configuration says: in the bucket
    /// of `[media.bucket]` when there is one, which the nodes share and
    /// `peers` have no part in. Otherwise in `media.dir`, and on the disks
    /// of `peers`.
    pub fn open(config: &MediaConfig, peers: Option<Arc<Peers>>) -> anyhow::Result<Self> {
        match &config.bucket {
            Some(bucket) => Ok(Self::shared(bucket::open(bucket)?, &config.public_url)),
            None => Self::on_disk(&config.dir, &config.public_url, peers),
        }
    }

    /// The pictures on this node's disk, under `dir`, created when it is
    /// missing, and on the disks of `peers`.
    pub fn on_disk(
        dir: impl AsRef<Path>,
        public_url: &str,
        peers: Option<Arc<Peers>>,
    ) -> anyhow::Result<Self> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)
            .with_context(|| format!("cannot create {} (media.dir)", dir.display()))?;
        let files = LocalFileSystem::new_with_prefix(dir)
            .with_context(|| format!("cannot keep the pictures in {}", dir.display()))?
            .with_fsync(true);
        Ok(Self::over(Arc::new(files), public_url, peers, false))
    }

    /// The pictures in `files`, which every node reads and writes: a
    /// bucket.
    pub fn shared(files: Arc<dyn ObjectStore>, public_url: &str) -> Self {
        Self::over(files, public_url, None, true)
    }

    fn over(
        files: Arc<dyn ObjectStore>,
        public_url: &str,
        peers: Option<Arc<Peers>>,
        shared: bool,
    ) -> Self {
        Self {
            files,
            public_url: public_url.to_owned(),
            peers,
            shared,
            renders: Semaphore::new(RENDERS_AT_ONCE),
            fetches: Semaphore::new(FETCHES_AT_ONCE),
        }
    }

    /// Whether every node reads and writes the same files (a bucket), so
    /// none copies a picture to another or fetches one from it.
    pub fn is_shared(&self) -> bool {
        self.shared
    }

    /// Where a tenant's pictures are loaded from, with no trailing slash:
    /// what its storefront is configured with.
    pub fn tenant_url(&self, tenant_id: &str) -> String {
        format!("{}/{tenant_id}", self.public_url)
    }

    /// The address of one rendition of a picture.
    pub fn url(&self, tenant_id: &str, image_id: &str, rendition: Rendition) -> String {
        Picture::url(&self.tenant_url(tenant_id), image_id, rendition)
    }

    /// Where a rendition's file is, once its names are checked: the tenant
    /// and the picture are ids ([`is_id`]: one directory entry each, nothing
    /// above). Everything that touches the storage goes through here,
    /// because the names come from events and from addresses.
    pub fn path_of(
        &self,
        tenant_id: &str,
        rendition: Rendition,
        image_id: &str,
    ) -> anyhow::Result<FilePath> {
        anyhow::ensure!(is_id(tenant_id), "{tenant_id:?} is not a tenant id");
        anyhow::ensure!(is_id(image_id), "{image_id:?} is not a picture id");
        Ok(FilePath::from(format!(
            "{tenant_id}/{}",
            Picture::file(image_id, rendition)
        )))
    }

    /// The rendition and picture a copy's address names (`<dir>/<id>.webp`
    /// below the tenant), checked the same way.
    fn parse_file(dir: &str, file: &str) -> anyhow::Result<(Rendition, String)> {
        let Some(rendition) = Rendition::from_dir(dir) else {
            anyhow::bail!("{dir:?} is not a rendition");
        };
        let Some(image_id) = file.strip_suffix(&format!(".{RENDITION_EXT}")) else {
            anyhow::bail!("{file:?} is not a rendition's file name");
        };
        anyhow::ensure!(is_id(image_id), "{image_id:?} is not a picture id");
        Ok((rendition, image_id.to_owned()))
    }

    /// What the bytes are, or `None` when they are not a picture of a kind
    /// the shop accepts. Only the header is read, so an enormous file costs
    /// nothing to reject.
    pub fn sniff(bytes: &[u8]) -> Option<SniffedImage> {
        let (ext, mime) = match imagesize::image_type(bytes).ok()? {
            imagesize::ImageType::Jpeg => ("jpg", "image/jpeg"),
            imagesize::ImageType::Png => ("png", "image/png"),
            imagesize::ImageType::Webp => ("webp", "image/webp"),
            imagesize::ImageType::Gif => ("gif", "image/gif"),
            _ => return None,
        };
        let size = imagesize::blob_size(bytes).ok();
        Some(SniffedImage {
            ext,
            mime,
            width: size.as_ref().and_then(|s| u32::try_from(s.width).ok()),
            height: size.as_ref().and_then(|s| u32::try_from(s.height).ok()),
        })
    }

    /// Renders an upload into the two renditions the shop keeps, off the
    /// async threads and a couple at a time. `Err` is a refusal to tell the
    /// merchant; the outer error is this node's.
    pub async fn render(&self, bytes: Bytes) -> anyhow::Result<Result<Rendered, Refusal>> {
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Ok(Err(Refusal::TooLarge));
        }
        let _slot = self.renders.acquire().await?;
        Ok(tokio::task::spawn_blocking(move || render(&bytes)).await?)
    }

    /// Writes a rendered upload: to the bucket the nodes share, or to this
    /// node's disk and, in copies, to a majority of the cluster, like the
    /// event that will record it, so a node going down takes no picture
    /// with it. Fails, with the files deleted again, when the storage did
    /// not take them or too few nodes took the copies; the picture must
    /// then not be recorded. What it returns is what the event records.
    pub async fn keep(
        &self,
        tenant_id: &str,
        image_id: &str,
        rendered: Rendered,
    ) -> anyhow::Result<Picture> {
        let kept = async {
            for rendition in Rendition::ALL {
                let bytes = rendered.bytes(rendition).clone();
                self.store(tenant_id, rendition, image_id, bytes).await?;
            }
            self.replicate(tenant_id, image_id, &rendered).await
        }
        .await;
        if let Err(err) = kept {
            self.remove_image(tenant_id, image_id).await;
            return Err(err);
        }
        Ok(rendered.picture)
    }

    /// Writes one rendition, whole from the moment it has its name and
    /// there for good when this returns: on the disk its bytes are synced
    /// before the file takes its name, and its name after.
    pub async fn store(
        &self,
        tenant_id: &str,
        rendition: Rendition,
        image_id: &str,
        bytes: Bytes,
    ) -> anyhow::Result<()> {
        let path = self.path_of(tenant_id, rendition, image_id)?;
        self.files
            .put(&path, bytes.into())
            .await
            .with_context(|| format!("cannot write {path}"))?;
        Ok(())
    }

    /// One rendition as the storage holds it; `None` when it holds no such
    /// file.
    pub async fn read(
        &self,
        tenant_id: &str,
        rendition: Rendition,
        image_id: &str,
    ) -> anyhow::Result<Option<Held>> {
        let path = self.path_of(tenant_id, rendition, image_id)?;
        let found = match self.files.get(&path).await {
            Ok(found) => found,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(err) => return Err(anyhow::anyhow!("cannot read {path}: {err}")),
        };
        let stored_at = SystemTime::from(found.meta.last_modified);
        let bytes = found
            .bytes()
            .await
            .with_context(|| format!("cannot read {path}"))?;
        Ok(Some(Held { bytes, stored_at }))
    }

    /// Copies a picture's renditions to the other nodes, returning once a
    /// majority of the cluster (this node included) holds both. The copies
    /// to the remaining nodes carry on in the background. Nothing to copy
    /// for a node alone, or into a bucket.
    async fn replicate(
        &self,
        tenant_id: &str,
        image_id: &str,
        rendered: &Rendered,
    ) -> anyhow::Result<()> {
        let Some(peers) = &self.peers else {
            return Ok(());
        };
        let copies = Rendition::ALL.map(|rendition| {
            let path = format!(
                "{PEER_ROUTE}/{tenant_id}/{}",
                Picture::file(image_id, rendition)
            );
            let bytes = rendered.bytes(rendition).clone();
            async move { peers.put_to_quorum(&path, bytes, "picture").await }
        });
        let [listing, page] = copies;
        let (listing, page) = tokio::join!(listing, page);
        listing.and(page)
    }

    /// Makes sure this node holds one rendition of a picture, asking the
    /// peers in turn for what it lacks; a copy is kept only if it is the
    /// size and has the digest recorded. A bounded number run at once. The
    /// error is this node's own (a name that is not ours, a disk that will
    /// not take the file); what the peers said is the [`Fetch`].
    ///
    /// Nothing is asked of a bucket: what it took before the event that
    /// names it is held by every node.
    pub async fn fetch_rendition(
        &self,
        tenant_id: &str,
        image_id: &str,
        rendition: Rendition,
        recorded: &RenditionFile,
    ) -> anyhow::Result<Fetch> {
        let path = self.path_of(tenant_id, rendition, image_id)?;
        if self.shared {
            return Ok(Fetch::Held);
        }
        let file = Picture::file(image_id, rendition);
        match self.files.head(&path).await {
            Ok(meta) if meta.size == recorded.size => return Ok(Fetch::Held),
            Ok(_) | Err(object_store::Error::NotFound { .. }) => {}
            Err(err) => return Err(anyhow::anyhow!("cannot look at {path}: {err}")),
        }
        let Some(peers) = &self.peers else {
            // Alone, there is nobody to ask: the file is gone for good.
            return Ok(Fetch::Gone);
        };
        let _slot = self.fetches.acquire().await?;
        let mut unreachable = None;
        for url in peers.urls() {
            let response = peers
                .client()
                .get(format!("{url}{PEER_ROUTE}/{tenant_id}/{file}"))
                .send()
                .await;
            let response = match response {
                Ok(response) if response.status() == reqwest::StatusCode::NOT_FOUND => {
                    tracing::debug!(peer = %url, tenant = %tenant_id, %file, "peer has no copy");
                    continue;
                }
                Ok(response) if response.status().is_success() => response,
                Ok(response) => {
                    // The peer is up but not serving: not an answer about
                    // the file.
                    tracing::debug!(peer = %url, tenant = %tenant_id, %file, status = %response.status(), "peer did not answer for the picture");
                    unreachable
                        .get_or_insert_with(|| format!("{url} answered {}", response.status()));
                    continue;
                }
                Err(err) => {
                    tracing::debug!(peer = %url, tenant = %tenant_id, %file, %err, "peer not reached");
                    unreachable.get_or_insert_with(|| format!("{url}: {err}"));
                    continue;
                }
            };
            let bytes = match response.bytes().await {
                Ok(bytes) => bytes,
                Err(err) => {
                    unreachable.get_or_insert_with(|| format!("{url}: {err}"));
                    continue;
                }
            };
            if let Err(err) = check_copy(&bytes, recorded) {
                // A copy that is not the file recorded is no copy; the
                // peer's disk may hold an older upload under the id.
                tracing::warn!(peer = %url, tenant = %tenant_id, %file, %err, "peer's copy is not the picture recorded");
                continue;
            }
            self.store(tenant_id, rendition, image_id, bytes).await?;
            tracing::info!(peer = %url, tenant = %tenant_id, %file, "fetched a picture from a peer");
            return Ok(Fetch::Fetched);
        }
        Ok(match unreachable {
            Some(reason) => Fetch::Unreachable(reason),
            None => Fetch::Gone,
        })
    }

    /// A rendition this node holds, for a peer that lacks it: the file at
    /// `<dir>/<file>` below the tenant, or `None` when this node holds no
    /// such file or the names are not a rendition's. The peer checks the
    /// bytes against what the store recorded.
    pub async fn copy_of(
        &self,
        tenant_id: &str,
        dir: &str,
        file: &str,
    ) -> anyhow::Result<Option<Bytes>> {
        let Ok((rendition, image_id)) = Self::parse_file(dir, file) else {
            return Ok(None);
        };
        if !is_id(tenant_id) {
            return Ok(None);
        }
        let held = self.read(tenant_id, rendition, &image_id).await?;
        Ok(held.map(|held| held.bytes))
    }

    /// Takes a copy a peer sends, at `<dir>/<file>` below the tenant: checks
    /// the names cannot leave the media directory ([`Self::path_of`]) and
    /// that the bytes are a rendition (WebP, no heavier than one gets), then
    /// stores it. `false` when it is refused.
    pub async fn accept(
        &self,
        tenant_id: &str,
        dir: &str,
        file: &str,
        bytes: Bytes,
    ) -> anyhow::Result<bool> {
        let Ok((rendition, image_id)) = Self::parse_file(dir, file) else {
            return Ok(false);
        };
        let valid =
            is_id(tenant_id) && bytes.len() as u64 <= MAX_RENDITION_BYTES && is_rendition(&bytes);
        if !valid {
            return Ok(false);
        }
        self.store(tenant_id, rendition, &image_id, bytes).await?;
        Ok(true)
    }

    /// Deletes every rendition of a picture nothing records: from this
    /// node's disk, or from the bucket the nodes share, where each of them
    /// asks for it and all but the first find nothing to delete. A failure
    /// is logged and otherwise ignored: the product has already stopped
    /// pointing at it, and a file nobody references is a waste of room, not
    /// a fault. A name that is not a picture of ours is logged and touches
    /// nothing.
    /// Removes every file kept for a tenant, whatever it is: what erases the
    /// pictures of a deleted shop. Returns how many it removed. Where every
    /// node reads the same files, the first to get here removes them and
    /// the others find none.
    pub async fn remove_all_of(&self, tenant_id: &str) -> anyhow::Result<usize> {
        use futures_util::TryStreamExt;
        anyhow::ensure!(is_id(tenant_id), "not a tenant id");
        let dir = FilePath::from(tenant_id);
        let mut entries = self.files.list(Some(&dir));
        let mut removed = 0;
        while let Some(entry) = entries.try_next().await? {
            match self.files.delete(&entry.location).await {
                Ok(()) => removed += 1,
                Err(object_store::Error::NotFound { .. }) => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(removed)
    }

    pub async fn remove_image(&self, tenant_id: &str, image_id: &str) {
        for rendition in Rendition::ALL {
            let path = match self.path_of(tenant_id, rendition, image_id) {
                Ok(path) => path,
                Err(err) => {
                    tracing::warn!(tenant = %tenant_id, image = %image_id, %err, "not a picture of ours: not deleted");
                    return;
                }
            };
            match self.files.delete(&path).await {
                Ok(()) | Err(object_store::Error::NotFound { .. }) => {}
                Err(err) => tracing::warn!(%path, %err, "cannot delete a picture"),
            }
        }
    }

    /// Gives up a picture stored for an event whose write came back as an
    /// error. On this node's disk its files go now: had the write been
    /// taken after all, the nodes that took the copies still hold them, and
    /// this one fetches them again. In a bucket there is one copy, and the
    /// error of a write is not always the proof that nothing was written:
    /// the files stay until the comparison with the store finds them
    /// recorded by nothing, a day later ([`reconcile`]).
    pub async fn discard(&self, tenant_id: &str, image_id: &str) {
        if self.shared {
            tracing::debug!(tenant = %tenant_id, image = %image_id, "a picture not recorded is left in the bucket for the comparison with the store");
            return;
        }
        self.remove_image(tenant_id, image_id).await;
    }
}

/// Whether a copy is the file the catalog recorded: its size and digest.
fn check_copy(bytes: &[u8], recorded: &RenditionFile) -> anyhow::Result<()> {
    anyhow::ensure!(
        bytes.len() as u64 == recorded.size,
        "got {} bytes, expected {}",
        bytes.len(),
        recorded.size
    );
    anyhow::ensure!(
        sha256(bytes) == recorded.sha256,
        "the bytes are not the ones recorded"
    );
    Ok(())
}

/// Whether the bytes are a WebP picture, as every rendition is.
fn is_rendition(bytes: &[u8]) -> bool {
    Media::sniff(bytes).is_some_and(|sniffed| sniffed.ext == RENDITION_EXT)
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Renders an upload: decodes it (JPEG, PNG, WebP or GIF, the first frame
/// of an animation, turned the way its EXIF orientation says), bounds it
/// to the page rendition's side and then to the listing's, never enlarging,
/// and encodes each as WebP. Blocking: a second or so for a 25-megapixel
/// photograph.
fn render(bytes: &[u8]) -> Result<Rendered, Refusal> {
    // The header first: an upload with too many pixels is refused before a
    // byte of it is decoded.
    let sniffed = Media::sniff(bytes).ok_or(Refusal::NotAPicture)?;
    let (Some(width), Some(height)) = (sniffed.width, sniffed.height) else {
        return Err(Refusal::NotAPicture);
    };
    if u64::from(width) * u64::from(height) > MAX_PICTURE_PIXELS || width == 0 || height == 0 {
        return Err(Refusal::TooManyPixels);
    }
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Refusal::NotAPicture)?
        .into_decoder()
        .map_err(|_| Refusal::NotAPicture)?;
    // What the header said is what gets decoded, and no more.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    limits.max_alloc = Some(MAX_PICTURE_PIXELS * 8);
    decoder
        .set_limits(limits)
        .map_err(|_| Refusal::TooManyPixels)?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut upload = DynamicImage::from_decoder(decoder).map_err(|_| Refusal::NotAPicture)?;
    upload.apply_orientation(orientation);
    let (width, height) = upload.dimensions();
    if width == 0 || height == 0 {
        return Err(Refusal::NotAPicture);
    }

    let page_image = fit(&upload, Rendition::Page);
    let listing_image = fit(&page_image, Rendition::Listing);
    let (page, page_file) = encode(&page_image, PAGE_QUALITY)?;
    let (listing, listing_file) = encode(&listing_image, LISTING_QUALITY)?;
    Ok(Rendered {
        picture: Picture {
            width,
            height,
            listing: listing_file,
            page: page_file,
        },
        listing,
        page,
    })
}

/// The picture within the rendition's side, shrunk if it is larger and
/// left alone otherwise.
fn fit(image: &DynamicImage, rendition: Rendition) -> DynamicImage {
    let side = rendition.max_side();
    if image.width() <= side && image.height() <= side {
        return image.clone();
    }
    image.resize(side, side, FilterType::Lanczos3)
}

/// The picture as WebP, with what the store records of the file.
fn encode(image: &DynamicImage, quality: f32) -> Result<(Bytes, RenditionFile), Refusal> {
    let (width, height) = image.dimensions();
    let encoded = if image.color().has_alpha() {
        let rgba = image.to_rgba8();
        webp::Encoder::from_rgba(rgba.as_raw(), width, height).encode(quality)
    } else {
        let rgb = image.to_rgb8();
        webp::Encoder::from_rgb(rgb.as_raw(), width, height).encode(quality)
    };
    let bytes = Bytes::copy_from_slice(&encoded);
    if bytes.is_empty() || bytes.len() as u64 > MAX_RENDITION_BYTES {
        return Err(Refusal::NotAPicture);
    }
    let file = RenditionFile {
        width,
        height,
        size: bytes.len() as u64,
        sha256: sha256(&bytes),
    };
    Ok((bytes, file))
}

/// Where the pictures are served from, and the catch-all the files sit
/// under.
pub const MEDIA_PATH: &str = "/media";
pub const MEDIA_ROUTE: &str = "/media/{*file}";

/// How long a browser or a cache may keep a picture. The file at an address
/// never changes (a new picture is a new id), so: as long as it likes.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// What a cache may keep of a picture this node could not serve: nothing.
/// The file may be on its way (a node that is catching up fetches its copies
/// from the others), and a miss kept for a year would hide it once it lands.
const NO_STORE: &str = "no-store";

/// The tenant, rendition and picture a request path below `/media` names,
/// when it names one: `/media/<tenant>/<400|1200>/<id>.webp`.
fn parse_path(path: &str) -> Option<(String, Rendition, String)> {
    let rest = path.strip_prefix(MEDIA_PATH)?.strip_prefix('/')?;
    let mut parts = rest.split('/');
    let (tenant_id, dir, file) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || !is_id(tenant_id) {
        return None;
    }
    let (rendition, image_id) = Media::parse_file(dir, file).ok()?;
    Some((tenant_id.to_owned(), rendition, image_id))
}

impl Media {
    /// The file a request under `/media` asks for, from the storage; `None`
    /// when it stays a miss. On a disk, a miss for a file the store knows
    /// fetches it from a peer first: a node that has not got a picture yet
    /// (down during the upload, or still catching up) serves it all the
    /// same, and keeps it. A miss for a file the store does not know asks no
    /// peer: an address nobody was given costs the peers nothing. A bucket
    /// has what it has.
    pub async fn serve(&self, db: &Db, path: &str) -> anyhow::Result<Option<Held>> {
        let Some((tenant_id, rendition, image_id)) = parse_path(path) else {
            return Ok(None);
        };
        if let Some(held) = self.read(&tenant_id, rendition, &image_id).await? {
            return Ok(Some(held));
        }
        if self.shared || self.peers.is_none() {
            return Ok(None);
        }
        let recorded = match read_model::recorded(db, &tenant_id, &image_id, rendition).await {
            Ok(Some(recorded)) => recorded,
            Ok(None) => return Ok(None),
            Err(err) => {
                tracing::warn!(%path, error = %format!("{err:#}"), "cannot look a missing picture up");
                return Ok(None);
            }
        };
        match self
            .fetch_rendition(&tenant_id, &image_id, rendition, &recorded)
            .await
        {
            Ok(Fetch::Held | Fetch::Fetched) => {}
            Ok(Fetch::Gone) => return Ok(None),
            Ok(Fetch::Unreachable(reason)) => {
                tracing::debug!(%path, %reason, "a missing picture could not be fetched for the request");
                return Ok(None);
            }
            Err(err) => {
                tracing::warn!(%path, error = %format!("{err:#}"), "a missing picture could not be fetched for the request");
                return Ok(None);
            }
        }
        self.read(&tenant_id, rendition, &image_id).await
    }
}

/// Whether the request holds the file already: `If-None-Match: *` (no
/// picture has an entity tag), or else an `If-Modified-Since` no earlier
/// than the second the storage took the file.
fn is_not_modified(cx: &Cx, stored_at: HttpDate) -> bool {
    let headers = headers(cx);
    match headers.get(IF_NONE_MATCH) {
        Some(value) => value.as_bytes() == b"*",
        None => headers
            .get(IF_MODIFIED_SINCE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<HttpDate>().ok())
            .is_some_and(|since| stored_at <= since),
    }
}

/// `GET /media/<tenant>/<400|1200>/<id>.webp`: one rendition of a picture,
/// from the storage the configuration names. A picture is kept for a year
/// by whatever asks; a miss is not kept at all, so a cache in front never
/// hides a picture this node takes later.
pub fn media_route(cx: &Cx, _body: Body) -> RouteFuture<'_> {
    Box::pin(async move {
        let media = context::<Arc<Media>>(cx);
        let db = context::<Db>(cx);
        let held = media
            .serve(db, original_uri(cx).path())
            .await
            .map_err(topcoat::Error::from_anyhow)?;
        let Some(held) = held else {
            let mut response = Response::new(Body::from("not found"));
            *response.status_mut() = StatusCode::NOT_FOUND;
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
            return Ok(response);
        };
        let stored_at = HttpDate::from(held.stored_at.min(SystemTime::now()));
        let not_modified = is_not_modified(cx, stored_at);
        let body = if not_modified || method(cx) == Method::HEAD {
            Body::empty()
        } else {
            Body::from(held.bytes.clone())
        };
        let mut response = Response::new(body);
        let headers = response.headers_mut();
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE));
        headers.insert(
            LAST_MODIFIED,
            HeaderValue::from_str(&stored_at.to_string()).expect("a date"),
        );
        if not_modified {
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            return Ok(response);
        }
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(RENDITION_MIME));
        headers.insert(CONTENT_LENGTH, HeaderValue::from(held.bytes.len() as u64));
        Ok(response)
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// A PNG of `width` × `height` in one colour, as a browser would post it.
    pub fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Cursor::new(Vec::new());
        image
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("a PNG");
        out.into_inner()
    }

    /// A rendered upload: what [`Media::render`] makes of `png`.
    pub fn rendered(bytes: &[u8]) -> Rendered {
        render(bytes).expect("a picture")
    }

    impl Media {
        /// The pictures in a bucket of this process's memory, served from
        /// `public_url`.
        pub fn in_memory(public_url: &str) -> Self {
            Self::shared(Arc::new(object_store::memory::InMemory::new()), public_url)
        }

        /// The bytes of one rendition as the storage holds it, if it does.
        pub async fn held(
            &self,
            tenant_id: &str,
            rendition: Rendition,
            image_id: &str,
        ) -> Option<Bytes> {
            let held = self.read(tenant_id, rendition, image_id).await.unwrap();
            held.map(|held| held.bytes)
        }

        /// Every rendition of a picture, fetched or held; an error for one
        /// that could not be had, for whatever reason.
        pub async fn fetch(
            &self,
            tenant_id: &str,
            image_id: &str,
            picture: &Picture,
        ) -> anyhow::Result<()> {
            for (rendition, recorded) in picture.files() {
                match self
                    .fetch_rendition(tenant_id, image_id, rendition, recorded)
                    .await?
                {
                    Fetch::Held | Fetch::Fetched => {}
                    other => anyhow::bail!("{rendition:?} not fetched: {other:?}"),
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use futures_util::TryStreamExt;

    use super::test_support::{png, rendered};
    use super::*;

    const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xFF\xFF\xFF";

    use crate::peers::test_support::{answering, down, peer};

    /// A miss names a file the store knows or it stays a miss: only then is
    /// a peer asked, and the file fetched is served and kept.
    #[tokio::test]
    async fn a_miss_for_a_known_file_fetches_it_from_a_peer() {
        use super::fetcher::tests::fetcher_with;
        use super::read_model::Source;

        assert_eq!(
            parse_path("/media/t1/400/i1.webp"),
            Some(("t1".to_owned(), Rendition::Listing, "i1".to_owned()))
        );
        for path in [
            "/media/t1/i1.webp",
            "/media/t1/800/i1.webp",
            "/media/t1/400/i1.png",
            "/media/../400/i1.webp",
            "/media/t1/400/i1.webp/x",
            "/other/t1/400/i1.webp",
        ] {
            assert_eq!(parse_path(path), None, "{path}");
        }

        let upload = rendered(&png(900, 600, [7, 7, 7, 255]));
        let (listing, page) = (upload.listing.clone(), upload.page.clone());
        let has_it = answering(move |head, _| {
            let body = if head.contains("/400/") {
                listing.to_vec()
            } else {
                page.to_vec()
            };
            (200, body)
        })
        .await;
        let (_store, fetcher) = fetcher_with(vec![has_it], 3).await;
        let (media, db) = (&fetcher.media, &fetcher.db);
        // Unknown to the store: no peer asked, a miss.
        let miss = media.serve(db, "/media/acme/400/i1.webp").await.unwrap();
        assert_eq!(miss, None);
        // Nor is one asked for what is no picture's address.
        assert_eq!(media.serve(db, "/media/acme/i1.webp").await.unwrap(), None);
        fetcher
            .record("acme", "i1", &upload.picture, Source::Product, "mat", 1)
            .await
            .unwrap();
        let served = media
            .serve(db, "/media/acme/400/i1.webp")
            .await
            .unwrap()
            .expect("fetched");
        assert_eq!(served.bytes, upload.listing);
        assert!(served.stored_at <= SystemTime::now());
        assert_eq!(
            media.held("acme", Rendition::Listing, "i1").await,
            Some(upload.listing.clone()),
            "kept"
        );
        assert_eq!(
            media.held("acme", Rendition::Page, "i1").await,
            None,
            "only what was asked for"
        );
        // Held now: served as it is, at the date it was stored.
        let again = media.serve(db, "/media/acme/400/i1.webp").await.unwrap();
        assert_eq!(again, Some(served));
    }

    /// One request to a node's `/media`, and what came back.
    async fn ask(
        router: &topcoat::router::Router,
        method: Method,
        path: &str,
        header: Option<(topcoat::router::HeaderName, &str)>,
    ) -> (StatusCode, topcoat::router::HeaderMap, Bytes) {
        let mut request = topcoat::router::request::Request::new(Body::empty());
        *request.method_mut() = method;
        *request.uri_mut() = path.parse().unwrap();
        if let Some((name, value)) = header {
            let value = HeaderValue::from_str(value).unwrap();
            request.headers_mut().insert(name, value);
        }
        let (parts, body) = router.handle(request).await.into_parts();
        let body = topcoat::router::to_bytes(body, usize::MAX).await.unwrap();
        (parts.status, parts.headers, body)
    }

    /// A picture one node put in the bucket is served by another, which
    /// holds no file of its own, with what a browser and a cache go by: the
    /// kind, the length, the date it was stored, and leave to keep it for
    /// good; a request that has it is told so, and a miss is kept by nobody.
    #[tokio::test]
    async fn a_node_serves_from_the_bucket_what_another_put_there() {
        use topcoat::router::{RouteFn, Router};

        let bucket = Arc::new(object_store::memory::InMemory::new());
        let url = "https://shop.example/media";
        let took_the_upload = Media::shared(bucket.clone(), url);
        let upload = rendered(&png(900, 600, [7, 7, 7, 255]));
        took_the_upload
            .keep("acme", "i1", upload.clone())
            .await
            .unwrap();

        let store = evento::Turso::in_memory_concurrent().await.unwrap();
        crate::db::migrate_store_read_models(&store).await.unwrap();
        let router = Router::builder()
            .route(RouteFn::new(Method::GET, MEDIA_ROUTE, media_route))
            .with(Arc::new(Media::shared(bucket, url)))
            .with(Db::from(store))
            .build();

        let path = "/media/acme/1200/i1.webp";
        let (status, headers, body) = ask(&router, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, upload.page);
        assert_eq!(headers[CONTENT_TYPE], "image/webp");
        assert_eq!(headers[CONTENT_LENGTH], upload.page.len().to_string());
        assert_eq!(headers[CACHE_CONTROL], IMMUTABLE);
        let stored_at = headers[LAST_MODIFIED].to_str().unwrap().to_owned();
        assert!(stored_at.parse::<HttpDate>().is_ok(), "{stored_at}");

        let (status, headers, body) = ask(&router, Method::HEAD, path, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.is_empty());
        assert_eq!(headers[CONTENT_LENGTH], upload.page.len().to_string());

        // Whoever has the file is told so, and may go on keeping it.
        for has_it in [
            (IF_MODIFIED_SINCE, stored_at.as_str()),
            (IF_NONE_MATCH, "*"),
        ] {
            let (status, headers, body) = ask(&router, Method::GET, path, Some(has_it)).await;
            assert_eq!(status, StatusCode::NOT_MODIFIED);
            assert!(body.is_empty());
            assert_eq!(headers[CACHE_CONTROL], IMMUTABLE);
            assert_eq!(headers[LAST_MODIFIED], stored_at.as_str());
        }
        let long_ago = (IF_MODIFIED_SINCE, "Thu, 01 Jan 2015 00:00:00 GMT");
        let (status, _, body) = ask(&router, Method::GET, path, Some(long_ago)).await;
        assert_eq!((status, body), (StatusCode::OK, upload.page.clone()));

        // A miss, and what is no picture's address, are kept by nobody.
        for miss in [
            "/media/acme/1200/i2.webp",
            "/media/acme/800/i1.webp",
            "/media/acme/1200/..%2Fi1.webp",
            "/media/acme",
        ] {
            let (status, headers, _) = ask(&router, Method::GET, miss, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{miss}");
            assert_eq!(headers[CACHE_CONTROL], NO_STORE, "{miss}");
        }
    }

    #[test]
    fn knows_a_picture_from_anything_else() {
        let png = Media::sniff(&png(3, 2, [0, 0, 255, 255])).expect("a PNG");
        assert_eq!(png.ext, "png");
        assert_eq!(png.mime, "image/png");
        assert_eq!((png.width, png.height), (Some(3), Some(2)));
        let gif = Media::sniff(GIF).expect("a GIF");
        assert_eq!(gif.ext, "gif");
        assert_eq!(gif.mime, "image/gif");

        assert!(Media::sniff(b"not a picture at all").is_none());
        assert!(Media::sniff(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").is_none());
        assert!(Media::sniff(&[]).is_none());
    }

    /// An upload becomes two WebP files, each within its side and never
    /// enlarged, and the record says what the upload and the files were.
    #[test]
    fn an_upload_is_rendered_in_two_sizes() {
        let wide = rendered(&png(3000, 1000, [200, 30, 30, 255]));
        assert_eq!((wide.picture.width, wide.picture.height), (3000, 1000));
        assert_eq!(
            (wide.picture.page.width, wide.picture.page.height),
            (1200, 400)
        );
        assert_eq!(
            (wide.picture.listing.width, wide.picture.listing.height),
            (400, 133)
        );
        for (rendition, file) in wide.picture.files() {
            let bytes = wide.bytes(rendition);
            assert_eq!(bytes.len() as u64, file.size);
            assert_eq!(sha256(bytes), file.sha256);
            assert!(is_rendition(bytes), "{rendition:?} is WebP");
            let decoded = image::load_from_memory(bytes).expect("decodes");
            assert_eq!(decoded.dimensions(), (file.width, file.height));
        }
        assert!(wide.picture.is_valid());

        let small = rendered(&png(50, 80, [0, 0, 0, 128]));
        assert_eq!(
            (small.picture.page.width, small.picture.page.height),
            (50, 80)
        );
        assert_eq!(
            (small.picture.listing.width, small.picture.listing.height),
            (50, 80),
            "never enlarged"
        );
        // Its transparency survives.
        let decoded = image::load_from_memory(&small.page).unwrap();
        assert!(decoded.color().has_alpha());
    }

    /// What is not a picture, or more picture than the shop takes, is
    /// refused with the word for it, before it is decoded.
    #[test]
    fn an_upload_that_is_not_a_picture_is_refused() {
        assert_eq!(render(b"not a picture"), Err(Refusal::NotAPicture));
        assert_eq!(render(&[]), Err(Refusal::NotAPicture));
        // A PNG header claiming 6000 × 6000 pixels, and nothing behind it.
        let mut huge = png(1, 1, [0; 4]);
        huge[16..20].copy_from_slice(&6000u32.to_be_bytes());
        huge[20..24].copy_from_slice(&6000u32.to_be_bytes());
        assert_eq!(render(&huge), Err(Refusal::TooManyPixels));
        // A header that lies about a size within the cap is found out.
        let mut lying = png(1, 1, [0; 4]);
        lying[16..20].copy_from_slice(&600u32.to_be_bytes());
        assert!(render(&lying).is_err());
        assert_eq!(Refusal::TooLarge.code(), "image_too_large");
        assert_eq!(Refusal::TooManyPixels.code(), "image_too_big");
    }

    #[test]
    fn builds_the_addresses_a_storefront_is_given() {
        let media = Media::in_memory("https://shop.example/media");
        assert_eq!(media.tenant_url("t-1"), "https://shop.example/media/t-1");
        assert_eq!(
            media.url("t-1", "img-1", Rendition::Listing),
            "https://shop.example/media/t-1/400/img-1.webp"
        );
        assert_eq!(
            media.url("t-1", "img-1", Rendition::Page),
            "https://shop.example/media/t-1/1200/img-1.webp"
        );
    }

    /// A media store on a disk, in a fresh directory, with these peers, and
    /// the directory.
    pub(crate) fn media_in(peers: Option<Peers>) -> (Media, PathBuf) {
        let dir = std::env::temp_dir().join(format!("timada-media-{}", ulid::Ulid::generate()));
        let media =
            Media::on_disk(&dir, "https://shop.example/media", peers.map(Arc::new)).unwrap();
        (media, dir)
    }

    /// A media store on a disk, in a fresh directory, with these peers.
    pub(crate) fn media(peers: Vec<String>, nodes: usize) -> Media {
        media_in(Some(Peers::for_test(peers, nodes))).0
    }

    /// A media store on a disk, in a fresh directory, copying to and
    /// fetching from `peers`.
    pub(crate) fn media_over(peers: Peers) -> Media {
        media_in(Some(peers)).0
    }

    /// A node alone, on a disk, in a fresh directory.
    pub(crate) fn alone() -> Media {
        media_in(None).0
    }

    /// The same files, as a node with nobody to ask.
    fn without_peers(media: Media) -> Media {
        Media {
            peers: None,
            ..media
        }
    }

    /// The names of every file a storage holds, in order.
    async fn names(files: &dyn ObjectStore) -> Vec<String> {
        let mut names: Vec<String> = files
            .list(None)
            .map_ok(|file| file.location.to_string())
            .try_collect()
            .await
            .unwrap();
        names.sort();
        names
    }

    #[tokio::test]
    async fn an_upload_is_kept_once_a_majority_of_the_cluster_has_it() {
        let upload = rendered(&png(900, 600, [10, 200, 10, 255]));
        let three = media(vec![peer(204, b"").await, down().await], 3);
        let picture = three.keep("t1", "i1", upload.clone()).await.expect("kept");
        assert_eq!(picture, upload.picture);
        for rendition in Rendition::ALL {
            let held = three.held("t1", rendition, "i1").await.unwrap();
            assert_eq!(held.len() as u64, picture.rendition(rendition).size);
        }

        // Short of a majority, nothing is kept here either.
        let short = media(vec![peer(401, b"").await, down().await], 3);
        assert!(short.keep("t1", "i1", upload.clone()).await.is_err());
        assert_eq!(names(short.files.as_ref()).await, [] as [&str; 0]);

        let single = alone();
        assert!(single.keep("t1", "i1", upload).await.is_ok());
    }

    /// On a disk the files are where they always were, under the names a
    /// bucket gives them, and nothing else is left beside them.
    #[tokio::test]
    async fn a_disk_holds_the_files_under_the_names_of_a_bucket() {
        let upload = rendered(&png(900, 600, [10, 200, 10, 255]));
        let (media, dir) = media_in(None);
        media.keep("t1", "i1", upload.clone()).await.unwrap();
        assert_eq!(
            std::fs::read(dir.join("t1/400/i1.webp")).unwrap(),
            upload.listing
        );
        assert_eq!(
            std::fs::read(dir.join("t1/1200/i1.webp")).unwrap(),
            upload.page
        );
        assert_eq!(
            names(media.files.as_ref()).await,
            ["t1/1200/i1.webp", "t1/400/i1.webp"]
        );
        for size in ["400", "1200"] {
            let entries = std::fs::read_dir(dir.join("t1").join(size)).unwrap();
            assert_eq!(entries.count(), 1, "nothing left of the write in {size}");
        }
        // A directory that is there already, with its files, is taken as it
        // is: what a copy of another node's brings.
        let again = Media::on_disk(&dir, "https://shop.example/media", None).unwrap();
        assert_eq!(
            again.held("t1", Rendition::Page, "i1").await,
            Some(upload.page)
        );
    }

    /// A deleted shop's files all go, and no other shop's.
    #[tokio::test]
    async fn every_file_of_a_tenant_is_removed_and_no_other() {
        let upload = rendered(&png(90, 60, [10, 200, 10, 255]));
        let (media, _dir) = media_in(None);
        media.keep("t1", "i1", upload.clone()).await.unwrap();
        media.keep("t1", "i2", upload.clone()).await.unwrap();
        media.keep("t2", "i1", upload.clone()).await.unwrap();
        // `t1` is the start of `t10`'s name, not its directory.
        media.keep("t10", "i1", upload.clone()).await.unwrap();

        assert_eq!(media.remove_all_of("t1").await.unwrap(), 4);
        assert_eq!(
            names(media.files.as_ref()).await,
            [
                "t10/1200/i1.webp",
                "t10/400/i1.webp",
                "t2/1200/i1.webp",
                "t2/400/i1.webp"
            ]
        );
        assert_eq!(media.remove_all_of("t1").await.unwrap(), 0);
        assert!(media.remove_all_of("../t2").await.is_err());
    }

    /// A bucket holds the one copy every node reads: kept, read and removed
    /// under the names a disk gives the files, with no peer asked for
    /// anything.
    #[tokio::test]
    async fn the_nodes_of_a_bucket_keep_read_and_remove_the_same_files() {
        let bucket = Arc::new(object_store::memory::InMemory::new());
        let url = "https://shop.example/media";
        let (one, other) = (
            Media::shared(bucket.clone(), url),
            Media::shared(bucket.clone(), url),
        );
        assert!(one.is_shared() && !alone().is_shared());
        let upload = rendered(&png(900, 600, [10, 200, 10, 255]));

        let picture = one.keep("t1", "i1", upload.clone()).await.unwrap();
        assert_eq!(
            names(bucket.as_ref()).await,
            ["t1/1200/i1.webp", "t1/400/i1.webp"]
        );
        for (rendition, file) in picture.files() {
            let held = other.held("t1", rendition, "i1").await.unwrap();
            assert_eq!(&held, upload.bytes(rendition));
            // Nobody is asked for what the bucket holds for all.
            let fetch = other.fetch_rendition("t1", "i1", rendition, file).await;
            assert_eq!(fetch.unwrap(), Fetch::Held);
        }

        // A picture whose write came back as an error stays: one node's
        // deletion would be every node's.
        other.discard("t1", "i1").await;
        assert_eq!(names(bucket.as_ref()).await.len(), 2);
        // Every node deletes the files nothing records: once is enough.
        other.remove_image("t1", "i1").await;
        one.remove_image("t1", "i1").await;
        assert_eq!(one.held("t1", Rendition::Page, "i1").await, None);
        assert_eq!(names(bucket.as_ref()).await, [] as [&str; 0]);

        // On a disk, the same picture goes at once.
        let disk = alone();
        disk.keep("t1", "i1", upload).await.unwrap();
        disk.discard("t1", "i1").await;
        assert_eq!(names(disk.files.as_ref()).await, [] as [&str; 0]);
    }

    /// A bucket that cannot be reached takes no upload: the error comes
    /// back within the time a request gets, and nothing is to be recorded.
    #[tokio::test]
    async fn a_bucket_out_of_reach_refuses_the_upload() {
        // An address nothing listens on.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let config = MediaConfig {
            dir: "unused".into(),
            bucket: Some(crate::config::BucketConfig {
                name: "pictures".into(),
                endpoint: Some(endpoint),
                region: "us-east-1".into(),
                access_key_id: "timada".into(),
                secret_access_key: "the key of the bucket".into(),
            }),
            public_url: "https://shop.example/media".into(),
            tenant_quota_bytes: 0,
            reconcile_check_secs: 86_400,
        };
        let media = Media::open(&config, None).unwrap();
        assert!(media.is_shared());
        assert!(!Path::new("unused").exists(), "media.dir is not used");
        let upload = rendered(&png(20, 20, [1, 2, 3, 255]));
        let started = std::time::Instant::now();
        let err = media.keep("t1", "i1", upload).await.unwrap_err();
        assert!(format!("{err:#}").contains("cannot write"), "{err:#}");
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
    }

    /// A node lacking a picture takes it from the first peer whose copy is
    /// the one recorded, rendition by rendition.
    #[tokio::test]
    async fn a_missing_picture_is_fetched_from_a_peer_that_has_it() {
        let upload = rendered(&png(900, 600, [10, 10, 200, 255]));
        let (listing, page) = (upload.listing.clone(), upload.page.clone());
        let has_it = answering(move |head, _| {
            let body = if head.contains("/400/") {
                listing.to_vec()
            } else {
                page.to_vec()
            };
            (200, body)
        })
        .await;
        let media = media(vec![down().await, peer(404, b"").await, has_it], 4);
        media
            .fetch("t1", "i1", &upload.picture)
            .await
            .expect("fetched");
        for (rendition, file) in upload.picture.files() {
            let stored = media.held("t1", rendition, "i1").await.unwrap();
            assert_eq!(&stored, upload.bytes(rendition));
            assert_eq!(stored.len() as u64, file.size);
        }
        // Held now: nothing is asked of the peers.
        without_peers(media)
            .fetch("t1", "i1", &upload.picture)
            .await
            .expect("already here");

        // A copy that is not what the catalog recorded is not kept: the
        // right size with other bytes, or another picture altogether.
        let other = rendered(&png(900, 600, [200, 10, 10, 255]));
        let wrong = super::tests::media(vec![peer(200, b"").await], 3);
        assert!(wrong.fetch("t1", "i2", &upload.picture).await.is_err());
        let swapped = {
            let page = other.page.clone();
            answering(move |_, _| (200, page.to_vec())).await
        };
        let swapped = super::tests::media(vec![swapped], 3);
        assert!(swapped.fetch("t1", "i2", &upload.picture).await.is_err());
        assert_eq!(names(swapped.files.as_ref()).await, [] as [&str; 0]);
    }

    #[tokio::test]
    async fn a_copy_needs_a_name_inside_the_directory() {
        let upload = rendered(&png(20, 20, [1, 2, 3, 255]));
        let webp = upload.listing.clone();
        let (media, dir) = media_in(Some(Peers::for_test(vec![], 3)));
        for (tenant, size, file) in [
            ("..", "400", "i1.webp"),
            ("t1", "..", "i1.webp"),
            ("t1", "400", "../i1.webp"),
            ("t1", "400", "i1.exe"),
            ("t1", "400", "i1.png"),
            ("t1", "800", "i1.webp"),
            ("t/1", "400", "i1.webp"),
        ] {
            assert!(
                !media
                    .accept(tenant, size, file, webp.clone())
                    .await
                    .unwrap(),
                "{tenant}/{size}/{file}"
            );
            assert_eq!(
                media.copy_of(tenant, size, file).await.unwrap(),
                None,
                "{tenant}/{size}/{file}"
            );
        }
        // The bytes must be a rendition: WebP, and no heavier than one gets.
        let not_webp = Bytes::from(png(2, 2, [0; 4]));
        assert!(
            !media
                .accept("t1", "400", "i1.webp", not_webp)
                .await
                .unwrap()
        );
        let heavy = Bytes::from(vec![0; MAX_RENDITION_BYTES as usize + 1]);
        assert!(!media.accept("t1", "400", "i1.webp", heavy).await.unwrap());
        assert!(
            media
                .accept("t1", "400", "i1.webp", webp.clone())
                .await
                .unwrap()
        );
        assert!(dir.join("t1/400/i1.webp").is_file());
        let copy = media.copy_of("t1", "400", "i1.webp").await.unwrap();
        assert_eq!(copy, Some(webp));
        media.remove_image("t1", "i1").await;
        assert!(!dir.join("t1/400/i1.webp").exists());
        assert_eq!(media.copy_of("t1", "400", "i1.webp").await.unwrap(), None);
    }

    /// The names come from events: none of them, whatever it says, gets a
    /// file written, read or deleted outside the tenant's directory.
    #[tokio::test]
    async fn a_name_from_the_store_cannot_leave_the_tenant_directory() {
        let upload = rendered(&png(20, 20, [1, 2, 3, 255]));
        let (media, dir) = media_in(Some(Peers::for_test(vec![peer(200, b"").await], 3)));
        let bad_names = [
            ("..", "i1"),
            ("t1", "../../etc/passwd"),
            ("t1", "i1/../../x"),
            ("t/1", "i1"),
            ("", "i1"),
            ("t1", ""),
            ("t1", "i1.webp"),
        ];
        for (tenant, image) in bad_names {
            assert!(
                media.path_of(tenant, Rendition::Page, image).is_err(),
                "{tenant}/{image}"
            );
            assert!(
                media
                    .store(tenant, Rendition::Page, image, upload.page.clone())
                    .await
                    .is_err(),
                "stored {tenant}/{image}"
            );
            assert!(
                media.read(tenant, Rendition::Page, image).await.is_err(),
                "read {tenant}/{image}"
            );
            assert!(
                media.fetch(tenant, image, &upload.picture).await.is_err(),
                "fetched {tenant}/{image}"
            );
        }
        assert_eq!(
            media
                .path_of("t1", Rendition::Listing, "i1")
                .unwrap()
                .to_string(),
            "t1/400/i1.webp"
        );

        // A file above the tenant's directory survives every way of asking
        // for its deletion.
        std::fs::create_dir_all(dir.join("t1/400")).unwrap();
        let above = dir.join("i1.webp");
        std::fs::write(&above, &upload.listing).unwrap();
        media.remove_image("t1", "..").await;
        media.remove_image("t1", "../i1").await;
        media.remove_image("..", "i1").await;
        assert!(above.is_file());
        // While a picture of ours goes.
        media
            .store("t1", Rendition::Listing, "i1", upload.listing.clone())
            .await
            .unwrap();
        assert!(dir.join("t1/400/i1.webp").is_file());
        media.remove_image("t1", "i1").await;
        assert!(!dir.join("t1/400/i1.webp").exists());
    }
}
