//! One server process and the three threads that serve it.
//!
//! The app's handles share a [`Connection`]; the threads share only [`Shared`], so the last handle's drop is the end of
//! the server wherever it happens. The reader thread makes handles (a loaded plugin) from a `Weak`, and may be where
//! the last one is dropped (by a wake, or with an answer nobody takes): the drop then leaves that thread to end by
//! itself.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, MutexGuard, OnceLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tutti_ipc_channel::{
    HandleSender, OwnedHandle, Receiver as ChannelReceiver, ShutdownHandle, channel,
};
use tutti_ipc_exchange::DisconnectHandle;
use tutti_plugin_types::{
    ControllerCounts, EditKind, Error, ErrorKind, Failed, InstanceId, Notice, Notices, ParamId,
};
use tutti_rt_lock::Mutex;
use tutti_units::Normalized;

use crate::Reply;
use crate::answer::FromAnswer;
use crate::group::{Group, Leader};
use crate::notice_tracker::NoticeTracker;
use crate::reply::{self, Taken};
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
    /// The parameter whose value an [`Ask::Tell`] carries.
    sets: Option<(InstanceId, ParamId)>,
}

/// The last [`Ask::Tell`] queued for a parameter that has no answer yet.
struct Sent {
    call: u64,
    /// A later value, to follow it.
    next: Option<Normalized>,
}

/// Where the messages about an object of the server's that is no plugin go. It runs on the reader thread, with
/// nothing locked.
pub(crate) type Sink = Arc<dyn Fn(wire::ara::Notify) + Send + Sync>;

/// What has arrived for a plugin, or for another object of the server's that has a wake.
struct Plugin {
    wake: Option<Wake>,
    sink: Option<Sink>,
    notices: Notices,
    /// What the server last said of the active plugin.
    counts: ControllerCounts,
    /// What the notices keep up of its last activation.
    tracker: Option<NoticeTracker>,
    /// What the server last said of its editor.
    editor_open: bool,
    /// The parameters whose value is on its way to the controller.
    sets: BTreeMap<ParamId, Sent>,
}

/// The values of an active plugin's controller. At most one request is on its way for each parameter, and the latest
/// value waits for its answer, so what waits is bounded by the number of parameters however long the server takes.
/// Any other request about the plugin takes what waits ahead of it, since it may read those values.
impl State {
    fn set_value(&mut self, plugin: InstanceId, id: ParamId, value: Normalized) {
        let sent = self.plugins.get_mut(&plugin);
        match sent.and_then(|plugin| plugin.sets.get_mut(&id)) {
            Some(sent) => sent.next = Some(value),
            None => self.send_value(plugin, id, value),
        }
    }

    fn send_value(&mut self, plugin: InstanceId, id: ParamId, value: Normalized) {
        self.last_call += 1;
        let call = self.last_call;
        let request = Request {
            call,
            plugin,
            ask: Ask::Tell { id, value },
        };
        // A request of a few bytes is encoded.
        let Ok(message) = wire::encode(request.ask.name(), &request) else {
            return;
        };
        let (Some(queue), Some(entry)) = (&self.queue, self.plugins.get_mut(&plugin)) else {
            return;
        };
        // A writer that has stopped has ended the channel.
        let _ = queue.send((message, Vec::new()));
        entry.sets.insert(id, Sent { call, next: None });
        let waiting = Call {
            name: request.ask.name(),
            wake: entry.wake.clone(),
            // Nothing waits for the answer: a refusal is a notice.
            answer: Box::new(|_| {}),
            sets: Some((plugin, id)),
        };
        self.calls.insert(call, waiting);
    }

    /// Records what `plugin` told its host, and returns its wake.
    fn notices(&mut self, plugin: InstanceId, notices: Vec<Notice>) -> Option<Wake> {
        let plugin = self.plugins.get_mut(&plugin)?;
        for notice in notices {
            if let Some(tracker) = &plugin.tracker
                && tracker.notice(&notice)
            {
                for sent in plugin.sets.values_mut() {
                    sent.next = None;
                }
            }
            // An edit of the plugin's user is newer than a value that waits to be sent.
            if let Notice::Edit {
                id,
                kind: EditKind::Value(_),
            } = notice
                && let Some(sent) = plugin.sets.get_mut(&id)
            {
                sent.next = None;
            }
            plugin.notices.push(notice);
        }
        plugin.wake.clone()
    }

