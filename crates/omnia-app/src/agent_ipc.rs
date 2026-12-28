//! Local IPC listener for app-hosted agent mode (A4.4; mcp-plan.md §§11.6.5, 12.2).
//!
//! Exposes a local owner-only transport (Unix domain socket on Linux/macOS, named pipe with
//! `PIPE_REJECT_REMOTE_CLIENTS` on Windows), authenticated by a 256-bit OS-CSPRNG token in an
//! owner-only `agent.token` descriptor file. Frames are `u32` big-endian length-prefixed compact
//! UTF-8 JSON capped at `AK2` (8 MiB), with oversized headers rejected before allocation.

use crate::{
    agent_activity::ClientKind,
    agent_host::{AgentHost, AgentHostEvent, AttachedDoc},
};
use gpui::{App, AsyncApp, Entity, Subscription, Task};
use omnia_agent::{
    CallContext, CancelToken, Form, MAX_REQUEST_BYTES, Progress, ProgressSink, Request, Response,
    SessionId,
    schema::{DocId, parse_strict},
};
use serde_json::{Map, Value, json};
#[cfg(not(test))]
use std::future::poll_fn;
#[cfg(not(test))]
use std::task::{Poll, Waker};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const PROTOCOL_VERSION: u64 = 1;
const TOKEN_BYTES: usize = 32;
const TOKEN_HEX_LEN: usize = 64;
/// Optional messages this app accepts, named in `welcome` so that a bridge never sends one to an
/// app that would close the connection over it (mcp-plan.md 11.6.7).
const FEATURES: [&str; 1] = ["client_info"];
/// How long a client may take to read what was sent before its connection is cut. Without a limit
/// one that stopped reading would keep its connection, and the app's exit, waiting.
const CLOSE_GRACE: Duration = Duration::from_secs(1);
const SHUTDOWN_APP_QUIT: &[u8] = br#"{"type":"shutdown"}"#;
const SHUTDOWN_BY_USER: &[u8] = br#"{"type":"shutdown","reason":"disconnected_by_user"}"#;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Live handle to a running local IPC server. Dropping or calling [`Self::shutdown`] notifies
/// connected bridges, cancels active sessions, stops the listener, and removes `agent.sock` and
/// `agent.token`.
pub struct AgentIpcHandle {
    host: Entity<AgentHost>,
    state: Arc<ServerState>,
    accept_thread: Option<JoinHandle<()>>,
    _ui_task: Task<()>,
    _host_sub: Subscription,
}

impl AgentIpcHandle {
    /// Path to the `agent.token` descriptor file.
    pub fn token_path(&self) -> &Path {
        &self.state.token_path
    }

    /// Endpoint string recorded in `agent.token` (socket path or Windows named pipe path).
    pub fn endpoint(&self) -> &str {
        &self.state.endpoint
    }

    /// Stops the listener, sends `shutdown` to active bridges, unblocks any waiting/pre-handshake
    /// connections, and removes `agent.sock` and `agent.token`. Callers that have `&mut App`
    /// (such as `on_app_quit`) should prefer [`Self::shutdown_with_cx`] so every remaining
    /// `AgentHost` session and its active jobs are cancelled synchronously.
    pub fn shutdown(&mut self) {
        if self.state.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        for client in self.state.clients.lock().expect("clients mutex").values() {
            close_connection(&client.writer_tx, &client.connection, SHUTDOWN_APP_QUIT);
        }
        self.state.queue.close();
        let conn_shutdowns: Vec<StreamShutdown> = {
            self.state
                .conn_shutdowns
                .lock()
                .expect("conn_shutdowns mutex")
                .values()
                .cloned()
                .collect()
        };
        // Not yet attached. Cut, because one may be waiting for its client to read `welcome`.
        for h in conn_shutdowns {
            h.cut();
        }
        self.state.wake_listener();
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.state.token_path);
        cleanup_endpoint(&self.state.endpoint);
    }

    /// Stops the listener via [`Self::shutdown`] and synchronously closes all remaining attached
    /// sessions in `AgentHost`, cancelling any active session jobs by system.
    pub fn shutdown_with_cx(&mut self, cx: &mut App) {
        self.shutdown();
        close_remaining_sessions(&self.host, &self.state, cx);
    }
}

fn close_remaining_sessions(host: &Entity<AgentHost>, state: &ServerState, cx: &mut App) {
    let sessions: BTreeSet<SessionId> = {
        let mut active = state.active_sessions.lock().expect("active_sessions mutex");
        std::mem::take(&mut *active)
    };
    if sessions.is_empty() {
        return;
    }
    host.update(cx, |host, cx| {
        for session in sessions {
            host.detach_session(session, cx);
        }
    });
}

fn cleanup_endpoint(endpoint: &str) {
    #[cfg(unix)]
    {
        let _ = fs::remove_file(endpoint);
    }
    #[cfg(not(unix))]
    {
        let _ = endpoint;
    }
}

impl Drop for AgentIpcHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Starts the local IPC listener in the platform's default owner-only runtime directory
/// (`$XDG_RUNTIME_DIR/omnia` on Linux, `$XDG_RUNTIME_DIR/omnia` or
/// `$HOME/Library/Application Support/Omnia/run` on macOS, `%LOCALAPPDATA%\Omnia\run` on Windows).
pub fn start_default(host: Entity<AgentHost>, cx: &mut App) -> io::Result<AgentIpcHandle> {
    let dir = default_runtime_dir()?;
    start_in_dir(host, dir, cx)
}

/// Starts the local IPC listener inside `runtime_dir` (for isolated tests or custom runtime
/// directories). Enforces owner-only permissions and never falls back to `/tmp` or `%TEMP%`.
pub fn start_in_dir(
    host: Entity<AgentHost>,
    runtime_dir: PathBuf,
    cx: &mut App,
) -> io::Result<AgentIpcHandle> {
    ensure_owner_only_dir(&runtime_dir)?;
    let token_bytes = generate_csprng_token()?;
    let token = encode_hex_lower(&token_bytes);
    let pid = std::process::id();
    let token_path = runtime_dir.join("agent.token");
    let (listener, endpoint) = bind_platform_listener(&runtime_dir, pid)?;
    write_token_file_atomic(&token_path, pid, &endpoint, &token)
        .inspect_err(|_| cleanup_endpoint(&endpoint))?;

    let queue = Arc::new(AsyncQueue::new());
    let state = Arc::new(ServerState {
        token,
        token_path,
        endpoint,
        stopped: AtomicBool::new(false),
        queue: Arc::clone(&queue),
        clients: Mutex::new(BTreeMap::new()),
        active_sessions: Mutex::new(BTreeSet::new()),
        conn_shutdowns: Mutex::new(BTreeMap::new()),
        next_conn: AtomicU64::new(1),
        wake: listener.wake_handle(),
    });

    let host_sub = {
        let state = Arc::clone(&state);
        cx.subscribe(&host, move |host, event, cx| {
            handle_host_event(&state, &host, event, cx);
        })
    };

    let ui_task = {
        let queue = Arc::clone(&queue);
        let state = Arc::clone(&state);
        let host = host.clone();
        cx.spawn(async move |cx| {
            run_ui_loop(host, state, queue, cx).await;
        })
    };

    let accept_state = Arc::clone(&state);
    let accept_thread = thread::Builder::new()
        .name("omnia-agent-ipc-accept".into())
        .spawn(move || {
            run_accept_loop(listener, accept_state);
        })?;

    Ok(AgentIpcHandle {
        host,
        state,
        accept_thread: Some(accept_thread),
        _ui_task: ui_task,
        _host_sub: host_sub,
    })
}

fn handle_host_event(
    state: &Arc<ServerState>,
    host: &Entity<AgentHost>,
    event: &AgentHostEvent,
    cx: &mut App,
) {
    match event {
        AgentHostEvent::DocsListChanged { session } => {
            let docs = host.read(cx).session_docs_snapshot(*session, cx);
            let frame = format_resources_list_changed(&docs);
            let clients = state.clients.lock().expect("clients mutex");
            for client in clients.values() {
                if client.session == *session {
                    let _ = client.writer_tx.send(WriterMsg::Frame(frame.clone()));
                }
            }
        }
        AgentHostEvent::DocUpdated { session, doc_id } => {
            let clients = state.clients.lock().expect("clients mutex");
            for client in clients.values() {
                if client.session == *session {
                    let uris: Vec<String> = client
                        .subscribed_uris
                        .lock()
                        .expect("subs mutex")
                        .iter()
                        .filter(|uri| subscribed_doc_id(uri) == Some(*doc_id))
                        .cloned()
                        .collect();
                    for uri in uris {
                        let _ = client
                            .writer_tx
                            .send(WriterMsg::Frame(format_resource_updated(&uri)));
                    }
                }
            }
        }
        AgentHostEvent::DisconnectedByUser { session } => {
            // `active_sessions` first: a connection that is still registering checks it after
            // adding itself to `clients`, so one side always sees the other.
            state
                .active_sessions
                .lock()
                .expect("active_sessions mutex")
                .remove(session);
            let clients = state.clients.lock().expect("clients mutex");
            for client in clients.values().filter(|c| c.session == *session) {
                close_connection(&client.writer_tx, &client.connection, SHUTDOWN_BY_USER);
            }
        }
        AgentHostEvent::JobUpdated { session, job_id } => {
            let target_uri = format!("omnia://jobs/{job_id}");
            let clients = state.clients.lock().expect("clients mutex");
            for client in clients.values() {
                if client.session == *session
                    && client
                        .subscribed_uris
                        .lock()
                        .expect("subs mutex")
                        .contains(&target_uri)
                {
                    let _ = client
                        .writer_tx
                        .send(WriterMsg::Frame(format_resource_updated(&target_uri)));
                }
            }
        }
    }
}

async fn next_ui_command(queue: &AsyncQueue<UiCommand>, cx: &mut AsyncApp) -> Option<UiCommand> {
    #[cfg(not(test))]
    {
        let _ = cx;
        queue.recv().await
    }
    #[cfg(test)]
    {
        loop {
            match queue.try_recv() {
                Some(res) => return res,
                None => {
                    cx.background_executor()
                        .timer(Duration::from_millis(2))
                        .await
                }
            }
        }
    }
}

async fn run_ui_loop(
    host: Entity<AgentHost>,
    state: Arc<ServerState>,
    queue: Arc<AsyncQueue<UiCommand>>,
    cx: &mut AsyncApp,
) {
    while let Some(cmd) = next_ui_command(&queue, cx).await {
        match cmd {
            UiCommand::Attach { client, reply } => {
                let res = host.update(cx, |host, cx| {
                    let res = host.open_attached_session(client, cx);
                    // Before the host's observers hear of the session: one may disconnect it.
                    state
                        .active_sessions
                        .lock()
                        .expect("active_sessions mutex")
                        .insert(res.0);
                    res
                });
                let _ = reply.send(Some(res));
            }
            UiCommand::Detach { session } => {
                state
                    .active_sessions
                    .lock()
                    .expect("active_sessions mutex")
                    .remove(&session);
                host.update(cx, |host, cx| {
                    host.detach_session(session, cx);
                });
            }
            UiCommand::ClientInfo { session, name } => {
                host.update(cx, |host, cx| host.set_client_name(session, &name, cx));
            }
            UiCommand::SweepCancelled => {
                host.update(cx, |host, cx| {
                    host.sweep_cancelled_approvals(cx);
                });
            }
            UiCommand::HandleRequest {
                session,
                request_id,
                form,
                request,
                progress_token,
                cancel,
                in_flight,
                writer_tx,
            } => {
                let app_mode = host.update(cx, |host, _| {
                    host.service().policy().decision(omnia_agent::Tier::Edit)
                        != omnia_agent::approval::TierDecision::Allow
                });
                if app_mode {
                    let task = host.update(cx, |host, cx| {
                        host.submit_with_cancel(session, *request, cancel.clone(), cx)
                    });
                    cx.spawn(async move |_| {
                        let resp = omnia_agent::in_form(task.await, form);
                        in_flight
                            .lock()
                            .expect("in_flight mutex")
                            .remove(&request_id);
                        let frame = format_response(request_id, &resp);
                        let _ = writer_tx.send(WriterMsg::Frame(frame));
                    })
                    .detach();
                } else {
                    let mut sink = IpcProgressSink {
                        request_id,
                        progress_token,
                        writer_tx: writer_tx.clone(),
                    };
                    let resp = host.update(cx, |host, cx| {
                        let mut call = CallContext::new(&cancel, &mut sink);
                        host.handle_with_cx(session, &request, form, &mut call, cx)
                    });
                    in_flight
                        .lock()
                        .expect("in_flight mutex")
                        .remove(&request_id);
                    let frame = format_response(request_id, &resp);
                    let _ = writer_tx.send(WriterMsg::Frame(frame));
                }
            }
        }
        if !queue.is_empty() {
            cx.background_executor().timer(Duration::ZERO).await;
        }
    }
    let sessions: BTreeSet<SessionId> = {
        let mut active = state.active_sessions.lock().expect("active_sessions mutex");
        std::mem::take(&mut *active)
    };
    if !sessions.is_empty() {
        host.update(cx, |host, cx| {
            for session in sessions {
                host.detach_session(session, cx);
            }
        });
    }
}

