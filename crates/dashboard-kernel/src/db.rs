//! The database file: the store and every read model, one Turso file.
//!
//! The store (`database.path`) holds every tenant's events, the snapshots,
//! the subscription cursors, the consensus journal and the read-model tables
//! of every context, and is opened for several writers at once
//! ([`open_store`]): the node applies events on the store's own connection,
//! the consensus journal writes on its own, and each read model is written by
//! its subscription through [`evento::Turso::transaction`]. Every write is a
//! transaction that runs alongside the others and is run again should two of
//! them change the same rows.
//!
//! Which read models the file holds is the host's to say ([`Schema`]): the
//! crate that puts the contexts together lists them, and this one knows none.

use std::path::Path;

use anyhow::{Context, Result};
use evento::Turso;
use evento::turso::TursoJournal;
use evento::turso::migrate::{MIGRATIONS_TABLE, Migrations};
pub use timada_core::db::{Connection, Db};

/// The store: the one database file, as the node and the read models in it
/// write it.
pub type Store = Turso;

/// Creates the store at `path` if needed, file and directory, and applies the
/// pending migrations of its schema (the events', the consensus journal's,
/// then the read models'): what the `migrate` command does, and nothing else
/// in a deployment. The file is opened for several writers at once; one
/// opened before that way stays so.
///
/// The system's temporary directory must exist and be writable first
/// ([`check_temp_dir`]): the database spills the larger statements through
/// it, and the first one that does would otherwise fail long after the open,
/// with an error that looks like a store problem (#338).
pub async fn migrate_store(path: &Path, schema: &Schema) -> Result<Store> {
    prepare_dir(path)?;
    check_temp_dir(&std::env::temp_dir())?;
    let store = Turso::open_concurrent(path)
        .await
        .with_context(|| format!("cannot open {}", path.display()))?;
    // The journal's tables too: the node builds its journal over the same
    // database later.
    TursoJournal::new(store.database().clone())
        .await
        .with_context(|| format!("cannot migrate the consensus journal in {}", path.display()))?;
    migrate_store_read_models(&store, schema)
        .await
        .with_context(|| format!("cannot migrate the read models in {}", path.display()))?;
    tracing::info!(path = %path.display(), "store ready");
    Ok(store)
}

/// Opens the store at `path` as [`migrate_store`] left it, and changes
/// nothing in its schema: a store that is not there, or one with migrations
/// still to apply, is refused, naming the `migrate` command. A server that
/// starts never alters the schema by itself, so when it changes is the
/// operator's to say, and a version started by mistake on a store leaves it
/// as it was.
///
/// The temporary directory is checked as in [`migrate_store`].
pub async fn open_store(path: &Path, schema: &Schema) -> Result<Store> {
    if !path.is_file() {
        anyhow::bail!(
            "there is no store at {}: run `timada-dashboard migrate` first",
            path.display()
        );
    }
    check_temp_dir(&std::env::temp_dir())?;
    let database = Turso::builder(
        path.to_str()
            .with_context(|| format!("{} is not valid UTF-8", path.display()))?,
    )
    .build()
    .await
    .with_context(|| format!("cannot open {}", path.display()))?;
    let conn = database
        .connect()
        .with_context(|| format!("cannot open {}", path.display()))?;
    let pending = pending_migrations(&conn, schema)
        .await
        .with_context(|| format!("cannot read the migrations of {}", path.display()))?;
    drop(conn);
    if !pending.is_empty() {
        anyhow::bail!(
            "the store at {} has migrations to apply ({}): run `timada-dashboard migrate` first",
            path.display(),
            pending.join(", ")
        );
    }
    let store = Turso::from_database(database)
        .await
        .with_context(|| format!("cannot open {}", path.display()))?;
    tracing::info!(path = %path.display(), "store ready");
    Ok(store)
}

/// Every list of migrations the store's schema is made of: the events', the
/// consensus journal's, the read models' and this node's own tables'.
fn store_migrations(schema: &Schema) -> impl Iterator<Item = &'static Migrations<'static>> {
    [
        &evento::turso::MIGRATIONS,
        &evento::turso::CLUSTER_MIGRATIONS,
    ]
    .into_iter()
    .chain(
        schema
            .read_models
            .iter()
            .map(|read_model| read_model.migrations),
    )
    .chain(schema.node_tables.iter().copied())
}

