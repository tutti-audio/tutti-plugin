//! CLAP's editor: `clap.gui`, embedded in the app's window.

use raw_window_handle::HasWindowHandle;
use tutti_clap::{Embedding, GuiSize, HostGui, InstanceId, Main, Plugin, PluginGui, WindowApi};
use tutti_plugin_types::{EditorSize, Error, ErrorKind};

use crate::clap::error_map;
use crate::editor::{
    BeforeAttach, EditorBinding, OpenProgress, ResizeAnswer, answer, editor_not_open_error,
    plugin_size,
};

/// The window api of the platform, whose sizes [`EditorSize`] is in.
const API: WindowApi = if cfg!(windows) {
    WindowApi::Win32
} else if cfg!(target_os = "macos") {
    WindowApi::Cocoa
} else {
    WindowApi::X11
};

/// The host's side of `clap.gui`.
pub(crate) struct Requests {
    pub(crate) resize: ResizeAnswer,
}

impl HostGui for Requests {
    fn request_resize(&mut self, _: InstanceId, size: GuiSize) -> bool {
        answer(&self.resize, size.width.into(), size.height.into())
    }

    /// The binding then gives it as a notice.
    fn request_show(&mut self, _: InstanceId) -> bool {
        true
    }

    /// The app's window is the app's to hide.
    fn request_hide(&mut self, _: InstanceId) -> bool {
        false
    }
}

fn gui<'a, S: Main>(plugin: &'a mut Plugin<S>, call: &str) -> Result<PluginGui<'a, S>, Error> {
    plugin.gui().ok_or_else(|| editor_not_open_error(call))
}

/// The steps after `create`, in the order of `gui.h`.
fn attach<S: Main>(
    gui: &mut PluginGui<'_, S>,
    parent: Box<dyn HasWindowHandle>,
    scale: f64,
    sized: Option<BeforeAttach>,
) -> Result<(), Error> {
    take_scale(gui, "open", scale)?;
    if let Some(mut sized) = sized {
        let resizable = gui.can_resize().unwrap_or(false);
        if let Some(size) = gui.size() {
            sized(
                plugin_size("open", size.width.into(), size.height.into())?,
                resizable,
            );
        }
    }
    gui.set_parent(parent)
        .map_err(|e| error_map::clap("open: the editor was not put in the window", e))?;
    // `clap-helpers` answers false for a plugin that does nothing here, whose editor is in the window all the same. The
    // reference host does not look at the answer either.
    let _ = gui.show();
    Ok(())
}

/// `set_scale`, which a plugin may ignore and the binding does not send where sizes are logical.
fn take_scale<S: Main>(gui: &mut PluginGui<'_, S>, call: &str, scale: f64) -> Result<(), Error> {
    match gui.set_scale(scale) {
        Err(e)
            if !matches!(
                e.kind(),
                tutti_clap::ErrorKind::Refused | tutti_clap::ErrorKind::Unsupported
            ) =>
        {
            Err(error_map::clap(
                format!("{call}: the editor was not given the scale"),
                e,
            ))
        }
        _ => Ok(()),
    }
}

impl<S: Main> EditorBinding for Plugin<S> {
    fn has_editor(&mut self) -> bool {
        self.gui().is_some_and(|gui| {
            gui.is_api_supported(API, Embedding::Embedded)
                .unwrap_or(false)
        })
    }

    fn is_open(&mut self) -> bool {
        self.gui().is_some_and(|gui| gui.is_created())
    }

    fn open(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        scale: f64,
        sized: Option<BeforeAttach>,
    ) -> Result<OpenProgress, Error> {
        let mut gui = gui(self, "open")?;
        gui.create(Some(API), Embedding::Embedded)
            .map_err(|e| error_map::clap("open: the editor was not made", e))?;
        let attached = attach(&mut gui, parent, scale, sized);
        if attached.is_err() {
            gui.destroy();
        }
        attached.map(|()| OpenProgress::Open)
    }

    fn size(&mut self) -> Result<EditorSize, Error> {
        match gui(self, "size")?.size() {
            Some(size) => plugin_size("size", size.width.into(), size.height.into()),
            None if self.is_open() => Err(Error::new(
                ErrorKind::Refused,
                "size: the plugin did not give its size",
            )),
            None => Err(editor_not_open_error("size")),
        }
    }

    fn set_size(&mut self, size: EditorSize) -> Result<(), Error> {
        gui(self, "set_size")?
            .set_size(GuiSize::new(size.width, size.height))
            .map_err(|e| error_map::clap("set_size: the editor did not take the size", e))
    }

    fn can_resize(&mut self) -> bool {
        self.gui()
            .is_some_and(|gui| gui.can_resize().unwrap_or(false))
    }

    fn adjust_size(&mut self, size: EditorSize) -> Result<EditorSize, Error> {
        let adjusted = gui(self, "adjust_size")?
            .adjust_size(GuiSize::new(size.width, size.height))
            .map_err(|e| error_map::clap("adjust_size: the editor did not adjust the size", e))?;
        plugin_size("adjust_size", adjusted.width.into(), adjusted.height.into())
    }

    fn set_scale(&mut self, scale: f64) -> Result<(), Error> {
        take_scale(&mut gui(self, "set_scale")?, "set_scale", scale)
    }

    fn close(&mut self) {
        if let Some(mut gui) = self.gui() {
            gui.destroy();
        }
    }
}
