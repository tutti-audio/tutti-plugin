//! `Plugin::activate`: an inactive [`Plugin`] becomes a [`Controller`] and a [`Processor`].

use std::rc::Rc;

use tutti_buffers::{ChannelMap, Float};
use tutti_plugin_types::MAX_AUDIO_PORTS;
use tutti_plugin_types::{Activation, Direction, Error, ErrorKind, Failed, Layout, Ports, Setup};

use crate::controller::ControllerBinding;
use crate::format::{FormatPlugin, Loaded, each_format};
use crate::input::BlockInput;
use crate::notices::PendingNotices;
use crate::param_sender::ParamSender;
use crate::plugin::Carried;
use crate::processor::ProcessorBinding;
use crate::{Controller, Plugin, Processor};

/// What a format's activation made: the halves and what the plugin reported.
pub(crate) struct Activated<F: Float> {
    pub(crate) controller: Box<dyn ControllerBinding>,
    pub(crate) processor: Box<dyn ProcessorBinding<F>>,
    pub(crate) sender: ParamSender,
    pub(crate) input: BlockInput,
    pub(crate) activation: Activation,
    /// What the plugin raised while it was activated that the activation does not satisfy.
    pub(crate) raised: PendingNotices,
}

impl Plugin {
    /// Gets the plugin ready to play, and splits it into two halves.
    ///
    /// - The [`Controller`] stays on the main thread. It changes parameters, saves the state and
    ///   opens the plugin's window.
    /// - The [`Processor`] goes to your audio thread. It takes notes and makes audio.
    ///
    /// `setup` holds the sample rate, the largest block size, and which audio ports to use. `F` is
    /// the sample type, `f32` or `f64`. Samples are never converted: if the plugin does not support
    /// `F`, this fails.
    ///
    /// To stop, give both halves to [`Controller::deactivate`] or [`Controller::close`].
    ///
    /// # Errors
    ///
    /// The error holds the plugin, still inactive, so you can try another setup.
    ///
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the plugin cannot use the sample type `F`
    ///   (an Audio Unit takes `f32` alone), cannot switch off a port or change its channels as
    ///   asked, or has more than 128 audio inputs or outputs. A slot of `tutti-plugin-slot` plays
    ///   a plugin that does not take `F`, by converting.
    /// - [`Refused`](crate::ErrorKind::Refused): the plugin does not accept the channels or does
    ///   not want to start, or a CLAP plugin that only works in real time was asked to render
    ///   [offline](crate::ProcessMode::Offline).
    /// - [`InvalidInput`](crate::ErrorKind::InvalidInput): the layout was made for a different
    ///   plugin, or the plugin does not accept the block size.
    /// - [`Malformed`](crate::ErrorKind::Malformed): the plugin's ports cannot be read.
    ///
    /// A plugin can also fail with another kind.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_host::Plugin;
    /// use tutti_plugin_host::tutti_buffers::MaxBlock;
    /// use tutti_plugin_host::{Layout, Setup};
    /// use tutti_plugin_host::tutti_units::{SampleRate, Samples};
    ///
    /// # fn example(mut plugin: Plugin) -> Result<(), Box<dyn std::error::Error>> {
    /// let setup = Setup::new(
    ///     SampleRate::HZ_48000,
    ///     MaxBlock::new(Samples::new(512)).unwrap(),
    ///     Layout::default_for(&plugin.ports()?),
    /// );
    /// let (controller, processor) = plugin.activate::<f32>(setup)?;
    /// // ... play audio ...
    /// controller.close(processor)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// A [`Layout`] lists audio ports only. All event ports are always switched on.
    ///
    /// A layout cannot change how many audio ports the plugin has:
    /// [select a configuration](Self::select_port_config) for that. A CLAP plugin that changes its
    /// channels through configurations alone has one selected for the layout, within the
    /// [limits](crate::limits).
    pub fn activate<F: Float>(
        self,
        setup: Setup,
    ) -> Result<(Controller, Processor<F>), Failed<Plugin>> {
        let mut plugin = self;
        let instance = plugin.id();
        let resize = Rc::clone(&plugin.resize);
        let menus = plugin.menus.clone();
        let identity = Rc::clone(&plugin.identity);
        let notices_lost = plugin.carried.notices_lost;
        // Taken before anything is read, so what is raised from here on is not lost.
        plugin.take_in(false);
        // Kept whole until the plugin is activated: a failed activation gives it back.
        let mut raised = std::mem::take(&mut plugin.carried.raised);
        let mut negotiated = PendingNotices::default();
        let ports = match plugin
            .fit(&setup)
            .and_then(|ports| plugin.negotiate(ports, &setup, &mut negotiated))
        {
            Ok(ports) => ports,
            Err(error) => {
                raised.merge(negotiated);
                plugin.carried.raised = raised;
                return Err(Failed::new(plugin, error));
            }
        };
        let edits = std::mem::take(&mut plugin.edits);
        let queued = std::mem::take(&mut plugin.carried.queued);
        let pending = std::mem::take(&mut plugin.carried.pending);
        let gestures = std::mem::take(&mut plugin.carried.gestures);
        let activated = match each_format!(
            plugin.loaded,
            Loaded(plugin) => FormatPlugin::activate::<F>(plugin, &ports, &setup)
        ) {
            Ok(activated) => activated,
            Err(failed) => {
                raised.merge(negotiated);
                return Err(failed.map(|loaded| Plugin {
                    loaded,
                    instance,
                    identity,
                    carried: Box::new(Carried {
                        notices_lost,
                        queued,
                        pending,
                        raised,
                        gestures,
                    }),
                    resize,
                    menus,
                    edits,
                }));
            }
        };
        let mut notices = raised.before_activation();
        notices.merge(negotiated);
        notices.merge(activated.raised);
        let mut controller = Controller::new(
            activated.controller,
            activated.activation,
            instance,
            identity,
            activated.sender,
            notices,
            notices_lost,
            resize,
            menus,
            queued,
        );
        controller.inner.gestures = gestures;
        // What was read while the plugin was inactive is older than what it has raised since, and
        // its notices come before those of the values given now.
        controller.keep_edits(*edits);
        // What was left for the plugin, as if set now.
        for (id, value) in pending {
            // It was set before: one the plugin takes no longer is lost, and said so.
            if controller.set(id, value).is_err() {
                controller.refuse_kept(id);
            }
        }
        let (turn_table, blocks, progress, tail) = controller.ordering();
        Ok((
            controller,
            Processor::new(
                activated.processor,
                activated.input,
                instance,
                turn_table,
                blocks,
                progress,
                tail,
            ),
        ))
    }

