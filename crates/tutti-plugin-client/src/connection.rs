//! The connection to one server, a process or the app's own, and the threads that serve it: three
//! for a process, and no wait thread without one.
//!
//! The app's handles share a [`Connection`]; the threads share only [`Shared`], so the last
//! handle's drop is the end of the server wherever it happens. The reader thread makes handles (a
//! loaded plugin) from a `Weak`, and may be where the last one is dropped (by a notify function, or
//! with an answer nobody takes): the drop then leaves that thread to end by itself.

use crate::values::SharedValues;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tutti_ipc_channel::{
    HandleSender, OwnedHandle, Receiver as ChannelReceiver, ShutdownHandle, channel,
};
use tutti_ipc_exchange::DisconnectHandle;
use tutti_plugin_types::{
    ControllerCounts, EditKind, Error, ErrorKind, Failed, InstanceId, Notice, ParamId, Reply,
};
use tutti_rt_lock::Mutex;
use tutti_units::Normalized;

use crate::answer::FromAnswer;
use crate::front::{Front, Offer, Progress};
use crate::group::{Group, Leader};
use crate::limit_thread;
use crate::notice_tracker::NoticeTracker;
use crate::reply;
use tutti_plugin_types::{Exit, ExitCause, Report, ValueMark};

use crate::reports::ReportQueue;
use crate::watchdog::{CallKind, Timeouts, is_past_limit};
use tutti_plugin_types::Notify;
use tutti_plugin_types::hosting::{self, NoAnswer, ReplySender};
use tutti_plugin_wire as wire;
use tutti_plugin_wire::{
    Answer, Ask, Hello, MAX_MESSAGE, Message, PROTOCOL, SERVER_FLAG, Unnumbered, VERSION,
};

/// On Apple's systems, keeps this crate's channels and starts apart, one at a time, while the
/// guard lives. There a socket or a pipe is made so that a new process inherits it, and only then
/// marked not to be: a start in between would give its server an end of another's channel, and that
/// one would not see its client go. It is held from the making of a channel to the end of the start
/// of its process, which covers the pipe the standard library makes for the start too.
///
/// It cannot cover a process that the app, or a library in it, starts by itself at that moment.
///
/// Linux marks each descriptor as it is made, and on Windows nothing of a channel can be
/// inherited: the standard library keeps its own starts apart, for the handles it makes.
fn keep_starts_apart() -> Option<std::sync::MutexGuard<'static, ()>> {
    static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // The lock holds nothing that a panic could leave half done.
    cfg!(target_vendor = "apple").then(|| STARTING.lock().unwrap_or_else(PoisonError::into_inner))
}

/// How long a server whose channel has ended has to exit before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(1);

pub(crate) struct Connection {
    shared: Arc<Shared>,
    stop: ShutdownHandle,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

/// What serves a connection.
enum ServedBy {
    /// A process the client started.
    Process { group: Group, id: u32 },
    /// A front in the app's own process. There is nothing to kill: the channel is shut instead.
    InApp { stop: ShutdownHandle },
}

pub(crate) struct Shared {
    served_by: ServedBy,
    /// The process's status, once the system has given it.
    exit: OnceLock<ExitStatus>,
    /// How the connection ended, recorded by [`end`](Shared::end): from then on it is over.
    ended: OnceLock<Exit>,
    /// Why the server was killed, [`CAUSE_KILLED`] or [`CAUSE_TIMED_OUT`], or 0.
    kill_cause: AtomicU8,
    state: Mutex<State>,
}

const CAUSE_KILLED: u8 = 1;
const CAUSE_TIMED_OUT: u8 = 2;

impl Shared {
    fn new(served_by: ServedBy, state: State) -> Shared {
        Shared {
            served_by,
            exit: OnceLock::new(),
            ended: OnceLock::new(),
            kill_cause: AtomicU8::new(0),
            state: Mutex::new(state),
        }
    }

    /// Kills the process of a server that is one.
    fn kill_process(&self) {
        if let ServedBy::Process { group, .. } = &self.served_by {
            group.kill();
        }
    }

    /// Waits for the process of a server that is one, and returns its status.
    fn wait_process(&self, leader: &mut Leader) -> Option<ExitStatus> {
        match &self.served_by {
            ServedBy::Process { group, .. } => group.wait(leader).ok(),
            ServedBy::InApp { .. } => None,
        }
    }

    /// Kills the server, for `cause` if nothing ended it before. It never waits, allocates or
    /// frees. A process is killed here. A server in the app's process is only marked: the limit
    /// thread, woken, does the rest ([`finish_kill`](Shared::finish_kill)).
    fn kill(&self, cause: u8) {
        if !self.is_over() && self.exit.get().is_none() {
            let _ = self
                .kill_cause
                .compare_exchange(0, cause, Ordering::AcqRel, Ordering::Acquire);
        }
        match &self.served_by {
            ServedBy::Process { .. } => self.kill_process(),
            ServedBy::InApp { .. } => limit_thread::recheck_limits(),
        }
    }

    /// Ends the connection to a killed server in the app's process, which has no process whose
    /// exit would: closes the channel and tells the processors. The reader then fails the calls.
    fn finish_kill(&self) {
        if let ServedBy::InApp { stop } = &self.served_by
            && !self.is_over()
            && self.kill_cause.load(Ordering::Acquire) != 0
        {
            // After the cause, which the reader records when it finds the channel shut.
            self.end();
            stop.shutdown();
        }
    }

    /// The one place a connection ends: records how, once, and tells every processor that waits,
    /// however long its deadline. It waits for neither the server nor the app.
    fn end(&self) -> Exit {
        // Recorded before the lock: who registers under it finds the record or is found here.
        let exit = *self.ended.get_or_init(|| self.server_exit());
        let mut state = self.state();
        let (exchanges, end_flags) = (
            mem::take(&mut state.exchanges),
            mem::take(&mut state.end_flags),
        );
        State::end(exchanges, end_flags);
        exit
    }