    /// Queues every value of `plugin`'s that waits.
    fn send_waiting(&mut self, plugin: InstanceId) {
        let Some(entry) = self.plugins.get_mut(&plugin) else {
            return;
        };
        let waiting: Vec<(ParamId, Normalized)> = entry
            .sets
            .iter_mut()
            .filter_map(|(&id, sent)| Some((id, sent.next.take()?)))
            .collect();
        for (id, value) in waiting {
            self.send_value(plugin, id, value);
        }
    }

    /// `call`, which set `id`, is answered: the value that waits for it goes.
    fn value_answered(&mut self, plugin: InstanceId, id: ParamId, call: u64) {
        let Some(entry) = self.plugins.get_mut(&plugin) else {
            return;
        };
        // An earlier one than the last queued leaves it on its way.
        if entry.sets.get(&id).is_none_or(|sent| sent.call != call) {
            return;
        }
        if let Some(value) = entry.sets.remove(&id).and_then(|sent| sent.next) {
            self.send_value(plugin, id, value);
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock()
    }

    fn exit_status(&self) -> Option<ExitStatus> {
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
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(gone("spawn", shared.exit_status()));
            }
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

    pub(crate) fn exit_status(&self) -> Option<ExitStatus> {
        self.shared.exit_status()
    }

    /// Records a plugin that is to be loaded, so that what arrives for it has a place.
    pub(crate) fn add(&self, plugin: InstanceId, wake: Option<Wake>) {
        let added = Plugin {
            wake,
            sink: None,
            notices: Notices::default(),
            counts: ControllerCounts::default(),
            tracker: None,
            editor_open: false,
            sets: BTreeMap::new(),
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
            None => Err(gone(name, self.shared.exit_status())),
        }
    }

    /// Gives the controller of the active `plugin` a value, without waiting. A value that follows one not yet
    /// answered replaces the one that waits.
    pub(crate) fn set_value(&self, plugin: InstanceId, id: ParamId, value: Normalized) {
        self.shared.state().set_value(plugin, id, value);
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
                let taken = mem::take(&mut plugin.notices);
                plugin.notices.add_lost(taken.lost());
                taken.into_vec()
            })
            .unwrap_or_default()
    }

    /// Puts `older`, taken from `plugin`'s notices, back ahead of those that have arrived since.
    pub(crate) fn give_back(&self, plugin: InstanceId, older: Vec<Notice>) {
        if let Some(plugin) = self.shared.state().plugins.get_mut(&plugin) {
            let newer = mem::replace(&mut plugin.notices, older.into_iter().collect());
            plugin.notices.add_lost(newer.lost());
            plugin.notices.extend(newer);
        }
    }

    /// Lets the server's process take the foreground ([`tutti_plugin_child::allow_foreground`]).
    pub(crate) fn allow_foreground(&self) {
        tutti_plugin_child::allow_foreground(self.shared.id);
    }

    /// Whether the editor of `plugin` is open, as last heard; false once the server has ended.
    pub(crate) fn editor_open(&self, plugin: InstanceId) -> bool {
        let state = self.shared.state();
        self.shared.exit_status().is_none()
            && state.plugins.get(&plugin).is_some_and(|p| p.editor_open)
    }

    /// The counts of `plugin`'s controller, as last told, with the notices that did not fit here.
    pub(crate) fn counts(&self, plugin: InstanceId) -> ControllerCounts {
        self.shared
            .state()
            .plugins
            .get(&plugin)
            .map(|plugin| {
                let mut counts = plugin.counts;
                counts.notices_lost += plugin.notices.lost();
                counts
            })
            .unwrap_or_default()
    }

    /// Keeps `tracker` up with what the server says of `plugin` from here on, ending its gestures with the server. The
    /// notices not yet taken, from before the plugin was activated and while it was, are given to it now.
    pub(crate) fn track(&self, plugin: InstanceId, tracker: NoticeTracker) {
        let mut state = self.shared.state();
        // Under the lock the exit watcher takes after it has recorded the exit.
        if self.shared.exit_status().is_some() {
            tracker.gestures.close();
        }
        if let Some(plugin) = state.plugins.get_mut(&plugin) {
            plugin.notices.iter().for_each(|notice| {
                tracker.notice(notice);
            });
            plugin.tracker = Some(tracker);
        }
    }

    /// Sets `flag` when the server ends; at once if it has.
    #[cfg(feature = "ara")]
    pub(crate) fn flag_gone(&self, flag: Weak<AtomicBool>) {
        let mut state = self.shared.state();
        // Under the lock the exit watcher takes after it has recorded the exit.
        if self.shared.exit_status().is_some() {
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
        if self.shared.exit_status().is_some() {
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
        Reply::failed(failed, Arc::clone(self))
    }

    /// Queues `ask` about `plugin`. `take` makes the reply's value of the answer, on the reader thread, or here when
    /// the request cannot be sent.
    pub(crate) fn ask<T: Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
        take: impl FnOnce(Result<Answer, Error>) -> Result<T, Error> + Send + 'static,
    ) -> Reply<T> {
        self.ask_as(plugin, ask, Vec::new(), take)
    }

    /// [`ask`](Self::ask), for an answer that is the reply's value.
    pub(crate) fn ask_for<T: FromAnswer + Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
    ) -> Reply<T> {
        let call = ask.name();
        self.ask(plugin, ask, move |answer| {
            T::from_answer(answer?).ok_or_else(|| reply::another(call))
        })
    }

    /// [`ask`](Self::ask) with OS handles that travel with the request, for a reply whose error is not [`Error`].
    pub(crate) fn ask_as<T: Send + 'static, E: Taken + Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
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
        Reply::new(reply, Arc::clone(self))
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
        // Ahead of this request, which may read them.
        state.send_waiting(plugin);
        let wake = state.plugins.get(&plugin).and_then(|p| p.wake.clone());
        match &state.queue {
            Some(queue) => {
                // A writer that has stopped has ended the channel, and the reader then answers this call.
                let _ = queue.send((message, handles));
                let waiting = Call {
                    name,
                    wake,
                    answer,
                    sets: None,
                };
                state.calls.insert(call, waiting);
                Ok(())
            }
            None => {
                drop(state);
                Err((answer, gone(name, self.shared.exit_status())))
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
            .field("exit_status", &self.shared.exit_status())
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
    for tracker in state.plugins.values().filter_map(|p| p.tracker.as_ref()) {
        tracker.gestures.close();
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
        (call.answer)(Err(gone(call.name, shared.exit_status())));
        raise(call.wake);
    }
    wakes.into_iter().for_each(|wake| raise(Some(wake)));
}

fn arrived(shared: &Shared, message: Message) {
    match message {
        Message::Answer { call, answer, .. } => {
            let call = {
                let mut state = shared.state();
                let answered = state.calls.remove(&call);
                if let Some((plugin, id)) = answered.as_ref().and_then(|a| a.sets) {
                    state.value_answered(plugin, id, call);
                }
                answered
            };
            // A call with no entry is one nothing waits for.
            if let Some(call) = call {
                (call.answer)(answer);
                raise(call.wake);
            }
        }
        Message::Notices { plugin, notices } => {
            let wake = shared.state().notices(plugin, notices);
            raise(wake);
        }
        Message::Ara { target, news } => {
            let to = shared
                .state()
                .plugins
                .get(&target)
                .map(|object| (object.sink.clone(), object.wake.clone()));
            if let Some((sink, wake)) = to {
                if let Some(sink) = sink {
                    sink(news);
                }
                raise(wake);
            }
        }
        Message::Status { plugin, counts } => {
            if let Some(plugin) = shared.state().plugins.get_mut(&plugin) {
                plugin.counts = counts;
            }
        }
        Message::Editor { plugin, open } => {
            if let Some(plugin) = shared.state().plugins.get_mut(&plugin) {
                plugin.editor_open = open;
            }
        }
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