struct IpcProgressSink {
    request_id: u64,
    progress_token: Option<Value>,
    writer_tx: mpsc::Sender<WriterMsg>,
}

impl ProgressSink for IpcProgressSink {
    fn report(&mut self, progress: Progress) {
        let frame = format_progress(self.request_id, self.progress_token.as_ref(), &progress);
        let _ = self.writer_tx.send(WriterMsg::Frame(frame));
    }
}

enum UiCommand {
    Attach {
        client: ClientKind,
        reply: mpsc::SyncSender<Option<(SessionId, Vec<AttachedDoc>)>>,
    },
    Detach {
        session: SessionId,
    },
    ClientInfo {
        session: SessionId,
        name: String,
    },
    SweepCancelled,
    HandleRequest {
        session: SessionId,
        request_id: u64,
        form: Form,
        request: Box<Request>,
        progress_token: Option<Value>,
        cancel: CancelToken,
        in_flight: Arc<Mutex<BTreeMap<u64, CancelToken>>>,
        writer_tx: mpsc::Sender<WriterMsg>,
    },
}

enum WriterMsg {
    Frame(Vec<u8>),
    /// The last frame: the connection closes after it.
    Shutdown(&'static [u8]),
}

struct ClientRecord {
    session: SessionId,
    subscribed_uris: Arc<Mutex<BTreeSet<String>>>,
    writer_tx: mpsc::Sender<WriterMsg>,
    connection: Arc<StreamShutdown>,
}

/// Sends `frame` as the last one, and cuts the connection if the client has not read it after
/// [`CLOSE_GRACE`].
fn close_connection(
    writer_tx: &mpsc::Sender<WriterMsg>,
    connection: &Arc<StreamShutdown>,
    frame: &'static [u8],
) {
    if writer_tx.send(WriterMsg::Shutdown(frame)).is_err() {
        return;
    }
    let connection = Arc::downgrade(connection);
    let _ = thread::Builder::new()
        .name("omnia-agent-ipc-close".into())
        .spawn(move || {
            thread::sleep(CLOSE_GRACE);
            // Gone when the connection has ended by itself, as it normally has.
            if let Some(connection) = connection.upgrade() {
                connection.cut();
            }
        });
}

struct ServerState {
    token: String,
    token_path: PathBuf,
    endpoint: String,
    stopped: AtomicBool,
    queue: Arc<AsyncQueue<UiCommand>>,
    clients: Mutex<BTreeMap<u64, ClientRecord>>,
    active_sessions: Mutex<BTreeSet<SessionId>>,
    conn_shutdowns: Mutex<BTreeMap<u64, StreamShutdown>>,
    next_conn: AtomicU64,
    wake: WakeHandle,
}

impl ServerState {
    fn is_active(&self, session: SessionId) -> bool {
        self.active_sessions
            .lock()
            .expect("active_sessions mutex")
            .contains(&session)
    }

    fn wake_listener(&self) {
        self.wake.wake();
    }
}

struct AsyncQueue<T> {
    inner: Mutex<AsyncQueueInner<T>>,
}

struct AsyncQueueInner<T> {
    items: VecDeque<T>,
    #[cfg(not(test))]
    waker: Option<Waker>,
    closed: bool,
}

impl<T> AsyncQueue<T> {
    fn new() -> Self {
        Self {
            inner: Mutex::new(AsyncQueueInner {
                items: VecDeque::new(),
                #[cfg(not(test))]
                waker: None,
                closed: false,
            }),
        }
    }

    fn push(&self, item: T) -> bool {
        #[cfg(not(test))]
        let waker = {
            let mut guard = self.inner.lock().expect("queue mutex");
            if guard.closed {
                return false;
            }
            guard.items.push_back(item);
            guard.waker.take()
        };
        #[cfg(not(test))]
        if let Some(waker) = waker {
            waker.wake();
        }
        #[cfg(test)]
        {
            let mut guard = self.inner.lock().expect("queue mutex");
            if guard.closed {
                return false;
            }
            guard.items.push_back(item);
        }
        true
    }

    fn close(&self) {
        #[cfg(not(test))]
        let (waker, drained) = {
            let mut guard = self.inner.lock().expect("queue mutex");
            guard.closed = true;
            let drained: Vec<T> = guard.items.drain(..).collect();
            (guard.waker.take(), drained)
        };
        #[cfg(not(test))]
        {
            drop(drained);
            if let Some(waker) = waker {
                waker.wake();
            }
        }
        #[cfg(test)]
        {
            let drained: Vec<T> = {
                let mut guard = self.inner.lock().expect("queue mutex");
                guard.closed = true;
                guard.items.drain(..).collect()
            };
            drop(drained);
        }
    }

    fn is_empty(&self) -> bool {
        self.inner.lock().expect("queue mutex").items.is_empty()
    }

    #[cfg(test)]
    fn try_recv(&self) -> Option<Option<T>> {
        let mut guard = self.inner.lock().expect("queue mutex");
        if let Some(item) = guard.items.pop_front() {
            Some(Some(item))
        } else if guard.closed {
            Some(None)
        } else {
            None
        }
    }

    #[cfg(not(test))]
    async fn recv(&self) -> Option<T> {
        poll_fn(|cx| {
            let mut guard = self.inner.lock().expect("queue mutex");
            if let Some(item) = guard.items.pop_front() {
                return Poll::Ready(Some(item));
            }
            if guard.closed {
                return Poll::Ready(None);
            }
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

fn reap_finished_conns(conns: &mut Vec<JoinHandle<()>>) {
    let mut i = 0;
    while i < conns.len() {
        if conns[i].is_finished() {
            let _ = conns.swap_remove(i).join();
        } else {
            i += 1;
        }
    }
}

fn run_accept_loop(mut listener: PlatformListener, state: Arc<ServerState>) {
    let mut conns: Vec<JoinHandle<()>> = Vec::new();
    while !state.stopped.load(Ordering::Acquire) {
        reap_finished_conns(&mut conns);
        match listener.accept(&state.stopped) {
            Ok(Some(stream)) => {
                let conn_id = state.next_conn.fetch_add(1, Ordering::Relaxed);
                let conn_state = Arc::clone(&state);
                if let Ok(handle) = thread::Builder::new()
                    .name(format!("omnia-agent-ipc-conn-{conn_id}"))
                    .spawn(move || handle_connection(conn_id, stream, conn_state))
                {
                    conns.push(handle);
                }
            }
            Ok(None) => break,
            Err(_) => {
                if state.stopped.load(Ordering::Acquire) {
                    break;
                }
            }
        }
    }
    for handle in conns {
        let _ = handle.join();
    }
}

struct ConnGuard<'a> {
    conn_id: u64,
    state: &'a ServerState,
}

impl Drop for ConnGuard<'_> {
    fn drop(&mut self) {
        self.state
            .conn_shutdowns
            .lock()
            .expect("conn_shutdowns mutex")
            .remove(&self.conn_id);
    }
}

fn handle_connection(conn_id: u64, mut stream: PlatformStream, state: Arc<ServerState>) {
    let shutdown_handle = stream.shutdown_handle();
    state
        .conn_shutdowns
        .lock()
        .expect("conn_shutdowns mutex")
        .insert(conn_id, shutdown_handle.clone());
    let _conn_guard = ConnGuard {
        conn_id,
        state: &state,
    };
    if state.stopped.load(Ordering::Acquire) {
        shutdown_handle.shutdown();
        return;
    }

    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let Ok(hello_bytes) = read_frame(&mut stream) else {
        return;
    };
    let Ok(hello_val) = parse_strict(&hello_bytes) else {
        return;
    };
    let Some(client) = verify_hello(&hello_val, &state.token) else {
        return;
    };
    let _ = stream.set_read_timeout(None);

    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    if !state.queue.push(UiCommand::Attach {
        client,
        reply: reply_tx,
    }) {
        return;
    }
    let Ok(Some((session, docs))) = reply_rx.recv() else {
        return;
    };

    let welcome = format_welcome(session, &docs);
    if write_frame(&mut stream, &welcome).is_err() {
        let _ = state.queue.push(UiCommand::Detach { session });
        return;
    }

    let Some(mut writer_stream) = stream.try_clone_writer() else {
        let _ = state.queue.push(UiCommand::Detach { session });
        return;
    };
    let (writer_tx, writer_rx) = mpsc::channel::<WriterMsg>();
    let connection = Arc::new(shutdown_handle);
    let subscribed_uris = Arc::new(Mutex::new(BTreeSet::new()));
    {
        let mut clients = state.clients.lock().expect("clients mutex");
        clients.insert(
            conn_id,
            ClientRecord {
                session,
                subscribed_uris: Arc::clone(&subscribed_uris),
                writer_tx: writer_tx.clone(),
                connection: Arc::clone(&connection),
            },
        );
        // Remove while still holding `clients` (matching `shutdown()`'s lock order) so
        // `shutdown()` cannot observe `conn_id` in both maps and close its pipe prematurely.
        state
            .conn_shutdowns
            .lock()
            .expect("conn_shutdowns mutex")
            .remove(&conn_id);
    }
    // Disconnected by the person before `clients` had this connection to tell.
    if !state.is_active(session) && !state.stopped.load(Ordering::Acquire) {
        close_connection(&writer_tx, &connection, SHUTDOWN_BY_USER);
    }

    let writer_connection = Arc::clone(&connection);
    let writer_handle = thread::Builder::new()
        .name(format!("omnia-agent-ipc-write-{conn_id}"))
        .spawn(move || {
            while let Ok(msg) = writer_rx.recv() {
                match msg {
                    WriterMsg::Frame(bytes) => {
                        if write_frame(&mut writer_stream, &bytes).is_err() {
                            break;
                        }
                    }
                    WriterMsg::Shutdown(frame) => {
                        let _ = write_frame(&mut writer_stream, frame);
                        break;
                    }
                }
            }
            writer_connection.shutdown();
        });

    let in_flight: Arc<Mutex<BTreeMap<u64, CancelToken>>> = Arc::new(Mutex::new(BTreeMap::new()));

    let mut client_info_seen = false;
    while !state.stopped.load(Ordering::Acquire) {
        let Ok(frame) = read_frame(&mut stream) else {
            break;
        };
        let Ok(val) = parse_strict(&frame) else {
            break;
        };
        let Some(obj) = val.as_object() else {
            break;
        };
        let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
            break;
        };
        match msg_type {
            "ping" => {
                let _ = writer_tx.send(WriterMsg::Frame(br#"{"type":"pong"}"#.to_vec()));
            }
            // Only the first counts, whatever it holds. A name that cannot be shown is no name.
            "client_info" => {
                if !std::mem::replace(&mut client_info_seen, true)
                    && let Some(name) = obj.get("name").and_then(Value::as_str)
                {
                    let _ = state.queue.push(UiCommand::ClientInfo {
                        session,
                        name: name.to_owned(),
                    });
                }
            }
            "subscribe" => {
                if let Some(arr) = obj.get("uris").and_then(Value::as_array) {
                    let mut subs = subscribed_uris.lock().expect("subs mutex");
                    for item in arr {
                        if let Some(uri) = item.as_str() {
                            subs.insert(uri.to_owned());
                        }
                    }
                }
            }
            "unsubscribe" => {
                if let Some(arr) = obj.get("uris").and_then(Value::as_array) {
                    let mut subs = subscribed_uris.lock().expect("subs mutex");
                    for item in arr {
                        if let Some(uri) = item.as_str() {
                            subs.remove(uri);
                        }
                    }
                }
            }
            "cancel" => {
                if let Some(id) = obj.get("id").and_then(Value::as_u64)
                    && let Some(token) = in_flight.lock().expect("in_flight mutex").get(&id)
                {
                    token.cancel_by_client();
                    let _ = state.queue.push(UiCommand::SweepCancelled);
                }
            }
            "request" => {
                if !handle_incoming_request(obj, session, &state, &in_flight, &writer_tx) {
                    break;
                }
            }
            _ => break,
        }
    }

    // Disconnect cleanup: cancel active in-flight calls and detach the session without closing tabs.
    {
        let tokens: Vec<CancelToken> = in_flight
            .lock()
            .expect("in_flight mutex")
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel_by_system();
        }
    }
    state
        .clients
        .lock()
        .expect("clients mutex")
        .remove(&conn_id);
    close_connection(&writer_tx, &connection, SHUTDOWN_APP_QUIT);
    let _ = state.queue.push(UiCommand::Detach { session });
    if let Ok(handle) = writer_handle {
        let _ = handle.join();
    }
}

fn handle_incoming_request(
    obj: &Map<String, Value>,
    session: SessionId,
    state: &Arc<ServerState>,
    in_flight: &Arc<Mutex<BTreeMap<u64, CancelToken>>>,
    writer_tx: &mpsc::Sender<WriterMsg>,
) -> bool {
    let Some(id) = obj.get("id").and_then(Value::as_u64) else {
        return false;
    };
    let form = match obj.get("form").and_then(Value::as_str) {
        Some("envelope") => Form::Envelope,
        Some("arguments") => Form::Arguments,
        _ => return false,
    };
    let Some(payload) = obj.get("payload") else {
        return false;
    };
    let progress_token = obj.get("progress_token").cloned();
    let payload_bytes = match serde_json::to_vec(payload) {
        Ok(b) => b,
        Err(_) => return false,
    };
    match Request::from_slice(&payload_bytes) {
        Ok(request) => {
            let cancel = CancelToken::new();
            in_flight
                .lock()
                .expect("in_flight mutex")
                .insert(id, cancel.clone());
            if !state.queue.push(UiCommand::HandleRequest {
                session,
                request_id: id,
                form,
                request: Box::new(request),
                progress_token,
                cancel,
                in_flight: Arc::clone(in_flight),
                writer_tx: writer_tx.clone(),
            }) {
                in_flight.lock().expect("in_flight mutex").remove(&id);
                return false;
            }
            true
        }
        Err(err) => {
            let resp = omnia_agent::in_form(
                Response::new(None, None, Err(err)).expect("error response needs no doc"),
                form,
            );
            let _ = writer_tx.send(WriterMsg::Frame(format_response(id, &resp)));
            true
        }
    }
}

/// The client kind of a valid `hello`, or `None` to refuse the connection.
fn verify_hello(val: &Value, expected_token: &str) -> Option<ClientKind> {
    let obj = val.as_object()?;
    if obj.len() != 4 {
        return None;
    }
    if obj.get("type").and_then(Value::as_str) != Some("hello") {
        return None;
    }
    if obj.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
        return None;
    }
    let client = ClientKind::from_wire(obj.get("client").and_then(Value::as_str)?)?;
    let token = obj.get("token").and_then(Value::as_str)?;
    if token.len() != TOKEN_HEX_LEN
        || !token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    constant_time_eq(token.as_bytes(), expected_token.as_bytes()).then_some(client)
}

/// Constant-time comparison of two byte slices.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn format_welcome(session: SessionId, docs: &[AttachedDoc]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": "welcome",
        "protocol": PROTOCOL_VERSION,
        "session_id": session.as_u64(),
        "docs": docs,
        "features": FEATURES,
    }))
    .expect("welcome serializes")
}