    fn is_over(&self) -> bool {
        self.ended.get().is_some()
    }

    /// Kills a server past a limit.
    fn time_out(&self) {
        self.kill(CAUSE_TIMED_OUT);
        self.finish_kill();
    }

    fn server_exit(&self) -> Exit {
        let cause = match self.kill_cause.load(Ordering::Acquire) {
            CAUSE_KILLED => ExitCause::Killed,
            CAUSE_TIMED_OUT => ExitCause::TimedOut,
            _ => ExitCause::Exited,
        };
        Exit::new(self.exit_status(), cause)
    }
}

/// The errors of a reply whose answer can no longer come, and of a wait that is refused.
pub(crate) type ReplyErrors<E> = (fn() -> E, fn() -> E);

/// A message for the writer's thread.
struct OutgoingMessage(wire::Numbered, Vec<OwnedHandle>);

struct State {
    queue: Option<Sender<OutgoingMessage>>,
    last_call: u64,
    /// The calls on their way, by number. A server that ends fails them in that order.
    calls: BTreeMap<u64, PendingCall>,
    plugins: HashMap<InstanceId, Plugin>,
    exchanges: Vec<(DisconnectHandle, Weak<()>)>,
    end_flags: Vec<Weak<AtomicBool>>,
    timeouts: Timeouts,
    /// The call that asks how long a block is taking.
    block_time_call: Option<u64>,
    /// When it was last asked.
    block_time_asked_at: Instant,
    first_message: FirstMessage,
    /// What a server in the app's process has taken; `None` for a process, whose limits count
    /// from when a call is made.
    progress: Option<Progress>,
    /// Set once the server has ended and every call has failed.
    exit: Option<Exit>,
    exit_reply_senders: Vec<ReplySender<Exit>>,
}

impl State {
    fn new(queue: Sender<OutgoingMessage>) -> State {
        State {
            queue: Some(queue),
            last_call: 0,
            calls: BTreeMap::new(),
            plugins: HashMap::new(),
            exchanges: Vec::new(),
            end_flags: Vec::new(),
            timeouts: Timeouts::new(),
            block_time_call: None,
            block_time_asked_at: Instant::now(),
            first_message: FirstMessage::Received,
            progress: None,
            exit: None,
            exit_reply_senders: Vec::new(),
        }
    }

    fn end(exchanges: Vec<(DisconnectHandle, Weak<()>)>, end_flags: Vec<Weak<AtomicBool>>) {
        for flag in end_flags.iter().filter_map(Weak::upgrade) {
            flag.store(true, Ordering::Release);
        }
        for (exchange, _) in exchanges {
            exchange.disconnect();
        }
    }
}

struct PendingCall {
    name: &'static str,
    kind: CallKind,
    notify: Option<Notify>,
    answer: Box<dyn FnOnce(Result<Answer, Error>) + Send>,
    /// The plugin whose values the call carries.
    values_plugin: Option<InstanceId>,
    /// When its limit counts from: when it was made, or the last answer to an earlier call.
    /// `None` until a server in the app's process is seen to have taken it.
    limit_counts_from: Option<Instant>,
}

/// The server's first message, which has a limit of its own.
#[derive(Clone, Copy)]
enum FirstMessage {
    /// A server in the app's process has not taken the connection yet.
    NotTaken,
    AwaitedSince(Instant),
    Received,
}

/// How many values may wait for one controller before only the latest of each parameter is kept.
const MOST_VALUES_TO_SEND: usize = 1024;

/// A value given to a parameter, with its turn.
type ValueToSend = (ParamId, Normalized, u64);

/// Adds `values` to those that wait. What waits never gets longer than [`MOST_VALUES_TO_SEND`], or
/// than the number of parameters if that is greater, and always ends each parameter on its latest
/// value.
fn add_values_to_send(unsent: &mut Vec<ValueToSend>, values: &[ValueToSend]) {
    unsent.extend_from_slice(values);
    if unsent.len() > MOST_VALUES_TO_SEND {
        let mut seen = HashSet::new();
        unsent.reverse();
        unsent.retain(|&(id, ..)| seen.insert(id));
        unsent.reverse();
    }
}

/// The values on their way to the controller of one active VST 3 plugin or Audio Unit: one message
/// at a time, so that a knob being turned sends no more messages than the server takes.
#[derive(Default)]
struct ValueSends {
    /// In the order they were given, each with its turn, by which the server passes over one that
    /// something newer replaced. All of them, so that a refused one leaves the one before it: only
    /// past [`MOST_VALUES_TO_SEND`] does the latest of each parameter stand for the rest.
    unsent: Vec<ValueToSend>,
    /// The mark of the values given since the last message.
    unsent_mark: Option<u64>,
    /// The calls on their way.
    in_flight: Vec<u64>,
    /// Where a VST 3 value the controller refused is taken out of.
    table: Option<Arc<SharedValues>>,
}

pub(crate) type AraNotifySink = Arc<dyn Fn(wire::ara::Notify) + Send + Sync>;

struct Plugin {
    notify: Option<Notify>,
    ara_sink: Option<AraNotifySink>,
    reports: Arc<ReportQueue>,
    counts: ControllerCounts,
    tracker: Option<NoticeTracker>,
    is_editor_open: bool,
    value_sends: ValueSends,
}

impl Plugin {
    /// Keeps up with `notice` as it arrives, whose value, if it is an edit's, has `turn`. Returns
    /// whether the app is to be told it.
    fn handle_notice(&mut self, notice: &Notice, turn: u64) -> bool {
        if let Notice::TailChanged(tail) = *notice {
            self.reports.set_tail(tail);
        }
        self.tracker
            .as_ref()
            .is_none_or(|tracker| tracker.notice(notice, turn))
    }
}

impl State {
    /// Numbers `request` and queues it, and returns the number; `None` when there is no queue.
    /// The one way into the queue, under the lock that guards it: the numbers are in the order of
    /// the wire, which the limits read them as.
    fn enqueue(&mut self, request: Unnumbered, handles: Vec<OwnedHandle>) -> Option<u64> {
        let queue = self.queue.as_ref()?;
        self.last_call += 1;
        let _ = queue.send(OutgoingMessage(request.number(self.last_call), handles));
        Some(self.last_call)
    }

