use std::collections::BTreeSet;
use std::error::Error;
use std::io;
use std::mem::ManuallyDrop;

use tutti_plugin_db::{
    Contents, FailureKind, Format, IoKind, MalformedKind, Note, PluginFile, PluginRecord,
};
use tutti_rt_main_thread::MainThreadMarker;

use super::Crawl;
use super::file::{io_kind, module_of};
use super::image::{Arch, Image, classify, read_header};
use crate::{DescribeError, Presets};

#[cfg(all(feature = "au", target_os = "macos"))]
mod au;
#[cfg(feature = "clap")]
mod clap;
#[cfg(feature = "vst3")]
mod vst3;

/// The most text of an error a description keeps.
const MESSAGE_LIMIT: usize = 1024;

/// What macOS's `dlopen` says when the OS's policy refuses a library, a quarantined or unapproved
/// bundle: "library load disallowed by system policy". It is read from the loader's English text:
/// no other OS has a reading, and a refusal by Windows policy (`ERROR_ACCESS_DISABLED_BY_POLICY`)
/// is an `Io` failure.
const SYSTEM_POLICY: &str = "system policy";

/// What a failed open of `file` is. `kind` is what the binding's error says; when the loader failed
/// (`Io`) or the OS refused the library, the module file itself says more than the loader's words
/// do: a file that is not an executable image is not a plugin, a library built for another
/// architecture is one this host cannot use, and an image for this architecture keeps `kind`. A
/// file that cannot be read keeps `kind` too.
fn open_failure(file: &PluginFile, kind: FailureKind) -> FailureKind {
    if !matches!(kind, FailureKind::Io(_) | FailureKind::SystemRefused) {
        return kind;
    }
    let header = module_of(file.format, &file.load_path)
        .ok()
        .and_then(|module| read_header(&module).ok());
    match header.map(|header| classify(&header, Arch::host())) {
        Some(Image::Unrecognized) => FailureKind::Malformed(MalformedKind::NotAPlugin),
        Some(Image::Foreign) => FailureKind::Incompatible,
        Some(Image::Native) | None => kind,
    }
}

/// A plugin file described, and the module it was read from, still loaded.
///
/// The module stays loaded until [`unload`](Described::unload); a `Described` that is dropped
/// leaves it loaded, so a caller that ends its process without unloading ends it with the module in
/// it. In a process that goes on, a leaked VST 3 `Described` keeps its module's place in the
/// binding's table, and a later `describe` of the same file shares that module. A file that did not
/// load holds nothing.
#[derive(Debug)]
pub(crate) struct Described<T = Contents> {
    result: Result<T, DescribeError>,
    library: ManuallyDrop<Option<Library>>,
}

/// A module of one of the formats.
#[derive(Debug)]
#[allow(
    dead_code,
    reason = "a module is kept to stay loaded and dropped to be unloaded"
)]
enum Library {
    #[cfg(feature = "clap")]
    Clap(tutti_clap::Entry),
    #[cfg(feature = "vst3")]
    Vst3(tutti_vst3::Module),
    #[cfg(all(feature = "au", target_os = "macos"))]
    Au(tutti_au::Plugin<tutti_au::Inactive>),
}

impl<T> Described<T> {
    fn with_library(result: Result<T, DescribeError>, library: Library) -> Described<T> {
        Described {
            result,
            library: ManuallyDrop::new(Some(library)),
        }
    }

    fn without_library(result: Result<T, DescribeError>) -> Described<T> {
        Described {
            result,
            library: ManuallyDrop::new(None),
        }
    }

    /// What the file holds, or how it failed to say.
    #[must_use]
    pub(crate) fn result(&self) -> &Result<T, DescribeError> {
        &self.result
    }

    /// Unloads the module: the format's exit hook runs (CLAP's `deinit`, VST 3's `ModuleExit`) and
    /// the library is let go of.
    ///
    /// This runs plugin code, which may block or crash. A VST 3 module's exit hook runs on the main
    /// thread, which `main` proves: dropped elsewhere, the binding parks the hook until its next
    /// main-thread call.
    pub(crate) fn unload(self, main: MainThreadMarker) {
        let _ = main;
        drop(ManuallyDrop::into_inner(self.library));
    }
}