fn format_response(id: u64, response: &Response) -> Vec<u8> {
    format!(
        r#"{{"type":"response","id":{id},"response":{}}}"#,
        response.to_json()
    )
    .into_bytes()
}

fn format_progress(id: u64, token: Option<&Value>, progress: &Progress) -> Vec<u8> {
    let mut obj = Map::new();
    obj.insert("type".to_owned(), Value::String("progress".to_owned()));
    obj.insert("id".to_owned(), json!(id));
    if let Some(tok) = token {
        obj.insert("progress_token".to_owned(), tok.clone());
    }
    obj.insert(
        "progress".to_owned(),
        serde_json::to_value(progress).expect("progress serializes"),
    );
    serde_json::to_vec(&Value::Object(obj)).expect("progress frame serializes")
}

fn format_resource_updated(uri: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": "resource_updated",
        "uri": uri,
    }))
    .expect("resource_updated serializes")
}

fn format_resources_list_changed(docs: &[AttachedDoc]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": "resources_list_changed",
        "docs": docs,
    }))
    .expect("resources_list_changed serializes")
}

fn subscribed_doc_id(uri: &str) -> Option<DocId> {
    let rest = uri.strip_prefix("omnia://doc/")?;
    let path = rest.split_once('?').map_or(rest, |(p, _)| p);
    let mut parts = path.split('/');
    let id_str = parts.next()?;
    let doc_id: DocId = id_str.parse().ok()?;
    match parts.next() {
        None => Some(doc_id),
        Some("items" | "nets") if parts.next().is_none() => Some(doc_id),
        _ => None,
    }
}

/// Reads one length-prefixed frame (`u32` big-endian length <= `AK2`, then compact UTF-8 JSON).
/// Rejects `len == 0` or `len > AK2` before allocating.
pub(crate) fn read_frame(reader: &mut dyn Read) -> io::Result<Vec<u8>> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header);
    if len == 0 || u64::from(len) > MAX_REQUEST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} outside 1..={MAX_REQUEST_BYTES}"),
        ));
    }
    let mut buf = vec![0u8; len as usize];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

/// Writes one length-prefixed frame (`u32` big-endian length <= `AK2`, then payload) and flushes.
pub(crate) fn write_frame(writer: &mut dyn Write, payload: &[u8]) -> io::Result<()> {
    if payload.is_empty() || payload.len() as u64 > MAX_REQUEST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "outbound frame length out of bounds",
        ));
    }
    let header = (payload.len() as u32).to_be_bytes();
    writer.write_all(&header)?;
    writer.write_all(payload)?;
    writer.flush()
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn generate_csprng_token() -> io::Result<[u8; TOKEN_BYTES]> {
    let mut buf = [0u8; TOKEN_BYTES];
    #[cfg(unix)]
    {
        let mut f = File::open("/dev/urandom")?;
        f.read_exact(&mut buf)?;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{
            BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
        };
        // SAFETY: `buf` is a writable 32-byte buffer and system preferred RNG takes null alg handle.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(io::Error::other(format!(
                "BCryptGenRandom failed with NTSTATUS 0x{status:08x}"
            )));
        }
    }
    Ok(buf)
}

/// Resolves the platform owner-only runtime directory without ever falling back to `/tmp` or
/// `%TEMP%` (mcp-plan.md §§11.6.5, 12.2).
pub(crate) fn default_runtime_dir() -> io::Result<PathBuf> {
    runtime_dir_from_env(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

pub(crate) fn runtime_dir_from_env(
    xdg: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    local_appdata: Option<&std::ffi::OsStr>,
) -> io::Result<PathBuf> {
    let _ = (xdg, home, local_appdata);
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let Some(raw) = xdg else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "XDG_RUNTIME_DIR is unset (refusing /tmp fallback)",
            ));
        };
        if raw.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "XDG_RUNTIME_DIR is empty (refusing /tmp fallback)",
            ));
        }
        let base = PathBuf::from(raw);
        if !base.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "XDG_RUNTIME_DIR must be an absolute path",
            ));
        }
        Ok(base.join("omnia"))
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(raw) = xdg
            && !raw.is_empty()
        {
            let base = PathBuf::from(raw);
            if !base.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "XDG_RUNTIME_DIR must be an absolute path",
                ));
            }
            return Ok(base.join("omnia"));
        }
        let Some(home) = home else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "HOME is unset (refusing /tmp fallback)",
            ));
        };
        if home.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HOME is empty (refusing /tmp fallback)",
            ));
        }
        let home_path = PathBuf::from(home);
        if !home_path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HOME must be an absolute path",
            ));
        }
        Ok(home_path
            .join("Library")
            .join("Application Support")
            .join("Omnia")
            .join("run"))
    }
    #[cfg(windows)]
    {
        let Some(raw) = local_appdata else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "LOCALAPPDATA is unset (refusing %TEMP% fallback)",
            ));
        };
        if raw.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "LOCALAPPDATA is empty (refusing %TEMP% fallback)",
            ));
        }
        let base = PathBuf::from(raw);
        if !base.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "LOCALAPPDATA must be an absolute path",
            ));
        }
        Ok(base.join("Omnia").join("run"))
    }
}

