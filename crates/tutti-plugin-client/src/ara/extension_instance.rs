use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use tutti_ara::{Error, ErrorKind, PlaybackRegionId, RegionSequenceId, Roles, ViewSelection};
use tutti_plugin_types::InstanceId;

use super::factory::{Lifetime, dropped};
use super::{DocumentController, NUMBER, RANGE, another, done, request, request_with, tell};
use crate::connection::Connection;
use crate::{Plugin, Reply};
use tutti_plugin_wire::ara::{Answer, Ask, Renderer};

impl Plugin {
    /// Connects the plugin to a document, so that it plays the document's audio.
    ///
    /// Do this **right after loading the plugin**, before you read its ports, activate it, restore
    /// a state or open its editor. It can be done only once for each plugin.
    ///
    /// A plugin is bound once in its life. `known` lists the roles you know of, and `assigned` the
    /// ones of those that this plugin is to play. The [`ExtensionInstance`] goes on working when
    /// you activate and deactivate the plugin. The document cannot be closed while the plugin
    /// lives, so close the plugin first. An activation reads the plugin's latency, so add its
    /// playback regions before you activate it.
    ///
    /// If the call fails, the plugin may no longer be able to be bound: close it and load it again.
    ///
    /// # Errors
    ///
    /// - [`InvalidInput`](ErrorKind::InvalidInput): the document is in another server or of another
    ///   format, `assigned` is not inside `known`, or the plugin is bound already or was used
    ///   before the bind.
    /// - [`Unsupported`](ErrorKind::Unsupported): the plugin has no ARA.
    /// - [`Malformed`](ErrorKind::Malformed) or [`Refused`](ErrorKind::Refused): the plugin breaks
    ///   ARA's rules or says no.
    pub fn bind_ara(
        &mut self,
        document: &DocumentController,
        known: Roles,
        assigned: Roles,
    ) -> Reply<ExtensionInstance, Error> {
        const CALL: &str = "bind a plug-in instance";
        let connection = self.connection();
        if !Arc::ptr_eq(connection, &document.connection) {
            let error = Error::new(
                ErrorKind::InvalidInput,
                format!("{CALL}: the plugin and the document are of two servers"),
            );
            return Reply::failed(error, Arc::clone(connection));
        }
        let plugin = self.id();
        let link = Arc::downgrade(connection);
        let lifetime = Arc::clone(&document.lifetime);
        let ask = Ask::Bind {
            document: document.id,
            known,
            assigned,
        };
        request_with(connection, plugin, CALL, NUMBER, ask, move |answer| {
            let Answer::Bound { assigned } = answer? else {
                return Err(another(CALL));
            };
            let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
            Ok(ExtensionInstance {
                connection,
                plugin,
                assigned,
                _document: lifetime,
            })
        })
    }

    /// Returns the part of the plugin that decides which playback regions it plays.
    ///
    /// You can use it only while the plugin is not active.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](ErrorKind::InvalidInput) if `bound` belongs to another plugin, or was made
    /// without [`Roles::PLAYBACK_RENDERER`].
    pub fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error> {
        const CALL: &str = "make a playback renderer view";
        let refused = |what| Error::new(ErrorKind::InvalidInput, format!("{CALL}: {what}"));
        if bound.plugin != self.id() {
            return Err(refused("the plug-in is not the instance this was bound to"));
        }
        if !bound.assigned.contains(Roles::PLAYBACK_RENDERER) {
            return Err(refused(
                "the playback renderer role was not assigned to this instance",
            ));
        }
        Ok(PlaybackRenderer {
            bound,
            _plugin: PhantomData,
        })
    }
}

/// A plugin that is connected to a document.
///
/// It stays connected when the plugin is activated or deactivated. After the plugin was closed, its
/// calls fail with [`Gone`](ErrorKind::Gone).
pub struct ExtensionInstance {
    connection: Arc<Connection>,
    plugin: InstanceId,
    assigned: Roles,
    /// The plugin keeps the document's controller alive, and so its head and tail times.
    _document: Arc<Lifetime>,
}

impl ExtensionInstance {
    /// Returns the roles the plugin was given.
    #[must_use]
    pub fn assigned(&self) -> Roles {
        self.assigned
    }

    /// Returns the part that decides what the plugin plays for its editor, or `None` if the plugin
    /// does not have that role. You can use it while the plugin is active.
    pub fn editor_renderer(&mut self) -> Option<EditorRenderer<'_>> {
        self.assigned
            .contains(Roles::EDITOR_RENDERER)
            .then_some(EditorRenderer { bound: self })
    }

    /// Returns the part that tells the plugin what is selected in your app, or `None` if the plugin
    /// does not have that role.
    pub fn editor_view(&mut self) -> Option<EditorView<'_>> {
        self.assigned
            .contains(Roles::EDITOR_VIEW)
            .then_some(EditorView { bound: self })
    }

    fn request(&self, call: &'static str, ask: Ask<'_>) -> Reply<(), Error> {
        request(&self.connection, self.plugin, call, ask, done)
    }
}

impl Drop for ExtensionInstance {
    fn drop(&mut self) {
        // A server that has ended has nothing to release.
        let _ = tell(
            &self.connection,
            self.plugin,
            "release",
            NUMBER,
            Ask::Unbind,
        );
    }
}

impl fmt::Debug for ExtensionInstance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionInstance")
            .field("assigned", &self.assigned)
            .finish_non_exhaustive()
    }
}