    /// What the limit of a call made now counts from.
    fn count_new_call_from(&self) -> Option<Instant> {
        match self.progress {
            Some(_) => None,
            None => Some(Instant::now()),
        }
    }

    /// Starts the limits of what a server in the app's process has taken since the last look.
    fn count_what_was_taken(&mut self, now: Instant) {
        let Some(progress) = &self.progress else {
            return;
        };
        if matches!(self.first_message, FirstMessage::NotTaken) && progress.has_taken_connection() {
            self.first_message = FirstMessage::AwaitedSince(now);
        }
        for (&number, call) in &mut self.calls {
            if call.limit_counts_from.is_none() && progress.has_taken(number) {
                call.limit_counts_from = Some(now);
            }
        }
    }

    /// Queues a request that is answered, what waits for the plugin's controller ahead of it.
    /// Gives the answer back when there is no queue.
    #[expect(clippy::type_complexity, reason = "the answer is handed back")]
    fn start_call(
        &mut self,
        plugin: InstanceId,
        (name, kind): (&'static str, CallKind),
        request: Unnumbered,
        handles: Vec<OwnedHandle>,
        answer: Box<dyn FnOnce(Result<Answer, Error>) + Send>,
    ) -> Result<(), Box<dyn FnOnce(Result<Answer, Error>) + Send>> {
        self.send_unsent_values(plugin);
        let notify = self.plugins.get(&plugin).and_then(|p| p.notify.clone());
        let Some(call) = self.enqueue(request, handles) else {
            return Err(answer);
        };
        let pending_call = PendingCall {
            name,
            kind,
            notify,
            answer,
            values_plugin: None,
            limit_counts_from: self.count_new_call_from(),
        };
        self.calls.insert(call, pending_call);
        Ok(())
    }

    /// Values for `plugin`'s controller. With `is_at_once` they go now; without, only ahead of the
    /// next request, so that the server knows of them by what the plugin says in that call.
    fn set_values(
        &mut self,
        plugin: InstanceId,
        mark: u64,
        values: &[(ParamId, Normalized, u64)],
        is_at_once: bool,
    ) {
        let Some(entry) = self.plugins.get_mut(&plugin) else {
            return;
        };
        add_values_to_send(&mut entry.value_sends.unsent, values);
        entry.value_sends.unsent_mark = entry.value_sends.unsent_mark.max(Some(mark));
        if is_at_once && entry.value_sends.in_flight.is_empty() {
            self.send_unsent_values(plugin);
        }
    }

    /// Sends what waits for `plugin`'s controller, ahead of another request.
    fn send_unsent_values(&mut self, plugin: InstanceId) {
        let Some(entry) = self.plugins.get_mut(&plugin) else {
            return;
        };
        let Some(mark) = entry.value_sends.unsent_mark.take() else {
            return;
        };
        let values = mem::take(&mut entry.value_sends.unsent);
        let notify = entry.notify.clone();
        // Values are few, so they are encoded under the lock.
        let ask = Ask::SetValues { mark, values };
        let Ok(request) = Unnumbered::new(plugin, &ask) else {
            return;
        };
        let Some(call) = self.enqueue(request, Vec::new()) else {
            return;
        };
        if let Some(entry) = self.plugins.get_mut(&plugin) {
            entry.value_sends.in_flight.push(call);
        }
        let pending_call = PendingCall {
            name: ask.name(),
            kind: CallKind::from(&ask),
            notify,
            answer: Box::new(|_| {}),
            values_plugin: Some(plugin),
            limit_counts_from: self.count_new_call_from(),
        };
        self.calls.insert(call, pending_call);
    }

    fn finish_value_call(&mut self, plugin: InstanceId, call: u64) {
        let Some(entry) = self.plugins.get_mut(&plugin) else {
            return;
        };
        entry.value_sends.in_flight.retain(|&sent| sent != call);
        if entry.value_sends.in_flight.is_empty() {
            self.send_unsent_values(plugin);
        }
    }

    /// Whether the oldest call of a kind is past its limit.
    fn has_overdue_call(&self, now: Instant) -> bool {
        if let FirstMessage::AwaitedSince(since) = self.first_message
            && let Some(limit) = self.timeouts.spawn
            && is_past_limit(since, limit, now)
        {
            return true;
        }
        let oldest = |kind: CallKind| {
            self.calls
                .iter()
                .filter(|(_, call)| call.kind == kind)
                .min_by_key(|&(&number, _)| number)
        };
        // A menu's item waits for the app's user. What waits behind it is not counted while it does.
        let menu = oldest(CallKind::Menu);
        let is_behind_menu = |number: u64| menu.is_some_and(|(&ahead, _)| number > ahead);
        let busy = oldest(CallKind::Busy).filter(|&(&number, _)| !is_behind_menu(number));
        // What waits behind a busy call is not counted while it does.
        let quick = oldest(CallKind::Quick).filter(|&(&number, _)| {
            !is_behind_menu(number) && busy.is_none_or(|(&ahead, _)| number < ahead)
        });
        // A busy call or a menu's item may be what keeps the server from its answer.
        let deactivate = oldest(CallKind::Deactivate).filter(|_| busy.is_none() && menu.is_none());
        [menu, busy, quick, deactivate]
            .into_iter()
            .flatten()
            .any(|(_, call)| {
                self.timeouts
                    .limit_for(call.kind)
                    .zip(call.limit_counts_from)
                    .is_some_and(|(limit, since)| is_past_limit(since, limit, now))
            })
    }

    /// Checks the limits. Returns an error when one is passed and the server is to be killed, and
    /// asks after a block when that is due.
    fn check_limits(&mut self) -> Result<(), ()> {
        let now = Instant::now();
        self.count_what_was_taken(now);
        if self.has_overdue_call(now) {
            return Err(());
        }
        let Some(limit) = self.timeouts.block else {
            return Ok(());
        };
        if self.block_time_call.is_some()
            || now.saturating_duration_since(self.block_time_asked_at) < limit / 4
        {
            return Ok(());
        }
        self.block_time_asked_at = now;
        let request = Unnumbered::new(InstanceId(0), &Ask::Blocked).ok();
        self.block_time_call = request.and_then(|request| self.enqueue(request, Vec::new()));
        Ok(())
    }
}

impl Shared {
    /// Kills the server if it is past a limit and asks after its block when that is due. Returns
    /// how long until the next check, or `None` while there is no limit to check.
    pub(crate) fn enforce_limits(&self) -> Option<Duration> {
        // A `ServerKiller`'s kill of a server in the app's process is finished here.
        self.finish_kill();
        let mut state = self.state();
        let tick = state
            .timeouts
            .check_interval(!matches!(state.first_message, FirstMessage::Received))?;
        state.queue.as_ref()?;
        // What it asks is queued, never written here: the writer may be stuck.
        if state.check_limits().is_err() {
            drop(state);
            self.time_out();
        }
        Some(tick)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock()
    }