    /// The plugin's ports, when `setup`'s layout has one entry for each of its audio ports.
    fn fit(&mut self, setup: &Setup) -> Result<Ports, Error> {
        let ports = self.ports().map_err(|error| {
            Error::new(
                error.kind(),
                "activate: the plugin's ports could not be read",
            )
            .with_source(error)
        })?;
        for (direction, declared) in [
            (Direction::Input, ports.audio_inputs.len()),
            (Direction::Output, ports.audio_outputs.len()),
        ] {
            check_port_count(direction, declared)?;
        }
        setup.layout.check(&ports).map_err(|error| {
            Error::new(
                ErrorKind::InvalidInput,
                "activate: the layout does not fit the plugin's ports",
            )
            .with_source(error)
        })?;
        Ok(ports)
    }

    /// Asks the plugin for the channels the layout names that it does not declare now, and refuses
    /// when what it grants is not what was asked. A layout that asks for nothing else asks the
    /// plugin nothing.
    ///
    /// A port whose channels the plugin has no names for has the names the layout gives them, also
    /// when the plugin cannot be asked or says no. One name a plugin does not take can make it
    /// refuse the whole layout, so a plugin that says no is asked again without those names.
    fn negotiate(
        &mut self,
        ports: Ports,
        setup: &Setup,
        notices: &mut PendingNotices,
    ) -> Result<Ports, Error> {
        if differing(&ports, &setup.layout).next().is_none() {
            return Ok(ports);
        }
        let declared = without_names(&ports, &setup.layout);
        let error = match self.request(&ports, &setup.layout, setup, notices) {
            Ok(granted) => return Ok(granted),
            Err(error) if declared == setup.layout => return Err(error),
            Err(error) => error,
        };
        // A plugin that says no may have changed some ports all the same.
        let Ok(ports) = self.fit(setup) else {
            return Err(error);
        };
        self.request(&ports, &declared, setup, notices)
    }