fn write_token_file_atomic(
    token_path: &Path,
    pid: u32,
    endpoint: &str,
    token: &str,
) -> io::Result<()> {
    let parent = token_path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "token path has no parent"))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".agent.token.{pid}.{seq}.tmp"));
    let body = serde_json::to_vec(&json!({
        "v": PROTOCOL_VERSION,
        "pid": pid,
        "endpoint": endpoint,
        "token": token,
    }))
    .expect("token descriptor serializes");

    let write_res = (|| -> io::Result<()> {
        let mut file = create_owner_only_file(&tmp_path)?;
        file.write_all(&body)?;
        file.sync_all()?;
        drop(file);
        rename_owner_only(&tmp_path, token_path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

// ---- Platform-specific directory, file, and IPC transport ------------------------------------

#[cfg(unix)]
use platform_unix::{
    PlatformListener, PlatformStream, StreamShutdown, WakeHandle, bind_platform_listener,
    create_owner_only_file, ensure_owner_only_dir, rename_owner_only,
};
#[cfg(windows)]
use platform_windows::{
    PlatformListener, PlatformStream, StreamShutdown, WakeHandle, bind_platform_listener,
    create_owner_only_file, ensure_owner_only_dir, rename_owner_only,
};

#[cfg(unix)]
mod platform_unix {
    use super::*;
    use std::ffi::CString;
    use std::net::Shutdown;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::net::{UnixListener, UnixStream};

    pub(super) struct WakeHandle {
        write_fd: OwnedFd,
    }

    impl WakeHandle {
        pub(super) fn wake(&self) {
            let byte = [1u8];
            // SAFETY: `write_fd` is a valid pipe write end.
            let _ = unsafe { libc::write(self.write_fd.as_raw_fd(), byte.as_ptr().cast(), 1) };
        }
    }

    pub(super) struct PlatformListener {
        listener: UnixListener,
        wake_read: OwnedFd,
        wake_write: OwnedFd,
    }

    impl PlatformListener {
        pub(super) fn wake_handle(&self) -> WakeHandle {
            let dup = unsafe { libc::dup(self.wake_write.as_raw_fd()) };
            assert!(dup >= 0, "dup wake pipe");
            // SAFETY: `dup` returned a new owned file descriptor.
            WakeHandle {
                write_fd: unsafe { OwnedFd::from_raw_fd(dup) },
            }
        }

        pub(super) fn accept(
            &mut self,
            stopped: &AtomicBool,
        ) -> io::Result<Option<PlatformStream>> {
            while !stopped.load(Ordering::Acquire) {
                let mut fds = [
                    libc::pollfd {
                        fd: self.listener.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: self.wake_read.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                // SAFETY: `fds` points to 2 valid `pollfd` entries.
                let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
                if rc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(err);
                }
                if fds[1].revents != 0 || stopped.load(Ordering::Acquire) {
                    return Ok(None);
                }
                if (fds[0].revents & libc::POLLIN) != 0 {
                    match self.listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            return Ok(Some(PlatformStream(stream)));
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                        Err(e) => return Err(e),
                    }
                }
            }
            Ok(None)
        }
    }

    pub(super) struct PlatformStream(UnixStream);

    impl PlatformStream {
        pub(super) fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
            self.0.set_read_timeout(timeout)
        }

        pub(super) fn try_clone_writer(&self) -> Option<Self> {
            self.0.try_clone().ok().map(Self)
        }

        pub(super) fn shutdown_handle(&self) -> StreamShutdown {
            StreamShutdown(self.0.try_clone().ok())
        }
    }

    pub(super) struct StreamShutdown(Option<UnixStream>);

    impl Clone for StreamShutdown {
        fn clone(&self) -> Self {
            Self(self.0.as_ref().and_then(|s| s.try_clone().ok()))
        }
    }

    impl StreamShutdown {
        pub(super) fn shutdown(&self) {
            if let Some(stream) = &self.0 {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }

        /// Ends a write the client is not reading.
        pub(super) fn cut(&self) {
            self.shutdown();
        }
    }

    impl Read for PlatformStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for PlatformStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    pub(super) fn ensure_owner_only_dir(dir: &Path) -> io::Result<()> {
        if !dir.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime directory must be absolute",
            ));
        }
        // Create missing intermediate parent directories owned by the app user (e.g.
        // `~/Library/Application Support/Omnia` on macOS) without altering existing directories.
        if let Some(parent) = dir.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent)?;
        }
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        // Inspect with `O_NOFOLLOW` + `fstat` so symlink races cannot slip through.
        let cpath = CString::new(dir.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in runtime dir path"))?;
        // SAFETY: `cpath` is NUL-terminated.
        let fd = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is a newly opened descriptor.
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
        // SAFETY: `owned` is valid and `stat` is writable.
        if unsafe { libc::fstat(owned.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fstat` succeeded.
        let st = unsafe { stat.assume_init() };
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime path is not a directory",
            ));
        }
        // SAFETY: `geteuid` cannot fail.
        let uid = unsafe { libc::geteuid() };
        if st.st_uid != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "runtime directory is not owned by current user",
            ));
        }
        if (st.st_mode & 0o077) != 0 {
            // SAFETY: `owned` is an `O_NOFOLLOW`-verified directory fd.
            if unsafe { libc::fchmod(owned.as_raw_fd(), 0o700 as libc::mode_t) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut restat = std::mem::MaybeUninit::<libc::stat>::zeroed();
            // SAFETY: `owned` is valid and `restat` is writable.
            if unsafe { libc::fstat(owned.as_raw_fd(), restat.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fstat` succeeded.
            let st2 = unsafe { restat.assume_init() };
            if (st2.st_mode & 0o077) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "runtime directory permissions are not owner-only",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn bind_platform_listener(
        runtime_dir: &Path,
        _pid: u32,
    ) -> io::Result<(PlatformListener, String)> {
        let sock_path = runtime_dir.join("agent.sock");
        if let Ok(meta) = fs::symlink_metadata(&sock_path) {
            if meta.file_type().is_symlink() || meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "agent.sock path is a symlink or directory",
                ));
            }
            fs::remove_file(&sock_path)?;
        }
        let listener = UnixListener::bind(&sock_path)?;
        fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;

        let mut pipe_fds = [0 as libc::c_int; 2];
        // SAFETY: `pipe_fds` holds two integers.
        if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe` succeeded and produced two valid fds.
        let (wake_read, wake_write) = unsafe {
            (
                OwnedFd::from_raw_fd(pipe_fds[0]),
                OwnedFd::from_raw_fd(pipe_fds[1]),
            )
        };
        for fd in [wake_read.as_raw_fd(), wake_write.as_raw_fd()] {
            let _ = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let endpoint = sock_path
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 socket path"))?
            .to_owned();
        Ok((
            PlatformListener {
                listener,
                wake_read,
                wake_write,
            },
            endpoint,
        ))
    }

    pub(super) fn create_owner_only_file(path: &Path) -> io::Result<File> {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }

    pub(super) fn rename_owner_only(tmp: &Path, dest: &Path) -> io::Result<()> {
        fs::rename(tmp, dest)
    }
}

#[cfg(windows)]
mod platform_windows {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
    };
    use windows_sys::Win32::Security::{
        ACL, ACL_REVISION, AddAccessAllowedAce, DACL_SECURITY_INFORMATION, EqualSid, GetLengthSid,
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
        TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenOwner, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FlushFileBuffers, GetFileInformationByHandle, MOVEFILE_REPLACE_EXISTING, MoveFileExW,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, READ_CONTROL, ReadFile, SYNCHRONIZE, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::SystemServices::SECURITY_DESCRIPTOR_REVISION;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, SetEvent,
        WaitForMultipleObjects,
    };

    struct LocalFreeGuard(PSECURITY_DESCRIPTOR);
    impl Drop for LocalFreeGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `GetSecurityInfo`.
                unsafe { windows_sys::Win32::Foundation::LocalFree(self.0) };
            }
        }
    }

    struct OwnerSecurity {
        _user_sid: Vec<u8>,
        acl_buf: Vec<u32>,
        sd: SECURITY_DESCRIPTOR,
    }

    impl OwnerSecurity {
        fn current_user() -> io::Result<Self> {
            let user_sid = current_user_sid()?;
            let mut acl_buf = vec![0u32; 64];
            let acl_bytes = (acl_buf.len() * std::mem::size_of::<u32>()) as u32;
            let acl_ptr = acl_buf.as_mut_ptr().cast::<ACL>();
            // SAFETY: `acl_buf` is `DWORD`-aligned and large enough for one `ACCESS_ALLOWED_ACE` + SID.
            if unsafe { InitializeAcl(acl_ptr, acl_bytes, ACL_REVISION) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `user_sid` is a valid SID and `acl_ptr` was initialized.
            if unsafe {
                AddAccessAllowedAce(
                    acl_ptr,
                    ACL_REVISION,
                    FILE_ALL_ACCESS,
                    user_sid.as_ptr() as PSID,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
            let sd_ptr = (&raw mut sd).cast::<core::ffi::c_void>();
            // SAFETY: `sd` is valid memory.
            if unsafe { InitializeSecurityDescriptor(sd_ptr, SECURITY_DESCRIPTOR_REVISION) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `sd_ptr` is valid and `user_sid` is a valid SID.
            if unsafe { SetSecurityDescriptorOwner(sd_ptr, user_sid.as_ptr() as PSID, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `sd_ptr` and `acl_ptr` are valid.
            if unsafe { SetSecurityDescriptorDacl(sd_ptr, 1, acl_ptr, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `sd_ptr` is valid; marks DACL protected (inheritance disabled).
            if unsafe { SetSecurityDescriptorControl(sd_ptr, SE_DACL_PROTECTED, SE_DACL_PROTECTED) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                _user_sid: user_sid,
                acl_buf,
                sd,
            })
        }

        fn attributes(&mut self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: (&raw mut self.sd).cast(),
                bInheritHandle: 0,
            }
        }

        fn acl_ptr(&self) -> *const ACL {
            self.acl_buf.as_ptr().cast()
        }

        fn user_sid_hash(&self) -> String {
            // Deterministic 64-bit FNV-1a over the raw SID bytes for pipe naming.
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for &b in &self._user_sid {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
            format!("{hash:016x}")
        }
    }

    fn query_token_info(
        class: windows_sys::Win32::Security::TOKEN_INFORMATION_CLASS,
    ) -> io::Result<Vec<u8>> {
        let mut token_raw: HANDLE = null_mut();
        // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token_raw` receives handle.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `token_raw` is a newly opened handle.
        let token = unsafe { OwnedHandle::from_raw_handle(token_raw) };
        let mut needed: u32 = 0;
        // SAFETY: query required buffer length.
        unsafe { GetTokenInformation(token.as_raw_handle(), class, null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u8; needed as usize];
        // SAFETY: `buf` has `needed` bytes.
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                class,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(buf)
    }

    fn copy_sid(sid: PSID) -> io::Result<Vec<u8>> {
        let sid_len = unsafe { GetLengthSid(sid) };
        if sid_len == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `sid` points to `sid_len` readable bytes.
        let sid_slice = unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), sid_len as usize) };
        Ok(sid_slice.to_vec())
    }

    fn current_user_sid() -> io::Result<Vec<u8>> {
        let buf = query_token_info(TokenUser)?;
        // SAFETY: `TokenUser` starts with `TOKEN_USER`.
        let user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
        copy_sid(user.User.Sid)
    }

    fn current_token_owner_sid() -> io::Result<Vec<u8>> {
        let buf = query_token_info(TokenOwner)?;
        // SAFETY: `TokenOwner` starts with `TOKEN_OWNER`.
        let owner = unsafe { &*(buf.as_ptr().cast::<TOKEN_OWNER>()) };
        copy_sid(owner.Owner)
    }

    fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"));
        }
        wide.push(0);
        Ok(wide)
    }

    pub(super) struct WakeHandle {
        event: Arc<OwnedHandle>,
    }

    impl WakeHandle {
        pub(super) fn wake(&self) {
            // SAFETY: `event` is a valid manual-reset event handle.
            let _ = unsafe { SetEvent(self.event.as_raw_handle()) };
        }
    }

    pub(super) struct PlatformListener {
        pipe_name: Vec<u16>,
        next_pipe: Option<OwnedHandle>,
        stop_event: Arc<OwnedHandle>,
    }

    impl PlatformListener {
        pub(super) fn wake_handle(&self) -> WakeHandle {
            WakeHandle {
                event: Arc::clone(&self.stop_event),
            }
        }

        pub(super) fn accept(
            &mut self,
            stopped: &AtomicBool,
        ) -> io::Result<Option<PlatformStream>> {
            while !stopped.load(Ordering::Acquire) {
                let pipe = match self.next_pipe.take() {
                    Some(h) => h,
                    None => create_pipe_instance(&self.pipe_name, false)?,
                };
                // SAFETY: manual-reset event initialized to unsignaled.
                let connect_ev_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
                if connect_ev_raw.is_null() {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: `connect_ev_raw` is a newly created handle.
                let connect_ev = unsafe { OwnedHandle::from_raw_handle(connect_ev_raw) };
                let mut overlapped = OVERLAPPED {
                    hEvent: connect_ev.as_raw_handle(),
                    ..Default::default()
                };
                // SAFETY: `pipe` and `overlapped` are valid.
                let ok = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), &mut overlapped) };
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    match err {
                        ERROR_PIPE_CONNECTED => {}
                        ERROR_IO_PENDING => {
                            let handles =
                                [connect_ev.as_raw_handle(), self.stop_event.as_raw_handle()];
                            // SAFETY: both event handles are live.
                            let wait =
                                unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                            if wait != WAIT_OBJECT_0 {
                                // SAFETY: wait for cancelled overlapped I/O before dropping stack `overlapped`.
                                let _ = unsafe { CancelIoEx(pipe.as_raw_handle(), &overlapped) };
                                let mut unused: u32 = 0;
                                let _ = unsafe {
                                    GetOverlappedResult(
                                        pipe.as_raw_handle(),
                                        &overlapped,
                                        &mut unused,
                                        1,
                                    )
                                };
                                return Ok(None);
                            }
                            let mut transferred: u32 = 0;
                            if unsafe {
                                GetOverlappedResult(
                                    pipe.as_raw_handle(),
                                    &overlapped,
                                    &mut transferred,
                                    1,
                                )
                            } == 0
                            {
                                continue;
                            }
                        }
                        _ => return Err(io::Error::from_raw_os_error(err as i32)),
                    }
                }
                return Ok(Some(PlatformStream::new(
                    pipe,
                    Arc::clone(&self.stop_event),
                )?));
            }
            Ok(None)
        }
    }

    pub(super) struct PlatformStream {
        handle: Arc<OwnedHandle>,
        stop_event: Arc<OwnedHandle>,
        conn_stop_event: Arc<OwnedHandle>,
        read_timeout: Option<Duration>,
    }

    impl PlatformStream {
        fn new(handle: OwnedHandle, stop_event: Arc<OwnedHandle>) -> io::Result<Self> {
            // SAFETY: manual-reset event initialized unsignaled for per-connection shutdown.
            let conn_stop_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
            if conn_stop_raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let conn_stop_event = Arc::new(unsafe { OwnedHandle::from_raw_handle(conn_stop_raw) });
            Ok(Self {
                handle: Arc::new(handle),
                stop_event,
                conn_stop_event,
                read_timeout: None,
            })
        }

        pub(super) fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
            self.read_timeout = timeout;
            Ok(())
        }

        pub(super) fn try_clone_writer(&self) -> Option<Self> {
            Some(Self {
                handle: Arc::clone(&self.handle),
                stop_event: Arc::clone(&self.stop_event),
                conn_stop_event: Arc::clone(&self.conn_stop_event),
                read_timeout: self.read_timeout,
            })
        }

        pub(super) fn shutdown_handle(&self) -> StreamShutdown {
            StreamShutdown {
                handle: Arc::clone(&self.handle),
                conn_stop_event: Arc::clone(&self.conn_stop_event),
            }
        }

        fn is_stopped(&self) -> bool {
            let checks = [self.conn_stop_event.as_raw_handle()];
            unsafe {
                WaitForMultipleObjects(1, checks.as_ptr(), 0, 0)
                    != windows_sys::Win32::Foundation::WAIT_TIMEOUT
            }
        }

        fn is_server_shutting_down(&self) -> bool {
            let checks = [self.stop_event.as_raw_handle()];
            unsafe {
                WaitForMultipleObjects(1, checks.as_ptr(), 0, 0)
                    != windows_sys::Win32::Foundation::WAIT_TIMEOUT
            }
        }
    }

    #[derive(Clone)]
    pub(super) struct StreamShutdown {
        handle: Arc<OwnedHandle>,
        conn_stop_event: Arc<OwnedHandle>,
    }

    impl StreamShutdown {
        pub(super) fn shutdown(&self) {
            // SAFETY: signal per-connection stop first, then cancel any pending overlapped I/O.
            let _ = unsafe { SetEvent(self.conn_stop_event.as_raw_handle()) };
            let _ = unsafe { CancelIoEx(self.handle.as_raw_handle(), null()) };
        }

        /// Ends a write or a flush the client is not reading. `FlushFileBuffers` waits for the
        /// client however long it takes and only disconnecting the pipe releases it, which also
        /// drops what the client had not read.
        pub(super) fn cut(&self) {
            self.shutdown();
            // SAFETY: `handle` is a live server end of a named pipe.
            let _ = unsafe { DisconnectNamedPipe(self.handle.as_raw_handle()) };
        }
    }

    impl Read for PlatformStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            if self.is_stopped() {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "pipe read stopped",
                ));
            }
            // SAFETY: manual-reset event initialized to unsignaled.
            let ev_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
            if ev_raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let ev = unsafe { OwnedHandle::from_raw_handle(ev_raw) };
            let mut overlapped = OVERLAPPED {
                hEvent: ev.as_raw_handle(),
                ..Default::default()
            };
            let mut read_bytes: u32 = 0;
            let to_read = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            // SAFETY: `buf` is writable for `to_read` bytes and `overlapped` outlives the I/O.
            let ok = unsafe {
                ReadFile(
                    self.handle.as_raw_handle(),
                    buf.as_mut_ptr(),
                    to_read,
                    &mut read_bytes,
                    &mut overlapped,
                )
            };
            if ok != 0 {
                return Ok(read_bytes as usize);
            }
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            let timeout_ms = self.read_timeout.map_or(INFINITE, |d| {
                u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
            });
            let handles = [ev.as_raw_handle(), self.conn_stop_event.as_raw_handle()];
            // SAFETY: both event handles are live.
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
            if wait != WAIT_OBJECT_0 {
                let _ = unsafe { CancelIoEx(self.handle.as_raw_handle(), &overlapped) };
                let mut unused: u32 = 0;
                let _ = unsafe {
                    GetOverlappedResult(self.handle.as_raw_handle(), &overlapped, &mut unused, 1)
                };
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pipe read interrupted or timed out",
                ));
            }
            // SAFETY: `overlapped` completed.
            if unsafe {
                GetOverlappedResult(self.handle.as_raw_handle(), &overlapped, &mut read_bytes, 1)
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(read_bytes as usize)
        }
    }

    impl Write for PlatformStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            if self.is_stopped() {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "pipe write stopped",
                ));
            }
            let ev_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
            if ev_raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let ev = unsafe { OwnedHandle::from_raw_handle(ev_raw) };
            let mut overlapped = OVERLAPPED {
                hEvent: ev.as_raw_handle(),
                ..Default::default()
            };
            let mut written: u32 = 0;
            let to_write = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            // SAFETY: `buf` is valid for `to_write` bytes and `overlapped` outlives the I/O.
            let ok = unsafe {
                WriteFile(
                    self.handle.as_raw_handle(),
                    buf.as_ptr(),
                    to_write,
                    &mut written,
                    &mut overlapped,
                )
            };
            if ok != 0 {
                return Ok(written as usize);
            }
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            let handles = [ev.as_raw_handle(), self.conn_stop_event.as_raw_handle()];
            let timeout_ms = if self.is_server_shutting_down() {
                250
            } else {
                INFINITE
            };
            // SAFETY: both event handles are live.
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
            if wait != WAIT_OBJECT_0 {
                let _ = unsafe { CancelIoEx(self.handle.as_raw_handle(), &overlapped) };
                // SAFETY: `overlapped` is live, and this waits until the cancelled write has ended.
                let ended = unsafe {
                    GetOverlappedResult(self.handle.as_raw_handle(), &overlapped, &mut written, 1)
                };
                // It finished before it could be cancelled. `write_all` retries an interrupted
                // write, which would send these bytes twice.
                if ended != 0 {
                    return Ok(written as usize);
                }
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "pipe write interrupted on shutdown",
                ));
            }
            // SAFETY: `overlapped` completed.
            if unsafe {
                GetOverlappedResult(self.handle.as_raw_handle(), &overlapped, &mut written, 1)
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            // SAFETY: `handle` is a valid pipe handle.
            let _ = unsafe { FlushFileBuffers(self.handle.as_raw_handle()) };
            Ok(())
        }
    }

    pub(super) fn ensure_owner_only_dir(dir: &Path) -> io::Result<()> {
        if !dir.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime directory must be absolute",
            ));
        }
        if let Some(parent) = dir.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent)?;
        }
        let mut sec = OwnerSecurity::current_user()?;
        let sa = sec.attributes();
        let wide = wide_path(dir)?;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `sa` holds valid owner-only DACL.
        if unsafe { CreateDirectoryW(wide.as_ptr(), &sa) } == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_ALREADY_EXISTS {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
        }
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES
                    | READ_CONTROL
                    | windows_sys::Win32::Storage::FileSystem::WRITE_DAC
                    | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut info: windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION =
            unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime directory must not be a reparse point",
            ));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime path is not a directory",
            ));
        }
        let mut owner_sid: PSID = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let rc = unsafe {
            GetSecurityInfo(
                handle.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner_sid,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            )
        };
        let _guard = LocalFreeGuard(sd);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let token_owner_sid = current_token_owner_sid()?;
        // For standard sessions `TokenOwner == TokenUser`; for elevated sessions `TokenOwner`
        // defaults to `BUILTIN\Administrators` on newly created objects.
        if owner_sid.is_null()
            || (unsafe { EqualSid(owner_sid, sec._user_sid.as_ptr() as PSID) } == 0
                && unsafe { EqualSid(owner_sid, token_owner_sid.as_ptr() as PSID) } == 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "runtime directory is not owned by current user",
            ));
        }
        let rc = unsafe {
            SetSecurityInfo(
                handle.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                sec.acl_ptr(),
                null(),
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    fn create_pipe_instance(pipe_name: &[u16], first: bool) -> io::Result<OwnedHandle> {
        let mut sec = OwnerSecurity::current_user()?;
        let sa = sec.attributes();
        let open_mode = PIPE_ACCESS_DUPLEX
            | FILE_FLAG_OVERLAPPED
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        // SAFETY: `pipe_name` is NUL-terminated UTF-16 and `sa` holds an owner-only DACL.
        let raw = unsafe {
            CreateNamedPipeW(
                pipe_name.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                windows_sys::Win32::System::Pipes::PIPE_UNLIMITED_INSTANCES,
                65_536,
                65_536,
                0,
                &sa,
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    pub(super) fn bind_platform_listener(
        _runtime_dir: &Path,
        pid: u32,
    ) -> io::Result<(PlatformListener, String)> {
        let sec = OwnerSecurity::current_user()?;
        let endpoint = format!(r"\\.\pipe\omnia-agent-{}-{pid}", sec.user_sid_hash());
        let wide: Vec<u16> = endpoint.encode_utf16().chain(std::iter::once(0)).collect();
        let first_pipe = create_pipe_instance(&wide, true)?;
        let stop_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop_raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let stop_event = Arc::new(unsafe { OwnedHandle::from_raw_handle(stop_raw) });
        Ok((
            PlatformListener {
                pipe_name: wide,
                next_pipe: Some(first_pipe),
                stop_event,
            },
            endpoint,
        ))
    }

    pub(super) fn create_owner_only_file(path: &Path) -> io::Result<File> {
        let mut sec = OwnerSecurity::current_user()?;
        let sa = sec.attributes();
        let wide = wide_path(path)?;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `sa` holds protected owner-only DACL.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                windows_sys::Win32::Foundation::GENERIC_WRITE,
                0,
                &sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(raw) })
    }

    pub(super) fn rename_owner_only(tmp: &Path, dest: &Path) -> io::Result<()> {
        let tmp_w = wide_path(tmp)?;
        let dest_w = wide_path(dest)?;
        // SAFETY: both paths are NUL-terminated UTF-16.
        if unsafe { MoveFileExW(tmp_w.as_ptr(), dest_w.as_ptr(), MOVEFILE_REPLACE_EXISTING) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn runtime_dir_from_env_never_falls_back_to_tmp_or_temp() {
        assert!(runtime_dir_from_env(None, None, None).is_err());
        assert!(
            runtime_dir_from_env(
                Some(OsStr::new("")),
                Some(OsStr::new("")),
                Some(OsStr::new(""))
            )
            .is_err()
        );
        assert!(
            runtime_dir_from_env(
                Some(OsStr::new("rel/xdg")),
                Some(OsStr::new("rel/home")),
                Some(OsStr::new("rel\\local"))
            )
            .is_err()
        );

        #[cfg(target_os = "macos")]
        assert_eq!(
            runtime_dir_from_env(None, Some(OsStr::new("/Users/tester")), None).unwrap(),
            PathBuf::from("/Users/tester/Library/Application Support/Omnia/run")
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(
            runtime_dir_from_env(Some(OsStr::new("/run/user/1000")), None, None).unwrap(),
            PathBuf::from("/run/user/1000/omnia")
        );
        #[cfg(windows)]
        assert_eq!(
            runtime_dir_from_env(
                None,
                None,
                Some(OsStr::new(r"C:\Users\tester\AppData\Local"))
            )
            .unwrap(),
            PathBuf::from(r"C:\Users\tester\AppData\Local\Omnia\run")
        );
    }

    /// A6.2: cutting a connection releases a writer whose client reads nothing, whether the frame
    /// fits the transport's buffer (a pipe's flush waits) or not (the write waits).
    #[test]
    fn a6_2_cutting_a_connection_releases_its_writer() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        for len in [16, 4 * 1024 * 1024] {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("oipc_cut_{}_{seq}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            ensure_owner_only_dir(&dir).expect("runtime dir");
            // A pipe name holds a process id. This one is no running app's.
            let id = std::process::id() ^ (0x4000_0000 + seq as u32);
            let (mut listener, endpoint) = bind_platform_listener(&dir, id).expect("listener");
            let client = thread::spawn(move || {
                #[cfg(unix)]
                let client = std::os::unix::net::UnixStream::connect(&endpoint);
                #[cfg(windows)]
                let client = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&endpoint);
                client.expect("connect")
            });
            let stopped = AtomicBool::new(false);
            let mut stream = listener.accept(&stopped).expect("accept").expect("client");
            let mut client = client.join().expect("client thread");
            let connection = stream.shutdown_handle();
            let (done_tx, done_rx) = mpsc::channel();
            thread::spawn(move || {
                let _ = write_frame(&mut stream, &vec![b' '; len]);
                let _ = done_tx.send(());
            });
            // Read enough to know where the writer is: past the payload of the short frame and
            // into its flush, or into the payload of the long one.
            let read = if len == 16 { 4 + len - 1 } else { 4 };
            client.read_exact(&mut vec![0; read]).expect("read");
            let early = done_rx.recv_timeout(Duration::from_millis(200));
            if cfg!(windows) || len > 16 {
                assert!(early.is_err(), "the writer should wait for its client");
                connection.cut();
                done_rx
                    .recv_timeout(Duration::from_secs(10))
                    .expect("cutting the connection releases the writer");
            }
            drop(client);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[cfg(unix)]
    mod unix_tests {
        use super::*;
        use crate::{
            agent_activity::SessionView,
            shell::test_support::{H, open},
        };
        use gpui::{AppContext, TestAppContext, VisualTestContext};
        use omnia_agent::{Policy, Roots};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixStream;
        use std::time::Instant;

        fn short_runtime_dir(tag: &str) -> PathBuf {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "oipc_{tag}_{}_{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            dir
        }

        fn pump_until_done<T>(cx: &mut VisualTestContext, handle: JoinHandle<T>) -> T {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !handle.is_finished() {
                cx.executor().advance_clock(Duration::from_millis(2));
                cx.run_until_parked();
                if Instant::now() >= deadline {
                    panic!("timed out waiting for background IPC client thread");
                }
                thread::sleep(Duration::from_millis(2));
            }
            cx.executor().advance_clock(Duration::from_millis(2));
            cx.run_until_parked();
            handle.join().expect("client thread panicked")
        }

        #[gpui::test]
        fn a4_4_ipc_rejects_bad_token_malformed_hello_and_oversized_frame_without_reply(
            cx: &mut TestAppContext,
        ) {
            let (h, cx) = open(cx);
            let dir = short_runtime_dir("rej");
            let ipc_handle = cx.update(|window, cx| {
                let win = window.window_handle();
                let ws = h.workspace.downgrade();
                let host = cx.new(|_| AgentHost::new(win, ws, Policy::headless(Roots::empty())));
                start_in_dir(host, dir.clone(), cx).expect("start_in_dir")
            });

            let dir_meta = fs::symlink_metadata(&dir).expect("runtime dir exists");
            assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700);
            let tok_meta =
                fs::symlink_metadata(ipc_handle.token_path()).expect("token file exists");
            assert_eq!(tok_meta.permissions().mode() & 0o777, 0o600);
            let endpoint = ipc_handle.endpoint().to_owned();
            let sock_meta = fs::symlink_metadata(&endpoint).expect("sock exists");
            assert_eq!(sock_meta.permissions().mode() & 0o777, 0o600);

            let token_val: Value =
                serde_json::from_slice(&fs::read(ipc_handle.token_path()).expect("read token"))
                    .expect("token json");
            let good_token = token_val["token"].as_str().expect("token").to_owned();
            assert_eq!(good_token.len(), 64);

            let client = thread::spawn(move || {
                // 1. Wrong 64-hex token: closes immediately with zero bytes replied.
                let bad_token = "f".repeat(64);
                let bad_token = if bad_token == good_token {
                    "0".repeat(64)
                } else {
                    bad_token
                };
                let mut s1 = UnixStream::connect(&endpoint).expect("connect s1");
                write_frame(
                    &mut s1,
                    &serde_json::to_vec(&json!({
                        "type": "hello",
                        "protocol": 1,
                        "token": bad_token,
                        "client": "call"
                    }))
                    .unwrap(),
                )
                .expect("send bad token hello");
                let mut buf = Vec::new();
                s1.read_to_end(&mut buf).expect("eof");
                assert!(buf.is_empty(), "wrong token must close with no reply");

                // 2. Malformed JSON hello: closes immediately with zero bytes replied.
                let mut s2 = UnixStream::connect(&endpoint).expect("connect s2");
                write_frame(&mut s2, b"{not json").expect("send malformed hello");
                buf.clear();
                s2.read_to_end(&mut buf).expect("eof");
                assert!(buf.is_empty(), "malformed hello must close with no reply");

                // 3. Oversized frame (> AK2): closes immediately without reading/replying.
                let mut s3 = UnixStream::connect(&endpoint).expect("connect s3");
                let over_header = ((MAX_REQUEST_BYTES + 1) as u32).to_be_bytes();
                s3.write_all(&over_header).expect("write oversized header");
                s3.flush().expect("flush");
                buf.clear();
                s3.read_to_end(&mut buf).expect("eof");
                assert!(buf.is_empty(), "oversized header must close with no reply");
            });

            pump_until_done(cx, client);
            drop(ipc_handle);
            assert!(!dir.join("agent.token").exists());
            assert!(!dir.join("agent.sock").exists());
            let _ = fs::remove_dir_all(&dir);
        }

        /// A6.1: the kind a `hello` declares reaches the session view and the activity log.
        #[gpui::test]
        fn a6_1_the_handshake_passes_the_client_kind_on(cx: &mut TestAppContext) {
            let (h, cx) = open(cx);
            let dir = short_runtime_dir("kind");
            let (host, ipc_handle) = cx.update(|window, cx| {
                let win = window.window_handle();
                let ws = h.workspace.downgrade();
                let host = cx.new(|_| AgentHost::new(win, ws, Policy::headless(Roots::empty())));
                let handle = start_in_dir(host.clone(), dir.clone(), cx).expect("start_in_dir");
                (host, handle)
            });
            let token: Value =
                serde_json::from_slice(&fs::read(ipc_handle.token_path()).expect("read token"))
                    .expect("token json");
            let endpoint = ipc_handle.endpoint().to_owned();
            let client = thread::spawn(move || {
                ["mcp", "serve", "call"].map(|kind| {
                    let mut s = UnixStream::connect(&endpoint).expect("connect");
                    let hello = json!({
                        "type": "hello",
                        "protocol": 1,
                        "token": token["token"],
                        "client": kind
                    });
                    write_frame(&mut s, &serde_json::to_vec(&hello).unwrap()).expect("hello");
                    read_frame(&mut s).expect("welcome");
                    s
                })
            });
            let streams = pump_until_done(cx, client);
            let kinds = [ClientKind::Mcp, ClientKind::Serve, ClientKind::Call];
            host.read_with(cx, |host, _| {
                let views: Vec<_> = host.session_views().iter().map(|v| v.client).collect();
                assert_eq!(views, kinds);
                let logged: Vec<_> = host.activity().map(|e| e.client).collect();
                assert_eq!(logged, [Some(kinds[2]), Some(kinds[1]), Some(kinds[0])]);
            });
            drop(streams);
            drop(ipc_handle);
            let _ = fs::remove_dir_all(&dir);
        }

        struct Served {
            host: Entity<AgentHost>,
            ipc: AgentIpcHandle,
            dir: PathBuf,
        }

        impl Served {
            fn start(h: &H, policy: Policy, tag: &str, cx: &mut VisualTestContext) -> Self {
                let dir = short_runtime_dir(tag);
                let (host, ipc) = cx.update(|window, cx| {
                    let (win, ws) = (window.window_handle(), h.workspace.downgrade());
                    let host = cx.new(|cx| {
                        let mut host = AgentHost::new(win, ws, policy);
                        host.set_shell(h.shell.downgrade(), cx);
                        host
                    });
                    let ipc = start_in_dir(host.clone(), dir.clone(), cx).expect("start_in_dir");
                    (host, ipc)
                });
                Self { host, ipc, dir }
            }

            /// Connects, then sends `frames` and a `ping`, and returns once the app answered it.
            fn attach(&self, frames: Vec<Value>, cx: &mut VisualTestContext) -> UnixStream {
                let endpoint = self.ipc.endpoint().to_owned();
                let hello = json!({
                    "type": "hello",
                    "protocol": 1,
                    "token": self.ipc.state.token,
                    "client": "mcp"
                });
                let client = thread::spawn(move || {
                    let mut s = UnixStream::connect(&endpoint).expect("connect");
                    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                    write_frame(&mut s, hello.to_string().as_bytes()).expect("hello");
                    let welcome = next(&mut s).expect("welcome");
                    assert_eq!(welcome["features"], json!(["client_info"]));
                    assert_released_bridge_accepts(&welcome);
                    for frame in frames {
                        write_frame(&mut s, frame.to_string().as_bytes()).expect("frame");
                    }
                    write_frame(&mut s, br#"{"type":"ping"}"#).expect("ping");
                    assert_eq!(next(&mut s).expect("pong")["type"], "pong");
                    s
                });
                let stream = pump_until_done(cx, client);
                pump_until(cx, |_| self.ipc.state.queue.is_empty());
                stream
            }

            fn sessions(&self, cx: &mut VisualTestContext) -> Vec<SessionView> {
                self.host.read_with(cx, |host, _| host.session_views())
            }

            fn disconnect(&self, session: SessionId, cx: &mut VisualTestContext) -> bool {
                self.host
                    .update(cx, |host, cx| host.disconnect_session(session, cx))
            }

            fn lines(&self, cx: &mut VisualTestContext) -> Vec<String> {
                self.host.read_with(cx, |host, _| {
                    host.activity()
                        .map(|e| format!("{} | {}", e.label, e.outcome))
                        .collect()
                })
            }
        }

        impl Drop for Served {
            fn drop(&mut self) {
                self.ipc.shutdown();
                let _ = fs::remove_dir_all(&self.dir);
            }
        }

        /// The rules by which `bridge.rs` in 0.1.0-pre.1 to 0.1.0-pre.5 takes a `welcome`. Frozen:
        /// those bridges stay in use, so a change here means the app has broken them.
        fn assert_released_bridge_accepts(welcome: &Value) {
            assert_eq!(welcome["type"], "welcome");
            assert_eq!(welcome["protocol"].as_u64(), Some(1));
            for doc in welcome["docs"].as_array().expect("docs") {
                let doc = doc.as_object().expect("doc object");
                let id = doc["doc_id"].as_str().expect("doc_id");
                assert!(id.parse::<DocId>().is_ok(), "{id}");
                assert!(
                    doc.get("path")
                        .is_none_or(|path| path.is_null() || path.is_string())
                );
                assert!(doc["revision"].is_u64() && doc["dirty"].is_boolean());
            }
        }

        /// The next frame, or `None` at the end of the stream.
        fn next(s: &mut UnixStream) -> Option<Value> {
            match read_frame(s) {
                // As strictly as a bridge reads it.
                Ok(bytes) => Some(parse_strict(&bytes).expect("frame json")),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => None,
                Err(e) => panic!("{e}"),
            }
        }

        fn place(id: u64, op: &str, designator: &str) -> Value {
            json!({
                "type": "request",
                "id": id,
                "form": "envelope",
                "payload": { "op": op, "params": {
                    "doc_id": "d1",
                    "expected_revision": 0,
                    "operations": [{
                        "op": "place_part",
                        "symbol": "Resistor-IEEE-Standard",
                        "at": [id * 10_000_000, 0],
                        "orient": "identity",
                        "designator": designator,
                        "value": "10k"
                    }]
                }}
            })
        }

        fn by_user() -> Value {
            json!({ "type": "shutdown", "reason": "disconnected_by_user" })
        }

        /// A6.2: a client's name is shown as inert, bounded text, only the first one counts, and a
        /// bridge that sends none or a bad one keeps working under its kind.
        #[gpui::test]
        fn a6_2_a_client_name_is_inert_bounded_and_taken_once(cx: &mut TestAppContext) {
            let (h, cx) = open(cx);
            let app = Served::start(&h, Policy::headless(Roots::empty()), "name", cx);
            let info = |name: Value| json!({ "type": "client_info", "name": name });
            let long = "n".repeat(100_000);
            let cut = format!("{}…", "n".repeat(63));
            let cases: [(Vec<Value>, Option<&str>); 9] = [
                (vec![], None),
                (vec![json!({ "type": "client_info" })], None),
                (vec![info(json!(7))], None),
                (vec![info(json!(""))], None),
                (vec![info(json!(" \n\u{202e} "))], None),
                (vec![info(json!("Test agent"))], Some("Test agent")),
                (vec![info(json!(" A\u{7}\n\u{202e}B\r "))], Some("AB")),
                (vec![info(json!(long))], Some(&cut)),
                (
                    vec![info(json!("first")), info(json!("second"))],
                    Some("first"),
                ),
            ];
            let mut streams = Vec::new();
            for (frames, name) in cases {
                streams.push(app.attach(frames.clone(), cx));
                let view = app.sessions(cx).pop().expect("attached");
                assert_eq!(view.name.as_deref(), name, "{frames:?}");
                assert_eq!(view.title(), name.unwrap_or("MCP client"));
            }
            // The first frame decides, even one that gave no name.
            let frames = vec![info(json!("")), info(json!("late"))];
            streams.push(app.attach(frames, cx));
            assert_eq!(app.sessions(cx).pop().expect("attached").name, None);
        }

        /// ATC-panel-06 through the host's call: a request and a job end cancelled, the client is
        /// told that the person did it, the tab stays open unchanged, the other session is left
        /// alone and the client may attach again (AQ17).
        #[gpui::test]
        fn a6_2_disconnect_cancels_everything_and_tells_the_client(cx: &mut TestAppContext) {
            let (h, cx) = open(cx);
            let policy = crate::approval::app_policy(Roots::empty());
            let app = Served::start(&h, policy, "bye", cx);
            let mut s = app.attach(vec![], cx);
            for frame in [
                json!({ "type": "client_info", "name": "Test agent" }),
                place(1, "apply", "R1"),
                place(2, "apply_job", "R2"),
            ] {
                write_frame(&mut s, frame.to_string().as_bytes()).expect("frame");
            }
            pump_until(cx, |cx| {
                app.sessions(cx).first().is_some_and(|v| v.waiting == 2)
            });
            let mut other = app.attach(vec![], cx);
            let views = app.sessions(cx);
            assert_eq!(views[0].title(), "Test agent");
            assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));

            assert!(app.disconnect(views[0].session, cx));
            assert!(!app.disconnect(views[0].session, cx), "only once");
            let client = thread::spawn(move || {
                let mut seen = Vec::new();
                while let Some(frame) = next(&mut s) {
                    seen.push(frame);
                }
                seen
            });
            let seen = pump_until_done(cx, client);
            assert_eq!(seen.last(), Some(&by_user()), "{seen:?}");
            assert_eq!(seen.iter().filter(|f| f["type"] == "shutdown").count(), 1);
            assert!(seen.iter().all(|f| f["id"] != 1), "{seen:?}");
            pump_until(cx, |_| {
                app.ipc.state.clients.lock().unwrap().len() == 1 && app.ipc.state.queue.is_empty()
            });

            assert_eq!(
                app.lines(cx),
                [
                    "Disconnected | Done",
                    "Added R2 | Cancelled",
                    "Added R1 | Cancelled",
                    "Connected | Done",
                    "Connected | Done",
                ]
            );
            cx.update(|_, cx| {
                assert!(!h.shell.read(cx).has_open_modal(cx));
                let documents = h.workspace.read(cx).documents();
                assert_eq!(documents.len(), 1);
                assert_eq!(documents[0].read(cx).doc().read(cx).revision(), 0);
            });
            let left: Vec<_> = app.sessions(cx).iter().map(|v| v.session).collect();
            assert_eq!(left, [views[1].session]);
            write_frame(&mut other, br#"{"type":"ping"}"#).expect("ping");
            assert_eq!(next(&mut other).expect("pong")["type"], "pong");

            let _again = app.attach(vec![], cx);
            assert_eq!(app.sessions(cx).len(), 2);
            assert_eq!(
                app.sessions(cx)[1].name,
                None,
                "a name ends with its session"
            );
        }

        /// A6.2: a client that stopped reading holds up neither Disconnect nor the app's exit.
        #[gpui::test]
        fn a6_2_a_client_that_stops_reading_is_cut(cx: &mut TestAppContext) {
            let (h, cx) = open(cx);
            for quit in [false, true] {
                let mut app = Served::start(&h, Policy::headless(Roots::empty()), "stall", cx);
                let mut s = app.attach(vec![], cx);
                let session = app.sessions(cx)[0].session;
                for id in 0..200 {
                    let request = json!({
                        "type": "request", "id": id, "form": "envelope",
                        "payload": { "op": "capabilities", "params": {} }
                    });
                    write_frame(&mut s, request.to_string().as_bytes()).expect("request");
                }
                pump_until(cx, |cx| {
                    app.host.read_with(cx, |host, _| {
                        host.activity().map(|entry| entry.count).max() >= Some(200)
                    })
                });
                let start = Instant::now();
                if quit {
                    app.ipc.shutdown();
                } else {
                    assert!(app.disconnect(session, cx));
                    pump_until(cx, |_| app.ipc.state.clients.lock().unwrap().is_empty());
                }
                assert!(start.elapsed() >= CLOSE_GRACE, "the client was not stalled");
                assert!(start.elapsed() < Duration::from_secs(8));
                drop(s);
            }
        }

        /// A6.2: requests already queued when the person disconnects neither run nor are logged.
        #[gpui::test]
        fn a6_2_requests_queued_before_disconnect_do_not_run(cx: &mut TestAppContext) {
            let new = json!({
                "type": "request", "id": 2, "form": "envelope",
                "payload": { "op": "new", "params": {} }
            });
            for policy in [
                Policy::headless(Roots::empty()),
                crate::approval::app_policy(Roots::empty()),
            ] {
                let mut cx = cx.clone();
                let (h, cx) = open(&mut cx);
                let app = Served::start(&h, policy, "queued", cx);
                let mut s = app.attach(vec![], cx);
                let session = app.sessions(cx)[0].session;
                for frame in [&place(1, "apply", "R1"), &new] {
                    write_frame(&mut s, frame.to_string().as_bytes()).expect("request");
                }
                let queued = || app.ipc.state.queue.inner.lock().unwrap().items.len();
                let deadline = Instant::now() + Duration::from_secs(10);
                while queued() < 2 {
                    assert!(Instant::now() < deadline, "the requests never arrived");
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(app.disconnect(session, cx));
                let client = thread::spawn(move || (next(&mut s), next(&mut s)));
                assert_eq!(pump_until_done(cx, client), (Some(by_user()), None));
                pump_until(cx, |_| queued() == 0);
                assert_eq!(app.lines(cx), ["Disconnected | Done", "Connected | Done"]);
                cx.update(|_, cx| {
                    let documents = h.workspace.read(cx).documents();
                    assert_eq!(documents.len(), 1);
                    assert_eq!(documents[0].read(cx).doc().read(cx).revision(), 0);
                    assert!(!h.shell.read(cx).has_open_modal(cx));
                });
            }
        }

        /// A6.2: a disconnect that lands while the connection is still being set up is not lost.
        #[gpui::test]
        fn a6_2_disconnect_during_attach_still_closes_the_connection(cx: &mut TestAppContext) {
            let (h, cx) = open(cx);
            let app = Served::start(&h, Policy::headless(Roots::empty()), "race", cx);
            for _ in 0..20 {
                let endpoint = app.ipc.endpoint().to_owned();
                let hello = json!({
                    "type": "hello",
                    "protocol": 1,
                    "token": app.ipc.state.token,
                    "client": "call"
                });
                let client = thread::spawn(move || {
                    let mut s = UnixStream::connect(&endpoint).expect("connect");
                    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                    write_frame(&mut s, hello.to_string().as_bytes()).expect("hello");
                    assert_released_bridge_accepts(&next(&mut s).expect("welcome"));
                    (next(&mut s), next(&mut s))
                });
                let host = app.host.clone();
                let subscription = cx.update(|_, cx| {
                    cx.observe(&host, |host, cx| {
                        let session = host.read(cx).session_views().first().map(|v| v.session);
                        if let Some(session) = session {
                            host.update(cx, |host, cx| host.disconnect_session(session, cx));
                        }
                    })
                });
                assert_eq!(pump_until_done(cx, client), (Some(by_user()), None));
                drop(subscription);
            }
        }

        #[gpui::test]
        fn a4_4_ipc_binds_tabs_dispatches_requests_emits_updates_detaches_and_shuts_down(
            cx: &mut TestAppContext,
        ) {
            let (h, cx) = open(cx);
            // Open a second pre-existing tab so the workspace has 2 tabs in order.
            cx.update(|window, cx| {
                h.workspace.update(cx, |ws, cx| {
                    ws.new_document(window, cx);
                });
            });
            cx.run_until_parked();
            let tab_count = cx.update(|_, cx| h.workspace.read(cx).documents().len());
            assert_eq!(tab_count, 2);

            let dir = short_runtime_dir("e2e");
            let mut ipc_handle = cx.update(|window, cx| {
                let win = window.window_handle();
                let ws = h.workspace.downgrade();
                let host = cx.new(|_| AgentHost::new(win, ws, Policy::headless(Roots::empty())));
                start_in_dir(host, dir.clone(), cx).expect("start_in_dir")
            });

            let token_val: Value =
                serde_json::from_slice(&fs::read(ipc_handle.token_path()).expect("read token"))
                    .expect("token json");
            let token = token_val["token"].as_str().expect("token").to_owned();
            let endpoint = token_val["endpoint"].as_str().expect("endpoint").to_owned();

            // Phase 1: connect, hello/welcome binds 2 tabs (d1, d2), ping/pong, subscribe + apply -> resource_updated, disconnect keeps tabs.
            let endpoint1 = endpoint.clone();
            let token1 = token.clone();
            let phase1 = thread::spawn(move || {
                let mut s = UnixStream::connect(&endpoint1).expect("connect");
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "hello",
                        "protocol": 1,
                        "token": token1,
                        "client": "mcp"
                    }))
                    .unwrap(),
                )
                .expect("write hello");

                let welcome: Value = serde_json::from_slice(&read_frame(&mut s).expect("welcome"))
                    .expect("welcome json");
                assert_eq!(welcome["type"], "welcome");
                assert_eq!(welcome["protocol"], 1);
                let docs = welcome["docs"].as_array().expect("docs array");
                assert_eq!(docs.len(), 2);
                assert_eq!(docs[0]["doc_id"], "d1");
                assert_eq!(docs[1]["doc_id"], "d2");

                // Ping / Pong
                write_frame(&mut s, br#"{"type":"ping"}"#).expect("ping");
                let pong: Value =
                    serde_json::from_slice(&read_frame(&mut s).expect("pong")).expect("pong json");
                assert_eq!(pong["type"], "pong");

                // Subscribe to d1
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "subscribe",
                        "uris": ["omnia://doc/d1"]
                    }))
                    .unwrap(),
                )
                .expect("subscribe");

                // Inspect d1
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "request",
                        "id": 1,
                        "form": "envelope",
                        "payload": {
                            "op": "inspect",
                            "params": { "doc_id": "d1", "include": ["summary"] }
                        }
                    }))
                    .unwrap(),
                )
                .expect("inspect");
                let resp1: Value = serde_json::from_slice(&read_frame(&mut s).expect("resp1"))
                    .expect("resp1 json");
                assert_eq!(resp1["type"], "response");
                assert_eq!(resp1["id"], 1);
                assert_eq!(resp1["response"]["doc_id"], "d1");

                // Apply mutation to d1 -> should trigger resource_updated for omnia://doc/d1
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "request",
                        "id": 2,
                        "form": "envelope",
                        "payload": {
                            "op": "apply",
                            "params": {
                                "doc_id": "d1",
                                "expected_revision": 0,
                                "operations": [{
                                    "op": "place_part",
                                    "symbol": "Resistor-IEEE-Standard",
                                    "at": [0, 0],
                                    "orient": "identity",
                                    "designator": "R1",
                                    "value": "10k"
                                }]
                            }
                        }
                    }))
                    .unwrap(),
                )
                .expect("apply");

                let mut saw_resp2 = false;
                let mut saw_updated = false;
                while !saw_resp2 || !saw_updated {
                    let msg: Value = serde_json::from_slice(&read_frame(&mut s).expect("frame"))
                        .expect("frame json");
                    match msg["type"].as_str() {
                        Some("response") if msg["id"] == 2 => {
                            assert_eq!(msg["response"]["revision"], 1, "{msg}");
                            saw_resp2 = true;
                        }
                        Some("resource_updated") => {
                            assert_eq!(msg["uri"], "omnia://doc/d1");
                            saw_updated = true;
                        }
                        other => panic!("unexpected frame: {other:?} {msg}"),
                    }
                }

                // Unsubscribe from d1 and verify unsubscribe succeeds cleanly before disconnecting.
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "unsubscribe",
                        "uris": ["omnia://doc/d1"]
                    }))
                    .unwrap(),
                )
                .expect("unsubscribe");
            });
            pump_until_done(cx, phase1);

            // Non-destructive disconnect keeps both user tabs open with R1 applied.
            cx.run_until_parked();
            assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 2);

            // Phase 2: connect again, receive shutdown notification when IPC handle shuts down.
            let mut s2 = UnixStream::connect(&endpoint).expect("connect s2");
            write_frame(
                &mut s2,
                &serde_json::to_vec(&json!({
                    "type": "hello",
                    "protocol": 1,
                    "token": token,
                    "client": "call"
                }))
                .unwrap(),
            )
            .expect("hello s2");
            let phase2_handshake = thread::spawn(move || {
                let welcome: Value =
                    serde_json::from_slice(&read_frame(&mut s2).expect("welcome2"))
                        .expect("welcome2");
                assert_eq!(welcome["type"], "welcome");
                s2
            });
            let mut s2 = pump_until_done(cx, phase2_handshake);

            ipc_handle.shutdown();
            let shutdown_frame: Value =
                serde_json::from_slice(&read_frame(&mut s2).expect("shutdown frame"))
                    .expect("json");
            assert_eq!(shutdown_frame["type"], "shutdown");
            assert!(!dir.join("agent.token").exists());
            assert!(!dir.join("agent.sock").exists());
            let _ = fs::remove_dir_all(&dir);
        }

        #[gpui::test]
        fn a4_4_shutdown_unblocks_queued_attach_prehandshake_and_cancels_active_session_jobs(
            cx: &mut TestAppContext,
        ) {
            // Part 1: Pre-handshake idle socket + queued `UiCommand::Attach` must not stall or deadlock `shutdown_with_cx`.
            let (h, cx) = open(cx);
            let dir1 = short_runtime_dir("sd1");
            let (host, mut ipc1) = cx.update(|window, cx| {
                let win = window.window_handle();
                let ws = h.workspace.downgrade();
                let host = cx.new(|_| AgentHost::new(win, ws, Policy::headless(Roots::empty())));
                let handle = start_in_dir(host.clone(), dir1.clone(), cx).expect("start_in_dir");
                (host, handle)
            });
            let tok1_val: Value =
                serde_json::from_slice(&fs::read(ipc1.token_path()).expect("read tok1"))
                    .expect("tok1 json");
            let token1 = tok1_val["token"].as_str().expect("token1").to_owned();
            let endpoint1 = tok1_val["endpoint"].as_str().expect("endpoint1").to_owned();

            // Open an idle pre-handshake connection AND send `hello` on a second connection so
            // `handle_connection` queues `UiCommand::Attach` without pumping `run_ui_loop`.
            let idle = UnixStream::connect(&endpoint1).expect("connect idle");
            let mut s_attach = UnixStream::connect(&endpoint1).expect("connect attach");
            write_frame(
                &mut s_attach,
                &serde_json::to_vec(&json!({
                    "type": "hello",
                    "protocol": 1,
                    "token": token1,
                    "client": "call"
                }))
                .unwrap(),
            )
            .expect("write hello");
            // Let the accept + conn threads reach `read_frame` (idle) and `reply_rx.recv()` (s_attach).
            thread::sleep(Duration::from_millis(50));

            let t0 = Instant::now();
            cx.update(|_, cx| ipc1.shutdown_with_cx(cx));
            assert!(
                t0.elapsed() < Duration::from_secs(1),
                "shutdown stalled on pre-handshake/queued Attach: {:?}",
                t0.elapsed()
            );
            drop(idle);
            drop(s_attach);
            let _ = fs::remove_dir_all(&dir1);

            // Part 2: An active session is closed synchronously on `shutdown_with_cx`, cancelling its jobs.
            let dir2 = short_runtime_dir("sd2");
            let mut ipc2 =
                cx.update(|_, cx| start_in_dir(host.clone(), dir2.clone(), cx).expect("start2"));
            let tok2_val: Value =
                serde_json::from_slice(&fs::read(ipc2.token_path()).expect("read tok2"))
                    .expect("tok2 json");
            let token2 = tok2_val["token"].as_str().expect("token2").to_owned();
            let endpoint2 = tok2_val["endpoint"].as_str().expect("endpoint2").to_owned();

            let client = thread::spawn(move || {
                let mut s = UnixStream::connect(&endpoint2).expect("connect s");
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "hello",
                        "protocol": 1,
                        "token": token2,
                        "client": "mcp"
                    }))
                    .unwrap(),
                )
                .expect("hello");
                let welcome: Value =
                    serde_json::from_slice(&read_frame(&mut s).expect("welcome")).expect("welcome");
                let session_u64 = welcome["session_id"].as_u64().expect("session_id");
                let mut batch_ops = Vec::new();
                for i in 0..8 {
                    batch_ops.push(json!({
                        "op": "place_part",
                        "symbol": "Resistor-IEEE-Standard",
                        "at": [i * 10_000_000, 0],
                        "orient": "identity",
                        "designator": format!("R{}", i + 1),
                        "value": "10k"
                    }));
                }
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "request",
                        "id": 1,
                        "form": "envelope",
                        "payload": {
                            "op": "apply_job",
                            "params": {
                                "doc_id": "d1",
                                "expected_revision": 0,
                                "operations": batch_ops
                            }
                        }
                    }))
                    .unwrap(),
                )
                .expect("apply_job");
                let job_id = loop {
                    let msg: Value =
                        serde_json::from_slice(&read_frame(&mut s).expect("resp")).expect("msg");
                    match msg["type"].as_str() {
                        Some("progress" | "resources_list_changed") => continue,
                        Some("response") => {
                            break msg["response"]["result"]["job_id"]
                                .as_str()
                                .unwrap_or_else(|| panic!("expected job_id in {msg}"))
                                .to_owned();
                        }
                        other => {
                            panic!(
                                "unexpected frame waiting for apply_job response: {other:?} {msg}"
                            )
                        }
                    }
                };
                (s, session_u64, job_id)
            });
            let (mut s, session_u64, job_id_str) = pump_until_done(cx, client);

            let session_id = ipc2
                .state
                .active_sessions
                .lock()
                .expect("active_sessions mutex")
                .iter()
                .copied()
                .find(|s| s.as_u64() == session_u64)
                .expect("attached session recorded in active_sessions");
            let job_id: omnia_agent::JobId = job_id_str.parse().expect("job_id parses");
            cx.update(|_, cx| {
                let h_ref = host.read(cx);
                assert!(h_ref.document(session_id, "d1".parse().unwrap()).is_some());
                let job = h_ref
                    .service()
                    .job_status(session_id, job_id)
                    .expect("job exists before shutdown");
                assert!(!job.state.is_cancelled());
            });

            cx.update(|_, cx| ipc2.shutdown_with_cx(cx));
            // Session must be closed immediately (and any active jobs torn down), while shutdown frame arrives.
            assert!(ipc2.state.active_sessions.lock().unwrap().is_empty());
            assert!(
                cx.update(|_, cx| host
                    .read(cx)
                    .document(session_id, "d1".parse().unwrap())
                    .is_none()),
                "active session must be closed on shutdown_with_cx"
            );
            loop {
                let msg: Value =
                    serde_json::from_slice(&read_frame(&mut s).expect("shutdown")).expect("json");
                if msg["type"] == "shutdown" {
                    break;
                }
            }
            let _ = fs::remove_dir_all(&dir2);
        }

        fn pump_until(
            cx: &mut VisualTestContext,
            mut pred: impl FnMut(&mut VisualTestContext) -> bool,
        ) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !pred(cx) {
                cx.executor().advance_clock(Duration::from_millis(2));
                cx.run_until_parked();
                if Instant::now() >= deadline {
                    panic!("timed out waiting for app condition");
                }
                thread::sleep(Duration::from_millis(2));
            }
        }

        #[gpui::test]
        fn a4_4_a4_3_ipc_app_mode_approval_cancel_and_detach_clear_ghosts(cx: &mut TestAppContext) {
            use crate::shell::test_support::bounds;
            use gpui::{Modifiers, MouseButton};

            let (h, cx) = open(cx);
            let dir = short_runtime_dir("app_approval");
            let (host, ipc_handle) = cx.update(|window, cx| {
                let host = cx.new(|_| {
                    AgentHost::new(
                        window.window_handle(),
                        h.workspace.downgrade(),
                        crate::approval::app_policy(Roots::empty()),
                    )
                });
                host.update(cx, |host, cx| {
                    host.set_shell(h.shell.downgrade(), cx);
                });
                let ipc_handle = start_in_dir(host.clone(), dir.clone(), cx).expect("start_in_dir");
                (host, ipc_handle)
            });

            let token_val: Value =
                serde_json::from_slice(&fs::read(ipc_handle.token_path()).expect("read token"))
                    .expect("token json");
            let token = token_val["token"].as_str().expect("token").to_owned();
            let endpoint = token_val["endpoint"].as_str().expect("endpoint").to_owned();

            let overlay = cx.update(|_, cx| {
                h.workspace.read(cx).documents()[0]
                    .read(cx)
                    .canvas()
                    .read(cx)
                    .overlay()
                    .expect("overlay")
            });

            // Phase 1: IPC apply in app mode opens AgentApprovalDialog + ghost; Approve commits revision 1.
            let (cancel_armed_tx, cancel_armed_rx) = mpsc::channel::<()>();
            let (detach_armed_tx, detach_armed_rx) = mpsc::channel::<()>();
            let client = thread::spawn(move || {
                let mut s = UnixStream::connect(&endpoint).expect("connect");
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "hello",
                        "protocol": 1,
                        "token": token,
                        "client": "mcp"
                    }))
                    .unwrap(),
                )
                .expect("hello");
                let welcome: Value =
                    serde_json::from_slice(&read_frame(&mut s).expect("welcome")).expect("json");
                assert_eq!(welcome["type"], "welcome");

                // 1) Approved apply
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "request",
                        "id": 1,
                        "form": "envelope",
                        "payload": {
                            "op": "apply",
                            "params": {
                                "doc_id": "d1",
                                "expected_revision": 0,
                                "operations": [{
                                    "op": "place_part",
                                    "symbol": "Resistor-IEEE-Standard",
                                    "at": [0, 0],
                                    "orient": "identity",
                                    "designator": "R1",
                                    "value": "10k"
                                }]
                            }
                        }
                    }))
                    .unwrap(),
                )
                .expect("apply 1");
                let resp1: Value =
                    serde_json::from_slice(&read_frame(&mut s).expect("resp1")).expect("json");
                assert_eq!(resp1["id"], 1);
                assert_eq!(
                    resp1["response"]["revision"], 1,
                    "expected revision 1 in {resp1}"
                );

                // 2) Cancelled apply while awaiting approval
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "request",
                        "id": 2,
                        "form": "envelope",
                        "payload": {
                            "op": "apply",
                            "params": {
                                "doc_id": "d1",
                                "expected_revision": 1,
                                "operations": [{
                                    "op": "place_part",
                                    "symbol": "Resistor-IEEE-Standard",
                                    "at": [10_000_000, 0],
                                    "orient": "identity",
                                    "designator": "R2",
                                    "value": "10k"
                                }]
                            }
                        }
                    }))
                    .unwrap(),
                )
                .expect("apply 2");
                cancel_armed_rx.recv().expect("modal opened for id 2");
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({"type": "cancel", "id": 2})).unwrap(),
                )
                .expect("cancel 2");
                let resp2: Value =
                    serde_json::from_slice(&read_frame(&mut s).expect("resp2")).expect("json");
                assert_eq!(resp2["id"], 2);
                assert_eq!(resp2["response"]["error"]["code"], "cancelled", "{resp2}");

                // 3) Disconnect while awaiting approval
                write_frame(
                    &mut s,
                    &serde_json::to_vec(&json!({
                        "type": "request",
                        "id": 3,
                        "form": "envelope",
                        "payload": {
                            "op": "apply",
                            "params": {
                                "doc_id": "d1",
                                "expected_revision": 1,
                                "operations": [{
                                    "op": "place_part",
                                    "symbol": "Resistor-IEEE-Standard",
                                    "at": [20_000_000, 0],
                                    "orient": "identity",
                                    "designator": "R3",
                                    "value": "10k"
                                }]
                            }
                        }
                    }))
                    .unwrap(),
                )
                .expect("apply 3");
                detach_armed_rx.recv().expect("modal opened for id 3");
                drop(s);
            });

            // Phase 1: wait for modal + ghost, then click Approve
            pump_until(cx, |cx| {
                cx.update(|_, cx| {
                    h.shell.read(cx).has_open_modal(cx)
                        && overlay.read(cx).agent_ghost().is_some()
                        && host.read(cx).active_approval_dialog().is_some()
                })
            });
            let approve_bounds = bounds(cx, "agent-approval-approve");
            let center = approve_bounds.center();
            cx.simulate_mouse_move(center, None, Modifiers::none());
            cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());

            pump_until(cx, |cx| {
                cx.update(|_, cx| {
                    !h.shell.read(cx).has_open_modal(cx)
                        && overlay.read(cx).agent_ghost().is_none()
                        && host.read(cx).active_approval_dialog().is_none()
                })
            });

            // Phase 2: wait for modal + ghost on request 2, signal client to send cancel, verify dismissed
            pump_until(cx, |cx| {
                cx.update(|_, cx| {
                    h.shell.read(cx).has_open_modal(cx)
                        && overlay.read(cx).agent_ghost().is_some()
                        && host.read(cx).active_approval_dialog().is_some()
                })
            });
            cancel_armed_tx.send(()).expect("signal cancel");
            pump_until(cx, |cx| {
                cx.update(|_, cx| {
                    !h.shell.read(cx).has_open_modal(cx)
                        && overlay.read(cx).agent_ghost().is_none()
                        && host.read(cx).active_approval_dialog().is_none()
                })
            });

            // Phase 3: wait for modal + ghost on request 3, signal client to disconnect, verify detach cleans up
            pump_until(cx, |cx| {
                cx.update(|_, cx| {
                    h.shell.read(cx).has_open_modal(cx)
                        && overlay.read(cx).agent_ghost().is_some()
                        && host.read(cx).active_approval_dialog().is_some()
                })
            });
            detach_armed_tx.send(()).expect("signal disconnect");
            pump_until_done(cx, client);
            pump_until(cx, |cx| {
                ipc_handle.state.active_sessions.lock().unwrap().is_empty()
                    && cx.update(|_, cx| {
                        !h.shell.read(cx).has_open_modal(cx)
                            && overlay.read(cx).agent_ghost().is_none()
                            && host.read(cx).active_approval_dialog().is_none()
                    })
            });
            drop(ipc_handle);
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
