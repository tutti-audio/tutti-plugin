//! The plugins of this server and the answers to what the client asks of them, all on the main thread.

use std::collections::HashMap;
use std::sync::mpsc::Sender;

use tutti_ipc_channel::Sender as Channel;
use tutti_plugin_client::wire::{self, Answer, Ask, Hello, Message, PROTOCOL, Request, VERSION};
use tutti_plugin_client::{Error, ErrorKind, InstanceId};
use tutti_plugin_host::{Host, Load, Plugin};
use tutti_rt_main_thread::MainThreadMarker;

use crate::Event;

pub(crate) struct Plugins {
    main: MainThreadMarker,
    channel: Channel,
    queue: Sender<Event>,
    /// By the client's ids.
    plugins: HashMap<InstanceId, Plugin>,
}

impl Plugins {
    pub(crate) fn new(main: MainThreadMarker, channel: Channel, queue: Sender<Event>) -> Plugins {
        Plugins {
            main,
            channel,
            queue,
            plugins: HashMap::new(),
        }
    }

    /// Sends the first message, which says what this server speaks; false when it cannot be.
    pub(crate) fn greet(&mut self) -> bool {
        let hello = Hello {
            protocol: PROTOCOL,
            version: VERSION.to_owned(),
        };
        wire::encode("hello", &hello).is_ok_and(|bytes| self.channel.send(&bytes).is_ok())
    }

    /// Answers one request; false for one that cannot be read. A client that is gone is found by the reader.
    pub(crate) fn request(&mut self, message: &[u8]) -> bool {
        let Ok(Request { call, plugin, ask }) = wire::decode(message) else {
            return false;
        };
        let name = ask.name();
        let answer = self.answer(plugin, ask);
        // As an app takes after each of its own calls: a notice raised on this thread runs no wake.
        self.notices(plugin);
        let message = Message::Answer {
            call,
            plugin,
            answer,
        };
        let bytes = wire::encode(name, &message).or_else(|error| {
            wire::encode(
                name,
                &Message::Answer {
                    call,
                    plugin,
                    answer: Err(error),
                },
            )
        });
        if let Ok(bytes) = bytes {
            let _ = self.channel.send(&bytes);
        }
        true
    }

    /// Takes what `plugin` told its host and sends it.
    pub(crate) fn notices(&mut self, plugin: InstanceId) {
        let Some(loaded) = self.plugins.get_mut(&plugin) else {
            return;
        };
        let notices = loaded.take_notices();
        if notices.is_empty() {
            return;
        }
        if let Ok(bytes) = wire::encode("notices", &Message::Notices { plugin, notices }) {
            let _ = self.channel.send(&bytes);
        }
    }

    fn answer(&mut self, id: InstanceId, ask: Ask<'_>) -> Result<Answer, Error> {
        let name = ask.name();
        let closed = || Error::new(ErrorKind::Gone, format!("{name}: the plugin is closed"));
        if let Ask::Load {
            file,
            id: plugin,
            host_name,
            host_version,
        } = ask
        {
            let queue = self.queue.clone();
            let host = Host::new(host_name, host_version).with_wake(move || {
                // The main loop is gone only when the process is ending.
                let _ = queue.send(Event::Wake(id));
            });
            let loaded = Load::new(file, &plugin, host).run(self.main)?;
            self.plugins.insert(id, loaded);
            return Ok(Answer::Loaded);
        }
        let mut plugin = self.plugins.remove(&id).ok_or_else(closed)?;
        let answer = match ask {
            // An inactive plugin has no audio thread to be busy on; one that says so is dropped.
            Ask::Close => {
                return plugin
                    .close()
                    .map(Answer::Closed)
                    .map_err(|failed| failed.into_parts().1);
            }
            Ask::Ports => plugin.ports().map(Answer::Ports),
            Ask::Params => plugin.params().map(Answer::Params),
            Ask::Save => plugin.save().map(Answer::Saved),
            Ask::Restore(state) => plugin.restore(&state).map(|()| Answer::Restored),
            Ask::Load { .. } => Err(Error::new(ErrorKind::InvalidInput, "load: answered above")),
        };
        self.plugins.insert(id, plugin);
        answer
    }
}
