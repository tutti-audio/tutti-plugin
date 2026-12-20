use std::collections::BTreeSet;
use std::error::Error;
use std::io;
use std::mem::ManuallyDrop;

use tutti_plugin_db::{
    Contents, FailureKind, Format, IoKind, MalformedKind, PluginFile, PluginRecord,
};
use tutti_rt_main_thread::MainThreadMarker;

use crate::Finding;
use crate::file::io_kind;

#[cfg(feature = "clap")]
mod clap;
#[cfg(feature = "vst3")]
mod vst3;

/// The most text of an error a finding keeps.
const MESSAGE_LIMIT: usize = 1024;

/// What a loader says when the OS's policy refuses a library, as macOS's `dlopen` does for a quarantined or
/// unapproved bundle: "library load disallowed by system policy".
const SYSTEM_POLICY: &str = "system policy";

/// A plugin file described, and the module it was read from, still loaded.
///
/// The module stays loaded until [`unload`](Held::unload); a `Held` that is dropped leaves it loaded, so a caller
/// that ends its process without unloading ends it with the module in it, which is how a probe's child leaves a
/// result on disk and then unloads. A file that did not load holds nothing.
#[derive(Debug)]
pub struct Held {
    finding: Finding,
    module: ManuallyDrop<Option<Loaded>>,
}

/// A module of one of the formats.
#[derive(Debug)]
#[expect(
    dead_code,
    reason = "a module is held to stay loaded and dropped to be unloaded"
)]
enum Loaded {
    #[cfg(feature = "clap")]
    Clap(tutti_clap::entry::Entry),
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::module::Module),
}

impl Held {
    fn loaded(finding: Finding, module: Loaded) -> Held {
        Held {
            finding,
            module: ManuallyDrop::new(Some(module)),
        }
    }

    fn not_loaded(finding: Finding) -> Held {
        Held {
            finding,
            module: ManuallyDrop::new(None),
        }
    }

    /// What the file holds, or how it failed to say.
    #[must_use]
    pub fn finding(&self) -> &Finding {
        &self.finding
    }

    /// Unloads the module: the format's exit hook runs (CLAP's `deinit`, VST 3's `ModuleExit`) and the library is
    /// let go of.
    ///
    /// This runs plugin code, which may block or crash, and a VST 3 module's exit hook runs on the main thread:
    /// call it there.
    pub fn unload(self) {
        drop(ManuallyDrop::into_inner(self.module));
    }
}

/// Describes the plugin file `file`: loads its module, copies every string it holds and keeps the module loaded.
///
/// It is infallible: a file that cannot be described is a [`Finding::Failed`] in the result, with what the
/// binding said as its message. It creates no audio component instance, so it needs no host. A CLAP library may be
/// opened on any thread and ignores `main`; a VST 3 module is opened on the main thread.
///
/// What a file holds is a listing or a failure, never half of one: a descriptor the binding refuses, an id that is
/// listed twice and a file that lists nothing each fail the file. A format this build has no binding for fails it
/// as incompatible. The path opened is the file's [`load_path`](PluginFile::load_path).
///
/// The failures a load raises map to a [`FailureKind`] by what the binding's error is:
///
/// | the binding says | the file is |
/// |---|---|
/// | the entry or the module refused (`init`, `ModuleEntry` answered false) | `Refused` |
/// | the OS would not load it, and its text names the system's policy | `SystemRefused` |
/// | the loader or the file system failed | `Io` |
/// | no `clap_entry` or no plugin factory | `Malformed(NotAPlugin)` |
/// | a VST 3 library without the module hooks or `GetPluginFactory` | `Malformed(NotAPlugin)` |
/// | a descriptor, class or factory that breaks the format | `Malformed(Descriptor)` |
/// | a CLAP version this host cannot use | `Incompatible` |
/// | a panic in the binding's callbacks | `Crashed(Panic)` |
///
/// This loads plugin code and blocks as long as it takes. Nothing here guards against a crash or a hang: the app
/// runs it in a child process.
///
/// ```no_run
/// use tutti_plugin_db::Format;
/// use tutti_plugin_scan::{MainThreadMarker, describe, plugin_file_at};
///
/// let main = MainThreadMarker::new().expect("on the main thread");
/// let file = plugin_file_at("/usr/lib/clap/example.clap", Format::Clap)?;
/// let held = describe(&file, main);
/// println!("{:?}", held.finding());
/// held.unload();
/// # Ok::<(), tutti_plugin_scan::PluginFileError>(())
/// ```
#[cfg_attr(
    not(feature = "vst3"),
    expect(
        unused_variables,
        reason = "only a VST 3 module is opened on the main thread"
    )
)]
#[must_use]
pub fn describe(file: &PluginFile, main: MainThreadMarker) -> Held {
    match file.format {
        #[cfg(feature = "clap")]
        Format::Clap => clap::describe(file),
        #[cfg(feature = "vst3")]
        Format::Vst3 => vst3::describe(file, main),
        other => Held::not_loaded(Finding::Failed {
            kind: FailureKind::Incompatible,
            message: Some(format!("this build has no {other} binding")),
        }),
    }
}

/// What a binding's error says besides its kind: the I/O error under it and whether the OS refused the load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cause {
    io: IoKind,
    system_refused: bool,
}

