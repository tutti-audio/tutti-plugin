//! The services a document's plugin is answered by: the song's content, from what the client last
//! sent of it, and the wake of its playback requests.

use std::collections::HashMap;
use std::sync::Arc;

use tutti_ara::{
    AudioSourceId, ContentAccess, ContentGrade, ContentTypeId, HostContentEvent,
    HostContentRequest, HostContentSource, HostContentSubject, HostServices, MusicalContextId,
    ServiceFacts,
};
use tutti_plugin_wire::ara::TypeContent;
use tutti_rt_lock::Mutex;

use super::samples;
use crate::audio::AudioSignals;

/// What the client last sent of each subject.
pub(super) type Songs = Arc<Mutex<HashMap<Subject, Vec<TypeContent>>>>;

/// A [`HostContentSubject`] as a key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Subject {
    Context(MusicalContextId),
    Source(AudioSourceId),
}

impl Subject {
    pub(super) fn of(subject: HostContentSubject) -> Option<Subject> {
        match subject {
            HostContentSubject::MusicalContext(id) => Some(Subject::Context(id)),
            HostContentSubject::AudioSource(id) => Some(Subject::Source(id)),
            _ => None,
        }
    }
}

/// The plugin's content access.
struct SongAccess(Songs);

impl ContentAccess for SongAccess {
    fn grade(
        &mut self,
        subject: HostContentSubject,
        content: ContentTypeId,
    ) -> Option<ContentGrade> {
        let songs = self.0.lock();
        let of = songs.get(&Subject::of(subject)?)?;
        of.iter().find(|of| of.content == content)?.grade
    }

    /// All of the events, whatever the range: the header allows more than was asked.
    fn reader(
        &mut self,
        request: HostContentRequest,
        content: ContentTypeId,
    ) -> Option<Box<dyn HostContentSource>> {
        let subject = match request {
            HostContentRequest::MusicalContext { id, .. } => Subject::Context(id),
            HostContentRequest::AudioSource { id, .. } => Subject::Source(id),
            _ => return None,
        };
        let songs = self.0.lock();
        let of = songs
            .get(&subject)?
            .iter()
            .find(|of| of.content == content)?;
        let events = of.events.clone()?;
        Some(Box::new(Events(events)))
    }
}

struct Events(Vec<Option<HostContentEvent>>);

impl HostContentSource for Events {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn event(&mut self, index: usize) -> Option<HostContentEvent> {
        self.0.get(index).cloned().flatten()
    }
}

/// The services of `facts`, each answered here.
pub(super) fn services_of(
    facts: ServiceFacts,
    audio: samples::AppAudio,
    songs: &Songs,
    news: &Arc<AudioSignals>,
) -> HostServices {
    let mut services = HostServices::builder(audio).with_max_regions(facts.max_regions());
    if facts.model_updates() {
        services = services.with_model_updates();
    }
    if facts.content_access() {
        services = services.with_content_access(SongAccess(Arc::clone(songs)));
    }
    if let Some(capacity) = facts.playback_requests() {
        let news = Arc::clone(news);
        services = services
            .with_playback_requests(capacity)
            .with_playback_notify(move || news.wake_main());
    }
    services.build()
}
