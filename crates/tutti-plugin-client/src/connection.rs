//! One server process and the three threads that serve it.
//!
//! The app's handles share a [`Connection`]; the threads share only [`Shared`], so the last handle's drop is the end of
//! the server wherever it happens. The reader thread makes handles (a loaded plugin) from a `Weak`, and may be where
//! the last one is dropped (by a wake, or with an answer nobody takes): the drop then leaves that thread to end by
//! itself.

use std::collections::HashMap;
use std::io::Write;
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tutti_ipc_channel::{
    HandleSender, OwnedHandle, Receiver as ChannelReceiver, ShutdownHandle, channel,
};
use tutti_ipc_exchange::DisconnectHandle;
use tutti_plugin_types::{
    Activation, ControllerCounts, Error, ErrorKind, Failed, InstanceId, Notice,
};

use crate::Reply;
use crate::group::{Group, Leader};
use crate::heard::Heard;
use crate::reply;
use tutti_plugin_types::Wake;
use tutti_plugin_wire as wire;
use tutti_plugin_wire::{
    Answer, Ask, Hello, MAX_MESSAGE, Message, PROTOCOL, Request, SERVER_FLAG, VERSION,
};

/// How long a server whose channel has ended has to exit before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(1);

pub(crate) struct Connection {
    shared: Arc<Shared>,
    stop: ShutdownHandle,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

struct Shared {
    group: Group,
    /// The server's process id.
    id: u32,
    exit: OnceLock<ExitStatus>,
    /// Locked for map and queue work alone: nothing of the app's runs or is dropped under it.
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// To the writer thread; `None` once the server has ended.
    queue: Option<Sender<(Vec<u8>, Vec<OwnedHandle>)>>,
    last_call: u64,
    calls: HashMap<u64, Call>,
    plugins: HashMap<InstanceId, Plugin>,
    /// What ends the waits of each processor, for when the server has ended. An entry whose processor is gone is
    /// dropped with the next one added.
    exchanges: Vec<(DisconnectHandle, Weak<()>)>,
    /// What is set once the server has ended, for what reads it with no lock.
    ended: Vec<Weak<AtomicBool>>,
}

impl State {
    /// Tells what waits on the server, or reads of it with no lock, that it has ended.
    fn end(exchanges: Vec<(DisconnectHandle, Weak<()>)>, ended: Vec<Weak<AtomicBool>>) {
        for flag in ended.iter().filter_map(Weak::upgrade) {
            flag.store(true, Ordering::Release);
        }
        for (exchange, _) in exchanges {
            exchange.disconnect();
        }
    }
}

/// A request that has no answer yet.
struct Call {
    name: &'static str,
    wake: Option<Wake>,
    answer: Box<dyn FnOnce(Result<Answer, Error>) + Send>,
}

/// Where the messages about an object of the server's that is no plugin go. It runs on the reader thread, with
/// nothing locked.
pub(crate) type Sink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// What has arrived for a plugin, or for another object of the server's that has a wake.
struct Plugin {
    wake: Option<Wake>,
    sink: Option<Sink>,
    notices: Vec<Notice>,
    /// What the server last said of the active plugin.
    status: Option<(Activation, ControllerCounts)>,
    /// What the notices keep up of its last activation.
    heard: Option<Heard>,
    /// What the server last said of its editor.
    editor_open: bool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn exit(&self) -> Option<ExitStatus> {
        self.exit.get().copied()
    }
}

impl Connection {
    pub(crate) fn spawn(program: &Path, timeout: Duration) -> Result<Arc<Connection>, Error> {
        let failed = |what: &str, e: std::io::Error| {
            let kind = match e.kind() {
                std::io::ErrorKind::NotFound => ErrorKind::NotFound,
                _ => ErrorKind::Io,
            };
            Error::new(kind, format!("spawn: {what}")).with_source(e)
        };
        let (sender, receiver, child_end) =
            channel(MAX_MESSAGE).map_err(|e| failed("no channel", e))?;
        let stop = receiver.shutdown_handle();
        let mut command = Command::new(program);
        command.arg(SERVER_FLAG).stdin(Stdio::piped());
        let share = child_end.share_with(&mut command);
        let (mut leader, group) = Group::spawn(command)
            .map_err(|e| failed(&format!("{} did not start", program.display()), e))?;
        let stdin = leader.take_stdin();
        let handles = share.handles(leader.child());

        let (queue, queued) = mpsc::channel();
        let shared = Arc::new(Shared {
            group,
            id: leader.id(),
            exit: OnceLock::new(),
            state: Mutex::new(State {
                queue: Some(queue),
                ..State::default()
            }),
        });
        // From here a failure drops the connection, which kills the server and ends the threads that started.
        let mut connection = Connection {
            shared: Arc::clone(&shared),
            stop: stop.clone(),
            reader: None,
            writer: None,
        };
        let (exited, on_exit) = mpsc::sync_channel(1);
        let waiter = {
            let (shared, stop) = (Arc::clone(&shared), stop.clone());
            // Not joined: it ends when the OS gives the child back, which no drop waits for.
            thread::Builder::new()
                .name("tp-server-wait".to_owned())
                .spawn(move || wait(&shared, leader, &stop, &exited))
        };
        waiter.map_err(|e| {
            shared.group.kill();
            failed("no thread to wait for the server", e)
        })?;
        let (hello, greeted) = mpsc::sync_channel(1);
        let reader = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("tp-server-read".to_owned())
                .spawn(move || read(&shared, receiver, &hello, &on_exit))
        };
        connection.reader = Some(reader.map_err(|e| failed("no thread to read", e))?);
        let writer = thread::Builder::new()
            .name("tp-server-write".to_owned())
            .spawn(move || write(sender, &queued, &stop));
        connection.writer = Some(writer.map_err(|e| failed("no thread to write", e))?);

