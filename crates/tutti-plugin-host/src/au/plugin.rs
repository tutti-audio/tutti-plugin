//! A loaded Audio Unit, and what it does as an inactive plugin.

use crate::au::control_pages;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Waker;

use tutti_au::{Component, ComponentFlags, Inactive, ParameterEdit, Plugin, State as Activity};
use tutti_buffers::Float;
use tutti_plugin_db::non_blank;
use tutti_plugin_db::{AuId, Format};
use tutti_plugin_types::{
    Closed, ControlPage, EditKind, Error, ErrorKind, Failed, Layout, MenuAction, MenuItem,
    NoteName, Notice, ParamId, ParamInfo, PortConfig, PortConfigId, Ports, PresetLocation,
    ProgramList, Setup, State, StatePurpose, TrackInfo,
};
use tutti_rt_main_thread::MainThreadMarker;
use tutti_units::Normalized;

use crate::activate::Activated;
use crate::au::editor::{AuEditorSlot, OpenTrace};
use crate::au::params::{Defaults, Table};
use crate::au::{activate, notices, ports, presets, state};
use crate::controller::ValueReading;
use crate::echo::{GivenValues, keep_made_in_load};
use crate::edits::Edits;
use crate::format::{FormatPlugin, Loaded};
use crate::menu::Menus;
use crate::notices::PendingNotices;

/// An Audio Unit, with what is kept of it from its load to its close.
pub(crate) struct AuPlugin<S: Activity = Inactive> {
    pub(crate) unit: Plugin<S>,
    pub(crate) about: Box<About>,
}

/// What the host knows of a unit beside the unit.
#[derive(Debug)]
pub(crate) struct About {
    pub(crate) editor: AuEditorSlot,
    /// What the last open of the editor has got to, shared with that open.
    pub(crate) open_trace: Rc<RefCell<Option<OpenTrace>>>,
    pub(crate) name: String,
    pub(crate) vendor: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) defaults: Defaults,
    /// Another process renders the unit, wherever the app asked for it to be.
    pub(crate) is_elsewhere: bool,
    /// The host looks whose a state is: the unit does not say that it did not take one.
    pub(crate) is_state_checked: bool,
    /// What the host gave the unit's parameters, to know an edit that only repeats it.
    pub(crate) given: GivenValues,
    /// A take has told that the unit's process ended. The system says so once more later.
    pub(crate) has_told_of_end: bool,
    /// The host loaded a state or a preset that no take has told of.
    has_loaded: bool,
    /// The edits the unit made during a load of the host's, for the next take.
    load_edits: Vec<Notice>,
    /// Wakes the reply that waits for the unit.
    pub(crate) waker: CompletionWaker,
}

/// The waker of the reply that waits for a completion of the system's, which the unit's notify
/// function wakes. One waits at a time: a load, then an editor.
#[derive(Clone, Debug, Default)]
pub(crate) struct CompletionWaker(Arc<Waiting>);

#[derive(Debug, Default)]
struct Waiting {
    waker: Mutex<Option<Waker>>,
    /// How often the unit has woken its host, and how often of those off the main thread.
    wakes: AtomicU64,
    off_main_wakes: AtomicU64,
}

