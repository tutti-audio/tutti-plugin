use std::collections::{BTreeMap, BTreeSet, btree_map};
use std::path::{Path, PathBuf};

#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Contents, FileRecord, InvalidKind, InvalidRecord, PluginId, PluginRecord, Status};

/// What [`Database::copies`] orders by: `(group, index, path)` of the row's `root`.
type Rank = (u8, u16, PathBuf);

/// The plugin database: one row per plugin file, keyed by the file's canonical path.
///
/// A plain value, as a font database is: `&mut` to write, `&self` to read, `Clone` for a snapshot, no globals and
/// no interior mutability. It holds data and decides nothing: which plugins to probe, whose fault a crash is and
/// how many retries a failure earns are a scanner's. It never touches the file system, so `preferred` does no I/O and
/// is a record of the last scan.
///
/// The one write is [`apply`](Database::apply) over a [`Change`]; everything that produces changes is a function
/// returning values.
///
/// ```
/// use tutti_plugin_db::{Change, Database, PluginId};
///
/// let mut db = Database::new();
/// # let changes: Vec<Change> = Vec::new();
/// for change in changes {
///     db.apply(change)?;
/// }
/// let id: PluginId = "clap:com.example.synth".parse()?;
/// assert!(db.preferred(&id).is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Database {
    rows: BTreeMap<PathBuf, FileRecord>,
    /// Each id of a `Listed` row, and the rows holding it in resolution order.
    index: BTreeMap<PluginId, BTreeSet<Rank>>,
}

/// A write to the database: a value an app folds with [`Database::apply`].
#[derive(Clone, Debug, PartialEq, Eq)]
// A change is built, folded once and dropped: a `Box` would only cost the callers their `Change::Put(row)` patterns.
#[expect(
    clippy::large_enum_variant,
    reason = "a change is folded once and dropped; boxing would cost every `Change::Put(row)`"
)]
pub enum Change {
    /// Store this row, replacing the row of the same path whole.
    Put(FileRecord),
    /// Remove the row of this path.
    Remove(PathBuf),
}

/// One plugin at one file. The file's path is `file.file.path`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginInFile<'a> {
    /// The file's row.
    pub file: &'a FileRecord,
    /// The plugin within it.
    pub plugin: &'a PluginRecord,
}

impl Database {
    /// An empty database.
    pub fn new() -> Self {
        Database::default()
    }

    /// The one write. Returns the row it replaced or removed, as `BTreeMap::insert` and `remove` do.
    ///
    /// `Put` checks the row's invariants: its path is absolute, and a listing holds at least one plugin, every id of
    /// the file's format, none twice. It replaces the row of the same path whole, with no merge. A plugin id the
    /// replaced row had and the new one lacks is in the returned row. `Remove` of an unknown path is `Ok(None)`.
    ///
    /// # Errors
    ///
    /// An [`InvalidRecord`] naming the broken invariant; the database is unchanged.
    pub fn apply(&mut self, change: Change) -> Result<Option<FileRecord>, InvalidRecord> {
        match change {
            Change::Put(row) => {
                if let Err(kind) = validate(&row) {
                    return Err(InvalidRecord {
                        path: row.file.path,
                        kind,
                    });
                }
                let replaced = self.remove_row(&row.file.path);
                for plugin in contents_of(&row)
                    .iter()
                    .flat_map(|contents| &contents.plugins)
                {
                    self.index
                        .entry(plugin.id.clone())
                        .or_default()
                        .insert(rank(&row));
                }
                self.rows.insert(row.file.path.clone(), row);
                Ok(replaced)
            }
            Change::Remove(path) => Ok(self.remove_row(&path)),
        }
    }

    /// The row of this path.
    pub fn get(&self, path: &Path) -> Option<&FileRecord> {
        self.rows.get(path)
    }

    /// The number of rows.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there is no row.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Every row, in path order.
    pub fn files(
        &self,
    ) -> impl ExactSizeIterator<Item = &FileRecord> + DoubleEndedIterator + Clone {
        self.rows.values()
    }

