//! VST 3's editor: the edit controller's `IPlugView`, attached to the app's window.

use keyboard_types::KeyboardEvent;
use raw_window_handle::HasWindowHandle;
use tutti_plugin_types::{EditorSize, Error};
use tutti_vst3::{HostGui, InstanceId, Main, PlatformType, Plugin, PluginGui, ViewRect};

use crate::editor::{BeforeAttach, EditorBinding, Resize, answer, not_open, plugin_size};
use crate::vst3::error_map;

/// The host's side of `IPlugFrame::resizeView`.
pub(crate) struct Requests {
    pub(crate) resize: Resize,
}

impl HostGui for Requests {
    fn resize_view(&mut self, _: InstanceId, size: ViewRect) -> bool {
        answer(&self.resize, size.width(), size.height())
    }
}

/// The view, once it is in a window.
fn attached<'a, S: Main>(plugin: &'a mut Plugin<S>, call: &str) -> Result<PluginGui<'a, S>, Error> {
    plugin
        .gui()
        .filter(|gui| gui.is_attached())
        .ok_or_else(|| not_open(call))
}

/// Tells the view the scale, which only platforms of physical sizes do (`iplugviewcontentscalesupport.h`); a view that
/// does not take one is left as it is.
fn take_scale<S: Main>(gui: &mut PluginGui<'_, S>, call: &str, scale: f64) -> Result<(), Error> {
    if cfg!(target_os = "macos") {
        return Ok(());
    }
    match gui.set_scale(scale as f32) {
        Err(e)
            if !matches!(
                e.kind(),
                tutti_vst3::ErrorKind::Refused | tutti_vst3::ErrorKind::Unsupported
            ) =>
        {
            Err(error_map::vst3(
                format!("{call}: the editor was not given the scale"),
                e,
            ))
        }
        _ => Ok(()),
    }
}

/// The size and `canResize` of a view not yet attached, as the SDK's sample host asks them to make its window
/// (`editorhost.cpp`, `createViewAndShow`). A view that gives no size there is left until it is attached.
fn before_attach<S: Main>(gui: &PluginGui<'_, S>, sized: BeforeAttach<'_>) -> Result<(), Error> {
    let size = match gui.size() {
        Ok(size) => plugin_size("open", size.width(), size.height())?,
        Err(e) if e.kind() == tutti_vst3::ErrorKind::Refused => return Ok(()),
        Err(e) => {
            return Err(error_map::vst3("open: the editor did not give its size", e));
        }
    };
    sized(size, gui.can_resize());
    Ok(())
}

fn rect(size: EditorSize, call: &str) -> Result<ViewRect, Error> {
    // The sides were checked to fit an `i32`.
    ViewRect::from_size(size.width, size.height).ok_or_else(|| not_open(call))
}

impl<S: Main> EditorBinding for Plugin<S> {
    /// A view is the only way to ask, so it is made here and kept for [`open`](EditorBinding::open).
    fn available(&mut self) -> bool {
        let Some(mut gui) = self.gui() else {
            return false;
        };
        if gui.is_attached() {
            return true;
        }
        if !gui.has_view() {
            match gui.create_editor() {
                Ok(()) => {}
                // Another failure is one for `open` to report.
                Err(e) => return e.kind() != tutti_vst3::ErrorKind::Unsupported,
            }
        }
        let supported = gui.is_platform_supported(PlatformType::NATIVE);
        if !supported {
            gui.destroy();
        }
        supported
    }

    fn is_open(&mut self) -> bool {
        self.gui().is_some_and(|gui| gui.is_attached())
    }

    fn open(
        &mut self,
        parent: Box<dyn HasWindowHandle>,
        scale: f64,
        sized: Option<BeforeAttach<'_>>,
    ) -> Result<(), Error> {
        let mut gui = self.gui().ok_or_else(|| not_open("open"))?;
        if gui.is_attached() {
            return Err(Error::new(
                tutti_plugin_types::ErrorKind::InvalidInput,
                "open: the editor is open already",
            ));
        }
        if !gui.has_view() {
            gui.create_editor()
                .map_err(|e| error_map::vst3("open: the editor was not made", e))?;
        }
        let attached = sized
            .map_or(Ok(()), |sized| before_attach(&gui, sized))
            .and_then(|()| take_scale(&mut gui, "open", scale))
            .and_then(|()| {
                gui.set_parent(parent)
                    .map_err(|e| error_map::vst3("open: the editor was not put in the window", e))
            });
        if attached.is_err() {
            gui.destroy();
        }
        attached
    }

    fn size(&mut self) -> Result<EditorSize, Error> {
        let size = attached(self, "size")?
            .size()
            .map_err(|e| error_map::vst3("size: the editor did not give its size", e))?;
        plugin_size("size", size.width(), size.height())
    }

    fn set_size(&mut self, size: EditorSize) -> Result<(), Error> {
        attached(self, "set_size")?
            .set_size(rect(size, "set_size")?)
            .map_err(|e| error_map::vst3("set_size: the editor did not take the size", e))
    }

    fn can_resize(&mut self) -> bool {
        attached(self, "can_resize").is_ok_and(|gui| gui.can_resize())
    }

    fn adjust_size(&mut self, size: EditorSize) -> Result<EditorSize, Error> {
        let adjusted = attached(self, "adjust_size")?
            .adjust_size(rect(size, "adjust_size")?)
            .map_err(|e| error_map::vst3("adjust_size: the editor did not adjust the size", e))?;
        plugin_size("adjust_size", adjusted.width(), adjusted.height())
    }

    fn set_scale(&mut self, scale: f64) -> Result<(), Error> {
        take_scale(&mut attached(self, "set_scale")?, "set_scale", scale)
    }

    fn focus(&mut self, focused: bool) {
        if let Some(mut gui) = self.gui() {
            gui.focus(focused);
        }
    }

    fn key(&mut self, event: &KeyboardEvent, down: bool) -> bool {
        self.gui().is_some_and(|mut gui| {
            let handled = if down {
                gui.key_down(event)
            } else {
                gui.key_up(event)
            };
            handled.unwrap_or(false)
        })
    }

    fn close(&mut self) {
        if let Some(mut gui) = self.gui() {
            gui.destroy();
        }
    }
}