impl CompletionWaker {
    pub(crate) fn register(&self, waker: &Waker) {
        *self.0.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker.clone());
    }

    /// The wakes so far, and those of them off the main thread.
    pub(crate) fn wakes(&self) -> (u64, u64) {
        (
            self.0.wakes.load(Ordering::Relaxed),
            self.0.off_main_wakes.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn wake(&self) {
        self.0.wakes.fetch_add(1, Ordering::Relaxed);
        if MainThreadMarker::new().is_none() {
            self.0.off_main_wakes.fetch_add(1, Ordering::Relaxed);
        }
        let waker = self
            .0
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// An open on its way ends with the plugin, and answers that it is gone.
impl Drop for About {
    fn drop(&mut self) {
        self.editor.close();
    }
}

impl<S: Activity> fmt::Debug for AuPlugin<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuPlugin")
            .field("unit", &self.unit)
            .field("about", &self.about)
            .finish_non_exhaustive()
    }
}

impl AuPlugin {
    /// A unit as the system made it: the values it has now are its defaults.
    pub(crate) fn new(unit: Plugin<Inactive>, waker: CompletionWaker) -> AuPlugin {
        let component = unit.component();
        let is_elsewhere = !unit.is_loaded_in_process();
        let is_version_3 = component.flags().contains(ComponentFlags::IS_V3_AUDIO_UNIT);
        let id = component.id();
        let id = AuId {
            kind: id.kind.to_bytes(),
            subtype: id.subtype.to_bytes(),
            manufacturer: id.manufacturer.to_bytes(),
        };
        let name = component.name().unwrap_or_else(|| id.to_string());
        let vendor = component.manufacturer_name().and_then(non_blank);
        let version = component.version().map(|version| version.to_string());
        AuPlugin {
            about: Box::new(About {
                editor: AuEditorSlot::default(),
                open_trace: Default::default(),
                name,
                vendor,
                version,
                defaults: Defaults::read(&unit.parameters()),
                is_elsewhere,
                is_state_checked: is_elsewhere || is_version_3,
                given: GivenValues::default(),
                has_told_of_end: false,
                has_loaded: false,
                load_edits: Vec::new(),
                waker,
            }),
            unit,
        }
    }
}

impl<S: Activity> AuPlugin<S> {
    /// The same plugin around the unit in another state.
    pub(crate) fn with_unit<T: Activity>(
        self,
        change: impl FnOnce(Plugin<S>) -> Plugin<T>,
    ) -> AuPlugin<T> {
        AuPlugin {
            unit: change(self.unit),
            about: self.about,
        }
    }

    /// The parameters as the unit lists them now.
    pub(crate) fn table(&self) -> Table {
        Table::read(&self.unit)
    }

    /// The unit a state given to this one may name, when the host has to look: a unit in another
    /// process, and one of version 3, does not say that it did not take a state. One of version 2
    /// here says so itself, and may take another's.
    fn state_owner(&self) -> Option<Component> {
        self.about.is_state_checked.then(|| self.unit.component())
    }

    pub(crate) fn load_state(&mut self, state: &State, purpose: StatePurpose) -> Result<(), Error> {
        let owner = self.state_owner();
        state::load(&mut self.unit, owner, state, purpose)?;
        // An empty state loads nothing.
        if !state.component.is_empty() {
            self.note_load();
        }
        Ok(())
    }

    pub(crate) fn load_preset(
        &mut self,
        location: &PresetLocation,
        key: Option<&str>,
    ) -> Result<(), Error> {
        let owner = self.state_owner();
        presets::load(&mut self.unit, owner, location, key)?;
        self.note_load();
        Ok(())
    }

    /// A load of the host's went through: its values are recorded, and the next take tells of
    /// new values, which a unit need not do itself.
    ///
    /// The unit's reports that are here already were made before the load or during it, so they
    /// are not held against what it loaded. Where the last of them for a parameter says what the
    /// parameter reads now, they are the unit's own edits, and all are kept; where it does not, the
    /// load has replaced them. A report that comes later and repeats the loaded value is no edit.
    fn note_load(&mut self) {
        let table = self.table();
        let reported = notices::edits(self.unit.take_edits(), &table);
        self.about.has_loaded = true;
        self.about.given.forget_all();
        let readings: Vec<(ParamId, Option<Normalized>)> = table
            .0
            .iter()
            .map(|p| (p.id, p.reading().ok().map(|reading| reading.value)))
            .collect();
        for &(id, value) in &readings {
            self.about.given.load(id, value);
        }
        self.about.load_edits.extend(reported.notices);
        keep_made_in_load(&mut self.about.load_edits, |id| {
            let at = readings.binary_search_by_key(&id, |&(id, _)| id);
            readings[at.ok()?].1
        });
    }

    /// The unit says its values are new.
    pub(crate) fn note_new_values(&mut self) {
        let table = self.table();
        for param in &table.0 {
            let standing = param.reading().ok().map(|reading| reading.value);
            let normalize = |plain| param.clamped(plain).map(|echo| echo.value);
            self.about.given.note_change(param.id, standing, normalize);
        }
    }

    /// Whether the host loaded something since the last call.
    pub(crate) fn take_load(&mut self) -> bool {
        std::mem::take(&mut self.about.has_loaded)
    }

    /// The edits in `reported`, without those that only repeat what the host gave: no gesture is
    /// around such a one, and it says nothing of the user.
    ///
    /// `is_held` marks the start or end of a gesture, when there is one, and answers whether the
    /// parameter in a slot of `table` is in one.
    pub(crate) fn edits(
        &mut self,
        reported: Vec<ParameterEdit>,
        table: &Table,
        mut is_held: impl FnMut(usize, Option<bool>) -> bool,
    ) -> Edits {
        let mut edits = notices::edits(reported, table);
        // Those of a load come first, and are none of them a repeat of what it loaded.
        let mut load_edits = std::mem::take(&mut self.about.load_edits);
        let given = &mut self.about.given;
        let from_load = load_edits.len();
        load_edits.append(&mut edits.notices);
        edits.notices = load_edits;
        let mut at = 0;
        edits.notices.retain(|notice| {
            let is_from_load = at < from_load;
            at += 1;
            let Notice::Edit { id, kind } = notice else {
                return true;
            };
            let Ok(slot) = table.0.binary_search_by_key(id, |p| p.id) else {
                return true;
            };
            let param = &table.0[slot];
            match kind {
                EditKind::Begin => {
                    is_held(slot, Some(true));
                    given.forget(*id);
                }
                EditKind::End => {
                    is_held(slot, Some(false));
                }
                EditKind::Value(value) => {
                    if is_held(slot, None) {
                        given.forget(*id);
                    } else if !is_from_load {
                        let standing = param.reading().ok().map(|reading| reading.value);
                        let normalize = |plain| param.clamped(plain).map(|echo| echo.value);
                        if given.is_repeated_by(*id, *value, standing, normalize) {
                            return false;
                        }
                    }
                    edits.taken.push((*id, *value));
                }
            }
            true
        });
        edits
    }

    /// The unit is told the name alone: Apple's interface has no color for a track.
    pub(crate) fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        let name = track.name.as_deref();
        if let Some(name) = name {
            no_nul("set_track: the name holds a NUL", name)?;
        }
        self.unit.set_context_name(name);
        Ok(())
    }
}