    fn exit_status(&self) -> Option<ExitStatus> {
        self.exit.get().copied()
    }
}

impl Connection {
    /// Starts a server and returns the connection to it at once, with its first message to come.
    pub(crate) fn spawn(
        program: &Path,
        timeouts: Timeouts,
    ) -> Result<(Arc<Connection>, Reply<()>), Error> {
        let failed = |what: &str, e: std::io::Error| {
            let kind = match e.kind() {
                std::io::ErrorKind::NotFound => ErrorKind::NotFound,
                _ => ErrorKind::Io,
            };
            Error::new(kind, format!("spawn: {what}")).with_source(e)
        };
        let apart = keep_starts_apart();
        let (sender, receiver, child_end) =
            channel(MAX_MESSAGE).map_err(|e| failed("no channel", e))?;
        let stop = receiver.shutdown_handle();
        let mut command = Command::new(program);
        command.arg(SERVER_FLAG).stdin(Stdio::piped());
        let share = child_end.share_with(&mut command);
        let (mut leader, group) = Group::spawn(command)
            .map_err(|e| failed(&format!("{} did not start", program.display()), e))?;
        drop(apart);
        let stdin = leader.take_stdin();
        let handles = share.handles(leader.child());

        let (queue, queued) = mpsc::channel();
        let mut state = State::new(queue);
        state.timeouts = timeouts;
        state.first_message = FirstMessage::AwaitedSince(Instant::now());
        let served_by = ServedBy::Process {
            group,
            id: leader.id(),
        };
        let shared = Arc::new(Shared::new(served_by, state));
        // From here a failure drops the connection, which kills the server and ends the threads that started.
        let mut connection = Connection {
            shared: Arc::clone(&shared),
            stop: stop.clone(),
            reader: None,
            writer: None,
        };
        let (exit_sender, exit_receiver) = mpsc::sync_channel(1);
        // Given to the thread once it runs: a server whose thread does not start is reaped here.
        let (leader_sender, leader_receiver) = mpsc::sync_channel(1);
        let waiter = {
            let (shared, stop) = (Arc::clone(&shared), stop.clone());
            // Not joined: it ends when the OS gives the child back, which no drop waits for.
            thread::Builder::new()
                .name("tp-server-wait".to_owned())
                .spawn(move || {
                    if let Ok(leader) = leader_receiver.recv() {
                        wait_for_exit(&shared, leader, &stop, &exit_sender);
                    }
                })
        };
        if let Err(e) = waiter {
            shared.kill_process();
            let _ = shared.wait_process(&mut leader);
            return Err(failed("no thread to wait for the server", e));
        }
        let _ = leader_sender.send(leader);
        // After the wait has its thread, which reaps the server if this one does not start.
        limit_thread::enforce_limits_of(&shared).map_err(|e| {
            shared.kill_process();
            failed("no thread to judge its limits", e)
        })?;
        let (hello, hello_reply) = hosting::channel();
        let reader = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("tp-server-read".to_owned())
                .spawn(move || read_messages(&shared, receiver, hello, Some(&exit_receiver)))
        };
        connection.reader = Some(reader.map_err(|e| failed("no thread to read", e))?);
        let writer = {
            thread::Builder::new()
                .name("tp-server-write".to_owned())
                .spawn(move || write_messages(sender, &queued, &stop))
        };
        connection.writer = Some(writer.map_err(|e| failed("no thread to write", e))?);

        let handles = handles.map_err(|e| {
            Error::new(ErrorKind::Io, "spawn: the server did not get the channel").with_source(e)
        })?;
        if let Some(mut stdin) = stdin {
            // A server that is gone already is found by the wait for its first message. The pipe closes here: a
            // plugin that reads its standard input finds its end.
            let _ = writeln!(stdin, "{handles}");
        }
        Ok((Arc::new(connection), hello_reply))
    }

