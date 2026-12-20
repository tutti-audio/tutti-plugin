use std::collections::BTreeSet;
use std::error::Error;
use std::io;
use std::mem::ManuallyDrop;

use tutti_plugin_db::{
    Contents, FailureKind, Format, IoKind, MalformedKind, Note, PluginFile, PluginRecord,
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

/// What macOS's `dlopen` says when the OS's policy refuses a library, a quarantined or unapproved bundle: "library
/// load disallowed by system policy". It is read from the loader's English text: no other OS has a reading, and a
/// refusal by Windows policy (`ERROR_ACCESS_DISABLED_BY_POLICY`) is an `Io` failure.
const SYSTEM_POLICY: &str = "system policy";

/// What a loader says of a library built for another architecture: glibc and musl ("wrong ELF class"), macOS
/// ("incompatible architecture (have 'x86_64', need 'arm64')") and Windows (the text of `ERROR_BAD_EXE_FORMAT`; the
/// code itself is read as well, as its text is the system language's).
const WRONG_ARCHITECTURE: [&str; 3] = [
    "wrong ELF class",
    "incompatible architecture",
    "not a valid Win32 application",
];

/// Windows' `ERROR_BAD_EXE_FORMAT`: the file is not a program or library of this architecture.
const ERROR_BAD_EXE_FORMAT: i32 = 193;

/// A plugin file described, and the module it was read from, still loaded.
///
/// The module stays loaded until [`unload`](Held::unload); a `Held` that is dropped leaves it loaded, so a caller
/// that ends its process without unloading ends it with the module in it. In a process that goes on, a leaked
/// VST 3 `Held` keeps its module's place in the binding's table, and a later `describe` of the same file shares that
/// module. A file that did not load holds nothing.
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
    /// This runs plugin code, which may block or crash. A VST 3 module's exit hook runs on the main thread, which
    /// `main` proves: dropped elsewhere, the binding parks the hook until its next main-thread call.
    pub fn unload(self, main: MainThreadMarker) {
        let _ = main;
        drop(ManuallyDrop::into_inner(self.module));
    }
}

