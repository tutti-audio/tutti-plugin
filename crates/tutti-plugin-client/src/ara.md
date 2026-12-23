# ARA

With the `ara` feature, the plugins of a server work with an ARA document: the song's model the app keeps in step with,
and renderers and views of it. The API is the in-process host's (`tutti-plugin-host`'s ARA calls and `tutti-ara`'s
document), with its names and its values; what differs is what a process boundary forces, and shows in the types.
The server is one built with its `ara` feature; one built without answers [`ErrorKind::Unsupported`]. The errors of ARA
calls are [`tutti_ara::Error`].

- [`Plugin::ara_factory`] answers the factory of a plugin's binary, [`AraFactory::initialize`] an [`Initialized`], and
  [`Initialized::create_controller`] a [`DocumentController`].
- [`DocumentController::edit`] opens a cycle. Its calls are each sent at once and wait for nothing;
  [`Edit::finish`] ends the cycle and answers the calls that failed, by their places in it. A guard that is dropped
  ends the cycle too, and its errors arrive in [`Notices::dropped_edits`].
- [`Plugin::bind_ara`] binds a plugin of the same server, **right after its load**, and
  [`Plugin::ara_playback_renderer`] gives the inactive plugin's renderer. The [`Bound`] value has the editor renderer
  and the editor view.

# What differs from in process

- **The app's content access is called in the app, ahead of the plugin.** Each call that creates or updates a musical
  context or an audio source, or says its content changed, reads all of that object's content, of every type, and sends
  it with the call. The plugin is answered from the last that was sent, so a change the app does not announce is not
  seen.
- **The app's audio access is not read by a server yet**: every reader the plugin asks for is refused.
- **What the plugin tells arrives later.** [`DocumentController::events`] and
  [`DocumentController::take_notices`] give what has arrived, and never wait; the wake of the host of the plugin the
  factory came from runs when something has.
- **A message has a limit** ([`wire::MAX_MESSAGE`](crate::wire::MAX_MESSAGE)): an archive longer than it is refused,
  by name, before anything is sent, and a store that would be longer is the error of its reply.

# Order

The calls of one server reach it in the order they are made. So a store sees every cycle finished before it, and a bind,
an added region and an activation happen in the order made, without waiting for one another. The teardown order of the
ARA header holds in the server whatever order the app drops things in: a document controller lives while a plugin is
bound to it, and an initialization while a controller of it lives. [`DocumentController::close`] and
[`Initialized::close`] say what still uses them.

# The whole flow

```no_run
use std::time::Duration;
use tutti_plugin_client::tutti_ara::{
    AssertMode, AudioAccess, AudioModificationId, AudioModificationProperties, AudioReader,
    AudioSourceId, AudioSourceProperties, ChannelArrangement, DocumentProperties, Generation,
    HostServices, MusicalContextId, MusicalContextProperties, PersistentId, PlaybackRegionId,
    PlaybackRegionProperties, ReadError, ReaderFormat, RegionSequenceId,
    RegionSequenceProperties, Roles, TimeRange,
};
use tutti_plugin_client::tutti_plugin_db::{ClapId, PluginId};
use tutti_plugin_client::tutti_units::{SampleRate, Samples, Seconds};
use tutti_plugin_client::{Host, Server, ServerOptions, default_server_path};

/// The app's samples.
struct Audio;

impl AudioAccess for Audio {
    fn open(&self, _: AudioSourceId, _: ReaderFormat) -> Result<Box<dyn AudioReader>, ReadError> {
        Err(ReadError::new("no samples"))
    }
}

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let limit = Duration::from_secs(10);
let server = Server::spawn(ServerOptions::new(default_server_path()?))?;
let id = PluginId::Clap(ClapId::new("com.example.plugin".to_owned()).unwrap());
let mut plugin = server
    .load("/usr/lib/clap/example.clap", &id, Host::new("my host", "1.0"))
    .recv_timeout(limit)?;

let Some(factory) = plugin.ara_factory().recv_timeout(limit)? else {
    return Ok(());
};
let initialized = factory
    .initialize(Generation::V2_3Final, AssertMode::Count)
    .recv_timeout(limit)?;
let services = HostServices::builder(Audio).with_model_updates().build();
let mut document = initialized
    .create_controller(services, &DocumentProperties::new().with_name("song"))
    .recv_timeout(limit)?;

let (context, sequence) = (MusicalContextId::new(1), RegionSequenceId::new(1));
let (source, modification) = (AudioSourceId::new(1), AudioModificationId::new(1));
let region = PlaybackRegionId::new(1);
let second = TimeRange::new(Seconds::new(0.0), Seconds::new(1.0));
let mut edit = document.edit();
edit.create_musical_context(context, &MusicalContextProperties::new());
edit.create_region_sequence(sequence, &RegionSequenceProperties::new(context));
edit.create_audio_source(
    source,
    &AudioSourceProperties::new(
        PersistentId::new("source").unwrap(),
        Samples::new(48_000),
        SampleRate::HZ_48000,
        2,
        ChannelArrangement::Undefined,
    ),
);
edit.create_audio_modification(
    modification,
    source,
    &AudioModificationProperties::new(PersistentId::new("modification").unwrap()),
);
edit.create_playback_region(
    region,
    modification,
    &PlaybackRegionProperties::new(
        sequence,
        TimeRange::new(Seconds::new(0.0), Seconds::new(1.0)),
        second,
    ),
);
let outcome = edit.finish().recv_timeout(limit)?;
assert!(outcome.is_ok(), "{:?}", outcome.errors);
document.enable_samples_access(source).recv_timeout(limit)?;

let renderer = Roles::PLAYBACK_RENDERER;
let mut bound = plugin
    .bind_ara(&document, renderer, renderer)
    .recv_timeout(limit)?;
plugin
    .ara_playback_renderer(&mut bound)?
    .add_region(region)
    .recv_timeout(limit)?;
// The plugin is now activated and processed as any other.

document.notify_model_updates();
for event in document.events() {
    println!("{event:?}");
}
let (info, archive) = document.store(None).recv_timeout(limit)?;

// Teardown: the plugin first, then the objects, the document and the initialization.
plugin.close().recv_timeout(limit)?;
drop(bound);
document.disable_samples_access(source).recv_timeout(limit)?;
let mut edit = document.edit();
edit.destroy_playback_region(region);
edit.destroy_audio_modification(modification);
edit.destroy_audio_source(source);
edit.destroy_region_sequence(sequence);
edit.destroy_musical_context(context);
edit.finish().recv_timeout(limit)?;
document.close().recv_timeout(limit)??;
assert!(initialized.close().recv_timeout(limit)?.is_ok(), "something uses it");
# let _ = (info, archive);
# Ok(())
# }
```
