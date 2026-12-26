//! VST 3's automation state (`ivstautomationstate.h`): one for the whole plugin.

use std::collections::BTreeSet;

use tutti_plugin_types::{AutomationState, Error, ParamId};
use tutti_vst3::{Active, AutomationState as Binding, Plugin};

use crate::automation::not_shown;
use crate::vst3::error_map;

/// The parameters whose automation the app plays and records, and what the plugin was told last.
#[derive(Debug, Default)]
pub(crate) struct Automation {
    playing: BTreeSet<ParamId>,
    recording: BTreeSet<ParamId>,
    told: Option<Binding>,
}

impl Automation {
    /// Tells the plugin when the state of the whole changes. What it refused is told again with the
    /// next call.
    pub(crate) fn show(
        &mut self,
        plugin: &mut Plugin<Active>,
        id: ParamId,
        state: AutomationState,
    ) -> Result<(), Error> {
        let mut view = plugin
            .automation_state()
            .ok_or_else(|| not_shown("show_automation"))?;
        for (params, of) in [
            (&mut self.playing, AutomationState::Playing),
            (&mut self.recording, AutomationState::Recording),
        ] {
            if state == of {
                params.insert(id);
            } else {
                params.remove(&id);
            }
        }
        let mut whole = Binding::empty();
        whole.set(Binding::READ, !self.playing.is_empty());
        whole.set(Binding::WRITE, !self.recording.is_empty());
        if self.told != Some(whole) {
            view.set(whole)
                .map_err(|e| error_map::vst3("show_automation: the plugin was not told", e))?;
            self.told = Some(whole);
        }
        Ok(())
    }
}