/// Describes the plugin file `file`: loads its module, copies every string it holds and keeps the module loaded.
///
/// It is infallible: a file that cannot be described is a [`Finding::Failed`] in the result, with what the
/// binding said as its message. It creates no audio component instance, so it needs no host. A CLAP library may be
/// opened on any thread and ignores `main`; a VST 3 module is opened on the main thread.
///
/// A descriptor or class the binding cannot read is left out of the listing and recorded as a
/// [`Note::Skipped`], and the file's other plugins are listed; a VST 3 factory's classes that are not audio
/// effects are not plugins and are never recorded. An id listed twice fails the file, and so does a file with no
/// plugin to list. A format this build has no binding for fails it as incompatible. The path opened is the file's
/// [`load_path`](PluginFile::load_path).
///
/// The failures a load raises map to a [`FailureKind`] by what the binding's error is:
///
/// | the binding says | the file is |
/// |---|---|
/// | the entry or the module refused (`init`, `ModuleEntry` answered false) | `Refused` |
/// | the OS would not load it, and its text names the system's policy | `SystemRefused` |
/// | the loader says the library is built for another architecture | `Incompatible` |
/// | the loader or the file system failed | `Io` |
/// | no `clap_entry` or no plugin factory | `Malformed(NotAPlugin)` |
/// | a VST 3 library without the module hooks or `GetPluginFactory` | `Malformed(NotAPlugin)` |
/// | a descriptor, class or factory that breaks the format | `Malformed(Descriptor)`, as a skipped entry or the file's |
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
/// held.unload(main);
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
    wrong_architecture: bool,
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
            wrong_architecture: chain.iter().any(|link| {
                let text = link.to_string();
                WRONG_ARCHITECTURE.iter().any(|words| text.contains(words))
                    || (cfg!(windows)
                        && link
                            .downcast_ref::<io::Error>()
                            .and_then(io::Error::raw_os_error)
                            == Some(ERROR_BAD_EXE_FORMAT))
            }),
        }
    }

    /// The kind of a load the loader or the file system answered: the OS's refusal, a library this host cannot
    /// use, or an I/O error.
    fn load_failure(self) -> FailureKind {
        if self.system_refused {
            FailureKind::SystemRefused
        } else if self.wrong_architecture {
            FailureKind::Incompatible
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
    cut(text)
}

/// A failed finding: `kind`, with the text of `error` and its sources.
fn failed(kind: FailureKind, error: &(dyn Error + 'static)) -> Finding {
    Finding::Failed {
        kind,
        message: Some(text_of(error)),
    }
}

/// A failed finding with a message of our own, cut at 1 KiB.
fn failure(kind: FailureKind, message: &str) -> Finding {
    Finding::Failed {
        kind,
        message: Some(cut(message.to_owned())),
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
            message: cut(message),
        });
    }

    /// Leaves out the entry at `index`, which failed with `error`.
    fn skip_error(&mut self, index: usize, kind: FailureKind, error: &(dyn Error + 'static)) {
        self.skip(index, kind, text_of(error));
    }

    /// The finding of a file with these entries: a listing, unless it lists nothing or an id twice. A file that
    /// lists nothing fails as its first skipped entry did, or as empty when it had none.
    fn finish(self, factory_flags: u32) -> Finding {
        let Entries { plugins, skipped } = self;
        if plugins.is_empty() {
            return match skipped.into_iter().next() {
                Some(Note::Skipped { kind, message, .. }) => Finding::Failed {
                    kind,
                    message: Some(message),
                },
                _ => failure(
                    FailureKind::Malformed(MalformedKind::Empty),
                    "the file lists no plugin",
                ),
            };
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
        }
    }

    #[test]
    fn entries_that_list_nothing_fail_the_file_as_empty() {
        assert_eq!(
            Entries::default().finish(0),
            failure(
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

        let Finding::Failed { kind, message } = entries.finish(0) else {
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

        let Finding::Described(contents) = entries.finish(7) else {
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
            failure(FailureKind::Malformed(MalformedKind::Descriptor), "first")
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
        let Finding::Failed { message, .. } = failure(FailureKind::Refused, &"b".repeat(5000))
        else {
            panic!("a failure")
        };
        assert_eq!(message.unwrap().len(), MESSAGE_LIMIT);
    }

    #[test]
    fn a_library_of_another_architecture_is_incompatible_and_not_an_io_failure() {
        for words in [
            "libx.so: cannot open shared object file: wrong ELF class: ELFCLASS32",
            "dlopen(x, 0x0005): tried: 'x' (mach-o file, but is an incompatible architecture (have 'x86_64', need 'arm64e' or 'arm64'))",
            "%1 is not a valid Win32 application.",
        ] {
            let error = loader(words);
            assert_eq!(
                Cause::of(&error).load_failure(),
                FailureKind::Incompatible,
                "{words}"
            );
        }
        // A file that is not a library at all is not one for another architecture.
        let error = loader("x: file too short");
        assert_eq!(
            Cause::of(&error).load_failure(),
            FailureKind::Io(IoKind::Other)
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_code_for_a_bad_executable_format_is_incompatible_whatever_the_language() {
        let error = layer(
            "the library could not be loaded",
            Some(Box::new(io::Error::from_raw_os_error(ERROR_BAD_EXE_FORMAT))),
        );
        assert_eq!(Cause::of(&error).load_failure(), FailureKind::Incompatible);
    }

    #[test]
    fn the_systems_policy_outranks_the_architecture() {
        let error = loader("library load disallowed by system policy (incompatible architecture)");
        assert_eq!(Cause::of(&error).load_failure(), FailureKind::SystemRefused);
    }
}