        let handles = handles.map_err(|e| {
            Error::new(ErrorKind::Io, "spawn: the server did not get the channel").with_source(e)
        })?;
        if let Some(mut stdin) = stdin {
            // A server that is gone already is found by the wait for its first message. The pipe closes here: a
            // plugin that reads its standard input finds its end.
            let _ = writeln!(stdin, "{handles}");
        }
        let hello = match greeted.recv_timeout(timeout) {
            Ok(hello) => hello?,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(Error::new(
                    ErrorKind::TimedOut,
                    "spawn: the server sent no first message in time",
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(gone("spawn", shared.exit())),
        };
        if hello.protocol != PROTOCOL || hello.version != VERSION {
            return Err(Error::new(
                ErrorKind::Incompatible,
                format!(
                    "spawn: the server speaks protocol {} of version {}, this client protocol {PROTOCOL} of version \
                     {VERSION}",
                    hello.protocol, hello.version
                ),
            ));
        }
        Ok(Arc::new(connection))
    }

    pub(crate) fn kill(&self) {
        self.shared.group.kill();
    }

    pub(crate) fn exit(&self) -> Option<ExitStatus> {
        self.shared.exit()
    }

    /// Records a plugin that is to be loaded, so that what arrives for it has a place.
    pub(crate) fn add(&self, plugin: InstanceId, wake: Option<Wake>) {
        let added = Plugin {
            wake,
            sink: None,
            notices: Vec::new(),
            status: None,
            heard: None,
            editor_open: false,
        };
        self.shared.state().plugins.insert(plugin, added);
    }

    /// Records an object whose messages go to `sink`, after which `wake` runs.
    #[cfg(feature = "ara")]
    pub(crate) fn add_sink(&self, object: InstanceId, wake: Option<Wake>, sink: Sink) {
        self.add(object, wake);
        if let Some(added) = self.shared.state().plugins.get_mut(&object) {
            added.sink = Some(sink);
        }
    }

    /// The wake of `plugin`.
    #[cfg(feature = "ara")]
    pub(crate) fn wake_of(&self, plugin: InstanceId) -> Option<Wake> {
        let state = self.shared.state();
        state.plugins.get(&plugin).and_then(|p| p.wake.clone())
    }

    /// Queues a request that has no answer. What cannot be queued is for a server that has ended, or is longer than a
    /// message may be.
    #[cfg(feature = "ara")]
    pub(crate) fn tell(&self, target: InstanceId, ask: Ask<'_>) -> Result<(), Error> {
        let name = ask.name();
        let call = {
            let mut state = self.shared.state();
            state.last_call += 1;
            state.last_call
        };
        let request = Request {
            call,
            plugin: target,
            ask,
        };
        let message = wire::encode(name, &request)?;
        match &self.shared.state().queue {
            Some(queue) => {
                // A writer that has stopped has ended the channel.
                let _ = queue.send((message, Vec::new()));
                Ok(())
            }
            None => Err(gone(name, self.shared.exit())),
        }
    }

    pub(crate) fn remove(&self, plugin: InstanceId) {
        let removed = self.shared.state().plugins.remove(&plugin);
        // Dropped with the lock free: its wake is the app's.
        drop(removed);
    }

    pub(crate) fn take_notices(&self, plugin: InstanceId) -> Vec<Notice> {
        self.shared
            .state()
            .plugins
            .get_mut(&plugin)
            .map(|plugin| {
                let mut notices = mem::take(&mut plugin.notices);
                // Stable: what the plugin's user did stays in the order it happened.
                notices.sort_by_key(rank);
                notices
            })
            .unwrap_or_default()
    }

    /// Puts `older`, taken from `plugin`'s notices, back ahead of those that have arrived since.
    pub(crate) fn give_back(&self, plugin: InstanceId, older: Vec<Notice>) {
        if let Some(plugin) = self.shared.state().plugins.get_mut(&plugin) {
            let newer = mem::replace(&mut plugin.notices, older);
            for notice in newer {
                add_notice(&mut plugin.notices, notice);
            }
        }
    }

    /// Lets the server's process take the foreground ([`tutti_plugin_child::allow_foreground`]).
    pub(crate) fn allow_foreground(&self) {
        tutti_plugin_child::allow_foreground(self.shared.id);
    }

    /// Whether the editor of `plugin` is open, as last heard; false once the server has ended.
    pub(crate) fn editor_open(&self, plugin: InstanceId) -> bool {
        let state = self.shared.state();
        self.shared.exit().is_none() && state.plugins.get(&plugin).is_some_and(|p| p.editor_open)
    }

    /// The activation and the controller's counts, as last heard.
    pub(crate) fn status(&self, plugin: InstanceId) -> Option<(Activation, ControllerCounts)> {
        self.shared
            .state()
            .plugins
            .get(&plugin)
            .and_then(|plugin| plugin.status.clone())
    }

    /// Keeps `heard` up with what the server says of `plugin` from here on, ending its gestures with the server. The
    /// notices not yet taken, from before the plugin was activated and while it was, are heard now.
    pub(crate) fn hear(&self, plugin: InstanceId, heard: Heard) {
        let mut state = self.shared.state();
        // Under the lock the exit watcher takes after it has recorded the exit.
        if self.shared.exit().is_some() {
            heard.gestures.close();
        }
        if let Some(plugin) = state.plugins.get_mut(&plugin) {
            plugin
                .notices
                .iter()
                .for_each(|notice| heard.notice(notice));
            plugin.heard = Some(heard);
        }
    }

    /// Sets `flag` when the server ends; at once if it has.
    #[cfg(feature = "ara")]
    pub(crate) fn flag_gone(&self, flag: Weak<AtomicBool>) {
        let mut state = self.shared.state();
        // Under the lock the exit watcher takes after it has recorded the exit.
        if self.shared.exit().is_some() {
            if let Some(flag) = flag.upgrade() {
                flag.store(true, Ordering::Release);
            }
        } else {
            state.ended.retain(|flag| flag.strong_count() > 0);
            state.ended.push(flag);
        }
    }

    /// Ends the waits of `exchange`'s end here, whose thread or processor has the other end of `alive`, when the
    /// server ends; at once if it has.
    pub(crate) fn watch(&self, exchange: DisconnectHandle, alive: Weak<()>) {
        let mut state = self.shared.state();
        // Under the lock the exit watcher takes after it has recorded the exit.
        if self.shared.exit().is_some() {
            exchange.disconnect();
        } else {
            state
                .exchanges
                .retain(|(_, alive)| alive.strong_count() > 0);
            state.exchanges.push((exchange, alive));
        }
    }

    /// The failed answer of a call that consumed `value`, given back here.
    pub(crate) fn refused<T, V>(
        self: &Arc<Connection>,
        value: V,
        error: Error,
    ) -> Reply<T, Failed<Option<V>>> {
        let failed = Failed::new(Some(value), error);
        Reply::failed(failed, Arc::clone(self), reply::taken_failed)
    }

    /// Queues `ask` about `plugin`. `take` makes the reply's value of the answer, on the reader thread, or here when
    /// the request cannot be sent.
    pub(crate) fn ask<T: Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
        take: impl FnOnce(Result<Answer, Error>) -> Result<T, Error> + Send + 'static,
    ) -> Reply<T> {
        self.ask_as(plugin, ask, Vec::new(), reply::taken, take)
    }

