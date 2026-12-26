//! Bypass: having a plugin pass its input through.

use tutti_plugin_types::{Error, ErrorKind, ParamFlags, ParamId};
use tutti_units::Normalized;

use crate::Controller;

impl Controller {
    /// Has the plugin pass its input to its output without processing it, or ends that.
    ///
    /// The plugin does this itself, so it can fade between the two and keep its latency. Keep
    /// sending it blocks while it is bypassed.
    ///
    /// # Errors
    ///
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the plugin has no bypass. Your app can
    ///   leave it out of the signal path instead. An Audio Unit fails so only when `bypass` is
    ///   `true`.
    /// - Those of [`set`](Self::set), for a CLAP or VST 3 plugin.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(controller: &mut tutti_plugin_host::Controller) -> Result<(), Box<dyn std::error::Error>> {
    /// controller.set_bypass(true)?;
    /// assert!(controller.is_bypassed()?);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Format details
    ///
    /// - CLAP, VST 3: this [sets](Self::set) the [`bypass_param`](Self::bypass_param), with the
    ///   next block. The plugin saves it with its state.
    /// - Audio Units: `shouldBypassEffect`, set during this call. A unit's saved state need not
    ///   hold it: save it with your project and set it again.
    pub fn set_bypass(&mut self, bypass: bool) -> Result<(), Error> {
        match self.bypass_param() {
            Some(id) => self.set(
                id,
                if bypass {
                    Normalized::MAX
                } else {
                    Normalized::MIN
                },
            ),
            None => self.binding.set_bypass(bypass),
        }
    }

    /// Returns whether the plugin is bypassed: what [`set_bypass`](Self::set_bypass) or your user
    /// in the plugin's window chose. As for [`value`](Self::value), call
    /// [`take_notices`](Self::take_notices) first to get the latest of a VST 3 plugin whose bypass
    /// you automate.
    ///
    /// # Errors
    ///
    /// - [`Unsupported`](crate::ErrorKind::Unsupported): the plugin has no bypass. An Audio Unit
    ///   does not say so: one without answers `false`.
    /// - Those of [`value`](Self::value), for a CLAP or VST 3 plugin.
    pub fn is_bypassed(&mut self) -> Result<bool, Error> {
        match self.bypass_param() {
            Some(id) => Ok(self.value(id)?.get() >= 0.5),
            None => self.binding.is_bypassed(),
        }
    }

    /// Returns the parameter that bypasses a CLAP or VST 3 plugin, for your user to automate. An
    /// Audio Unit has none.
    #[must_use]
    pub fn bypass_param(&self) -> Option<ParamId> {
        self.inner.sender.flagged(ParamFlags::BYPASS)
    }
}

/// The error of a plugin that has no bypass.
pub(crate) fn no_bypass(call: &str) -> Error {
    Error::new(
        ErrorKind::Unsupported,
        format!("{call}: the plugin has no bypass"),
    )
}