/// The lists with migrations the store has not recorded, each as "name: how
/// many". A list the store records more of than this version knows is a
/// store a newer version migrated, which this one must not run on.
async fn pending_migrations(conn: &Connection, schema: &Schema) -> Result<Vec<String>> {
    let mut pending = Vec::new();
    for migrations in store_migrations(schema) {
        let app = migrations.app();
        let applied = migrations
            .applied(conn)
            .await
            .with_context(|| format!("{app}: cannot read what was applied"))?
            .len();
        if applied > migrations.len() {
            anyhow::bail!(
                "{app}: the store records {applied} migrations and this version knows {}:                  it was migrated by a newer version",
                migrations.len()
            );
        }
        if applied < migrations.len() {
            pending.push(format!("{app}: {}", migrations.len() - applied));
        }
    }
    Ok(pending)
}

/// The files that make up the store at `path`: the file itself, its
/// write-ahead log and its commit log. They belong together: copied, moved
/// or deleted as one.
pub fn store_files(path: &Path) -> [std::path::PathBuf; 3] {
    [
        path.to_path_buf(),
        with_suffix(path, "-wal"),
        with_suffix(path, "-log"),
    ]
}

/// Deletes the store at `path`, with its logs and the lock file its
/// connections may have left; nothing when there is none.
pub fn remove_store(path: &Path) -> Result<()> {
    for file in store_files(path)
        .iter()
        .chain([with_suffix(path, "-shm")].iter())
    {
        match std::fs::remove_file(file) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("cannot remove {}", file.display()));
            }
        }
    }
    Ok(())
}

/// `path` with `suffix` appended to its file name.
pub fn with_suffix(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

/// Checks that `dir`, the system's temporary directory (`TMPDIR`, or `/tmp`
/// without it), exists and can be written to, by creating and removing a
/// file in it: the database spills its larger statements (sorts, upserts,
/// long `IN` lists) through files there and has no fallback. A shell whose
/// `TMPDIR` names a directory that is gone is the usual way to fail this.
pub fn check_temp_dir(dir: &Path) -> Result<()> {
    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => anyhow::bail!(
            "the temporary directory {} is not a directory; \
             set TMPDIR to an existing, writable directory",
            dir.display()
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => anyhow::bail!(
            "the temporary directory {} does not exist; \
             set TMPDIR to an existing, writable directory",
            dir.display()
        ),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "cannot read the temporary directory {}; \
                     set TMPDIR to an existing, writable directory",
                    dir.display()
                )
            });
        }
    }
    // A random name (a ULID), as two probes of one process can read the same
    // time: the cluster tests open many stores at once (#574).
    let probe = dir.join(format!(".timada-probe-{}", ulid::Ulid::generate()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .with_context(|| {
            format!(
                "cannot write to the temporary directory {}; \
                 set TMPDIR to a writable directory",
                dir.display()
            )
        })?;
    if let Err(err) = std::fs::remove_file(&probe) {
        tracing::warn!(probe = %probe.display(), %err, "cannot remove the temporary-directory probe");
    }
    Ok(())
}

/// Creates the directory `path` lives in.
pub fn prepare_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    Ok(())
}

/// A read model in the store's database, one crate each: its migrations,
/// the tables they create, and the subscriptions that fill them.
pub struct ReadModel {
    /// What the `rebuild` command calls it; `None` for tables that are
    /// emptied with a copy of the store but are not rebuilt alone (the
    /// sagas' own bookkeeping).
    pub name: Option<&'static str>,
    /// The cursor keys of the subscriptions that fill its tables, as the
    /// crates name them (a node with a work group prefixes them with it).
    pub subscriptions: &'static [&'static str],
    /// The cursor keys of the sagas that keep tables of their own among its
    /// tables: forgotten with the others when it is rebuilt, but no measure
    /// of how far behind it is, as a saga follows its work group alone.
    pub sagas: &'static [&'static str],
    /// What creates its tables.
    pub migrations: &'static Migrations<'static>,
    /// The tables its migrations create, every one of them.
    pub tables: &'static [&'static str],
}

/// What the store's database holds besides the events and the consensus
/// journal, as the host lists it.
pub struct Schema {
    /// The read models, in the order their migrations are applied.
    pub read_models: &'static [ReadModel],
    /// The tables that are this node's own in the store's database, no
    /// peer's and no read model's: a copy of the store from a peer leaves
    /// them alone.
    pub node_tables: &'static [&'static Migrations<'static>],
}

impl Schema {
    /// The read models the `rebuild` command knows, by name.
    pub fn read_models(&self) -> impl Iterator<Item = &'static ReadModel> {
        self.read_models
            .iter()
            .filter(|read_model| read_model.name.is_some())
    }

    /// The read model called `name`, if any.
    pub fn read_model(&self, name: &str) -> Option<&'static ReadModel> {
        self.read_models()
            .find(|read_model| read_model.name == Some(name))
    }
}

