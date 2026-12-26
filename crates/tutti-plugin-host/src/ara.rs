//! ARA on a loaded plugin: its factory, the bind and the playback renderer, each the call of
//! `tutti-ara`'s glue for the plugin's format.

pub(crate) use tutti_ara::thread_realtime_reads;
use tutti_ara::{DocumentController, Error, ExtensionInstance, Factory, PlaybackRenderer, Roles};
use tutti_rt_main_thread::MainThreadMarker;

use crate::Plugin;
use crate::format::{Loaded, each_format};

/// What a format's inactive plugin does for ARA: the calls of `tutti-ara`'s glue for that format.
pub(crate) trait AraPlugin {
    fn ara_factory(&self, main: MainThreadMarker) -> Result<Option<Factory>, Error>;

    fn bind_ara(
        &mut self,
        document: &DocumentController,
        known: Roles,
        assigned: Roles,
    ) -> Result<ExtensionInstance, Error>;

    fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error>;
}

impl Plugin {
    /// The plugin's own ARA factory, read from its library; `None` for a plugin without ARA.
    ///
    /// Not every Audio Unit with ARA has a factory here: see [`limits`](crate::limits).
    ///
    /// The factory keeps the library loaded and may outlive the plugin. Reading it leaves the
    /// plugin able to be [bound](Self::bind_ara).
    ///
    /// # Errors
    ///
    /// [`tutti_ara::ErrorKind::Malformed`] for a factory ARA's headers do not allow or a VST 3
    /// module whose classes cannot be read; [`Unsupported`](tutti_ara::ErrorKind::Unsupported) for
    /// a VST 3 ARA class that gives no factory object; [`Gone`](tutti_ara::ErrorKind::Gone) for an
    /// Audio Unit that has failed.
    ///
    /// See [`Self::bind_ara`] for an example.
    pub fn ara_factory(&self, main: MainThreadMarker) -> Result<Option<Factory>, Error> {
        each_format!(&self.loaded, Loaded(plugin) => AraPlugin::ara_factory(plugin, main))
    }