impl Described {
    /// Reads which plugins the file's plugins replace into the result, where the format says so,
    /// and returns whether it does. Until then the result of a VST 3 file has a
    /// [`Note::ReplacesUnread`].
    ///
    /// This may run more plugin code than the listing did, which may block or crash, so the result
    /// is written before.
    pub(crate) fn read_replaced(&mut self, main: MainThreadMarker) -> bool {
        let _ = main;
        match (&*self.library, &mut self.result) {
            #[cfg(feature = "vst3")]
            (Some(Library::Vst3(module)), Ok(contents)) => {
                vst3::read_replaced(contents, module, main);
                true
            }
            _ => false,
        }
    }
}

/// Describes the plugin file `file`: loads its module, copies every string it holds and keeps the
/// module loaded.
///
/// It is infallible: a file that cannot be described is an `Err` in the result, with what the
/// binding said as its message. It creates no audio component instance, so it needs no host. A CLAP
/// library may be opened on any thread and ignores `main`; a VST 3 module is opened on the main
/// thread.
///
/// A descriptor or class the binding cannot read is left out of the listing and recorded as a
/// [`Note::Skipped`], and the file's other plugins are listed; a VST 3 factory's classes that are
/// not audio effects are not plugins and are never recorded. An id listed twice fails the file, and
/// so does a file with no plugin to list. A format this build has no binding for fails it as
/// incompatible. The path opened is the file's [`load_path`](PluginFile::load_path).
///
/// The failures a load raises map to a [`FailureKind`] by what the binding's error is:
///
/// | the binding says | the file is |
/// |---|---|
/// | the entry or the module refused (`init`, `ModuleEntry` answered false) | `Refused` |
/// | the OS would not load it, and its text names the system's policy | `SystemRefused` |
/// | the loader failed, and the module file is not an executable image (ELF, Mach-O or PE) | `Malformed(NotAPlugin)` |
/// | the loader failed, and the module file is an image for another architecture | `Incompatible` |
/// | the loader or the file system failed, on an image for this architecture | `Io` |
/// | no `clap_entry` or no plugin factory | `Malformed(NotAPlugin)` |
/// | a VST 3 library without the module hooks or `GetPluginFactory` | `Malformed(NotAPlugin)` |
/// | a descriptor, class or factory that breaks the format | `Malformed(Descriptor)`, as a skipped entry or the file's |
/// | a CLAP version this host cannot use | `Incompatible` |
/// | a panic in the binding's callbacks | `Crashed(Panic)` |
///
/// This loads plugin code and blocks as long as it takes. Nothing here guards against a crash or a
/// hang: the app runs it in a child process.
#[must_use]
pub(crate) fn describe(file: &PluginFile, main: MainThreadMarker) -> Described {
    match file.format {
        #[cfg(feature = "clap")]
        Format::Clap => clap::describe(file, main),
        #[cfg(feature = "vst3")]
        Format::Vst3 => vst3::describe(file, main),
        other => Described::without_library(Err(DescribeError {
            kind: FailureKind::Incompatible,
            message: Some(format!("this build has no {other} binding")),
        })),
    }
}

/// Asks the plugin `crawl` names for its presets: loads its module and keeps it loaded, as
/// [`describe`] does, with the same failures. An Audio Unit has no module here: the system makes
/// the unit, which is kept. VST 3 has no such question, and the format's module is not opened.
///
/// This runs plugin code and blocks as long as it takes, so the app runs it in a child process.
#[must_use]
pub(crate) fn list_presets(crawl: &Crawl, main: MainThreadMarker) -> Described<Presets> {
    match (&crawl.plugin, &crawl.file) {
        #[cfg(feature = "clap")]
        (tutti_plugin_db::PluginId::Clap(_), Some(file)) => clap::list_presets(file, crawl, main),
        #[cfg(all(feature = "au", target_os = "macos"))]
        (tutti_plugin_db::PluginId::Au(id), _) => au::list_presets(*id, crawl, main),
        (id, _) => {
            let _ = main;
            Described::without_library(Err(DescribeError {
                kind: FailureKind::Incompatible,
                message: Some(format!("this build cannot ask `{id}` for its presets")),
            }))
        }
    }
}