    /// [ ` a s k ` ] ( S e l f : : a s k )
    ///
    /// w i t h
    ///
    /// O S
    ///
    /// h a n d l e s
    ///
    /// t h a t
    ///
    /// t r a v e l
    ///
    /// w i t h
    ///
    /// t h e
    ///
    /// r e q u e s t ,
    ///
    /// f o r
    ///
    /// a
    ///
    /// r e p l y
    ///
    /// w h o s e
    ///
    /// e r r o r
    ///
    /// i s
    ///
    /// n o t
    ///
    /// [ ` E r r o r ` ] .
    ///
    /// ` t a k e n `
    ///
    /// i s
    ///
    /// t h e
    ///
    /// e r r o r
    ///
    /// o f
    ///
    /// a n
    ///
    /// a n s w e r
    ///
    /// t h a t
    ///
    /// w a s
    ///
    /// t a k e n
    ///
    /// a l r e a d y .
    pub(crate) fn ask_as<T: Send + 'static, E: Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
        taken: fn() -> E,
        take: impl FnOnce(Result<Answer, Error>) -> Result<T, E> + Send + 'static,
    ) -> Reply<T, E> {
        let (value, reply) = mpsc::sync_channel(1);
        let answer = move |answer| {
            // A reply that was dropped gives the value back, and it is dropped here.
            let _ = value.send(take(answer));
        };
        if let Err((answer, error)) = self.send(plugin, ask, handles, Box::new(answer)) {
            answer(Err(error));
        }
        Reply::new(reply, Arc::clone(self), taken)
    }