    /// Asks the plugin for `asked`, reads its ports again, and returns them when they fit the
    /// layout of `setup`.
    fn request(
        &mut self,
        ports: &Ports,
        asked: &Layout,
        setup: &Setup,
        notices: &mut PendingNotices,
    ) -> Result<Ports, Error> {
        let answer = each_format!(
            &mut self.loaded,
            Loaded(plugin) => FormatPlugin::request_layout(plugin, ports, asked)
        );
        // A plugin may say its ports changed because it was asked to change them: they are read next.
        notices.merge(self.take_raised().before_activation());
        let granted = self.fit(setup)?;
        let refused =
            differing(&granted, &setup.layout).find(|&(.., asked, has)| !is_unnamed(has, asked));
        let Some((direction, index, asked, has)) = refused else {
            return Ok(granted);
        };
        answer?;
        Err(Error::new(
            ErrorKind::Refused,
            format!(
                "activate: audio {direction} port {index} is asked for {asked:?} and the plugin grants {has:?}"
            ),
        ))
    }
}

/// Whether `has` is the channels of `asked` without their names.
fn is_unnamed(has: ChannelMap, asked: ChannelMap) -> bool {
    has == ChannelMap::Discrete(asked.channels())
}

/// `layout` with the channels as the plugin declares them for each port it has no names for.
fn without_names(ports: &Ports, layout: &Layout) -> Layout {
    differing(ports, layout)
        .filter(|&(.., asked, has)| is_unnamed(has, asked))
        .fold(layout.clone(), |layout, (direction, index, _, has)| {
            layout
                .with(direction, index, Some(has))
                .expect("a port of the layout, with as many channels as it had")
        })
}

/// Whether a block's list of buffers holds `declared` ports of `direction`.
fn check_port_count(direction: Direction, declared: usize) -> Result<(), Error> {
    if declared > MAX_AUDIO_PORTS {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "activate: the plugin declares {declared} audio {direction} ports and the layer takes {MAX_AUDIO_PORTS}"
            ),
        ));
    }
    Ok(())
}

/// The active ports of the layout whose channels are not the ones the plugin declares:
/// `(direction, index, asked, declared)`.
pub(crate) fn differing<'a>(
    ports: &'a Ports,
    layout: &'a Layout,
) -> impl Iterator<Item = (Direction, usize, ChannelMap, ChannelMap)> + 'a {
    [
        (Direction::Input, &ports.audio_inputs),
        (Direction::Output, &ports.audio_outputs),
    ]
    .into_iter()
    .flat_map(move |(direction, declared)| {
        declared
            .iter()
            .enumerate()
            .filter_map(move |(index, port)| {
                let asked = layout.get(direction, index)?;
                (asked != port.channels).then_some((direction, index, asked, port.channels))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_audio_ports_are_unsupported() {
        assert!(check_port_count(Direction::Input, MAX_AUDIO_PORTS).is_ok());
        let error = check_port_count(Direction::Output, MAX_AUDIO_PORTS + 1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.reason().starts_with("activate: "), "{error}");
    }
}