/// What a binding's error says besides its kind: the I/O error under it and whether the OS refused
/// the load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cause {
    io: IoKind,
    system_refused: bool,
}

impl Cause {
    /// Reads the chain of `error`'s sources.
    fn new(error: &(dyn Error + 'static)) -> Cause {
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

    /// The kind of a load the loader or the file system answered: the OS's refusal, or an I/O
    /// error.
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

/// The text of `error` and its sources, cut at 1 KiB.
fn text_of(error: &(dyn Error + 'static)) -> String {
    let text = chain(error)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ");
    truncate(text)
}

/// A failed description: `kind`, with the text of `error` and its sources.
fn failed<T>(kind: FailureKind, error: &(dyn Error + 'static)) -> Result<T, DescribeError> {
    Err(DescribeError {
        kind,
        message: Some(text_of(error)),
    })
}

/// A failed description with a message of our own, cut at 1 KiB.
fn failed_with_message<T>(kind: FailureKind, message: &str) -> Result<T, DescribeError> {
    Err(DescribeError {
        kind,
        message: Some(truncate(message.to_owned())),
    })
}

/// `text`, shortened to at most [`MESSAGE_LIMIT`] bytes at a character boundary.
fn truncate(mut text: String) -> String {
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

/// What the entries of a factory came to: the plugins it lists and the entries it leaves out.
#[derive(Default)]
struct Entries {
    plugins: Vec<PluginRecord>,
    skipped: Vec<Note>,
}

impl Entries {
    /// Leaves out the entry at `index` of the factory, for `kind`, with `message` as its reason.
    fn skip(&mut self, index: usize, kind: FailureKind, message: String) {
        self.skipped.push(Note::Skipped {
            index: u32::try_from(index).unwrap_or(u32::MAX),
            kind,
            message: truncate(message),
        });
    }

    /// Leaves out the entry at `index`, which failed with `error`.
    fn skip_error(&mut self, index: usize, kind: FailureKind, error: &(dyn Error + 'static)) {
        self.skip(index, kind, text_of(error));
    }

    /// The description of a file with these entries: a listing, unless it lists nothing or an id
    /// twice. A file that lists nothing fails as its first skipped entry did, or as empty when it
    /// had none.
    fn finish(self, factory_flags: u32) -> Result<Contents, DescribeError> {
        let Entries { plugins, skipped } = self;
        if plugins.is_empty() {
            return match skipped.into_iter().next() {
                Some(Note::Skipped { kind, message, .. }) => Err(DescribeError {
                    kind,
                    message: Some(message),
                }),
                _ => failed_with_message(
                    FailureKind::Malformed(MalformedKind::Empty),
                    "the file lists no plugin",
                ),
            };
        }
        let mut seen = BTreeSet::new();
        if let Some(twice) = plugins.iter().find(|plugin| !seen.insert(&plugin.id)) {
            return failed_with_message(
                FailureKind::Malformed(MalformedKind::DuplicateId),
                &format!("{} is listed twice", twice.id),
            );
        }
        Ok(Contents {
            plugins,
            factory_flags,
            notes: skipped,
        })
    }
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

        let cause = Cause::new(&error);

        assert!(cause.system_refused);
        assert_eq!(cause.load_failure(), FailureKind::SystemRefused);
    }

    #[test]
    fn a_loader_that_found_a_missing_dependency_is_an_io_error_and_not_the_systems() {
        let error = loader("libgone.so: cannot open shared object file");

        assert_eq!(
            Cause::new(&error).load_failure(),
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
            Cause::new(&error).load_failure(),
            FailureKind::Io(IoKind::NotFound)
        );
        let denied = layer(
            "x",
            Some(Box::new(io::Error::from(io::ErrorKind::PermissionDenied))),
        );
        assert_eq!(
            Cause::new(&denied).load_failure(),
            FailureKind::Io(IoKind::PermissionDenied)
        );
    }

    #[test]
    fn the_message_is_the_error_and_its_causes_cut_at_a_character_boundary() {
        let error = layer("outer", Some(Box::new(layer("inner", None))));
        let Err(DescribeError { message, .. }) = failed::<Contents>(FailureKind::Refused, &error)
        else {
            panic!("a failure")
        };
        assert_eq!(message.as_deref(), Some("outer: inner"));

        // 1023 bytes, then a two-byte character: the cut falls inside it and keeps the whole characters before.
        let long = layer(&format!("{}é", "a".repeat(1023)), None);
        let Err(DescribeError { message, .. }) = failed::<Contents>(FailureKind::Refused, &long)
        else {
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

    fn plugin(id: &str) -> PluginRecord {
        PluginRecord {
            id: tutti_plugin_db::PluginId::Clap(
                tutti_plugin_db::ClapId::new(id.to_owned()).unwrap(),
            ),
            name: id.to_owned(),
            vendor: None,
            version: None,
            url: None,
            description: None,
            tags: Vec::new(),
            replaces: Vec::new(),
        }
    }

    #[test]
    fn entries_that_list_nothing_fail_the_file_as_empty() {
        assert_eq!(
            Entries::default().finish(0),
            failed_with_message(
                FailureKind::Malformed(MalformedKind::Empty),
                "the file lists no plugin"
            )
        );
    }

    #[test]
    fn an_id_listed_twice_fails_the_file() {
        let entries = Entries {
            plugins: vec![plugin("a"), plugin("b"), plugin("a")],
            ..Entries::default()
        };

        let Err(DescribeError { kind, message }) = entries.finish(0) else {
            panic!("a failure")
        };

        assert_eq!(kind, FailureKind::Malformed(MalformedKind::DuplicateId));
        assert!(message.unwrap().contains("clap:a"));
    }

    #[test]
    fn a_skipped_entry_is_a_note_and_the_others_are_listed_in_order() {
        let mut entries = Entries::default();
        entries.plugins.push(plugin("a"));
        entries.skip(
            1,
            FailureKind::Malformed(MalformedKind::Descriptor),
            "bad".to_owned(),
        );
        entries.plugins.push(plugin("c"));

        let Ok(contents) = entries.finish(7) else {
            panic!("a listing")
        };

        assert_eq!(contents.plugins, [plugin("a"), plugin("c")]);
        assert_eq!(contents.factory_flags, 7);
        assert_eq!(
            contents.notes,
            [Note::Skipped {
                index: 1,
                kind: FailureKind::Malformed(MalformedKind::Descriptor),
                message: "bad".to_owned(),
            }]
        );
    }

    #[test]
    fn a_file_whose_every_entry_was_skipped_fails_as_its_first_did() {
        let mut entries = Entries::default();
        entries.skip(
            0,
            FailureKind::Malformed(MalformedKind::Descriptor),
            "first".to_owned(),
        );
        entries.skip(
            1,
            FailureKind::Crashed(tutti_plugin_db::Crash::Panic),
            "second".to_owned(),
        );

        assert_eq!(
            entries.finish(0),
            failed_with_message(FailureKind::Malformed(MalformedKind::Descriptor), "first")
        );
    }

    #[test]
    fn a_reason_is_cut_like_any_message() {
        let mut entries = Entries::default();
        entries.skip(0, FailureKind::Refused, "a".repeat(5000));
        let Some(Note::Skipped { message, .. }) = entries.skipped.first() else {
            panic!("a note")
        };
        assert_eq!(message.len(), MESSAGE_LIMIT);
        let Err(DescribeError { message, .. }) =
            failed_with_message::<Contents>(FailureKind::Refused, &"b".repeat(5000))
        else {
            panic!("a failure")
        };
        assert_eq!(message.unwrap().len(), MESSAGE_LIMIT);
    }
}
