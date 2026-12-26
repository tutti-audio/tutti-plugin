use tutti_plugin_db::{
    ClassUid, Crash, FailureKind, Interruption, IoKind, MalformedKind, Note, PluginFile, PluginId,
    PluginRecord,
};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_vst3::{
    Category, ClassId, ClassInfo, Compatibility, Error, ErrorKind, FactoryInfo, Module,
};

use super::{Cause, Described, Entries, Library, failed, non_blank, open_failure, text_of};
use crate::DescribeError;
use tutti_plugin_db::Contents;

/// Opens the module, reads the audio classes of its factory and keeps the module loaded.
pub(super) fn describe(file: &PluginFile, main: MainThreadMarker) -> Described {
    let module = match Module::open(main, &file.load_path) {
        Ok(module) => module,
        Err(error) => return Described::without_library(open_failure_result(file, &error)),
    };
    let result = read(&module, main);
    Described::with_library(result, Library::Vst3(module))
}

fn read(module: &Module, main: MainThreadMarker) -> Result<Contents, DescribeError> {
    let factory = module.factory(main);
    let info = match factory.info() {
        Ok(info) => info,
        Err(error) => return described_error(&error),
    };
    let classes = match factory.class_infos() {
        Ok(classes) => classes,
        Err(error) => return described_error(&error),
    };
    let mut entries = Entries::default();
    for (index, class) in classes.enumerate() {
        let class = match class {
            Ok(class) => class,
            Err(error) => {
                entries.skip_error(index, kind_of(error.kind(), Cause::new(&error)), &error);
                continue;
            }
        };
        // Controllers and the other classes of a factory are not plugins: they are not listed, whatever they hold.
        if class.category != Category::AudioEffect {
            continue;
        }
        match record(&class, &info) {
            Some(plugin) => entries.plugins.push(plugin),
            None => entries.skip(
                index,
                FailureKind::Malformed(MalformedKind::Descriptor),
                format!("the class id {} is not a class id", class.id),
            ),
        }
    }
    let mut contents = entries.finish(info.flags.bits())?;
    // Stays in a result that `read_replaced` never got to finish.
    let kind = FailureKind::Interrupted(Interruption::Unknown);
    contents.notes.push(Note::ReplacesUnread {
        message: kind.to_string(),
        kind,
    });
    Ok(contents)
}

/// Fills in which plugins those of `contents` replace, or notes why it could not be read, in place
/// of the note that it was not. This may make an object of the plugin.
pub(super) fn read_replaced(contents: &mut Contents, module: &Module, main: MainThreadMarker) {
    contents
        .notes
        .retain(|note| !matches!(note, Note::ReplacesUnread { .. }));
    match module.compatibility(main) {
        Ok(entries) => add_replaced(&mut contents.plugins, &entries),
        Err(error) => contents.notes.push(Note::ReplacesUnread {
            kind: kind_of(error.kind(), Cause::new(&error)),
            message: text_of(&error),
        }),
    }
}

/// Gives each plugin the ids it replaces. An entry for a class that is none of `plugins` has
/// nothing to say of them.
fn add_replaced(plugins: &mut [PluginRecord], entries: &[Compatibility]) {
    for entry in entries {
        let new = class_uid(entry.new_id).map(PluginId::Vst3);
        let Some(plugin) = plugins.iter_mut().find(|p| Some(&p.id) == new.as_ref()) else {
            continue;
        };
        let old = entry.old_ids.iter().copied().filter_map(class_uid);
        plugin.replaces.extend(old.map(PluginId::Vst3));
    }
}

/// What a class says of its plugin, copied; the factory's address stands for the plugin's. `None`
/// for a class id the db refuses.
fn record(class: &ClassInfo, factory: &FactoryInfo) -> Option<PluginRecord> {
    Some(PluginRecord {
        id: PluginId::Vst3(class_uid(class.id)?),
        name: class.name.clone(),
        vendor: non_blank(class.vendor.clone()),
        version: non_blank(class.version.clone()),
        url: non_blank(factory.url.clone()),
        description: None,
        tags: class.sub_categories().map(str::to_owned).collect(),
        replaces: Vec::new(),
    })
}

/// The persisted id of a class: the 32 hexadecimal digits Steinberg prints, which the binding's
/// `Display` writes in the same order on every OS, whatever order the `TUID`'s bytes are in memory.
fn class_uid(id: ClassId) -> Option<ClassUid> {
    id.to_string().parse().ok()
}

/// The failed description of a failed open of `file`.
fn open_failure_result(file: &PluginFile, error: &Error) -> Result<Contents, DescribeError> {
    let kind = open_failure(file, kind_of(error.kind(), Cause::new(error)));
    failed(kind, error)
}

fn described_error(error: &Error) -> Result<Contents, DescribeError> {
    failed(kind_of(error.kind(), Cause::new(error)), error)
}