/// Refuses a text that holds a NUL, as the other formats' texts, which end at one, do.
pub(crate) fn no_nul(reason: &'static str, text: &str) -> Result<(), Error> {
    match text.contains('\0') {
        true => Err(Error::new(ErrorKind::InvalidInput, reason)),
        false => Ok(()),
    }
}

/// The error of a call that no Audio Unit has.
pub(crate) fn unsupported(reason: &'static str) -> Error {
    Error::new(ErrorKind::Unsupported, reason)
}

impl FormatPlugin for AuPlugin {
    fn format(&self) -> Format {
        Format::Au
    }

    fn value(&mut self, id: ParamId) -> Result<Normalized, Error> {
        let ValueReading { value, .. } = self.table().find("value", id)?.reading()?;
        Ok(value)
    }

    fn to_plain(&mut self, id: ParamId, value: Normalized) -> Result<f64, Error> {
        self.table().find("to_plain", id)?.to_plain(value)
    }

    fn to_normalized(&mut self, id: ParamId, plain: f64) -> Result<Normalized, Error> {
        self.table().find("to_normalized", id)?.to_normalized(plain)
    }

    fn value_to_text(&mut self, id: ParamId, value: Normalized) -> Result<String, Error> {
        self.table().find("value_to_text", id)?.value_to_text(value)
    }