    #[expect(clippy::type_complexity, reason = "the answer is handed back with why")]
    fn send(
        &self,
        plugin: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
        answer: Box<dyn FnOnce(Result<Answer, Error>) + Send>,
    ) -> Result<(), (Box<dyn FnOnce(Result<Answer, Error>) + Send>, Error)> {
        let name = ask.name();
        let call = {
            let mut state = self.shared.state();
            state.last_call += 1;
            state.last_call
        };
        let message = match wire::encode(name, &Request { call, plugin, ask }) {
            Ok(message) => message,
            Err(error) => return Err((answer, error)),
        };
        let mut state = self.shared.state();
        let wake = state.plugins.get(&plugin).and_then(|p| p.wake.clone());
        match &state.queue {
            Some(queue) => {
                // A writer that has stopped has ended the channel, and the reader then answers this call.
                let _ = queue.send((message, handles));
                state.calls.insert(call, Call { name, wake, answer });
                Ok(())
            }
            None => {
                drop(state);
                Err((answer, gone(name, self.shared.exit())))
            }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.group.kill();
        self.stop.shutdown();
        // Nothing is left to answer: every reply keeps the connection. The wakes are not run.
        let (left, exchanges, ended) = {
            let mut state = self.shared.state();
            (
                (
                    state.queue.take(),
                    mem::take(&mut state.calls),
                    mem::take(&mut state.plugins),
                ),
                mem::take(&mut state.exchanges),
                mem::take(&mut state.ended),
            )
        };
        // The exit watcher may find these gone, so they are told here.
        State::end(exchanges, ended);
        drop(left);
        let this = thread::current().id();
        for thread in [self.writer.take(), self.reader.take()]
            .into_iter()
            .flatten()
        {
            if thread.thread().id() != this {
                // Neither thread has a panic to report: a wake's is caught.
                let _ = thread.join();
            }
        }
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("exit", &self.shared.exit())
            .finish_non_exhaustive()
    }
}

fn gone(call: &str, exit: Option<ExitStatus>) -> Error {
    let how = exit.map_or_else(String::new, |status| format!(" ({status})"));
    Error::new(
        ErrorKind::Gone,
        format!("{call}: the server has ended{how}"),
    )
}

/// The exit watcher: end of file alone does not tell, as another process may keep the server's end of the channel open.
fn wait(shared: &Shared, mut leader: Leader, stop: &ShutdownHandle, exited: &SyncSender<()>) {
    if let Ok(status) = shared.group.wait(&mut leader) {
        let _ = shared.exit.set(status);
    }
    stop.shutdown();
    // Every processor that waits, however long its deadline, is told at once.
    let mut state = shared.state();
    // First: a caller whose wait ends finds no gesture open.
    for heard in state.plugins.values().filter_map(|p| p.heard.as_ref()) {
        heard.gestures.close();
    }
    let (exchanges, ended) = (mem::take(&mut state.exchanges), mem::take(&mut state.ended));
    State::end(exchanges, ended);
    drop(state);
    // The reader may be gone, and then nothing waits for this.
    let _ = exited.send(());
}

fn write(
    mut channel: HandleSender,
    queued: &Receiver<(Vec<u8>, Vec<OwnedHandle>)>,
    stop: &ShutdownHandle,
) {
    for (message, handles) in queued {
        if channel.send_with_handles(&message, &handles).is_err() {
            stop.shutdown();
            break;
        }
    }
}

fn read(
    shared: &Shared,
    mut channel: ChannelReceiver,
    hello: &SyncSender<Result<Hello, Error>>,
    on_exit: &Receiver<()>,
) {
    let mut message = Vec::new();
    let mut next = |message: &mut Vec<u8>| channel.recv(message).is_ok();
    let first = next(&mut message).then(|| wire::decode::<Hello>(&message));
    match first {
        Some(Ok(first)) => {
            let _ = hello.send(Ok(first));
            while next(&mut message) {
                let Ok(message) = wire::decode::<Message>(&message) else {
                    break;
                };
                arrived(shared, message);
            }
        }
        Some(Err(error)) => {
            let _ = hello.send(Err(Error::new(
                ErrorKind::Incompatible,
                "spawn: the server's first message is not one",
            )
            .with_source(error)));
        }
        None => {}
    }

    // The channel has ended. The process goes too, and what waits is answered once it has. A server that is ending
    // by itself is given the time to, so that its status says how; one that stays is killed.
    if on_exit.recv_timeout(EXIT_GRACE).is_err() {
        shared.group.kill();
        // Only a process the OS does not give back runs this out, and no drop waits for one.
        let _ = on_exit.recv_timeout(EXIT_GRACE);
    }
    let (calls, wakes) = {
        let mut state = shared.state();
        state.queue = None;
        let wakes: Vec<Wake> = state
            .plugins
            .values()
            .filter_map(|p| p.wake.clone())
            .collect();
        (mem::take(&mut state.calls), wakes)
    };
    for call in calls.into_values() {
        (call.answer)(Err(gone(call.name, shared.exit())));
        raise(call.wake);
    }
    wakes.into_iter().for_each(|wake| raise(Some(wake)));
}

fn arrived(shared: &Shared, message: Message) {
    match message {
        Message::Answer { call, answer, .. } => {
            let call = shared.state().calls.remove(&call);
            // A call with no entry is one nothing waits for.
            if let Some(call) = call {
                (call.answer)(answer);
                raise(call.wake);
            }
        }
        Message::Notices { plugin, notices } => {
            let wake = shared.state().plugins.get_mut(&plugin).and_then(|plugin| {
                for notice in notices {
                    if let Some(heard) = &plugin.heard {
                        heard.notice(&notice);
                    }
                    add_notice(&mut plugin.notices, notice);
                }
                plugin.wake.clone()
            });
            raise(wake);
        }
        Message::Ara { target, body } => {
            let to = shared
                .state()
                .plugins
                .get(&target)
                .map(|object| (object.sink.clone(), object.wake.clone()));
            if let Some((sink, wake)) = to {
                if let Some(sink) = sink {
                    sink(&body);
                }
                raise(wake);
            }
        }
        Message::Status {
            plugin,
            activation,
            counts,
        } => {
            if let Some(plugin) = shared.state().plugins.get_mut(&plugin) {
                plugin.status = Some((activation, counts));
            }
        }
        Message::Editor { plugin, open } => {
            if let Some(plugin) = shared.state().plugins.get_mut(&plugin) {
                plugin.editor_open = open;
            }
        }
    }
}

/// Where a take in process puts `notice`: each level in its place, then what the plugin's user did. The server takes
/// as the plugin raises, so what one take of the client's gets has come in several of the server's.
fn rank(notice: &Notice) -> u8 {
    match notice {
        Notice::Restart(_) => 0,
        Notice::ParamsChanged { .. } => 1,
        Notice::PortsRenamed => 2,
        Notice::TailChanged(_) => 3,
        Notice::StateDirty => 4,
        Notice::ProcessRequested => 5,
        Notice::FlushRequested => 6,
        Notice::EditorRequested => 7,
        Notice::EditorResize(_) => 8,
        Notice::EditorClosed => 9,
        _ => 10,
    }
}

/// Adds `notice` to those not yet taken, as one take in process gives them: what the plugin's user did stays in order,
/// and every other notice is there once, with what each time said of it. A refused value is there once per parameter.
fn add_notice(waiting: &mut Vec<Notice>, notice: Notice) {
    let in_order = matches!(
        notice,
        Notice::Edit { .. } | Notice::EditGroupBegin | Notice::EditGroupEnd
    );
    let same = waiting.iter_mut().find(|w| match (&**w, &notice) {
        (Notice::SetRefused { id }, Notice::SetRefused { id: other }) => id == other,
        (w, notice) => !in_order && mem::discriminant(w) == mem::discriminant(notice),
    });
    match (same, notice) {
        (None, notice) => waiting.push(notice),
        (Some(Notice::Restart(why)), Notice::Restart(more)) => *why |= more,
        (
            Some(Notice::ParamsChanged { values, info }),
            Notice::ParamsChanged {
                values: more_values,
                info: more_info,
            },
        ) => {
            *values |= more_values;
            *info |= more_info;
        }
        (Some(old), notice) => *old = notice,
    }
}

/// Runs a wake. A panic in it is the app's, and must not end the thread that completes the replies.
fn raise(wake: Option<Wake>) {
    if let Some(wake) = wake {
        let _ = catch_unwind(AssertUnwindSafe(|| wake()));
    }
}

#[cfg(test)]
mod tests;