impl Cause {
    /// Reads the chain of `error`'s sources.
    fn of(error: &(dyn Error + 'static)) -> Cause {
        let chain = chain(error);
        Cause {
            io: chain
                .iter()
                .find_map(|link| link.downcast_ref::<io::Error>())
                .map_or(IoKind::Other, |error| io_kind(error.kind())),
            system_refused: chain
                .iter()
                .any(|link| link.to_string().contains(SYSTEM_POLICY)),
        }
    }

    /// The kind of a load the loader or the file system answered: the OS's refusal, or an I/O error.
    fn load_failure(self) -> FailureKind {
        if self.system_refused {
            FailureKind::SystemRefused
        } else {
            FailureKind::Io(self.io)
        }
    }
}

/// `error` and its sources, outermost first.
fn chain<'a>(error: &'a (dyn Error + 'static)) -> Vec<&'a (dyn Error + 'static)> {
    std::iter::successors(Some(error), |&error| error.source()).collect()
}

/// A failed finding: `kind`, with the text of `error` and its sources, cut at 1 KiB.
fn failed(kind: FailureKind, error: &(dyn Error + 'static)) -> Finding {
    let text = chain(error)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ");
    Finding::Failed {
        kind,
        message: Some(cut(text)),
    }
}

/// A failed finding with a message of our own.
fn failure(kind: FailureKind, message: &str) -> Finding {
    Finding::Failed {
        kind,
        message: Some(message.to_owned()),
    }
}

/// `text`, shortened to at most [`MESSAGE_LIMIT`] bytes at a character boundary.
fn cut(mut text: String) -> String {
    if text.len() > MESSAGE_LIMIT {
        let end = (0..=MESSAGE_LIMIT)
            .rev()
            .find(|&end| text.is_char_boundary(end))
            .unwrap_or(0);
        text.truncate(end);
    }
    text
}

/// `text` unless it is empty or blank: a format's way of saying a field is not given.
fn non_blank(text: String) -> Option<String> {
    (!text.trim().is_empty()).then_some(text)
}

/// The finding of a file that lists `plugins`: a listing, unless it lists none or an id twice.
fn listing(plugins: Vec<PluginRecord>, factory_flags: u32) -> Finding {
    if plugins.is_empty() {
        return failure(
            FailureKind::Malformed(MalformedKind::Empty),
            "the file lists no plugin",
        );
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = plugins.iter().find(|plugin| !seen.insert(&plugin.id)) {
        return failure(
            FailureKind::Malformed(MalformedKind::DuplicateId),
            &format!("{} is listed twice", twice.id),
        );
    }
    Finding::Described(Contents {
        plugins,
        factory_flags,
        notes: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use std::fmt;

    use super::*;

    /// An error with a source, as the bindings' errors have.
    #[derive(Debug)]
    struct Layer(String, Option<Box<dyn Error + 'static>>);

    impl fmt::Display for Layer {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl Error for Layer {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            self.1.as_deref()
        }
    }

    fn layer(text: &str, source: Option<Box<dyn Error + 'static>>) -> Layer {
        Layer(text.to_owned(), source)
    }

    fn loader(text: &str) -> Layer {
        layer(
            "the library could not be loaded",
            Some(Box::new(layer(text, None))),
        )
    }

    #[test]
    fn the_loaders_words_about_the_systems_policy_are_a_refusal_of_the_system() {
        let error = loader("dlopen: library load disallowed by system policy");

        let cause = Cause::of(&error);

        assert!(cause.system_refused);
        assert_eq!(cause.load_failure(), FailureKind::SystemRefused);
    }

    #[test]
    fn a_loader_that_found_a_missing_dependency_is_an_io_error_and_not_the_systems() {
        let error = loader("libgone.so: cannot open shared object file");

        assert_eq!(
            Cause::of(&error).load_failure(),
            FailureKind::Io(IoKind::Other)
        );
    }

    #[test]
    fn the_io_error_under_a_binding_error_gives_the_io_kind() {
        let error = layer(
            "the library path cannot be resolved",
            Some(Box::new(io::Error::from(io::ErrorKind::NotFound))),
        );

        assert_eq!(
            Cause::of(&error).load_failure(),
            FailureKind::Io(IoKind::NotFound)
        );
        let denied = layer(
            "x",
            Some(Box::new(io::Error::from(io::ErrorKind::PermissionDenied))),
        );
        assert_eq!(
            Cause::of(&denied).load_failure(),
            FailureKind::Io(IoKind::PermissionDenied)
        );
    }

    #[test]
    fn the_message_is_the_error_and_its_causes_cut_at_a_character_boundary() {
        let error = layer("outer", Some(Box::new(layer("inner", None))));
        let Finding::Failed { message, .. } = failed(FailureKind::Refused, &error) else {
            panic!("a failure")
        };
        assert_eq!(message.as_deref(), Some("outer: inner"));

        // 1023 bytes, then a two-byte character: the cut falls inside it and keeps the whole characters before.
        let long = layer(&format!("{}é", "a".repeat(1023)), None);
        let Finding::Failed { message, .. } = failed(FailureKind::Refused, &long) else {
            panic!("a failure")
        };
        assert_eq!(message.unwrap(), "a".repeat(1023));
    }

    #[test]
    fn blank_text_is_not_given() {
        assert_eq!(non_blank(String::new()), None);
        assert_eq!(non_blank("  \t".to_owned()), None);
        assert_eq!(non_blank(" a ".to_owned()).as_deref(), Some(" a "));
    }
}
