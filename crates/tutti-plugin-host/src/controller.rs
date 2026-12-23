use std::any::Any;
use std::fmt;

use tutti_buffers::Float;
use tutti_plugin_types::{
    Activation, Closed, ControllerCounts, Deactivated, Error, ErrorKind, Failed, InstanceId,
    Notice, ParamInfo, State,
};
use tutti_units::{Normalized, Tail};

use crate::editor::{EditorBinding, Resize};
use crate::edits::Edits;
use crate::format::Loaded;
use crate::notices::Levels;
use crate::param_sender::{Param, ParamSender};
use crate::run_loop::RunLoopBinding;
use crate::{Plugin, Processor};

/// What the plugin answered for a parameter's value.
pub(crate) struct Reading {
    pub(crate) value: Normalized,
    /// The answer was outside the parameter's range.
    pub(crate) clamped: bool,
}

/// What a format does on the main thread for one activation: its half of [`Controller`].
pub(crate) trait ControllerBinding {
    /// Deactivates the plugin, or hands the binding back.
    fn deactivate(
        self: Box<Self>,
    ) -> Result<Deactivated<Loaded>, Failed<Box<dyn ControllerBinding>>>;

    /// Ends the plugin without waiting, or hands the binding back.
    fn close(self: Box<Self>) -> Result<Closed, Failed<Box<dyn ControllerBinding>>>;

    /// The parameters the plugin lists now.
    fn params(&mut self) -> Vec<Result<ParamInfo, Error>>;

    /// Does what the main thread owes a value set in `slot`, before the carrier takes it. An error means the value is
    /// not set.
    fn send(&mut self, slot: usize, param: Param, value: Normalized) -> Result<(), Error>;

    /// The error [`send`](Self::send) answers for the parameter in `slot` whatever the value.
    fn refusal(&mut self, _slot: usize) -> Result<(), Error> {
        Ok(())
    }

    /// The plugin's own value of the parameter in `slot`.
    fn reading(&mut self, slot: usize) -> Result<Reading, Error>;

    fn to_plain(&mut self, slot: usize, value: Normalized) -> Result<f64, Error>;

    fn to_normalized(&mut self, slot: usize, plain: f64) -> Result<Normalized, Error>;

    fn value_to_text(&mut self, slot: usize, value: Normalized) -> Result<String, Error>;

    fn text_to_value(&mut self, slot: usize, text: &str) -> Result<Normalized, Error>;

    /// Takes what the plugin raised since the last take, as levels. The VST 3 tail is read here, and a change of it
    /// is one of them.
    fn take_levels(&mut self) -> Levels;

    /// Takes the edits the plugin's user made since the last call.
    fn take_edits(&mut self) -> Edits {
        Edits::default()
    }

    /// Whether the edits [`take_edits`](Self::take_edits) reads carry values the processor is owed. If so they are read
    /// before a value is set, so that the newer of the two is what the processor is given last.
    fn carries_edits(&self) -> bool {
        false
    }

    /// The plugin's state, with nothing pending: the layer's own values are not the binding's.
    fn save_state(&mut self) -> Result<State, Error>;

    /// Whether `state` has parts this plugin takes. The plugin is given none of them.
    fn check_state(&mut self, state: &State) -> Result<(), Error>;

    /// Gives the plugin the bytes of `state`, which [`check_state`](Self::check_state) passed.
    fn load_state(&mut self, state: &State) -> Result<(), Error>;

    /// The main-thread call a CLAP plugin asks for with `request_callback`.
    fn on_main_thread(&mut self) {}

    /// Whether the plugin's own value of a parameter includes what [`send`](Self::send) told it, so that after a
    /// values change it is newer than a value still waiting for the processor.
    fn value_follows_set(&self) -> bool {
        false
    }

    /// Tells the plugin's controller the values its processor was given or wrote in the blocks since the last call,
    /// where the controller does not hear of them itself. One older than what `sender` has is not told.
    fn tell_values(&mut self, _sender: &ParamSender) {}

    /// The plugin's tail now.
    fn tail(&mut self) -> Tail;

    /// The binding's counts of the main side. [`ControllerCounts::values_clamped`] is the layer's own.
    fn counts(&self) -> ControllerCounts;

    /// What an [`Editor`](crate::Editor) calls.
    fn editor(&mut self) -> &mut dyn EditorBinding;