    /// Offers `front` a connection and returns it at once, with the server's first message to
    /// come.
    pub(crate) fn connect(
        front: &dyn Front,
        timeouts: Timeouts,
    ) -> Result<(Arc<Connection>, Reply<()>), Error> {
        let failed = |what: &str, e: std::io::Error| {
            Error::new(ErrorKind::Io, format!("connect: {what}")).with_source(e)
        };
        // No process is started for this channel, and one started now for another must not have it.
        let apart = keep_starts_apart();
        let (sender, receiver, end) = channel(MAX_MESSAGE).map_err(|e| failed("no channel", e))?;
        drop(apart);
        let stop = receiver.shutdown_handle();
        let progress = Progress::default();
        let (queue, queued) = mpsc::channel();
        let mut state = State::new(queue);
        state.timeouts = timeouts;
        state.first_message = FirstMessage::NotTaken;
        state.progress = Some(progress.clone());
        let served_by = ServedBy::InApp { stop: stop.clone() };
        let shared = Arc::new(Shared::new(served_by, state));
        let mut connection = Connection {
            shared: Arc::clone(&shared),
            stop: stop.clone(),
            reader: None,
            writer: None,
        };
        limit_thread::enforce_limits_of(&shared).map_err(|e| failed("no thread to judge", e))?;
        let (hello, hello_reply) = hosting::channel();
        let reader = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("tp-server-read".to_owned())
                .spawn(move || read_messages(&shared, receiver, hello, None))
        };
        connection.reader = Some(reader.map_err(|e| failed("no thread to read", e))?);
        let writer = thread::Builder::new()
            .name("tp-server-write".to_owned())
            .spawn(move || write_messages(sender, &queued, &stop));
        connection.writer = Some(writer.map_err(|e| failed("no thread to write", e))?);
        front.accept(Offer { end, progress })?;
        Ok((Arc::new(connection), hello_reply))
    }

    /// Why a server that sent no first message is gone, for the call named `call`.
    pub(crate) fn start_error(&self, call: &str) -> Error {
        match self.shared.server_exit().cause() {
            ExitCause::TimedOut => Error::new(
                ErrorKind::TimedOut,
                format!("{call}: the server sent no first message in time"),
            ),
            _ => gone(call, self.shared.exit_status()),
        }
    }

    pub(crate) fn kill(&self) {
        self.shared.kill(CAUSE_KILLED);
        // Over before this returns, for a caller that may do what a `ServerKiller`'s may not.
        self.shared.finish_kill();
    }

    pub(crate) fn killer(&self) -> ServerKiller {
        ServerKiller {
            shared: Arc::clone(&self.shared),
        }
    }

    pub(crate) fn exit_status(&self) -> Option<ExitStatus> {
        self.shared.exit_status()
    }

    /// Whether the connection has ended, which does not wait and takes no lock.
    pub(crate) fn is_over(&self) -> bool {
        self.shared.is_over()
    }

    pub(crate) fn ended(self: &Arc<Connection>) -> Reply<Exit> {
        let (reply_sender, reply) = hosting::channel();
        let mut state = self.shared.state();
        match state.exit {
            Some(exit) => {
                drop(state);
                reply_sender.send(Ok(exit));
            }
            None => state.exit_reply_senders.push(reply_sender),
        }
        hosting::with_owner(reply, Arc::clone(self) as _)
    }

    pub(crate) fn set_timeouts(&self, timeouts: Timeouts) {
        let mut state = self.shared.state();
        state.timeouts = timeouts;
        let now = Instant::now();
        state
            .calls
            .values_mut()
            .filter_map(|call| call.limit_counts_from.as_mut())
            .for_each(|since| *since = now);
        drop(state);
        limit_thread::recheck_limits();
    }

    pub(crate) fn add(&self, plugin: InstanceId, notify: Option<Notify>) -> Arc<ReportQueue> {
        let reports = Arc::new(ReportQueue::default());
        let added = Plugin {
            notify,
            ara_sink: None,
            reports: Arc::clone(&reports),
            counts: ControllerCounts::default(),
            tracker: None,
            is_editor_open: false,
            value_sends: ValueSends::default(),
        };
        self.shared.state().plugins.insert(plugin, added);
        reports
    }

    pub(crate) fn reports(&self, plugin: InstanceId) -> Option<Arc<ReportQueue>> {
        let state = self.shared.state();
        state.plugins.get(&plugin).map(|p| Arc::clone(&p.reports))
    }

    #[cfg(feature = "ara")]
    pub(crate) fn add_ara_object(
        &self,
        object: InstanceId,
        notify: Option<Notify>,
        ara_sink: AraNotifySink,
    ) {
        self.add(object, notify);
        if let Some(added) = self.shared.state().plugins.get_mut(&object) {
            added.ara_sink = Some(ara_sink);
        }
    }

    /// The notify function of `plugin`.
    #[cfg(feature = "ara")]
    pub(crate) fn notify_of(&self, plugin: InstanceId) -> Option<Notify> {
        let state = self.shared.state();
        state.plugins.get(&plugin).and_then(|p| p.notify.clone())
    }

    /// Queues a request that has no answer. What cannot be queued is for a server that has ended,
    /// or is longer than a message may be.
    #[cfg(feature = "ara")]
    pub(crate) fn tell(&self, target: InstanceId, ask: Ask<'_>) -> Result<(), Error> {
        let name = ask.name();
        let request = Unnumbered::new(target, &ask)?;
        match self.shared.state().enqueue(request, Vec::new()) {
            Some(_) => Ok(()),
            None => Err(gone(name, self.shared.exit_status())),
        }
    }

    /// Runs `write`, which records values for `plugin` and passes them to the function it is given.
    /// One lock is held over both, so the server hears of writes in the order they were made, from
    /// whichever threads. No audio thread takes it.
    pub(crate) fn record_values<R>(
        &self,
        plugin: InstanceId,
        is_at_once: bool,
        write: impl FnOnce(&mut dyn FnMut(u64, &[(ParamId, Normalized, u64)])) -> R,
    ) -> R {
        let mut state = self.shared.state();
        write(&mut |mark, values| state.set_values(plugin, mark, values, is_at_once))
    }

    /// The values of an activation of `plugin` whose controller is asked first.
    pub(crate) fn set_values_table(&self, plugin: InstanceId, table: Arc<SharedValues>) {
        if let Some(entry) = self.shared.state().plugins.get_mut(&plugin) {
            entry.value_sends.table = Some(table);
        }
    }

