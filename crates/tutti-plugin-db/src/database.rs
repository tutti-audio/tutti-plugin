use std::collections::{BTreeMap, BTreeSet, btree_map};
use std::path::{Path, PathBuf};

#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Contents, FileRecord, InvalidKind, InvalidRecord, PluginId, PluginRecord, Status};

/// What [`Database::copies`] orders by: `(group, index, path)` of the row's `root`.
type Rank = (u8, u16, PathBuf);

/// The plugins that a scan found, with one record for each plugin file.
///
/// It works like a map from paths to [`FileRecord`]s. It only holds what the last scan found and never looks at the
/// files themselves, so a plugin in it may have been deleted since.
///
/// # Examples
///
/// ```
/// use tutti_plugin_db::Database;
///
/// let database = Database::new();
/// for found in database.plugins() {
///     println!("{} is in {}", found.plugin.name, found.file.file.path.display());
/// }
/// # assert!(database.is_empty());
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Database {
    rows: BTreeMap<PathBuf, FileRecord>,
    /// Each id of a `Listed` row, and the rows holding it in resolution order.
    index: BTreeMap<PluginId, BTreeSet<Rank>>,
}

/// A plugin, and the file it is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginInFile<'a> {
    /// The record of the file. Its path is `file.file.path`.
    pub file: &'a FileRecord,
    /// The plugin.
    pub plugin: &'a PluginRecord,
}

impl Database {
    /// Creates an empty database.
    pub fn new() -> Self {
        Database::default()
    }

    /// Stores a row, replacing the row of the same path whole, as `BTreeMap::insert` does. Returns the row it
    /// replaced. A plugin id the replaced row had and the new one lacks is in the returned row.
    ///
    /// The row's invariants are checked: its path is absolute, and a listing holds at least one plugin, every id of
    /// the file's format, none twice.
    ///
    /// # Errors
    ///
    /// An [`InvalidRecord`] naming the broken invariant and giving the row back; the database is unchanged.
    #[expect(
        clippy::result_large_err,
        reason = "the error gives the refused row back, as `SendError` gives its item"
    )]
    pub fn insert(&mut self, row: FileRecord) -> Result<Option<FileRecord>, InvalidRecord> {
        if let Err(kind) = validate(&row) {
            return Err(InvalidRecord::new(row, kind));
        }
        let replaced = self.remove(&row.file.path);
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

    /// Removes the record of a file and returns it, or `None` if there is none.
    ///
    /// The next scan then opens the file again.
    pub fn remove(&mut self, path: &Path) -> Option<FileRecord> {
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

    /// Returns the record of a file.
    ///
    /// `path` has to be the file's [`path`](crate::PluginFile::path) in the database: the full path without symbolic
    /// links, and on Windows without `\\?\` at the start.
    pub fn get(&self, path: &Path) -> Option<&FileRecord> {
        self.rows.get(path)
    }

    /// Returns how many files are in the database.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Returns whether the database is empty.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Returns all files, sorted by path, including those that could not be opened.
    pub fn files(
        &self,
    ) -> impl ExactSizeIterator<Item = &FileRecord> + DoubleEndedIterator + Clone {
        self.rows.values()
    }

    /// Returns all plugins, sorted by the path of their file.
    ///
    /// If a plugin is installed twice, it is in here twice. Use [`preferred`](Self::preferred) to pick one.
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

    /// Returns every installed copy of a plugin, the preferred one first.
    ///
    /// A copy in a folder your app added comes first, then those in the plugin format's folders, in the format's order:
    /// the user's own folder comes before those for the whole computer. Files that could not be opened are not
    /// included.
    pub fn copies(&self, id: &PluginId) -> impl ExactSizeIterator<Item = PluginInFile<'_>> + Clone {
        let ranks = self
            .index
            .get(id)
            .map(|ranks| ranks.iter())
            .unwrap_or_default();
        ranks.map(move |(_, _, path)| plugin_in_file(&self.rows[path], id))
    }

    /// Returns the copy of a plugin to load if it is installed more than once: the first of the
    /// [`copies`](Self::copies).
    ///
    /// Returns `None` if the plugin is not in the database.
    pub fn preferred(&self, id: &PluginId) -> Option<PluginInFile<'_>> {
        self.copies(id).next()
    }
}

impl<'a> IntoIterator for &'a Database {
    type Item = &'a FileRecord;
    type IntoIter = btree_map::Values<'a, PathBuf, FileRecord>;

    fn into_iter(self) -> Self::IntoIter {
        self.rows.values()
    }
}

/// Builds a database by [`insert`](Database::insert) of each row, so every row is checked as it checks it. A path that
/// appears twice is an [`InvalidKind::DuplicatePath`].
impl TryFrom<Vec<FileRecord>> for Database {
    type Error = InvalidRecord;

    fn try_from(rows: Vec<FileRecord>) -> Result<Self, InvalidRecord> {
        let mut db = Database::new();
        for row in rows {
            if db.rows.contains_key(&row.file.path) {
                return Err(InvalidRecord::new(row, InvalidKind::DuplicatePath));
            }
            db.insert(row)?;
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

/// Reads the rows and checks each as [`Database::insert`] does: a document that breaks an invariant is an error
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
