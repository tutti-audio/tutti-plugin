use std::fs::Metadata;
use std::io;
use std::path::Path;

use tutti_plugin_db::{FileStamp, Timestamp};

/// The stamp of the file at `path`, following a link to the file it names.
pub(crate) fn read(path: &Path) -> io::Result<FileStamp> {
    let metadata = std::fs::metadata(path)?;
    let (changed, identity) = changed_and_identity(&metadata);
    Ok(FileStamp {
        size: metadata.len(),
        modified: metadata.modified().ok().map(Timestamp::from),
        changed,
        identity,
    })
}

/// The inode change time and the inode number.
#[cfg(unix)]
fn changed_and_identity(metadata: &Metadata) -> (Option<Timestamp>, Option<u64>) {
    use std::os::unix::fs::MetadataExt;

    let changed = u32::try_from(metadata.ctime_nsec())
        .ok()
        .map(|nanos| Timestamp {
            secs: metadata.ctime(),
            nanos,
        });
    (changed, Some(metadata.ino()))
}

/// The creation time; the file's identity is not in stable std. A copy of a file made elsewhere, or
/// a rename over it, has a new creation time. A write in place keeps it (the modification time and
/// the size see that), and a file deleted and created again within seconds can inherit the old
/// creation time from NTFS's file name tunnelling, which no stamp std offers sees.
#[cfg(windows)]
fn changed_and_identity(metadata: &Metadata) -> (Option<Timestamp>, Option<u64>) {
    (metadata.created().ok().map(Timestamp::from), None)
}

#[cfg(not(any(unix, windows)))]
fn changed_and_identity(_metadata: &Metadata) -> (Option<Timestamp>, Option<u64>) {
    (None, None)
}