    /// Closes the plugin's stream and forgets it.
    pub(crate) fn remove(&self, plugin: InstanceId) {
        let removed = self.shared.state().plugins.remove(&plugin);
        if let Some(removed) = &removed {
            removed.reports.close();
        }
        drop(removed);
    }

    pub(crate) fn allow_foreground(&self) {
        // A server in the app's process has the app's standing already.
        if let ServedBy::Process { id, .. } = self.shared.served_by {
            tutti_plugin_child::allow_foreground(id);
        }
    }

    pub(crate) fn editor_open(&self, plugin: InstanceId) -> bool {
        let state = self.shared.state();
        !self.shared.is_over() && state.plugins.get(&plugin).is_some_and(|p| p.is_editor_open)
    }

    /// The counts of `plugin`'s controller, as last told, with the notices that did not fit here.
    pub(crate) fn counts(&self, plugin: InstanceId) -> ControllerCounts {
        self.shared
            .state()
            .plugins
            .get(&plugin)
            .map(|plugin| {
                let mut counts = plugin.counts;
                counts.notices_lost += plugin.reports.losses();
                counts
            })
            .unwrap_or_default()
    }

    /// The plugin is active: `tracker` is told what the user does from here on, and the gestures
    /// of what they did that is not yet taken. Of those edits' values it is told the ones the
    /// server gave the processor, `given`, each with its turn.
    pub(crate) fn set_tracker(
        &self,
        plugin: InstanceId,
        tracker: NoticeTracker,
        given: &[(ParamId, u64)],
    ) {
        let mut state = self.shared.state();
        if let Some(plugin) = state.plugins.get_mut(&plugin) {
            for (_, edit) in plugin.reports.queued_edits() {
                let turn = match edit {
                    Notice::Edit {
                        id,
                        kind: EditKind::Value(_),
                    } => match given.iter().find(|&&(given, _)| given == id) {
                        Some(&(_, turn)) => turn,
                        None => continue,
                    },
                    _ => 0,
                };
                tracker.notice(&edit, turn);
            }
            plugin.tracker = Some(tracker);
        }
    }

    /// The plugin is being deactivated.
    pub(crate) fn remove_tracker(&self, plugin: InstanceId) {
        if let Some(plugin) = self.shared.state().plugins.get_mut(&plugin) {
            // What waits for the controller goes ahead of the deactivation, and a refusal is
            // still taken out of the table.
            plugin.tracker = None;
        }
    }

    /// How the server ended, once it has: recorded before any processor is told.
    pub(crate) fn server_exit(&self) -> Option<Exit> {
        self.shared.ended.get().cloned()
    }

    pub(crate) fn flag_at_exit(&self, flag: Weak<AtomicBool>) {
        let mut state = self.shared.state();
        // Under the lock that `end` takes after it has recorded the end.
        if self.shared.is_over() {
            if let Some(flag) = flag.upgrade() {
                flag.store(true, Ordering::Release);
            }
        } else {
            state.end_flags.retain(|flag| flag.strong_count() > 0);
            state.end_flags.push(flag);
        }
    }

    /// Ends the waits of `exchange`'s end here, whose thread or processor has the other end of
    /// `alive`, when the server ends; at once if it has.
    pub(crate) fn disconnect_at_exit(&self, exchange: DisconnectHandle, alive: Weak<()>) {
        let mut state = self.shared.state();
        // Under the lock that `end` takes after it has recorded the end.
        if self.shared.is_over() {
            exchange.disconnect();
        } else {
            state
                .exchanges
                .retain(|(_, alive)| alive.strong_count() > 0);
            state.exchanges.push((exchange, alive));
        }
    }

    /// The failed answer of a call that consumed `value`, given back here.
    pub(crate) fn refused_reply<T, V>(
        self: &Arc<Connection>,
        value: V,
        error: Error,
    ) -> Reply<T, Failed<Option<V>>> {
        let failed = Failed::new(Some(value), error);
        reply::ready(Err(failed), Arc::clone(self))
    }

    /// Queues `ask` about `plugin`. `take` makes the reply's value of the answer, on the reader
    /// thread, or here when the request cannot be sent.
    pub(crate) fn ask<T: Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
        take: impl FnOnce(Result<Answer, Error>) -> Result<T, Error> + Send + 'static,
    ) -> Reply<T> {
        self.ask_with_handles(plugin, ask, Vec::new(), take)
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

    /// [`ask`](Self::ask) with OS handles that travel with the request, for a reply whose error is
    /// not [`Error`].
    pub(crate) fn ask_with_handles<T: Send + 'static, E: NoAnswer + Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
        take: impl FnOnce(Result<Answer, Error>) -> Result<T, E> + Send + 'static,
    ) -> Reply<T, E> {
        let errors = (E::no_answer as fn() -> E, E::would_block as fn() -> E);
        self.ask_with_no_answer_error(plugin, ask, handles, errors, take)
    }

    /// [`ask_with_handles`](Self::ask_with_handles) for an error that is not [`NoAnswer`].
    pub(crate) fn ask_with_no_answer_error<T: Send + 'static, E: Send + 'static>(
        self: &Arc<Connection>,
        plugin: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
        (gone, would_block): ReplyErrors<E>,
        take: impl FnOnce(Result<Answer, Error>) -> Result<T, E> + Send + 'static,
    ) -> Reply<T, E> {
        let (reply_sender, reply) = hosting::channel_or(gone);
        let reply = hosting::with_would_block(reply, would_block);
        let answer = move |answer| reply_sender.send(take(answer));
        if let Err((answer, error)) = self.send(plugin, ask, handles, Box::new(answer)) {
            answer(Err(error));
        }
        hosting::with_owner(reply, Arc::clone(self) as _)
    }

    /// Sends `ask`, whose answer, or why there is none, goes to `answer`.
    pub(crate) fn ask_then(
        &self,
        plugin: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
        answer: Box<dyn FnOnce(Result<Answer, Error>) + Send>,
    ) {
        if let Err((answer, error)) = self.send(plugin, ask, handles, answer) {
            answer(Err(error));
        }
    }

    #[expect(clippy::type_complexity, reason = "the answer is handed back with why")]
    fn send(
        &self,
        plugin: InstanceId,
        ask: Ask<'_>,
        handles: Vec<OwnedHandle>,
        answer: Box<dyn FnOnce(Result<Answer, Error>) + Send>,
    ) -> Result<(), (Box<dyn FnOnce(Result<Answer, Error>) + Send>, Error)> {
        let (name, kind) = (ask.name(), CallKind::from(&ask));
        // Encoded before the lock is taken: a state may be long, and the reader takes the lock.
        let request = match Unnumbered::new(plugin, &ask) {
            Ok(request) => request,
            Err(error) => return Err((answer, error)),
        };
        let mut state = self.shared.state();
        state
            .start_call(plugin, (name, kind), request, handles, answer)
            .map_err(|answer| {
                drop(state);
                (answer, gone(name, self.shared.exit_status()))
            })
    }
}