/// Applies the pending migrations of the read models in the store, and of
/// this node's own tables (what [`migrate_store`] does; for a store a test
/// built in memory).
pub async fn migrate_store_read_models(store: &Store, schema: &Schema) -> Result<()> {
    let mut conn = store.connect()?;
    let read_models = schema
        .read_models
        .iter()
        .map(|read_model| read_model.migrations);
    for migrations in read_models.chain(schema.node_tables.iter().copied()) {
        migrations
            .to_latest(&mut conn)
            .await
            .map_err(|(applied, err)| {
                anyhow::anyhow!(
                    "{}: migration failed after {applied} applied: {err}",
                    migrations.app()
                )
            })?;
    }
    Ok(())
}

/// Empties the read models in the store: they are derived data, which the
/// subscriptions fill again from the store once it is copied from a peer.
///
/// Each table is dropped and created again by its crate's migrations rather
/// than emptied row by row: the database keeps a version of every row a
/// transaction deletes until it checkpoints, so deleting a large read model
/// would write it once more to the log, while a drop is one schema change.
/// Nothing else may be using the tables: this runs before the subscriptions
/// start. The migrations' records are forgotten with the tables, so a
/// migration that filled a table (a totals row) fills it again.
pub async fn reset_store_read_models(store: &Store, schema: &Schema) -> Result<()> {
    let mut conn = store.connect()?;
    for read_model in schema.read_models {
        reset_read_model(&mut conn, read_model).await?;
    }
    Ok(())
}

/// Drops `read_model`'s tables and creates them again (see
/// [`reset_store_read_models`]).
async fn reset_read_model(conn: &mut Connection, read_model: &ReadModel) -> Result<()> {
    let app = read_model.migrations.app();
    for table in read_model.tables {
        conn.execute(&format!("DROP TABLE IF EXISTS {table}"), ())
            .await
            .with_context(|| format!("{app}: cannot drop {table}"))?;
    }
    conn.execute(
        &format!("DELETE FROM {MIGRATIONS_TABLE} WHERE app = ?1"),
        [app],
    )
    .await
    .with_context(|| format!("{app}: cannot forget the applied migrations"))?;
    read_model
        .migrations
        .to_latest(conn)
        .await
        .map_err(|(applied, err)| {
            anyhow::anyhow!("{app}: migration failed after {applied} applied: {err}")
        })?;
    Ok(())
}

/// Empties one read model and forgets the cursors of the subscriptions that
/// fill it, so their next run goes through the store from the start and
/// fills it again: what the `rebuild` command does with the server stopped,
/// after a change to the tables or a handler. The cursors go whatever
/// work group prefixed them (`{work_group}.{key}`).
pub async fn rebuild_read_model(store: &Store, read_model: &ReadModel) -> Result<()> {
    let mut conn = store.connect()?;
    reset_read_model(&mut conn, read_model).await?;
    let db = Db::from(store.clone());
    let keys: Vec<(String,)> = db.fetch_all("SELECT key FROM subscriber", ()).await?;
    for (key,) in keys {
        let fills = read_model
            .subscriptions
            .iter()
            .chain(read_model.sagas)
            .any(|own| key == *own || key.ends_with(&format!(".{own}")));
        if fills {
            db.execute("DELETE FROM subscriber WHERE key = ?1", [key.as_str()])
                .await
                .with_context(|| format!("cannot forget the cursor of {key}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the test's own temporary directory, which
    /// exists; the test removes it when it needs one that is gone.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("timada-db-tests-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn temp_dir_check_passes_on_a_writable_directory() {
        let dir = scratch("writable");
        check_temp_dir(&dir).unwrap();
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "the probe file is removed"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn temp_dir_check_names_a_missing_directory_and_tmpdir() {
        // What a stale `TMPDIR` (a dev shell whose directory was cleaned
        // up) hands `std::env::temp_dir()`: a path that is gone.
        let dir = scratch("missing");
        std::fs::remove_dir_all(&dir).unwrap();
        let err = check_temp_dir(&dir).unwrap_err().to_string();
        assert!(err.contains(&dir.display().to_string()), "{err}");
        assert!(err.contains("does not exist"), "{err}");
        assert!(err.contains("TMPDIR"), "{err}");
    }

    #[test]
    fn temp_dir_check_refuses_a_file() {
        let dir = scratch("file");
        let file = dir.join("not-a-directory");
        std::fs::write(&file, b"").unwrap();
        let err = check_temp_dir(&file).unwrap_err().to_string();
        assert!(err.contains("is not a directory"), "{err}");
        assert!(err.contains("TMPDIR"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Checks run at once in one process all pass and leave nothing behind:
    /// the cluster tests open many stores at once, and two probes that read
    /// the same time must not take the same name (#574).
    #[test]
    fn temp_dir_checks_pass_when_run_at_once() {
        let dir = scratch("at-once");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..2_000 {
                        check_temp_dir(&dir).unwrap();
                    }
                });
            }
        });
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "every probe file is removed"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