    /// What a [`RunLoop`](crate::RunLoop) calls.
    fn run_loop(&mut self) -> &mut dyn RunLoopBinding;

    /// The binding's plugin, of the type its format has.
    fn plugin(&mut self) -> &mut dyn Any;
}

/// The main-thread half of an activated plugin.
///
/// Close it with its processor ([`close`](Self::close)), after the audio callback has stopped using that. Dropping it
/// instead ends the plugin too, but waits for a block in flight and discards what [`Closed`] answers.
///
/// [`Plugin::activate`](crate::Plugin::activate) makes it with its [`Processor`](crate::Processor). It is `!Send`: a
/// plugin's main-thread calls are made on the thread that loaded it, as both formats require. What the plugin reports
/// at activation (its latency, its tail ceiling, the ports and the layout it granted) is [`activation`](Self::activation),
/// which holds what was read then.
pub struct Controller {
    /// The trait object has no `Send` or `Sync` bound, so a [`Controller`] is neither, whatever format is on.
    pub(crate) binding: Box<dyn ControllerBinding>,
    /// Boxed so that a [`Controller`] moves and is handed back at a small size.
    pub(crate) inner: Box<Inner>,
    pub(crate) resize: Resize,
}

/// What the layer keeps of an activation.
pub(crate) struct Inner {
    activation: Activation,
    instance: InstanceId,
    pub(crate) sender: ParamSender,
    pub(crate) values_clamped: u64,
    /// The levels taken and not yet returned.
    pub(crate) notices: Levels,
    /// The edit notices read and not yet returned.
    pub(crate) edits: Vec<Notice>,
    /// Whether a values change was raised that the controller's values have not been followed for.
    pub(crate) values_to_follow: bool,
}

impl Controller {
    pub(crate) fn new(
        binding: Box<dyn ControllerBinding>,
        activation: Activation,
        instance: InstanceId,
        sender: ParamSender,
        notices: Levels,
        resize: Resize,
    ) -> Controller {
        Controller {
            binding,
            resize,
            inner: Box::new(Inner {
                values_to_follow: notices.values,
                activation,
                instance,
                sender,
                values_clamped: 0,
                notices,
                edits: Vec::new(),
            }),
        }
    }
}

impl Controller {
    /// What the plugin reported when it was activated.
    ///
    /// The latency, the tail ceiling, the ports and the layout are what the plugin said then: a plugin that changes one
    /// of them later is still reported as it was, until the app deactivates and activates it again.
    /// [`take_notices`](Self::take_notices) says that it did.
    #[must_use]
    pub fn activation(&self) -> &Activation {
        &self.inner.activation
    }

    /// The name of this instance: the one [`Plugin::id`](crate::Plugin::id) gave before the activation.
    #[must_use]
    pub fn id(&self) -> InstanceId {
        self.inner.instance
    }

    /// The CLAP plugin, for what only CLAP has; `None` for a plugin of another format.
    #[cfg(feature = "clap")]
    pub fn as_clap(&mut self) -> Option<&mut tutti_clap::Plugin<tutti_clap::Active>> {
        self.binding.plugin().downcast_mut()
    }

    /// The VST 3 plugin, for what only VST 3 has; `None` for a plugin of another format.
    #[cfg(feature = "vst3")]
    pub fn as_vst3(&mut self) -> Option<&mut tutti_vst3::Plugin<tutti_vst3::Active>> {
        self.binding.plugin().downcast_mut()
    }
}