/// Kills a server from any thread, the audio thread among them.
///
/// Made by [`Server::killer`](crate::Server::killer). It does not keep the server running.
#[derive(Clone)]
pub struct ServerKiller {
    shared: Arc<Shared>,
}

impl ServerKiller {
    /// Kills the server and everything it started, as [`Server::kill`](crate::Server::kill) does.
    /// A [connection to the server in your app](crate::Server::connect) is ended instead: the
    /// processors that wait are told at once, while the failed calls, the [`Exit`](crate::Exit) and
    /// [`Report::Ended`](crate::Report::Ended) come from `tp-server-read`, after a notify function
    /// that is running there has returned.
    ///
    /// It never waits, allocates or frees, so an audio thread can call it on a server that does not
    /// answer in time. Drop the `ServerKiller` elsewhere: the drop may free memory.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_plugin_client::{ErrorKind, ServerKiller, ProcessError};
    ///
    /// fn give_up(error: ProcessError, late_blocks: u32, killer: &ServerKiller) {
    ///     if error.kind() == ErrorKind::TimedOut && late_blocks > 100 {
    ///         killer.kill();
    ///     }
    /// }
    /// ```
    pub fn kill(&self) {
        self.shared.kill(CAUSE_KILLED);
    }
}

impl std::fmt::Debug for ServerKiller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerKiller").finish_non_exhaustive()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.kill_process();
        self.stop.shutdown();
        // Nothing is left to answer: every reply keeps the connection. The notify functions are not run.
        let (left, exchanges, end_flags) = {
            let mut state = self.shared.state();
            (
                (
                    state.queue.take(),
                    mem::take(&mut state.calls),
                    mem::take(&mut state.plugins),
                ),
                mem::take(&mut state.exchanges),
                mem::take(&mut state.end_flags),
            )
        };
        // The exit watcher may find these gone, so they are told here.
        State::end(exchanges, end_flags);
        for plugin in left.2.values() {
            plugin.reports.close();
        }
        drop(left);
        // The threads of a connection to a server in the app are not waited for. The reader may be
        // in a notify function that waits for this thread, and the server's thread, which may be
        // this one too, is needed by neither: with the channel shut, both end by themselves.
        if let ServedBy::InApp { .. } = self.shared.served_by {
            return;
        }
        let this = thread::current().id();
        for thread in [self.writer.take(), self.reader.take()]
            .into_iter()
            .flatten()
        {
            if thread.thread().id() != this {
                // Neither thread has a panic to report: a notify function's is caught.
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

/// The exit watcher: end of file alone does not tell, as another process may keep the server's end
/// of the channel open.
fn wait_for_exit(
    shared: &Shared,
    mut leader: Leader,
    stop: &ShutdownHandle,
    exit_sender: &SyncSender<()>,
) {
    if let Some(status) = shared.wait_process(&mut leader) {
        let _ = shared.exit.set(status);
    }
    stop.shutdown();
    shared.end();
    // The reader may be gone, and then nothing waits for this.
    let _ = exit_sender.send(());
}

fn write_messages(
    mut channel: HandleSender,
    queued: &Receiver<OutgoingMessage>,
    stop: &ShutdownHandle,
) {
    while let Ok(OutgoingMessage(message, handles)) = queued.recv() {
        if channel.send_with_handles(&message, &handles).is_err() {
            stop.shutdown();
            break;
        }
    }
}

/// Whether the server's first message is one of this build.
fn check_hello_version(hello: &Hello, call: &str) -> Result<(), Error> {
    if hello.protocol == PROTOCOL && hello.version == VERSION {
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::Incompatible,
        format!(
            "{call}: the server speaks protocol {} of version {}, this client protocol {PROTOCOL} \
             of version {VERSION}",
            hello.protocol, hello.version
        ),
    ))
}

fn read_messages(
    shared: &Shared,
    mut channel: ChannelReceiver,
    hello: ReplySender<()>,
    exit_receiver: Option<&Receiver<()>>,
) {
    // With no process to wait for, the server is one in the app.
    let call = match exit_receiver {
        Some(_) => "spawn",
        None => "connect",
    };
    let mut message = Vec::new();
    let mut next = |message: &mut Vec<u8>| channel.recv(message).is_ok();
    let first = next(&mut message).then(|| wire::decode::<Hello>(&message));
    // Dropped without an answer only when the process has ended, so that its status is there.
    let mut hello = Some(hello);
    if let Some(first) = first {
        shared.state().first_message = FirstMessage::Received;
        let hello_reply = match first {
            Ok(first) => check_hello_version(&first, call),
            Err(error) => Err(Error::new(
                ErrorKind::Incompatible,
                format!("{call}: the server's first message is not one"),
            )
            .with_source(error)),
        };
        let is_compatible = hello_reply.is_ok();
        if let Some(hello) = hello.take() {
            hello.send(hello_reply);
        }
        while is_compatible && next(&mut message) {
            let Ok(message) = wire::decode::<Message>(&message) else {
                break;
            };
            handle_message(shared, message);
        }
    }

    // The channel has ended. A process goes too, and what waits is answered once it has: a server that is ending by
    // itself is given the time to, so that its status says how; one that stays is killed. With no process there is
    // nothing to wait for.
    if let Some(exit_receiver) = exit_receiver
        && exit_receiver.recv_timeout(EXIT_GRACE).is_err()
    {
        shared.kill_process();
        // Only a process the OS does not give back runs this out, and no drop waits for one.
        let _ = exit_receiver.recv_timeout(EXIT_GRACE);
    }
    // Done already by who saw the process exit, but for one the OS did not give back.
    let exit = shared.end();
    let calls = {
        let mut state = shared.state();
        state.queue = None;
        mem::take(&mut state.calls)
    };
    for call in calls.into_values() {
        (call.answer)(Err(gone(call.name, shared.exit_status())));
        call_notify(call.notify);
    }
    // After the calls, so that who hears of the end finds them failed.
    let (exit_reply_senders, plugins) = {
        let mut state = shared.state();
        state.exit = Some(exit);
        let plugins: Vec<_> = state
            .plugins
            .values()
            .map(|p| (Arc::clone(&p.reports), p.notify.clone()))
            .collect();
        (mem::take(&mut state.exit_reply_senders), plugins)
    };
    for exit_reply_sender in exit_reply_senders {
        exit_reply_sender.send(Ok(exit));
    }
    for (reports, notify) in plugins {
        reports.push(Report::Ended(exit));
        reports.close();
        call_notify(notify);
    }
}

impl Shared {
    fn remove_refused_value(&self, plugin: InstanceId, refused: &[wire::Refused]) {
        let to = self.state().plugins.get(&plugin).map(|entry| {
            let table = entry.value_sends.table.clone();
            (table, Arc::clone(&entry.reports), entry.notify.clone())
        });
        let Some((table, reports, notify)) = to else {
            return;
        };
        for refused in refused {
            if let Some(table) = &table {
                table
                    .lock_table()
                    .remove_refused_value(refused.id, refused.turn, refused.before);
            }
            reports.push(Report::Notice(Notice::SetRefused { id: refused.id }));
        }
        call_notify(notify);
    }
}

fn handle_message(shared: &Shared, message: Message) {
    match message {
        Message::Answer {
            call,
            plugin,
            answer,
        } => {
            // Before anything says so: the value is in no list by then.
            if let Ok(Answer::ValuesSet { refused }) = &answer
                && !refused.is_empty()
            {
                shared.remove_refused_value(plugin, refused);
            }
            let call = {
                let mut state = shared.state();
                if state.block_time_call == Some(call) {
                    state.block_time_call = None;
                    let is_hung = matches!(
                        (&answer, state.timeouts.block),
                        (Ok(Answer::Blocked(Some(nanos))), Some(limit))
                            if Duration::from_nanos(*nanos) >= limit
                    );
                    drop(state);
                    if is_hung {
                        shared.time_out();
                    }
                    return;
                }
                let answered = state.calls.remove(&call);
                // Those made after it waited for it.
                let now = Instant::now();
                for (_, pending_call) in
                    state.calls.iter_mut().filter(|(number, _)| **number > call)
                {
                    if let Some(since) = &mut pending_call.limit_counts_from {
                        *since = now;
                    }
                }
                if let Some(plugin) = answered.as_ref().and_then(|a| a.values_plugin) {
                    state.finish_value_call(plugin, call);
                }
                answered
            };
            if let Some(call) = call {
                (call.answer)(answer);
                call_notify(call.notify);
            }
        }
        Message::Notices {
            plugin,
            mut notices,
            turns,
        } => {
            let to = shared.state().plugins.get_mut(&plugin).map(|entry| {
                let mut turns = turns.into_iter();
                notices.retain(|notice| {
                    let turn = match notice {
                        Notice::Edit {
                            kind: EditKind::Value(_),
                            ..
                        } => turns.next().unwrap_or(0),
                        _ => 0,
                    };
                    entry.handle_notice(notice, turn)
                });
                (Arc::clone(&entry.reports), entry.notify.clone())
            });
            if let Some((reports, notify)) = to {
                for notice in notices {
                    reports.push(Report::Notice(notice));
                }
                call_notify(notify);
            }
        }
        Message::Reached { plugin, mark } => {
            let to = shared
                .state()
                .plugins
                .get(&plugin)
                .map(|entry| (Arc::clone(&entry.reports), entry.notify.clone()));
            if let Some((reports, notify)) = to {
                reports.push(Report::ValuesTaken(ValueMark::new(mark)));
                call_notify(notify);
            }
        }
        Message::Ara { target, news } => {
            let to = shared
                .state()
                .plugins
                .get(&target)
                .map(|object| (object.ara_sink.clone(), object.notify.clone()));
            if let Some((ara_sink, notify)) = to {
                if let Some(ara_sink) = ara_sink {
                    ara_sink(news);
                }
                call_notify(notify);
            }
        }
        Message::Status { plugin, counts } => {
            if let Some(plugin) = shared.state().plugins.get_mut(&plugin) {
                plugin.counts = counts;
            }
        }
        Message::Editor {
            plugin,
            open,
            ended,
        } => {
            if let Some(plugin) = shared.state().plugins.get_mut(&plugin) {
                plugin.is_editor_open = open;
                if let Some(tracker) = &plugin.tracker {
                    tracker.editor_ended(&ended);
                }
            }
        }
    }
}

/// Runs a notify function. A panic in it is the app's, and must not end the thread that completes
/// the replies.
fn call_notify(notify: Option<Notify>) {
    if let Some(notify) = notify {
        let _ = catch_unwind(AssertUnwindSafe(|| notify()));
    }
}

#[cfg(test)]
mod tests;