/// What the file is when the binding fails with `kind`.
fn kind_of(kind: ErrorKind, cause: Cause) -> FailureKind {
    match kind {
        ErrorKind::Refused => FailureKind::Refused,
        // No entry or exit hook, or no `GetPluginFactory`: not a VST 3 module.
        ErrorKind::Incompatible | ErrorKind::NotFound => {
            FailureKind::Malformed(MalformedKind::NotAPlugin)
        }
        ErrorKind::Malformed => FailureKind::Malformed(MalformedKind::Descriptor),
        ErrorKind::Io => cause.load_failure(),
        ErrorKind::Panicked => FailureKind::Crashed(Crash::Panic),
        // The other kinds are of a plugin instance or of a bad argument, which opening a module and reading its
        // factory do not raise.
        _ => FailureKind::Io(IoKind::Other),
    }
}

#[cfg(test)]
mod tests {
    use tutti_vst3::inline_uid;

    use super::*;

    fn cause(io: IoKind, system_refused: bool) -> Cause {
        Cause { io, system_refused }
    }

    /// The bytes of the `TUID` of `INLINE_UID(0xE831FF31, 0xF2D54301, 0x928EBBEE, 0x25697802)`
    /// where the bytes lie as they are printed (Linux and macOS), and where the first three fields
    /// are little-endian integers (Windows, `COM_COMPATIBLE`).
    const UNIX_ORDER: [u8; 16] = [
        0xE8, 0x31, 0xFF, 0x31, 0xF2, 0xD5, 0x43, 0x01, 0x92, 0x8E, 0xBB, 0xEE, 0x25, 0x69, 0x78,
        0x02,
    ];
    const WINDOWS_ORDER: [u8; 16] = [
        0x31, 0xFF, 0x31, 0xE8, 0xD5, 0xF2, 0x01, 0x43, 0x92, 0x8E, 0xBB, 0xEE, 0x25, 0x69, 0x78,
        0x02,
    ];

    #[test]
    fn a_class_id_has_one_persisted_text_whatever_order_the_os_keeps_its_bytes_in() {
        let printed = ClassUid::from(UNIX_ORDER);
        assert_eq!(printed.to_string(), "E831FF31F2D54301928EBBEE25697802");
        let (here, there) = if cfg!(windows) {
            (WINDOWS_ORDER, UNIX_ORDER)
        } else {
            (UNIX_ORDER, WINDOWS_ORDER)
        };

        let declared = class_uid(inline_uid(
            0xE831_FF31,
            0xF2D5_4301,
            0x928E_BBEE,
            0x2569_7802,
        ));
        let in_memory = class_uid(ClassId::from_bytes(here));

        assert_eq!(declared, Some(printed));
        assert_eq!(in_memory, Some(printed));
        // The other OS's bytes are another class here: the order is the OS's, and the text is not.
        assert_ne!(class_uid(ClassId::from_bytes(there)), Some(printed));
    }

    #[test]
    fn a_class_with_an_empty_name_is_listed_with_it_as_given() {
        use tutti_vst3::{FactoryFlags, InfoSource};

        let class = ClassInfo::new(
            inline_uid(0xE831_FF31, 0xF2D5_4301, 0x928E_BBEE, 0x2569_7802),
            "",
            InfoSource::ClassInfo,
        )
        .with_category(Category::AudioEffect)
        .with_sub_categories("Fx|Reverb")
        .with_vendor(" ")
        .with_version("2");
        let factory = FactoryInfo::new("Vendor", "", "mail", FactoryFlags::empty());

        let record = record(&class, &factory).unwrap();

        assert_eq!(record.name, "");
        assert_eq!(record.vendor, None);
        assert_eq!(record.version.as_deref(), Some("2"));
        assert_eq!(record.url, None);
        assert_eq!(record.tags, ["Fx", "Reverb"]);
    }

    #[test]
    fn each_kind_the_binding_raises_has_its_failure() {
        let plain = cause(IoKind::Other, false);
        for (kind, expected) in [
            (ErrorKind::Refused, FailureKind::Refused),
            (
                ErrorKind::Incompatible,
                FailureKind::Malformed(MalformedKind::NotAPlugin),
            ),
            (
                ErrorKind::NotFound,
                FailureKind::Malformed(MalformedKind::NotAPlugin),
            ),
            (
                ErrorKind::Malformed,
                FailureKind::Malformed(MalformedKind::Descriptor),
            ),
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
            kind_of(ErrorKind::Io, cause(IoKind::PermissionDenied, false)),
            FailureKind::Io(IoKind::PermissionDenied)
        );
    }

    #[test]
    fn a_kind_a_module_cannot_raise_is_an_unnamed_io_failure() {
        for kind in [
            ErrorKind::InvalidInput,
            ErrorKind::Busy,
            ErrorKind::WrongState,
        ] {
            assert_eq!(
                kind_of(kind, cause(IoKind::Other, false)),
                FailureKind::Io(IoKind::Other),
                "{kind}"
            );
        }
    }
}