impl Controller {
    /// Whether `processor` is this activation's: the processor of another plugin is handed back.
    fn owns<F: Float>(&self, processor: &Processor<F>, call: &str) -> Result<(), Error> {
        if processor.instance() == self.inner.instance {
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::InvalidInput,
                format!("{call}: the processor belongs to another plugin"),
            ))
        }
    }

    /// Deactivates the plugin: it stops processing if it was, `setActive(false)` runs, and the plugin is inactive again,
    /// to be activated with another setup or width or closed. A restart is this and then
    /// [`Plugin::activate`](crate::Plugin::activate): neither format has a restart call, and the latency, the tail
    /// ceiling, the ports and the layout are read again by the activation.
    ///
    /// The old processor is taken by value, so no block can be running: it is dropped here, on the calling thread.
    /// A VST 3 edit controller is first told the values of the last blocks, as
    /// [`take_notices`](Self::take_notices) tells it, so it needs no take for that. The values the plugin has not taken
    /// come back in [`Deactivated::pending`]. A save of the inactive plugin does not hold them: put them in its
    /// state, which a restore hands on to the app.
    ///
    /// ```
    /// use tutti_plugin_host::{Controller, Failed, Plugin, Processor};
    /// use tutti_plugin_host::tutti_plugin_types::{Error, State};
    ///
    /// fn deactivate_and_save(
    ///     controller: Controller,
    ///     processor: Processor<f32>,
    /// ) -> Result<(Plugin, State), Box<dyn std::error::Error>> {
    ///     let mut deactivated = controller
    ///         .deactivate(processor)
    ///         .map_err(|failed| failed.into_parts().1)?;
    ///     let mut state = deactivated.plugin.save()?;
    ///     state.pending = deactivated.pending;
    ///     Ok((deactivated.plugin, state))
    /// }
    /// # let _ = deactivate_and_save;
    /// ```
    ///
    /// The notices not taken yet come back in [`Deactivated::notices`]; what the plugin tells while it is deactivated is
    /// the inactive plugin's ([`Plugin::take_notices`](crate::Plugin::take_notices)).
    ///
    /// A plugin that refuses `setActive(false)` (VST 3) is deactivated all the same, and the refusal is in
    /// [`Deactivated::refused`].
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving the controller and the processor back, as they were:
    /// [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput) when the processor is another plugin's,
    /// [`ErrorKind::Busy`](crate::ErrorKind::Busy) when the binding's audio-thread role is taken, which the layer
    /// itself never holds. The reason says `deactivate: `.
    pub fn deactivate<F: Float>(
        self,
        old: Processor<F>,
    ) -> Result<Deactivated<Plugin>, Failed<(Controller, Processor<F>)>> {
        if let Err(error) = self.owns(&old, "deactivate") {
            return Err(Failed::new((self, old), error));
        }
        match self.end() {
            Ok(deactivated) => {
                drop(old);
                Ok(deactivated)
            }
            Err(failed) => Err(failed.map(|controller| (controller, old))),
        }
    }

    /// Ends the plugin: it is deactivated, destroyed and, when it was the last of its library, the library is unloaded.
    ///
    /// It never waits, and takes the old processor by value as [`deactivate`](Self::deactivate) does.
    ///
    /// # Errors
    ///
    /// A [`Failed`] giving the controller and the processor back:
    /// [`ErrorKind::InvalidInput`](crate::ErrorKind::InvalidInput) when the processor is another plugin's,
    /// [`ErrorKind::Busy`](crate::ErrorKind::Busy) while another thread holds the plugin's audio-thread role. Retry
    /// later.
    pub fn close<F: Float>(
        self,
        old: Processor<F>,
    ) -> Result<Closed, Failed<(Controller, Processor<F>)>> {
        if let Err(error) = self.owns(&old, "close") {
            return Err(Failed::new((self, old), error));
        }
        match self.shut() {
            Ok(closed) => {
                drop(old);
                Ok(closed)
            }
            Err(failed) => Err(failed.map(|controller| (controller, old))),
        }
    }

    /// Deactivates the binding's plugin.
    fn end(mut self) -> Result<Deactivated<Plugin>, Failed<Controller>> {
        self.sync_controller();
        if self.inner.notices.editor_closed {
            self.forget_ended_editor();
        }
        let Controller {
            binding,
            resize,
            inner,
        } = self;
        match binding.deactivate() {
            Ok(mut deactivated) => {
                deactivated.pending = inner.sender.pending().collect();
                // The next activation reads the tail.
                deactivated.notices = inner.notices.notices(None);
                deactivated.notices.extend(inner.edits);
                Ok(deactivated.map(|loaded| Plugin { loaded, resize }))
            }
            Err(failed) => Err(failed.map(|binding| Controller {
                binding,
                resize,
                inner,
            })),
        }
    }

    /// Closes the binding's plugin.
    fn shut(self) -> Result<Closed, Failed<Controller>> {
        let Controller {
            binding,
            resize,
            inner,
        } = self;
        binding.close().map_err(|failed| {
            failed.map(|binding| Controller {
                binding,
                resize,
                inner,
            })
        })
    }
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Controller")
            .field("instance", &self.inner.instance)
            .field("activation", &self.inner.activation)
            .finish_non_exhaustive()
    }
}