    /// Every plugin of every `Listed` row, in path order. Not an exact-size iterator.
    pub fn plugins(&self) -> impl Iterator<Item = PluginInFile<'_>> + Clone {
        self.rows.values().flat_map(|row| {
            contents_of(row).into_iter().flat_map(move |contents| {
                contents
                    .plugins
                    .iter()
                    .map(move |plugin| PluginInFile { file: row, plugin })
            })
        })
    }

    /// Every `Listed` copy of an id, in resolution order: the portal's rule, `(root.group, root.index, path)`,
    /// smaller first. A failed or suspected copy is not a copy. The shadowed copies are `copies(id).skip(1)`.
    pub fn copies(&self, id: &PluginId) -> impl ExactSizeIterator<Item = PluginInFile<'_>> + Clone {
        let ranks = self
            .index
            .get(id)
            .map(|ranks| ranks.iter())
            .unwrap_or_default();
        ranks.map(move |(_, _, path)| plugin_in_file(&self.rows[path], id))
    }

    /// The copy of an id that wins: `copies(id).next()`. `None` when no `Listed` row holds the id. It does no
    /// I/O and guesses no path or name.
    pub fn preferred(&self, id: &PluginId) -> Option<PluginInFile<'_>> {
        self.copies(id).next()
    }

    /// Removes the row of `path` and its index entries.
    fn remove_row(&mut self, path: &Path) -> Option<FileRecord> {
        let row = self.rows.remove(path)?;
        let rank = rank(&row);
        for plugin in contents_of(&row)
            .iter()
            .flat_map(|contents| &contents.plugins)
        {
            if let Some(ranks) = self.index.get_mut(&plugin.id) {
                ranks.remove(&rank);
                if ranks.is_empty() {
                    self.index.remove(&plugin.id);
                }
            }
        }
        Some(row)
    }
}

impl<'a> IntoIterator for &'a Database {
    type Item = &'a FileRecord;
    type IntoIter = btree_map::Values<'a, PathBuf, FileRecord>;

    fn into_iter(self) -> Self::IntoIter {
        self.rows.values()
    }
}

/// Builds a database by `Put` of each row, so every row is checked as [`Database::apply`] checks it. A path that
/// appears twice is an [`InvalidKind::DuplicatePath`].
impl TryFrom<Vec<FileRecord>> for Database {
    type Error = InvalidRecord;

    fn try_from(rows: Vec<FileRecord>) -> Result<Self, InvalidRecord> {
        let mut db = Database::new();
        for row in rows {
            if db.rows.contains_key(&row.file.path) {
                return Err(InvalidRecord {
                    path: row.file.path,
                    kind: InvalidKind::DuplicatePath,
                });
            }
            db.apply(Change::Put(row))?;
        }
        Ok(db)
    }
}

/// The rows, as a sequence in path order. Only the rows are written: the index is rebuilt on reading.
#[cfg(feature = "serde")]
impl Serialize for Database {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.files())
    }
}

/// Reads the rows and checks each as [`Database::apply`] does: a document that breaks an invariant is an error
/// carrying the [`InvalidRecord`]'s text, never a database that breaks it.
#[cfg(feature = "serde")]
impl<'de> Deserialize<'de> for Database {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rows = Vec::<FileRecord>::deserialize(deserializer)?;
        Database::try_from(rows).map_err(serde::de::Error::custom)
    }
}

fn validate(row: &FileRecord) -> Result<(), InvalidKind> {
    if !row.file.path.is_absolute() {
        return Err(InvalidKind::RelativePath);
    }
    if let Status::Listed(contents) = &row.status {
        if contents.plugins.is_empty() {
            return Err(InvalidKind::EmptyListing);
        }
        if contents
            .plugins
            .iter()
            .any(|plugin| plugin.id.format() != row.file.format)
        {
            return Err(InvalidKind::FormatMismatch);
        }
        let mut seen = BTreeSet::new();
        if !contents
            .plugins
            .iter()
            .all(|plugin| seen.insert(&plugin.id))
        {
            return Err(InvalidKind::DuplicateId);
        }
    }
    Ok(())
}

fn contents_of(row: &FileRecord) -> Option<&Contents> {
    match &row.status {
        Status::Listed(contents) => Some(contents),
        Status::Failed(_) | Status::Suspected(_) => None,
    }
}

fn rank(row: &FileRecord) -> Rank {
    (
        row.file.root.group,
        row.file.root.index,
        row.file.path.clone(),
    )
}

/// The plugin of `row` with this id. The index only names a row that holds the id, so a missing one is a bug.
fn plugin_in_file<'a>(row: &'a FileRecord, id: &PluginId) -> PluginInFile<'a> {
    let plugin = contents_of(row)
        .and_then(|contents| contents.plugins.iter().find(|plugin| &plugin.id == id))
        .expect("the index names only a Listed row that holds the id");
    PluginInFile { file: row, plugin }
}
