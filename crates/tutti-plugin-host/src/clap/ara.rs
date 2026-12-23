//! ARA on a CLAP plugin, through `tutti-ara`'s glue.

use tutti_ara::{DocumentController, Error, ExtensionInstance, Factory, PlaybackRenderer, Roles};
use tutti_clap::{Inactive, Plugin};
use tutti_rt_main_thread::MainThreadMarker;

use crate::ara::AraPlugin;

impl AraPlugin for Plugin<Inactive> {
    /// CLAP's factory list is readable from any thread.
    fn ara_factory(&self, _: MainThreadMarker) -> Result<Option<Factory>, Error> {
        tutti_ara::clap::factory(self)
    }

    fn bind_ara(
        &mut self,
        document: &DocumentController,
        known: Roles,
        assigned: Roles,
    ) -> Result<ExtensionInstance, Error> {
        tutti_ara::clap::bind(self, document, known, assigned)
    }

    fn ara_playback_renderer<'a>(
        &'a mut self,
        bound: &'a mut ExtensionInstance,
    ) -> Result<PlaybackRenderer<'a>, Error> {
        tutti_ara::clap::playback_renderer(bound, self)
    }
}
