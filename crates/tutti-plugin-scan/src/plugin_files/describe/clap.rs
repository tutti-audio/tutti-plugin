use tutti_clap::Descriptor;
use tutti_clap::Entry;
use tutti_clap::{Error, ErrorKind};
use tutti_plugin_db::{
    ClapId, Crash, FailureKind, MalformedKind, PluginFile, PluginId, PluginRecord,
};

use super::{
    Cause, Described, Entries, Library, failed, failed_with_message, non_blank, open_failure,
};
use crate::plugin_files::presets::{Crawl, Found, clap as presets};
use crate::{DescribeError, Presets};
use tutti_plugin_db::Contents;
use tutti_rt_main_thread::MainThreadMarker;

/// Opens the library, reads every descriptor of its plugin factory and keeps the library loaded.
pub(super) fn describe(file: &PluginFile, _: MainThreadMarker) -> Described {
    let entry = match Entry::open(&file.load_path) {
        Ok(entry) => entry,
        Err(error) => return Described::without_library(open_failure_result(file, &error)),
    };
    let result = read(&entry);
    Described::with_library(result, Library::Clap(entry))
}

/// Opens the library, crawls the presets its providers declare and keeps the library loaded.
pub(super) fn list_presets(
    file: &PluginFile,
    crawl: &Crawl,
    _: MainThreadMarker,
) -> Described<Presets> {
    let entry = match Entry::open(&file.load_path) {
        Ok(entry) => entry,
        Err(error) => return Described::without_library(open_failure_result(file, &error)),
    };
    let mut found = Found::new(crawl);
    presets::crawl(&entry, &mut found);
    Described::with_library(Ok(found.into_presets()), Library::Clap(entry))
}

fn read(entry: &Entry) -> Result<Contents, DescribeError> {
    let Some(factory) = entry.plugin_factory() else {
        return failed_with_message(
            FailureKind::Malformed(MalformedKind::NotAPlugin),
            "the library has no plugin factory",
        );
    };
    let mut entries = Entries::default();
    // The binding's walk continues after an error item, so a descriptor that fails is skipped and the rest are read.
    for (index, descriptor) in factory.descriptors().enumerate() {
        match descriptor {
            Ok(descriptor) => {
                let id = descriptor.id.clone();
                match record(descriptor) {
                    Some(plugin) => entries.plugins.push(plugin),
                    None => entries.skip(
                        index,
                        FailureKind::Malformed(MalformedKind::Descriptor),
                        format!("the id {id:?} is blank or holds a NUL"),
                    ),
                }
            }
            Err(error) => {
                entries.skip_error(index, kind_of(error.kind(), Cause::new(&error)), &error);
            }
        }
    }
    // CLAP has no factory flags.
    entries.finish(0)
}

/// What a descriptor says of its plugin, copied; `None` for an id the db refuses.
fn record(descriptor: Descriptor) -> Option<PluginRecord> {
    Some(PluginRecord {
        id: PluginId::Clap(ClapId::new(descriptor.id)?),
        name: descriptor.name,
        vendor: descriptor.vendor.and_then(non_blank),
        version: descriptor.version.and_then(non_blank),
        url: descriptor.url.and_then(non_blank),
        description: descriptor.description.and_then(non_blank),
        tags: descriptor.features,
        replaces: Vec::new(),
    })
}

/// The failed description of a failed open of `file`.
fn open_failure_result<T>(file: &PluginFile, error: &Error) -> Result<T, DescribeError> {
    let kind = open_failure(file, kind_of(error.kind(), Cause::new(error)));
    failed(kind, error)
}

/// What the file is when the binding fails with `kind`.
fn kind_of(kind: ErrorKind, cause: Cause) -> FailureKind {
    match kind {
        ErrorKind::Refused => FailureKind::Refused,
        ErrorKind::NotFound => FailureKind::Malformed(MalformedKind::NotAPlugin),
        ErrorKind::Malformed => FailureKind::Malformed(MalformedKind::Descriptor),
        ErrorKind::Incompatible => FailureKind::Incompatible,
        ErrorKind::Io => cause.load_failure(),
        ErrorKind::Panicked => FailureKind::Crashed(Crash::Panic),
        // The other kinds are of a plugin instance or of a bad argument, which opening a library and reading its
        // descriptors do not raise.
        _ => FailureKind::Io(tutti_plugin_db::IoKind::Other),
    }
}

#[cfg(test)]
mod tests {
    use tutti_plugin_db::IoKind;

    use super::*;

    fn cause(io: IoKind, system_refused: bool) -> Cause {
        Cause { io, system_refused }
    }

    #[test]
    fn each_kind_the_binding_raises_has_its_failure() {
        let plain = cause(IoKind::Other, false);
        for (kind, expected) in [
            (ErrorKind::Refused, FailureKind::Refused),
            (
                ErrorKind::NotFound,
                FailureKind::Malformed(MalformedKind::NotAPlugin),
            ),
            (
                ErrorKind::Malformed,
                FailureKind::Malformed(MalformedKind::Descriptor),
            ),
            (ErrorKind::Incompatible, FailureKind::Incompatible),
            (ErrorKind::Panicked, FailureKind::Crashed(Crash::Panic)),
            (ErrorKind::Io, FailureKind::Io(IoKind::Other)),
        ] {
            assert_eq!(kind_of(kind, plain), expected, "{kind}");
        }
    }

    #[test]
    fn a_load_the_os_refused_is_not_an_io_error_and_the_io_kind_is_kept() {
        assert_eq!(
            kind_of(ErrorKind::Io, cause(IoKind::Other, true)),
            FailureKind::SystemRefused
        );
        assert_eq!(
            kind_of(ErrorKind::Io, cause(IoKind::NotFound, false)),
            FailureKind::Io(IoKind::NotFound)
        );
        // Only a load the loader answered can be the system's.
        assert_eq!(
            kind_of(ErrorKind::Refused, cause(IoKind::Other, true)),
            FailureKind::Refused
        );
    }

    #[test]
    fn a_kind_a_library_cannot_raise_is_an_unnamed_io_failure() {
        for kind in [ErrorKind::InvalidInput, ErrorKind::Busy, ErrorKind::Gone] {
            assert_eq!(
                kind_of(kind, cause(IoKind::Other, false)),
                FailureKind::Io(IoKind::Other),
                "{kind}"
            );
        }
    }
}