/// Decides which playback regions a plugin plays.
///
/// # Examples
///
/// Move a region from one plugin's track to another's:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::Plugin;
/// use tutti_plugin_client::ara::ExtensionInstance;
/// use tutti_plugin_client::tutti_ara::PlaybackRegionId;
///
/// fn move_region(
///     from: (&mut Plugin, &mut ExtensionInstance),
///     to: (&mut Plugin, &mut ExtensionInstance),
///     region: PlaybackRegionId,
/// ) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     from.0.ara_playback_renderer(from.1)?.remove_region(region).recv_timeout(timeout)?;
///     to.0.ara_playback_renderer(to.1)?.add_region(region).recv_timeout(timeout)?;
///     Ok(())
/// }
/// ```
pub struct PlaybackRenderer<'a> {
    bound: &'a mut ExtensionInstance,
    _plugin: PhantomData<&'a mut Plugin>,
}

impl PlaybackRenderer<'_> {
    /// Makes the plugin play a region (`addPlaybackRegion`).
    ///
    /// See the [module's example](crate::ara#examples).
    pub fn add_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::Playback(Renderer {
            add: true,
            region: id,
        });
        self.bound
            .request("add a playback region to a playback renderer", ask)
    }

    /// Makes the plugin stop playing a region (`removePlaybackRegion`).
    ///
    /// See [`PlaybackRenderer`]'s [example](PlaybackRenderer#examples).
    pub fn remove_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::Playback(Renderer {
            add: false,
            region: id,
        });
        self.bound
            .request("remove a playback region from a playback renderer", ask)
    }
}

/// Decides what a plugin plays for its editor, for example when the user clicks a note there.
///
/// # Examples
///
/// Let the user hear one region, then a whole track:
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::ara::EditorRenderer;
/// use tutti_plugin_client::tutti_ara::{PlaybackRegionId, RegionSequenceId};
///
/// fn audition(
///     mut renderer: EditorRenderer<'_>,
///     region: PlaybackRegionId,
///     track: RegionSequenceId,
/// ) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     renderer.add_region(region).recv_timeout(timeout)?;
///     renderer.remove_region(region).recv_timeout(timeout)?;
///     renderer.add_sequence(track).recv_timeout(timeout)?;
///     renderer.remove_sequence(track).recv_timeout(timeout)?;
///     Ok(())
/// }
/// ```
pub struct EditorRenderer<'a> {
    bound: &'a mut ExtensionInstance,
}

impl EditorRenderer<'_> {
    /// Adds a region (`addPlaybackRegion`).
    ///
    /// See [`EditorRenderer`]'s [example](EditorRenderer#examples).
    pub fn add_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::EditorRegion(Renderer {
            add: true,
            region: id,
        });
        self.bound
            .request("add a playback region to an editor renderer", ask)
    }

    /// Removes a region (`removePlaybackRegion`).
    ///
    /// See [`EditorRenderer`]'s [example](EditorRenderer#examples).
    pub fn remove_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::EditorRegion(Renderer {
            add: false,
            region: id,
        });
        self.bound
            .request("remove a playback region from an editor renderer", ask)
    }

    /// Adds all regions of a sequence (`addRegionSequence`).
    ///
    /// See [`EditorRenderer`]'s [example](EditorRenderer#examples).
    pub fn add_sequence(&mut self, id: RegionSequenceId) -> Reply<(), Error> {
        let ask = Ask::EditorSequence { add: true, id };
        self.bound
            .request("add a region sequence to an editor renderer", ask)
    }

    /// Removes all regions of a sequence (`removeRegionSequence`).
    ///
    /// See [`EditorRenderer`]'s [example](EditorRenderer#examples).
    pub fn remove_sequence(&mut self, id: RegionSequenceId) -> Reply<(), Error> {
        let ask = Ask::EditorSequence { add: false, id };
        self.bound
            .request("remove a region sequence from an editor renderer", ask)
    }
}

/// Tells a plugin's editor what is selected and hidden in your app.
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
///
/// use tutti_plugin_client::ara::EditorView;
/// use tutti_plugin_client::tutti_ara::{PlaybackRegionId, RegionSequenceId, ViewSelection};
///
/// fn show(
///     mut view: EditorView<'_>,
///     selected: PlaybackRegionId,
///     hidden: RegionSequenceId,
/// ) -> Result<(), Box<dyn std::error::Error>> {
///     let timeout = Duration::from_secs(10);
///     let selection = ViewSelection::new().with_regions([selected]);
///     view.notify_selection(&selection).recv_timeout(timeout)?;
///     view.notify_hide_sequences(&[hidden]).recv_timeout(timeout)?;
///     Ok(())
/// }
/// ```
pub struct EditorView<'a> {
    bound: &'a mut ExtensionInstance,
}

impl EditorView<'_> {
    /// Tells the plugin what is selected now (`notifySelection`). This replaces the last selection.
    ///
    /// See [`EditorView`]'s [example](EditorView#examples).
    pub fn notify_selection(&mut self, selection: &ViewSelection) -> Reply<(), Error> {
        const CALL: &str = "notify an editor view of the selection";
        let ask = Ask::Selection(selection.clone());
        let bound = &*self.bound;
        request_with(
            &bound.connection,
            bound.plugin,
            CALL,
            RANGE,
            ask,
            |answer| done(answer?).ok_or_else(|| another(CALL)),
        )
    }

    /// Tells the plugin which region sequences are hidden (`notifyHideRegionSequences`).
    ///
    /// See [`EditorView`]'s [example](EditorView#examples).
    pub fn notify_hide_sequences(&mut self, sequences: &[RegionSequenceId]) -> Reply<(), Error> {
        let ask = Ask::HideSequences(sequences.to_vec());
        self.bound
            .request("notify an editor view of the hidden region sequences", ask)
    }
}

impl fmt::Debug for PlaybackRenderer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaybackRenderer").finish_non_exhaustive()
    }
}

impl fmt::Debug for EditorRenderer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorRenderer").finish_non_exhaustive()
    }
}

impl fmt::Debug for EditorView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorView").finish_non_exhaustive()
    }
}