    fn text_to_value(&mut self, id: ParamId, text: &str) -> Result<Normalized, Error> {
        self.table().find("text_to_value", id)?.text_to_value(text)
    }

    fn name(&self) -> &str {
        &self.about.name
    }

    fn vendor(&self) -> Option<&str> {
        self.about.vendor.as_deref()
    }

    fn version(&self) -> Option<&str> {
        self.about.version.as_deref()
    }

    fn ports(&mut self) -> Result<Ports, Error> {
        ports::ports(&self.unit)
    }

    fn params(&mut self) -> Vec<Result<ParamInfo, Error>> {
        self.about.defaults.list(&self.unit)
    }

    fn request_layout(&mut self, ports: &Ports, layout: &Layout) -> Result<(), Error> {
        ports::request_layout(&self.unit, ports, layout)
    }

    fn take_raised(&mut self) -> PendingNotices {
        notices::take_raised(self)
    }

    fn finish_take(&mut self, _: &mut PendingNotices) -> Edits {
        let reported = self.unit.take_edits();
        if reported.is_empty() && self.about.load_edits.is_empty() {
            return Edits::default();
        }
        // No block runs, and no gesture is kept of an inactive unit.
        let table = self.table();
        let mut edits = self.edits(reported, &table, |_, _| false);
        // The unit has the values, and no processor is to be told them.
        edits.taken.clear();
        edits
    }

    fn port_configs(&mut self) -> Result<Vec<PortConfig>, Error> {
        Ok(Vec::new())
    }

    fn current_port_config(&mut self) -> Result<Option<PortConfigId>, Error> {
        Ok(None)
    }

    fn select_port_config(&mut self, _: PortConfigId) -> Result<(), Error> {
        Err(unsupported(
            "select_port_config: an Audio Unit lists no port configurations",
        ))
    }

    fn note_names(&mut self) -> Result<Vec<NoteName>, Error> {
        Ok(Vec::new())
    }

    fn programs(&mut self) -> Result<Vec<ProgramList>, Error> {
        Ok(Vec::new())
    }

    fn control_pages(&mut self) -> Result<Vec<ControlPage>, Error> {
        Ok(control_pages::control_pages(&self.unit))
    }

    fn load_preset(&mut self, location: &PresetLocation, key: Option<&str>) -> Result<(), Error> {
        AuPlugin::load_preset(self, location, key)
    }

    fn set_track(&mut self, track: &TrackInfo) -> Result<(), Error> {
        AuPlugin::set_track(self, track)
    }

    fn menu_items(&mut self, _: Option<ParamId>, _: u64) -> Result<Vec<MenuItem>, Error> {
        Ok(Vec::new())
    }

    fn run_menu_item(&mut self, _: MenuAction, _: &Menus) -> Result<(), Error> {
        Err(unsupported(
            "run_menu_item: an Audio Unit has no menu items",
        ))
    }

    fn save_state(&mut self, purpose: StatePurpose) -> Result<State, Error> {
        state::save(&self.unit, purpose)
    }

    fn check_state(&mut self, state: &State) -> Result<(), Error> {
        state::check(state)
    }

    fn load_state(&mut self, state: &State, purpose: StatePurpose) -> Result<(), Error> {
        AuPlugin::load_state(self, state, purpose)
    }

    fn close(self) -> Result<Closed, Failed<Loaded>> {
        Ok(Closed::default())
    }

    fn activate<F: Float>(
        self,
        ports: &Ports,
        setup: &Setup,
    ) -> Result<Activated<F>, Failed<Loaded>> {
        activate::activate::<F>(self, ports, setup)
    }
}
