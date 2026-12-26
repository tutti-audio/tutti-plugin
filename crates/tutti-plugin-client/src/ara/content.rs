//! The app's content access, read ahead of the calls the plugin may ask it in, and the typed
//! content of a plugin.

use std::panic::{AssertUnwindSafe, catch_unwind};

use tutti_ara::{
    AudioModificationId, AudioSourceId, BarSignature, Chord, ContentAccess, ContentTypeId,
    HostContentEvent, HostContentRequest, HostContentSubject, HostServices, KeySignature,
    ModificationTime, Note, PlaybackRegionId, PlaybackTime, TempoEntry, Tuning,
};

use tutti_plugin_wire::ara::{SongContent, TypeContent};

const TYPES: [ContentTypeId; 6] = [
    ContentTypeId::Notes,
    ContentTypeId::TempoEntries,
    ContentTypeId::BarSignatures,
    ContentTypeId::StaticTuning,
    ContentTypeId::KeySignatures,
    ContentTypeId::SheetChords,
];

/// Everything the app has of `subject`, when its services offer content, and how many of its calls
/// panicked.
pub(super) fn read(
    services: &HostServices,
    subject: HostContentSubject,
) -> (Option<SongContent>, u64) {
    let mut panicked = 0;
    let types = services.with_content(|access| {
        TYPES
            .into_iter()
            .map(|content| {
                let read = catch_unwind(AssertUnwindSafe(|| of_type(access, subject, content)));
                read.unwrap_or_else(|_| {
                    panicked += 1;
                    TypeContent {
                        content,
                        grade: None,
                        events: None,
                    }
                })
            })
            .collect()
    });
    (types.map(|types| SongContent { subject, types }), panicked)
}

fn of_type(
    access: &mut dyn ContentAccess,
    subject: HostContentSubject,
    content: ContentTypeId,
) -> TypeContent {
    let grade = access.grade(subject, content);
    let request = match subject {
        HostContentSubject::MusicalContext(id) => {
            Some(HostContentRequest::MusicalContext { id, range: None })
        }
        HostContentSubject::AudioSource(id) => {
            Some(HostContentRequest::AudioSource { id, range: None })
        }
        _ => None,
    };
    let reader = request.and_then(|request| access.reader(request, content));
    let events = reader.map(|mut reader| {
        (0..reader.len())
            .map(|index| reader.event(index).filter(HostContentEvent::is_valid))
            .collect()
    });
    TypeContent {
        content,
        grade,
        events,
    }
}

mod sealed {
    use tutti_ara::{ContentTypeId, HostContentEvent};

    use tutti_plugin_wire::ara::Object;

    pub trait Event: Sized {
        const TYPE: ContentTypeId;

        fn of(event: HostContentEvent) -> Option<Self>;
    }

    pub trait Target: Copy {
        fn object(self) -> Object;
    }
}

/// A kind of content that a plugin can find in audio: [`Note`], [`TempoEntry`], [`BarSignature`],
/// [`Tuning`], [`KeySignature`] or [`Chord`].
pub trait ContentEvent: sealed::Event + Send + 'static {}

/// Something a plugin can find content in: an audio source, a modification or a playback region.
pub trait ContentTarget: sealed::Target {
    /// The time a range of its content is in.
    type Domain;
}

macro_rules! events {
    ($($event:ident = $of:ident, $content:ident;)*) => {$(
        impl sealed::Event for $event {
            const TYPE: ContentTypeId = ContentTypeId::$content;

            fn of(event: HostContentEvent) -> Option<Self> {
                match event {
                    HostContentEvent::$of(event) => Some(event),
                    _ => None,
                }
            }
        }

        impl ContentEvent for $event {}
    )*};
}

events! {
    Note = Note, Notes;
    TempoEntry = Tempo, TempoEntries;
    BarSignature = Bar, BarSignatures;
    Tuning = Tuning, StaticTuning;
    KeySignature = Key, KeySignatures;
    Chord = Chord, SheetChords;
}

macro_rules! targets {
    ($($target:ident = $object:ident, $domain:ident;)*) => {$(
        impl sealed::Target for $target {
            fn object(self) -> tutti_plugin_wire::ara::Object {
                tutti_plugin_wire::ara::Object::$object(self)
            }
        }

        impl ContentTarget for $target {
            type Domain = $domain;
        }
    )*};
}

targets! {
    AudioSourceId = Source, ModificationTime;
    AudioModificationId = Modification, ModificationTime;
    PlaybackRegionId = Region, PlaybackTime;
}
