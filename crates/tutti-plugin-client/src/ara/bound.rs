use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use tutti_ara::{Error, ErrorKind, PlaybackRegionId, RegionSequenceId, Roles, ViewSelection};
use tutti_plugin_types::InstanceId;

use super::factory::{Lifetime, dropped};
use super::{DocumentController, NUMBER, RANGE, another, done, request, request_with, taken, tell};
use crate::connection::Connection;
use crate::{Plugin, Reply};
use tutti_plugin_wire::ara::{Answer, Ask, Renderer};

impl Plugin {
    /// Binds the plugin to `document`, as `tutti_plugin_host::Plugin::bind_ara`, with its rules: **right after the
    /// load**, before the ports, an activation, a restore or an editor, and once in the plugin's life.
    ///
    /// A plugin and a document of two servers are [`InvalidInput`](ErrorKind::InvalidInput).
    pub fn bind_ara(
        &mut self,
        document: &DocumentController,
        known: Roles,
        assigned: Roles,
    ) -> Reply<Bound, Error> {
        const CALL: &str = "bind a plug-in instance";
        let connection = self.connection();
        if !Arc::ptr_eq(connection, &document.connection) {
            let error = Error::new(
                ErrorKind::InvalidInput,
                format!("{CALL}: the plugin and the document are of two servers"),
            );
            return Reply::failed(error, Arc::clone(connection), taken);
        }
        let plugin = self.id();
        let link = Arc::downgrade(connection);
        let lifetime = Arc::clone(&document.lifetime);
        let ask = Ask::Bind {
            document: document.id,
            known,
            assigned,
        };
        request_with(connection, plugin, CALL, NUMBER, &ask, move |answer| {
            let Answer::Bound { assigned } = answer? else {
                return Err(another(CALL));
            };
            let connection = link.upgrade().ok_or_else(|| dropped(CALL))?;
            Ok(Bound {
                connection,
                plugin,
                assigned,
                _document: lifetime,
            })
        })
    }

    /// The playback renderer of `bound`: which playback regions the plugin renders. It borrows the plugin, so the
    /// plugin cannot be activated while it lives.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](ErrorKind::InvalidInput) when `bound` was made for another plugin or without
    /// [`Roles::PLAYBACK_RENDERER`].
    pub fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut Bound,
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

/// A plugin bound to a document: `tutti_ara::Bound` over there. It goes on working over an activation and the end of
/// one, and answers [`Gone`](ErrorKind::Gone) once the plugin is closed.
pub struct Bound {
    connection: Arc<Connection>,
    plugin: InstanceId,
    assigned: Roles,
    /// The plugin keeps the document's controller alive, and so its head and tail times.
    _document: Arc<Lifetime>,
}

impl Bound {
    /// The roles this instance was assigned.
    #[must_use]
    pub fn assigned(&self) -> Roles {
        self.assigned
    }

    /// The editor renderer, `None` when the role was not assigned. May be used while the plugin is active.
    pub fn editor_renderer(&mut self) -> Option<EditorRenderer<'_>> {
        self.assigned
            .contains(Roles::EDITOR_RENDERER)
            .then_some(EditorRenderer { bound: self })
    }

    /// The editor view, `None` when the role was not assigned.
    pub fn editor_view(&mut self) -> Option<EditorView<'_>> {
        self.assigned
            .contains(Roles::EDITOR_VIEW)
            .then_some(EditorView { bound: self })
    }

    fn request(&self, call: &'static str, ask: &Ask<'_>) -> Reply<(), Error> {
        request(&self.connection, self.plugin, call, ask, done)
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        // A server that has ended has nothing to release.
        let _ = tell(
            &self.connection,
            self.plugin,
            "release",
            NUMBER,
            &Ask::Unbind,
        );
    }
}

impl fmt::Debug for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bound")
            .field("assigned", &self.assigned)
            .finish_non_exhaustive()
    }
}

/// Which playback regions a plugin renders.
pub struct PlaybackRenderer<'a> {
    bound: &'a mut Bound,
    _plugin: PhantomData<&'a mut Plugin>,
}

impl PlaybackRenderer<'_> {
    /// `addPlaybackRegion`.
    pub fn add_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::Playback(Renderer {
            add: true,
            region: id,
        });
        self.bound
            .request("add a playback region to a playback renderer", &ask)
    }

    /// `removePlaybackRegion`.
    pub fn remove_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::Playback(Renderer {
            add: false,
            region: id,
        });
        self.bound
            .request("remove a playback region from a playback renderer", &ask)
    }
}

/// Which regions, or region sequences, a plugin renders for its editor.
pub struct EditorRenderer<'a> {
    bound: &'a mut Bound,
}

impl EditorRenderer<'_> {
    /// `addPlaybackRegion`.
    pub fn add_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::EditorRegion(Renderer {
            add: true,
            region: id,
        });
        self.bound
            .request("add a playback region to an editor renderer", &ask)
    }

    /// `removePlaybackRegion`.
    pub fn remove_region(&mut self, id: PlaybackRegionId) -> Reply<(), Error> {
        let ask = Ask::EditorRegion(Renderer {
            add: false,
            region: id,
        });
        self.bound
            .request("remove a playback region from an editor renderer", &ask)
    }

    /// `addRegionSequence`.
    pub fn add_sequence(&mut self, id: RegionSequenceId) -> Reply<(), Error> {
        let ask = Ask::EditorSequence { add: true, id };
        self.bound
            .request("add a region sequence to an editor renderer", &ask)
    }

    /// `removeRegionSequence`.
    pub fn remove_sequence(&mut self, id: RegionSequenceId) -> Reply<(), Error> {
        let ask = Ask::EditorSequence { add: false, id };
        self.bound
            .request("remove a region sequence from an editor renderer", &ask)
    }
}

/// The plugin's editor view: told what the app selected and hid.
pub struct EditorView<'a> {
    bound: &'a mut Bound,
}

impl EditorView<'_> {
    /// `notifySelection`: replaces the previous selection.
    pub fn notify_selection(&mut self, selection: &ViewSelection) -> Reply<(), Error> {
        const CALL: &str = "notify an editor view of the selection";
        let ask = Ask::Selection(selection.clone());
        let bound = &*self.bound;
        request_with(
            &bound.connection,
            bound.plugin,
            CALL,
            RANGE,
            &ask,
            |answer| done(answer?).ok_or_else(|| another(CALL)),
        )
    }

    /// `notifyHideRegionSequences`.
    pub fn notify_hide_sequences(&mut self, sequences: &[RegionSequenceId]) -> Reply<(), Error> {
        let ask = Ask::HideSequences(sequences.to_vec());
        self.bound
            .request("notify an editor view of the hidden region sequences", &ask)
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