    /// Binds the plugin to an ARA document controller with the roles `assigned` among the `known`
    /// ones. A VST 3 plugin or an Audio Unit with ARA's deprecated bind alone gets every role,
    /// whatever is asked ([`ExtensionInstance::assigned`] says what it got).
    ///
    /// **Bind right after [`Plugin::load`]**, before the first [`ports`](Self::ports),
    /// [`activate`](Self::activate), [`restore`](Self::restore) or [`editor`](Self::editor): ARA's
    /// header allows a CLAP bind only before any processing related extension is used, and the
    /// binding refuses a plugin past that point.
    ///
    /// Reading the ports of a VST 3 plugin or an Audio
    /// Unit leaves it open, but an app that serves every format binds first.
    /// [`params`](Self::params), [`take_notices`](Self::take_notices) and
    /// [`run_loop`](Self::run_loop) may come before.
    ///
    /// A plugin is bound once in its life. A refusal made before the bind point is used (roles that
    /// do not fit, a controller of another format, a plugin without ARA or past the point) leaves
    /// the plugin as it was.
    ///
    /// A failure after it (a factory that is not the controller's, a null or
    /// malformed answer) leaves the plugin keeping a value that never bound: it cannot be bound
    /// again, so close it and load another.
    ///
    /// The [`ExtensionInstance`] goes on working over [`activate`](Self::activate) and
    /// [`Controller::deactivate`](crate::Controller::deactivate), and its editor renderer and
    /// editor view are usable while the plugin is active. The document controller cannot be closed
    /// while the plugin lives, so close the plugin first.
    ///
    /// An activation reads the plugin's latency. ARA has a host read it after the bind, which the
    /// order above gives, and after the first region is added to a playback renderer: add the
    /// regions before activating.
    ///
    /// The document, its edits, archives and audio access are [`tutti_ara`]'s, used directly.
    ///
    /// ```no_run
    /// use tutti_plugin_host::tutti_ara::{
    ///     self, AssertMode, AudioAccess, AudioModificationId, AudioModificationProperties, AudioSourceId,
    ///     AudioSourceProperties, DocumentProperties, Generation, HostServices,
    ///     MusicalContextId, MusicalContextProperties, PersistentId, PlaybackRegionId, PlaybackRegionProperties,
    ///     RegionSequenceId, RegionSequenceProperties, Roles, TimeRange,
    /// };
    /// use tutti_plugin_host::{Host, Ports, Setup};
    /// use tutti_plugin_host::tutti_buffers::ChannelCount;
    /// use tutti_plugin_host::tutti_units::{SampleRate, Samples, Seconds};
    /// use tutti_plugin_host::{MainThreadMarker, Plugin};
    ///
    /// fn open(
    ///     host: &Host,
    ///     main: MainThreadMarker,
    ///     audio: impl AudioAccess,
    ///     setup: impl FnOnce(&Ports) -> Setup,
    /// ) -> Result<(), Box<dyn std::error::Error>> {
    ///     let mut plugin = Plugin::load("example.clap", host, main).try_recv()?;
    ///     let Some(factory) = plugin.ara_factory(main)? else {
    ///         return Ok(()); // no ARA
    ///     };
    ///     let ara = factory.initialize(main, Generation::V2_3Final, AssertMode::Count)?;
    ///     let mut document = ara
    ///         .create_controller(
    ///             main,
    ///             HostServices::builder(audio).build(),
    ///             &DocumentProperties::new().with_name("song"),
    ///         )
    ///         .map_err(tutti_ara::Error::from)?;
    ///     // Before anything else is asked of the plugin.
    ///     let mut bound = plugin.bind_ara(&document, Roles::PLAYBACK_RENDERER, Roles::PLAYBACK_RENDERER)?;
    ///
    ///     let (context, sequence) = (MusicalContextId::new(1), RegionSequenceId::new(1));
    ///     let (source, modification) = (AudioSourceId::new(1), AudioModificationId::new(1));
    ///     let region = PlaybackRegionId::new(1);
    ///     let in_the_audio = TimeRange::new(Seconds::new(0.0), Seconds::new(1.0));
    ///     let in_the_song = TimeRange::new(Seconds::new(0.0), Seconds::new(1.0));
    ///     let mut edit = document.edit()?;
    ///     edit.create_musical_context(context, &MusicalContextProperties::new())?;
    ///     edit.create_region_sequence(sequence, &RegionSequenceProperties::new(context))?;
    ///     edit.create_audio_source(
    ///         source,
    ///         &AudioSourceProperties::new(
    ///             PersistentId::new("take 1").ok_or("no id")?,
    ///             Samples::new(48_000),
    ///             SampleRate::HZ_48000,
    ///             ChannelCount::STEREO,
    ///         ),
    ///     )?;
    ///     edit.create_audio_modification(
    ///         modification,
    ///         source,
    ///         &AudioModificationProperties::new(PersistentId::new("take 1, edited").ok_or("no id")?),
    ///     )?;
    ///     let properties = PlaybackRegionProperties::new(sequence, in_the_audio, in_the_song);
    ///     edit.create_playback_region(region, modification, &properties)?;
    ///     edit.finish();
    ///
    ///     plugin.ara_playback_renderer(&mut bound)?.add_region(region)?;
    ///     // The ports are read after the bind.
    ///     let setup = setup(&plugin.ports()?);
    ///     let (controller, processor) = plugin.activate::<f32>(setup)?;
    ///     // Blocks run; `bound` stays with the app.
    ///     # let _ = (controller, processor);
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// [`tutti_ara::ErrorKind::InvalidInput`] when `assigned` is not inside `known`, the controller
    /// is of another format or the plugin is past its bind point or bound already;
    /// [`Unsupported`](tutti_ara::ErrorKind::Unsupported) for a plugin without ARA;
    /// [`Malformed`](tutti_ara::ErrorKind::Malformed) or [`Refused`](tutti_ara::ErrorKind::Refused)
    /// for a plugin that breaks ARA's rules or answers no.
    pub fn bind_ara(
        &mut self,
        document: &DocumentController,
        known: Roles,
        assigned: Roles,
    ) -> Result<ExtensionInstance, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => AraPlugin::bind_ara(plugin, document, known, assigned)
        )
    }

    /// The playback renderer of `bound`: which playback regions the plugin renders.
    ///
    /// ARA has the regions change only while the plugin is inactive. The view borrows the plugin,
    /// so it cannot be activated while the view lives.
    ///
    /// # Errors
    ///
    /// [`tutti_ara::ErrorKind::InvalidInput`] when `bound` was made for another plugin (one of
    /// another format among them) or without [`Roles::PLAYBACK_RENDERER`].
    pub fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error> {
        each_format!(&mut self.loaded, Loaded(plugin) => AraPlugin::ara_playback_renderer(plugin, bound))
    }
}
