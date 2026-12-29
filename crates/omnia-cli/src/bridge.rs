//! Fail-closed local-channel client bridge to a running `omnia-app` instance (A4.4;
//! mcp-plan.md §§11.6.5, 12.2).
//!
//! Plain blocking `std` threads and OS IPC primitives only (`AINV8`, `AD1`: no GPUI, no async
//! runtime, no domain logic).

use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use omnia_agent::{
    CancelToken, Form, MAX_REQUEST_BYTES, Progress, Request, Response,
    schema::{DocId, parse_strict},
};
use serde_json::{Value, json};

const PROTOCOL_VERSION: u64 = 1;
const TOKEN_HEX_LEN: usize = 64;
const MAX_TOKEN_FILE_BYTES: u64 = 64 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// The `welcome` feature that allows a `client_info` message (mcp-plan.md 11.6.7).
const FEATURE_CLIENT_INFO: &str = "client_info";
/// The most of a client's name worth sending. The app cleans it and cuts it to AK9.
const CLIENT_NAME_SEND_CHARS: usize = 256;

/// How long a request whose write failed waits for the reader to say why.
const CLOSE_REASON_WAIT: Duration = Duration::from_secs(1);

/// Why the channel closed, as told to the person running the client.
const CLOSED_UNEXPECTEDLY: &str = "local app channel closed";
const CLOSED_BY_APP: &str = "app shut down";
const CLOSED_BY_USER: &str = "disconnected by the user in Omnia";

/// Which CLI adapter is attaching to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientKind {
    Mcp,
    Serve,
    Call,
}

impl ClientKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Serve => "serve",
            Self::Call => "call",
        }
    }
}

/// Document entry reported by the app in `welcome` and `resources_list_changed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WelcomeDoc {
    pub doc_id: DocId,
    pub path: Option<String>,
    pub revision: u64,
    pub dirty: bool,
}

/// Async event pushed from the app to an attached `mcp` server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BridgeEvent {
    ResourceUpdated {
        uri: String,
    },
    ResourcesListChanged {
        docs: Vec<WelcomeDoc>,
    },
    Shutdown {
        /// The person pressed Disconnect. The app is still running.
        by_user: bool,
    },
}

/// Parsed and validated `agent.token` descriptor. Never includes the token in errors.
pub(crate) struct TokenDescriptor {
    pub endpoint: String,
    token: String,
}

impl std::fmt::Debug for TokenDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenDescriptor")
            .field("endpoint", &self.endpoint)
            .field("token", &"<redacted>")
            .finish()
    }
}

enum InFlightMsg {
    Progress(Progress),
    Response(Value),
    Closed(&'static str),
}

struct SharedState {
    next_id: AtomicU64,
    closed: AtomicBool,
    /// Set by the reader before `closed`.
    close_reason: OnceLock<&'static str>,
    in_flight: Mutex<BTreeMap<u64, mpsc::Sender<InFlightMsg>>>,
    pong_waiters: Mutex<VecDeque<mpsc::Sender<bool>>>,
    events: Mutex<Option<mpsc::Sender<BridgeEvent>>>,
}

impl SharedState {
    fn closed_event(&self) -> BridgeEvent {
        BridgeEvent::Shutdown {
            by_user: self.close_reason.get() == Some(&CLOSED_BY_USER),
        }
    }
}

/// Connected, authenticated local-channel bridge to `omnia-app`.
pub(crate) struct BridgeClient {
    welcome_docs: Vec<WelcomeDoc>,
    /// Whether a `client_info` may still be sent: the app takes it, once.
    may_send_name: AtomicBool,
    writer: Arc<Mutex<PlatformStream>>,
    shutdown: StreamShutdown,
    shared: Arc<SharedState>,
    reader_thread: Option<JoinHandle<()>>,
}

impl Drop for BridgeClient {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shutdown.shutdown();
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }
}

impl BridgeClient {
    /// Verifies the runtime directory and `agent.token` file (fail-closed, zero fallback),
    /// connects to the app endpoint, completes the mandatory `hello`/`welcome` handshake, and
    /// starts the reader thread.
    pub(crate) fn connect(
        client: ClientKind,
        explicit_token_file: Option<&Path>,
        events: Option<mpsc::Sender<BridgeEvent>>,
    ) -> io::Result<Self> {
        let token_path = resolve_token_path(explicit_token_file)?;
        let desc = read_verified_token_file(&token_path)?;
        let mut stream = connect_endpoint(&desc.endpoint, &token_path)?;
        let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));

        let hello = serde_json::to_vec(&json!({
            "type": "hello",
            "protocol": PROTOCOL_VERSION,
            "token": desc.token,
            "client": client.as_str(),
        }))
        .expect("hello serializes");
        write_frame(&mut stream, &hello)?;

        let welcome_bytes = read_frame(&mut stream).map_err(|e| {
            io::Error::new(e.kind(), "app rejected handshake or closed local channel")
        })?;
        let _ = stream.set_read_timeout(None);

        let welcome_val = parse_strict(&welcome_bytes).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("invalid welcome: {e}"))
        })?;
        let welcome_docs = parse_welcome(&welcome_val)?;
        let may_send_name = AtomicBool::new(has_feature(&welcome_val, FEATURE_CLIENT_INFO));

        let mut reader_stream = stream
            .try_clone_reader()
            .ok_or_else(|| io::Error::other("failed to clone local channel stream for reading"))?;
        let shutdown = stream.shutdown_handle();
        let writer = Arc::new(Mutex::new(stream));
        let shared = Arc::new(SharedState {
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            close_reason: OnceLock::new(),
            in_flight: Mutex::new(BTreeMap::new()),
            pong_waiters: Mutex::new(VecDeque::new()),
            events: Mutex::new(events),
        });

        let reader_shared = Arc::clone(&shared);
        let reader_thread = thread::Builder::new()
            .name("omnia-bridge-read".into())
            .spawn(move || run_reader(&mut reader_stream, &reader_shared))?;

        Ok(Self {
            welcome_docs,
            may_send_name,
            writer,
            shutdown,
            shared,
            reader_thread: Some(reader_thread),
        })
    }

    /// Initial bound documents returned by the app in `welcome`.
    pub(crate) fn welcome_docs(&self) -> &[WelcomeDoc] {
        &self.welcome_docs
    }

    /// Tells the app what the client calls itself, once, if the app takes it. An older app closes
    /// the connection over a message it does not know, so it is sent nothing. Best effort: the
    /// name is only shown.
    pub(crate) fn send_client_name(&self, name: &str) {
        if name.trim().is_empty() || !self.may_send_name.swap(false, Ordering::AcqRel) {
            return;
        }
        let name: String = name.chars().take(CLIENT_NAME_SEND_CHARS).collect();
        let frame = serde_json::to_vec(&json!({ "type": "client_info", "name": name }))
            .expect("client_info serializes");
        let _ = self.send_bytes(&frame);
    }

    /// Installs or replaces the async event channel for `mcp`.
    pub(crate) fn set_event_sender(&self, sender: mpsc::Sender<BridgeEvent>) {
        let mut events = self.shared.events.lock().expect("events mutex");
        // The reader sets `closed` before it looks for a sender. If it found none, its event is
        // repeated here; the receiver ends at the first.
        if self.shared.closed.load(Ordering::Acquire) {
            let _ = sender.send(self.shared.closed_event());
        }
        *events = Some(sender);
    }

    /// Hangs up. The reader then ends, and its last event is `Shutdown`, after every event the app
    /// sent before the last answer.
    pub(crate) fn hang_up(&self) {
        self.shutdown.shutdown();
    }

    /// Allocates the next monotonic request id on this channel.
    pub(crate) fn next_request_id(&self) -> u64 {
        self.shared.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Sends one decoded request using an already-allocated `id` and waits for its response,
    /// forwarding any progress notifications and propagating `cancel` immediately.
    pub(crate) fn request_with_id(
        &self,
        id: u64,
        form: Form,
        req: &Request,
        progress_token: Option<&Value>,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(Progress),
    ) -> io::Result<Response> {
        let (tx, rx) = mpsc::channel();
        self.shared
            .in_flight
            .lock()
            .expect("in_flight mutex")
            .insert(id, tx);
        // After the insert: the reader sets `closed` and then answers every entry it finds, so a
        // request is refused here or answered there, and never left waiting.
        if self.shared.closed.load(Ordering::Acquire) {
            self.shared
                .in_flight
                .lock()
                .expect("in_flight mutex")
                .remove(&id);
            let reason = self.shared.close_reason.get();
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                *reason.unwrap_or(&CLOSED_UNEXPECTEDLY),
            ));
        }

        let form_str = match form {
            Form::Envelope => "envelope",
            Form::Arguments => "arguments",
        };
        let payload_json = req.to_json();
        let frame = match progress_token {
            Some(tok) => {
                let tok_json = serde_json::to_string(tok).expect("token serializes");
                format!(
                    r#"{{"type":"request","id":{id},"form":"{form_str}","payload":{payload_json},"progress_token":{tok_json}}}"#
                )
            }
            None => format!(
                r#"{{"type":"request","id":{id},"form":"{form_str}","payload":{payload_json}}}"#
            ),
        };

        if let Err(err) = self.send_bytes(frame.as_bytes()) {
            // A write fails when the app has closed the channel, and the reader is about to learn
            // why. A frame that is too long was never written.
            let closed = if err.kind() == io::ErrorKind::InvalidInput {
                None
            } else {
                rx.recv_timeout(CLOSE_REASON_WAIT).ok()
            };
            self.shared
                .in_flight
                .lock()
                .expect("in_flight mutex")
                .remove(&id);
            return Err(match closed {
                Some(InFlightMsg::Closed(reason)) => {
                    io::Error::new(io::ErrorKind::ConnectionReset, reason)
                }
                _ => err,
            });
        }

        let mut cancel_sent = false;
        if cancel.is_cancelled() {
            let _ = self.cancel(id);
            cancel_sent = true;
        }

        loop {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(InFlightMsg::Progress(progress)) => on_progress(progress),
                Ok(InFlightMsg::Response(val)) => {
                    return Response::from_value(req.op().name(), val).map_err(|e| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid response from app: {e}"),
                        )
                    });
                }
                Ok(InFlightMsg::Closed(reason)) => {
                    return Err(io::Error::new(io::ErrorKind::ConnectionReset, reason));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !cancel_sent && cancel.is_cancelled() {
                        let _ = self.cancel(id);
                        cancel_sent = true;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "local app channel closed",
                    ));
                }
            }
        }
    }

    /// Convenience wrapper that allocates a request id and sends `req`.
    pub(crate) fn request(&self, form: Form, req: &Request) -> io::Result<Response> {
        let id = self.next_request_id();
        let cancel = CancelToken::new();
        self.request_with_id(id, form, req, None, &cancel, &mut |_| {})
    }

    /// Sends cooperative cancellation for an in-flight request `id`.
    pub(crate) fn cancel(&self, id: u64) -> io::Result<()> {
        let frame = format!(r#"{{"type":"cancel","id":{id}}}"#);
        self.send_bytes(frame.as_bytes())
    }

    /// Registers `uris` for `resource_updated` notifications from the app.
    pub(crate) fn subscribe(&self, uris: &[String]) -> io::Result<()> {
        if uris.is_empty() {
            return Ok(());
        }
        let frame = serde_json::to_vec(&json!({
            "type": "subscribe",
            "uris": uris,
        }))
        .expect("subscribe serializes");
        self.send_bytes(&frame)
    }

    /// Removes `uris` from `resource_updated` notifications from the app.
    pub(crate) fn unsubscribe(&self, uris: &[String]) -> io::Result<()> {
        if uris.is_empty() {
            return Ok(());
        }
        let frame = serde_json::to_vec(&json!({
            "type": "unsubscribe",
            "uris": uris,
        }))
        .expect("unsubscribe serializes");
        self.send_bytes(&frame)
    }

    /// Sends `ping` and waits for `pong`.
    #[cfg(test)]
    pub(crate) fn ping(&self) -> io::Result<()> {
        let (tx, rx) = mpsc::channel();
        self.shared
            .pong_waiters
            .lock()
            .expect("pong mutex")
            .push_back(tx);
        if let Err(err) = self.send_bytes(br#"{"type":"ping"}"#) {
            let _ = self
                .shared
                .pong_waiters
                .lock()
                .expect("pong mutex")
                .pop_back();
            return Err(err);
        }
        match rx.recv_timeout(HANDSHAKE_TIMEOUT) {
            Ok(true) => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "local app channel closed before pong",
            )),
        }
    }

    fn send_bytes(&self, payload: &[u8]) -> io::Result<()> {
        let mut guard = self.writer.lock().expect("writer mutex");
        write_frame(&mut *guard, payload)
    }
}

fn run_reader(stream: &mut PlatformStream, shared: &Arc<SharedState>) {
    let mut reason = CLOSED_UNEXPECTEDLY;
    while !shared.closed.load(Ordering::Acquire) {
        let Ok(bytes) = read_frame(stream) else {
            break;
        };
        let Ok(val) = parse_strict(&bytes) else {
            break;
        };
        let Some(obj) = val.as_object() else {
            break;
        };
        let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
            break;
        };
        match msg_type {
            "response" => {
                if let Some(id) = obj.get("id").and_then(Value::as_u64)
                    && let Some(resp) = obj.get("response")
                    && let Some(tx) = shared
                        .in_flight
                        .lock()
                        .expect("in_flight mutex")
                        .remove(&id)
                {
                    let _ = tx.send(InFlightMsg::Response(resp.clone()));
                }
            }
            "progress" => {
                if let Some(id) = obj.get("id").and_then(Value::as_u64)
                    && let Some(prog_val) = obj.get("progress")
                    && let Ok(progress) = serde_json::from_value::<Progress>(prog_val.clone())
                    && let Some(tx) = shared.in_flight.lock().expect("in_flight mutex").get(&id)
                {
                    let _ = tx.send(InFlightMsg::Progress(progress));
                }
            }
            "resource_updated" => {
                if let Some(uri) = obj.get("uri").and_then(Value::as_str)
                    && let Some(tx) = shared.events.lock().expect("events mutex").as_ref()
                {
                    let _ = tx.send(BridgeEvent::ResourceUpdated {
                        uri: uri.to_owned(),
                    });
                }
            }
            "resources_list_changed" => {
                let docs = obj
                    .get("docs")
                    .and_then(Value::as_array)
                    .map(|arr| parse_welcome_docs(arr))
                    .transpose()
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Some(tx) = shared.events.lock().expect("events mutex").as_ref() {
                    let _ = tx.send(BridgeEvent::ResourcesListChanged { docs });
                }
            }
            "pong" => {
                if let Some(tx) = shared.pong_waiters.lock().expect("pong mutex").pop_front() {
                    let _ = tx.send(true);
                }
            }
            "shutdown" => {
                reason = match obj.get("reason").and_then(Value::as_str) {
                    Some("disconnected_by_user") => CLOSED_BY_USER,
                    _ => CLOSED_BY_APP,
                };
                break;
            }
            _ => break,
        }
    }

    let _ = shared.close_reason.set(reason);
    shared.closed.store(true, Ordering::Release);
    let waiters = std::mem::take(&mut *shared.in_flight.lock().expect("in_flight mutex"));
    for (_, tx) in waiters {
        let _ = tx.send(InFlightMsg::Closed(reason));
    }
    let pongs: Vec<_> = shared
        .pong_waiters
        .lock()
        .expect("pong mutex")
        .drain(..)
        .collect();
    for tx in pongs {
        let _ = tx.send(false);
    }
    if let Some(tx) = shared.events.lock().expect("events mutex").as_ref() {
        let _ = tx.send(shared.closed_event());
    }
}

/// Whether the app's `welcome` names `feature`. An older app has no list.
fn has_feature(welcome: &Value, feature: &str) -> bool {
    welcome["features"]
        .as_array()
        .is_some_and(|features| features.iter().any(|f| f == feature))
}

/// The error that ends a server whose client the person disconnected.
pub(crate) fn disconnected_by_user() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, CLOSED_BY_USER)
}

fn parse_welcome(val: &Value) -> io::Result<Vec<WelcomeDoc>> {
    let obj = val
        .as_object()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "welcome must be an object"))?;
    if obj.get("type").and_then(Value::as_str) != Some("welcome") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected welcome handshake frame",
        ));
    }
    if obj.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported local channel protocol version",
        ));
    }
    let docs_arr = obj
        .get("docs")
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "welcome missing docs"))?;
    parse_welcome_docs(docs_arr)
}

fn parse_welcome_docs(arr: &[Value]) -> io::Result<Vec<WelcomeDoc>> {
    let mut docs = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "doc entry must be an object")
        })?;
        let doc_id: DocId = obj
            .get("doc_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid doc_id"))?;
        let path = match obj.get("path") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid doc path",
                ));
            }
        };
        let revision = obj
            .get("revision")
            .and_then(Value::as_u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid doc revision"))?;
        let dirty = obj
            .get("dirty")
            .and_then(Value::as_bool)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid doc dirty flag"))?;
        docs.push(WelcomeDoc {
            doc_id,
            path,
            revision,
            dirty,
        });
    }
    Ok(docs)
}

/// Resolves the `agent.token` path from an explicit `--app-token-file` override or the
/// platform's owner-only runtime directory. Never falls back to `/tmp` or `%TEMP%`.
pub(crate) fn resolve_token_path(explicit: Option<&Path>) -> io::Result<PathBuf> {
    resolve_token_path_from_env(
        explicit,
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

pub(crate) fn resolve_token_path_from_env(
    explicit: Option<&Path>,
    xdg: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    local_appdata: Option<&std::ffi::OsStr>,
) -> io::Result<PathBuf> {
    let _ = (xdg, home, local_appdata);
    if let Some(path) = explicit {
        if path.as_os_str().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "token file path must not be empty",
            ));
        }
        let raw = path.as_os_str().to_string_lossy();
        if raw.ends_with('/') || raw.ends_with('\\') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "token file path must name a file, not a directory",
            ));
        }
        return std::path::absolute(path);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let Some(raw) = xdg else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "XDG_RUNTIME_DIR is unset (no /tmp fallback)",
            ));
        };
        if raw.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "XDG_RUNTIME_DIR is empty (no /tmp fallback)",
            ));
        }
        let base = PathBuf::from(raw);
        if !base.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "XDG_RUNTIME_DIR must be an absolute path",
            ));
        }
        Ok(base.join("omnia").join("agent.token"))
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
            return Ok(base.join("omnia").join("agent.token"));
        }
        let Some(home) = home else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "HOME is unset (no /tmp fallback)",
            ));
        };
        if home.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HOME is empty (no /tmp fallback)",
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
            .join("run")
            .join("agent.token"))
    }
    #[cfg(windows)]
    {
        let Some(raw) = local_appdata else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "LOCALAPPDATA is unset (no %TEMP% fallback)",
            ));
        };
        if raw.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "LOCALAPPDATA is empty (no %TEMP% fallback)",
            ));
        }
        let base = PathBuf::from(raw);
        if !base.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "LOCALAPPDATA must be an absolute path",
            ));
        }
        Ok(base.join("Omnia").join("run").join("agent.token"))
    }
}

/// Reads and verifies `token_path` and its parent runtime directory fail-closed (§12.2, §11.6.5).
/// Never logs or echoes token contents in errors.
pub(crate) fn read_verified_token_file(token_path: &Path) -> io::Result<TokenDescriptor> {
    let raw_bytes = read_verified_token_bytes(token_path)?;
    let val = parse_strict(&raw_bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed token descriptor JSON",
        )
    })?;
    let obj = val.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "token descriptor must be a JSON object",
        )
    })?;
    if obj.get("v").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported token descriptor version",
        ));
    }
    let pid = obj
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid pid in token descriptor",
            )
        })?;
    let _ = pid;
    let endpoint = obj
        .get("endpoint")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "missing endpoint in token descriptor",
            )
        })?
        .to_owned();
    let token = obj
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| {
            s.len() == TOKEN_HEX_LEN && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid token format in token descriptor",
            )
        })?
        .to_owned();
    Ok(TokenDescriptor { endpoint, token })
}

fn read_bounded_file(mut file: File, path: &Path) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    io::Read::by_ref(&mut file)
        .take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("token file {} exceeds size limit", path.display()),
        ));
    }
    Ok(buf)
}

#[cfg(test)]
pub(crate) fn read_frame(reader: &mut dyn Read) -> io::Result<Vec<u8>> {
    read_frame_inner(reader)
}

#[cfg(not(test))]
fn read_frame(reader: &mut dyn Read) -> io::Result<Vec<u8>> {
    read_frame_inner(reader)
}

fn read_frame_inner(reader: &mut dyn Read) -> io::Result<Vec<u8>> {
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

#[cfg(test)]
pub(crate) fn write_frame(writer: &mut dyn Write, payload: &[u8]) -> io::Result<()> {
    write_frame_inner(writer, payload)
}

#[cfg(not(test))]
fn write_frame(writer: &mut dyn Write, payload: &[u8]) -> io::Result<()> {
    write_frame_inner(writer, payload)
}

fn write_frame_inner(writer: &mut dyn Write, payload: &[u8]) -> io::Result<()> {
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

// ---- Platform-specific fail-closed verification & connection ---------------------------------

#[cfg(unix)]
use platform_unix::{PlatformStream, StreamShutdown, connect_endpoint, read_verified_token_bytes};
#[cfg(windows)]
use platform_windows::{
    PlatformStream, StreamShutdown, connect_endpoint, read_verified_token_bytes,
};

#[cfg(unix)]
mod platform_unix {
    use super::*;
    use std::ffi::CString;
    use std::net::Shutdown;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;

    pub(super) struct PlatformStream(UnixStream);

    impl PlatformStream {
        pub(super) fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
            self.0.set_read_timeout(timeout)
        }

        pub(super) fn try_clone_reader(&self) -> Option<Self> {
            self.0.try_clone().ok().map(Self)
        }

        pub(super) fn shutdown_handle(&self) -> StreamShutdown {
            StreamShutdown(self.0.try_clone().ok())
        }
    }

    pub(super) struct StreamShutdown(Option<UnixStream>);

    impl StreamShutdown {
        pub(super) fn shutdown(&self) {
            if let Some(stream) = &self.0 {
                let _ = stream.shutdown(Shutdown::Both);
            }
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

    pub(super) fn read_verified_token_bytes(token_path: &Path) -> io::Result<Vec<u8>> {
        let parent = token_path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "token path has no parent directory",
            )
        })?;
        let file_name = token_path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "token path has no file name")
        })?;

        // 1. Inspect parent runtime directory with `symlink_metadata` then `O_NOFOLLOW` + `fstat`.
        let parent_meta = fs::symlink_metadata(parent).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("runtime directory {} unavailable: {e}", parent.display()),
            )
        })?;
        if parent_meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "runtime directory {} must not be a symlink",
                    parent.display()
                ),
            ));
        }
        if !parent_meta.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("runtime path {} is not a directory", parent.display()),
            ));
        }

        let c_parent = CString::new(parent.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in runtime dir path"))?;
        // SAFETY: `c_parent` is NUL-terminated.
        let dir_raw = unsafe {
            libc::open(
                c_parent.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if dir_raw < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ELOOP) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "runtime directory {} must not be a symlink",
                        parent.display()
                    ),
                ));
            }
            return Err(err);
        }
        // SAFETY: `dir_raw` is a newly opened descriptor.
        let dir_fd = unsafe { OwnedFd::from_raw_fd(dir_raw) };
        let dir_st = fstat_fd(dir_fd.as_raw_fd())?;
        // SAFETY: `geteuid` cannot fail.
        let uid = unsafe { libc::geteuid() };
        if (dir_st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("runtime path {} is not a directory", parent.display()),
            ));
        }
        if dir_st.st_uid != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "runtime directory {} is not owned by current user",
                    parent.display()
                ),
            ));
        }
        if (dir_st.st_mode & 0o077) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "runtime directory {} is accessible by group or others",
                    parent.display()
                ),
            ));
        }

        // 2. Inspect token file with `symlink_metadata`, then open via `openat(..., O_NOFOLLOW)`
        // + `fstat` to close TOCTOU between directory/file checks and reading.
        let file_meta = fs::symlink_metadata(token_path).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("token file {} unavailable: {e}", token_path.display()),
            )
        })?;
        if file_meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("token file {} must not be a symlink", token_path.display()),
            ));
        }
        if !file_meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("token file {} is not a regular file", token_path.display()),
            ));
        }

        let c_name = CString::new(file_name.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in token file name"))?;
        // SAFETY: `dir_fd` is valid and `c_name` is NUL-terminated.
        let file_raw = unsafe {
            libc::openat(
                dir_fd.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                0,
            )
        };
        if file_raw < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ELOOP) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("token file {} must not be a symlink", token_path.display()),
                ));
            }
            return Err(err);
        }
        // SAFETY: `file_raw` is a newly opened descriptor.
        let file_fd = unsafe { OwnedFd::from_raw_fd(file_raw) };
        let file_st = fstat_fd(file_fd.as_raw_fd())?;
        if (file_st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("token file {} is not a regular file", token_path.display()),
            ));
        }
        if file_st.st_uid != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "token file {} is not owned by current user",
                    token_path.display()
                ),
            ));
        }
        if (file_st.st_mode & 0o077) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "token file {} is accessible by group or others",
                    token_path.display()
                ),
            ));
        }

        // SAFETY: `file_fd` is a verified regular-file descriptor.
        let flags = unsafe { libc::fcntl(file_fd.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: clear `O_NONBLOCK` on verified regular file.
        if unsafe {
            libc::fcntl(
                file_fd.as_raw_fd(),
                libc::F_SETFL,
                flags & !libc::O_NONBLOCK,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }

        read_bounded_file(File::from(file_fd), token_path)
    }

    fn fstat_fd(fd: std::os::unix::io::RawFd) -> io::Result<libc::stat> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
        // SAFETY: `fd` is valid and `stat` is writable.
        if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fstat` succeeded.
        Ok(unsafe { stat.assume_init() })
    }

    pub(super) fn connect_endpoint(
        endpoint: &str,
        token_path: &Path,
    ) -> io::Result<PlatformStream> {
        let path = Path::new(endpoint);
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "local socket endpoint must be an absolute path",
            ));
        }
        let expected_parent = token_path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "token path has no parent directory",
            )
        })?;
        let sock_parent = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "socket endpoint has no parent directory",
            )
        })?;
        if path.file_name() != Some(std::ffi::OsStr::new("agent.sock")) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "local socket endpoint must be named agent.sock",
            ));
        }
        // Verify the socket's parent directory (without following symlinks) is the exact same
        // inode as the already-verified `token_path` parent runtime directory.
        let c_expected = CString::new(expected_parent.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in runtime dir path"))?;
        let c_sock_parent = CString::new(sock_parent.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in socket dir path"))?;
        let expected_fd = unsafe {
            libc::open(
                c_expected.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if expected_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let expected_owned = unsafe { OwnedFd::from_raw_fd(expected_fd) };
        let sock_parent_fd = unsafe {
            libc::open(
                c_sock_parent.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if sock_parent_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let sock_parent_owned = unsafe { OwnedFd::from_raw_fd(sock_parent_fd) };
        let expected_st = fstat_fd(expected_owned.as_raw_fd())?;
        let sock_parent_st = fstat_fd(sock_parent_owned.as_raw_fd())?;
        if expected_st.st_dev != sock_parent_st.st_dev
            || expected_st.st_ino != sock_parent_st.st_ino
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "local socket must reside inside the verified runtime directory",
            ));
        }

        let meta = fs::symlink_metadata(path).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("local socket {} unavailable: {e}", path.display()),
            )
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("endpoint {} is not a Unix domain socket", path.display()),
            ));
        }
        // SAFETY: `geteuid` cannot fail.
        let uid = unsafe { libc::geteuid() };
        if meta.uid() != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "local socket is not owned by current user",
            ));
        }
        if (meta.mode() & 0o077) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "local socket is accessible by group or others",
            ));
        }
        let stream = UnixStream::connect(path)?;
        Ok(PlatformStream(stream))
    }
}

#[cfg(windows)]
mod platform_windows {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Authorization::{
        GetSecurityInfo, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SE_OBJECT_TYPE,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        CreateWellKnownSid, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetLengthSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_MAX_SID_SIZE, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenOwner, TokenUser,
        WinLocalSystemSid,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_PIPE, FlushFileBuffers,
        GetFileInformationByHandle, GetFileType, OPEN_EXISTING, READ_CONTROL, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, SYNCHRONIZE, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, SetEvent,
        WaitForMultipleObjects, WaitForSingleObject,
    };

    struct LocalFreeGuard(PSECURITY_DESCRIPTOR);
    impl Drop for LocalFreeGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `GetSecurityInfo`.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    pub(super) struct PlatformStream {
        handle: Arc<OwnedHandle>,
        stop_event: Arc<OwnedHandle>,
        read_timeout: Option<Duration>,
    }

    impl PlatformStream {
        fn new(handle: OwnedHandle) -> io::Result<Self> {
            // SAFETY: manual-reset event initialized unsignaled for shutdown coordination.
            let ev_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
            if ev_raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let stop_event = Arc::new(unsafe { OwnedHandle::from_raw_handle(ev_raw) });
            Ok(Self {
                handle: Arc::new(handle),
                stop_event,
                read_timeout: None,
            })
        }

        pub(super) fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
            self.read_timeout = timeout;
            Ok(())
        }

        pub(super) fn try_clone_reader(&self) -> Option<Self> {
            Some(Self {
                handle: Arc::clone(&self.handle),
                stop_event: Arc::clone(&self.stop_event),
                read_timeout: self.read_timeout,
            })
        }

        pub(super) fn shutdown_handle(&self) -> StreamShutdown {
            StreamShutdown {
                handle: Arc::clone(&self.handle),
                stop_event: Arc::clone(&self.stop_event),
            }
        }

        fn is_stopped(&self) -> bool {
            unsafe { WaitForSingleObject(self.stop_event.as_raw_handle(), 0) != WAIT_TIMEOUT }
        }
    }

    pub(super) struct StreamShutdown {
        handle: Arc<OwnedHandle>,
        stop_event: Arc<OwnedHandle>,
    }

    impl StreamShutdown {
        pub(super) fn shutdown(&self) {
            // SAFETY: signal stop_event before cancelling pending overlapped I/O so `run_reader`
            // never enters a blocking wait between `read_frame` calls.
            let _ = unsafe { SetEvent(self.stop_event.as_raw_handle()) };
            let _ = unsafe { CancelIoEx(self.handle.as_raw_handle(), null()) };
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
            let handles = [ev.as_raw_handle(), self.stop_event.as_raw_handle()];
            // SAFETY: `ev` and `stop_event` are live.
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
            let handles = [ev.as_raw_handle(), self.stop_event.as_raw_handle()];
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if wait != WAIT_OBJECT_0 {
                let _ = unsafe { CancelIoEx(self.handle.as_raw_handle(), &overlapped) };
                let mut unused: u32 = 0;
                let _ = unsafe {
                    GetOverlappedResult(self.handle.as_raw_handle(), &overlapped, &mut unused, 1)
                };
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
            // SAFETY: `handle` is live.
            let _ = unsafe { FlushFileBuffers(self.handle.as_raw_handle()) };
            Ok(())
        }
    }

    fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"));
        }
        wide.push(0);
        Ok(wide)
    }

    fn query_token_info(
        class: windows_sys::Win32::Security::TOKEN_INFORMATION_CLASS,
    ) -> io::Result<Vec<u8>> {
        let mut token_raw: HANDLE = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token_raw) };
        let mut needed: u32 = 0;
        unsafe { GetTokenInformation(token.as_raw_handle(), class, null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u8; needed as usize];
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
        let sid_slice = unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), sid_len as usize) };
        Ok(sid_slice.to_vec())
    }

    pub(super) fn current_user_sid() -> io::Result<Vec<u8>> {
        let buf = query_token_info(TokenUser)?;
        let user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
        copy_sid(user.User.Sid)
    }

    fn current_token_owner_sid() -> io::Result<Vec<u8>> {
        let buf = query_token_info(TokenOwner)?;
        let owner = unsafe { &*(buf.as_ptr().cast::<TOKEN_OWNER>()) };
        copy_sid(owner.Owner)
    }

    fn local_system_sid() -> io::Result<Vec<u8>> {
        let mut size = SECURITY_MAX_SID_SIZE;
        let mut buf = vec![0u8; size as usize];
        if unsafe {
            CreateWellKnownSid(
                WinLocalSystemSid,
                null_mut(),
                buf.as_mut_ptr() as PSID,
                &mut size,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(size as usize);
        Ok(buf)
    }

    pub(super) fn verify_windows_owner_and_dacl(
        handle: HANDLE,
        obj_type: SE_OBJECT_TYPE,
        label: &str,
        user_sid: &[u8],
        token_owner_sid: &[u8],
        system_sid: &[u8],
    ) -> io::Result<()> {
        let mut owner_sid: PSID = null_mut();
        let mut dacl: *mut ACL = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let rc = unsafe {
            GetSecurityInfo(
                handle,
                obj_type,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner_sid,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            )
        };
        let _guard = LocalFreeGuard(sd);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        // Standard sessions have `TokenOwner == TokenUser`; elevated sessions assign
        // `TokenOwner` (e.g. `BUILTIN\Administrators`) as the default owner of created objects.
        if owner_sid.is_null()
            || (unsafe { EqualSid(owner_sid, user_sid.as_ptr() as PSID) } == 0
                && unsafe { EqualSid(owner_sid, token_owner_sid.as_ptr() as PSID) } == 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{label} is not owned by current user"),
            ));
        }
        if dacl.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{label} has a NULL DACL"),
            ));
        }
        let mut info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            GetAclInformation(
                dacl,
                (&raw mut info).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        for i in 0..info.AceCount {
            let mut ace_ptr: *mut core::ffi::c_void = null_mut();
            if unsafe { GetAce(dacl, i, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `ace_ptr` points to a valid `ACE_HEADER`.
            let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
            if u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE {
                // SAFETY: `ACCESS_ALLOWED_ACE` starts with `ACE_HEADER`.
                let ace = unsafe { &*(ace_ptr.cast::<ACCESS_ALLOWED_ACE>()) };
                let ace_sid = (&raw const ace.SidStart) as PSID;
                let is_user = unsafe { EqualSid(ace_sid, user_sid.as_ptr() as PSID) } != 0;
                let is_system = unsafe { EqualSid(ace_sid, system_sid.as_ptr() as PSID) } != 0;
                if !is_user && !is_system {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("{label} is accessible by non-owner principal"),
                    ));
                }
            } else if u32::from(header.AceType) != ACCESS_DENIED_ACE_TYPE {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{label} has unsupported ACL entry"),
                ));
            }
        }
        Ok(())
    }

    pub(super) fn read_verified_token_bytes(token_path: &Path) -> io::Result<Vec<u8>> {
        let parent = token_path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "token path has no parent directory",
            )
        })?;
        let user_sid = current_user_sid()?;
        let token_owner_sid = current_token_owner_sid()?;
        let system_sid = local_system_sid()?;

        // 1. Inspect parent directory via `symlink_metadata` + handle opened with
        // `FILE_FLAG_OPEN_REPARSE_POINT`.
        let parent_meta = fs::symlink_metadata(parent)?;
        if parent_meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "runtime directory {} must not be a symlink",
                    parent.display()
                ),
            ));
        }
        if !parent_meta.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("runtime path {} is not a directory", parent.display()),
            ));
        }
        let parent_wide = wide_path(parent)?;
        let parent_raw = unsafe {
            CreateFileW(
                parent_wide.as_ptr(),
                FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if parent_raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let parent_handle = unsafe { OwnedHandle::from_raw_handle(parent_raw) };
        let mut parent_info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(parent_handle.as_raw_handle(), &mut parent_info) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        if parent_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "runtime directory {} must not be a reparse point",
                    parent.display()
                ),
            ));
        }
        if parent_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("runtime path {} is not a directory", parent.display()),
            ));
        }
        verify_windows_owner_and_dacl(
            parent_handle.as_raw_handle(),
            SE_FILE_OBJECT,
            "runtime directory",
            &user_sid,
            &token_owner_sid,
            &system_sid,
        )?;

        // 2. Inspect and open token file without following reparse points.
        let file_meta = fs::symlink_metadata(token_path)?;
        if file_meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("token file {} must not be a symlink", token_path.display()),
            ));
        }
        if !file_meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("token file {} is not a regular file", token_path.display()),
            ));
        }
        let file_wide = wide_path(token_path)?;
        let file_raw = unsafe {
            CreateFileW(
                file_wide.as_ptr(),
                FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if file_raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let file_handle = unsafe { OwnedHandle::from_raw_handle(file_raw) };
        let mut file_info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file_handle.as_raw_handle(), &mut file_info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if file_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "token file {} must not be a reparse point",
                    token_path.display()
                ),
            ));
        }
        if file_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("token file {} is a directory", token_path.display()),
            ));
        }
        if unsafe { GetFileType(file_handle.as_raw_handle()) } != FILE_TYPE_DISK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "token file {} is not a regular disk file",
                    token_path.display()
                ),
            ));
        }
        verify_windows_owner_and_dacl(
            file_handle.as_raw_handle(),
            SE_FILE_OBJECT,
            "token file",
            &user_sid,
            &token_owner_sid,
            &system_sid,
        )?;
        read_bounded_file(File::from(file_handle), token_path)
    }

    pub(super) fn is_valid_pipe_suffix(suffix: &str) -> bool {
        let Some((hash, pid_str)) = suffix.split_once('-') else {
            return false;
        };
        hash.len() == 16
            && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && !pid_str.is_empty()
            && pid_str.bytes().all(|b| b.is_ascii_digit())
            && pid_str.parse::<u32>().is_ok()
    }

    pub(super) fn connect_endpoint(
        endpoint: &str,
        _token_path: &Path,
    ) -> io::Result<PlatformStream> {
        let Some(suffix) = endpoint.strip_prefix(r"\\.\pipe\omnia-agent-") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid local named pipe endpoint",
            ));
        };
        if !is_valid_pipe_suffix(suffix) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid local named pipe endpoint suffix",
            ));
        }
        let user_sid = current_user_sid()?;
        let token_owner_sid = current_token_owner_sid()?;
        let system_sid = local_system_sid()?;
        let wide: Vec<u16> = endpoint.encode_utf16().chain(std::iter::once(0)).collect();
        for _ in 0..10 {
            let raw = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE | READ_CONTROL,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            if raw != INVALID_HANDLE_VALUE {
                let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
                if unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_PIPE {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "endpoint is not a named pipe",
                    ));
                }
                verify_windows_owner_and_dacl(
                    handle.as_raw_handle(),
                    SE_KERNEL_OBJECT,
                    "named pipe endpoint",
                    &user_sid,
                    &token_owner_sid,
                    &system_sid,
                )?;
                return PlatformStream::new(handle);
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY {
                let _ = unsafe { WaitNamedPipeW(wide.as_ptr(), 500) };
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, "named pipe busy"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    const TEST_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ob_{tag}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp");
        dir
    }

    #[cfg(unix)]
    fn write_owner_only_dir(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(path).expect("mkdir runtime");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    }

    #[cfg(unix)]
    fn write_token_file(path: &Path, endpoint: &str, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let payload = serde_json::to_vec(&json!({
            "v": 1,
            "pid": std::process::id(),
            "endpoint": endpoint,
            "token": TEST_TOKEN,
        }))
        .expect("serialize token");
        fs::write(path, payload).expect("write token");
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod token");
    }

    #[test]
    fn resolve_token_path_fails_closed_without_tmp_fallback() {
        let missing = resolve_token_path_from_env(None, None, None, None);
        assert!(missing.is_err());

        let empty = resolve_token_path_from_env(
            None,
            Some(OsStr::new("")),
            Some(OsStr::new("")),
            Some(OsStr::new("")),
        );
        assert!(empty.is_err());

        let relative = resolve_token_path_from_env(
            None,
            Some(OsStr::new("relative/dir")),
            Some(OsStr::new("relative/home")),
            Some(OsStr::new("relative\\appdata")),
        );
        assert!(relative.is_err());

        #[cfg(target_os = "macos")]
        {
            let resolved =
                resolve_token_path_from_env(None, None, Some(OsStr::new("/Users/tester")), None)
                    .expect("macos home dir");
            assert_eq!(
                resolved,
                PathBuf::from("/Users/tester/Library/Application Support/Omnia/run/agent.token")
            );
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let resolved =
                resolve_token_path_from_env(None, Some(OsStr::new("/run/user/1000")), None, None)
                    .expect("linux xdg runtime dir");
            assert_eq!(resolved, PathBuf::from("/run/user/1000/omnia/agent.token"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_non_regular_and_permissive_token_or_dir() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{PermissionsExt, symlink};

        let base = temp_dir("verify");
        let rt = base.join("rt");
        write_owner_only_dir(&rt);
        let sock = rt.join("agent.sock");
        let real_token = rt.join("real.token");
        write_token_file(&real_token, &sock.to_string_lossy(), 0o600);

        // Happy baseline.
        let desc = read_verified_token_file(&real_token).expect("owner-only regular file passes");
        assert_eq!(desc.endpoint, sock.to_string_lossy());

        // Symlink token file is refused.
        let sym_token = rt.join("agent.token");
        symlink(&real_token, &sym_token).expect("symlink token");
        let err = read_verified_token_file(&sym_token).expect_err("symlink token must fail");
        assert!(!err.to_string().contains(TEST_TOKEN));

        // Directory in place of token file is refused.
        let dir_token = rt.join("dir.token");
        write_owner_only_dir(&dir_token);
        assert!(read_verified_token_file(&dir_token).is_err());

        // FIFO in place of token file is refused.
        let fifo_token = rt.join("fifo.token");
        let fifo_c = CString::new(fifo_token.as_os_str().as_bytes()).expect("cstr");
        let rc = unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo");
        assert!(read_verified_token_file(&fifo_token).is_err());

        // Group/other readable token files are refused.
        for bad_mode in [0o640, 0o604, 0o644, 0o620, 0o602] {
            let bad_tok = rt.join(format!("bad_{bad_mode:o}.token"));
            write_token_file(&bad_tok, &sock.to_string_lossy(), bad_mode);
            let err = read_verified_token_file(&bad_tok)
                .expect_err("permissive token file must be refused");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            assert!(!err.to_string().contains(TEST_TOKEN));
        }

        // Symlink runtime directory is refused.
        let sym_rt = base.join("sym_rt");
        symlink(&rt, &sym_rt).expect("symlink runtime dir");
        assert!(read_verified_token_file(&sym_rt.join("real.token")).is_err());

        // Group/other accessible parent runtime directory is refused.
        for bad_dir_mode in [0o750, 0o705, 0o710, 0o701] {
            fs::set_permissions(&rt, fs::Permissions::from_mode(bad_dir_mode)).expect("chmod dir");
            let err = read_verified_token_file(&real_token)
                .expect_err("permissive runtime dir must be refused");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }

        // Restore 0700 to test malformed token error hygiene (never echoes secret).
        fs::set_permissions(&rt, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
        let bad_json = rt.join("bad_json.token");
        fs::write(&bad_json, format!(r#"{{"v":2,"token":"{TEST_TOKEN}"}}"#)).expect("write");
        fs::set_permissions(&bad_json, fs::Permissions::from_mode(0o600)).expect("chmod");
        let err = read_verified_token_file(&bad_json).expect_err("bad descriptor version");
        assert!(!err.to_string().contains(TEST_TOKEN));

        let _ = fs::remove_dir_all(&base);
    }

    /// A6.2: only a well-formed feature list allows a `client_info` message.
    #[test]
    fn a6_2_features_are_read_only_from_a_list() {
        for (welcome, expected) in [
            (json!({ "features": ["client_info"] }), true),
            (json!({ "features": ["later", 1, "client_info"] }), true),
            (json!({ "features": ["later"] }), false),
            (json!({ "features": [] }), false),
            (json!({ "features": "client_info" }), false),
            (json!({ "features": null }), false),
            (json!({}), false),
        ] {
            assert_eq!(
                has_feature(&welcome, FEATURE_CLIENT_INFO),
                expected,
                "{welcome}"
            );
        }
    }

    /// A6.2: a request after the channel closed says why it closed, so `serve --attach` does too.
    #[cfg(unix)]
    #[test]
    fn a6_2_a_request_after_the_channel_closed_gets_the_reason() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        let cases: [(&[u8], &str); 4] = [
            (
                br#"{"type":"shutdown","reason":"disconnected_by_user"}"#,
                CLOSED_BY_USER,
            ),
            (br#"{"type":"shutdown"}"#, CLOSED_BY_APP),
            (br#"{"type":"shutdown","reason":"later"}"#, CLOSED_BY_APP),
            (br#"{"type":"unknown"}"#, CLOSED_UNEXPECTEDLY),
        ];
        for (last_frame, reason) in cases {
            let base = temp_dir("why");
            write_owner_only_dir(&base);
            let sock = base.join("agent.sock");
            let token_path = base.join("agent.token");
            write_token_file(&token_path, &sock.to_string_lossy(), 0o600);
            let listener = UnixListener::bind(&sock).expect("bind");
            fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).expect("chmod");
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept");
                read_frame(&mut stream).expect("hello");
                let welcome = br#"{"type":"welcome","protocol":1,"session_id":1,"docs":[]}"#;
                write_frame(&mut stream, welcome).expect("welcome");
                write_frame(&mut stream, last_frame).expect("last frame");
                stream
            });
            let (tx, rx) = mpsc::channel();
            let client =
                BridgeClient::connect(ClientKind::Serve, Some(&token_path), None).expect("connect");
            let stream = server.join().expect("server");
            while !client.shared.closed.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            // A server that starts listening only now still learns that it has ended.
            client.set_event_sender(tx);
            let by_user = reason == CLOSED_BY_USER;
            assert_eq!(rx.try_recv(), Ok(BridgeEvent::Shutdown { by_user }));
            let req = Request::from_slice(br#"{"op":"new","params":{}}"#).expect("request");
            let err = client.request(Form::Envelope, &req).expect_err("closed");
            assert_eq!(err.to_string(), reason);
            assert!(client.shared.in_flight.lock().unwrap().is_empty());
            drop((client, stream, rx));
            let _ = fs::remove_dir_all(&base);
        }
    }

    /// A6.2: a request whose write fails because the app closed the channel says why it closed.
    #[cfg(unix)]
    #[test]
    fn a6_2_a_request_cut_off_while_it_is_written_gets_the_reason() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        let base = temp_dir("cut");
        write_owner_only_dir(&base);
        let sock = base.join("agent.sock");
        let token_path = base.join("agent.token");
        write_token_file(&token_path, &sock.to_string_lossy(), 0o600);
        let listener = UnixListener::bind(&sock).expect("bind");
        fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).expect("chmod");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            read_frame(&mut stream).expect("hello");
            let welcome = br#"{"type":"welcome","protocol":1,"session_id":1,"docs":[]}"#;
            write_frame(&mut stream, welcome).expect("welcome");
            // The start of a request too long for the socket's buffer: its writer is waiting.
            stream.read_exact(&mut [0; 4]).expect("request header");
            let last = br#"{"type":"shutdown","reason":"disconnected_by_user"}"#;
            write_frame(&mut stream, last).expect("shutdown");
        });
        let client =
            BridgeClient::connect(ClientKind::Serve, Some(&token_path), None).expect("connect");
        let path = "p".repeat(4 * 1024 * 1024);
        let open = json!({ "op": "open", "params": { "path": path } });
        let req = Request::from_slice(open.to_string().as_bytes()).expect("request");
        let err = client.request(Form::Envelope, &req).expect_err("closed");
        assert_eq!(err.to_string(), CLOSED_BY_USER);
        server.join().expect("server");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn connect_handshake_ping_and_request_over_unix_socket() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        let base = temp_dir("conn");
        write_owner_only_dir(&base);
        let sock = base.join("agent.sock");
        assert!(sock.as_os_str().len() < 100);
        let token_path = base.join("agent.token");
        write_token_file(&token_path, &sock.to_string_lossy(), 0o600);

        let listener = UnixListener::bind(&sock).expect("bind unix socket");
        fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).expect("chmod sock");

        let server = thread::spawn(move || {
            let mut service = omnia_agent::AgentService::headless();
            let session = service.open_session();
            let new_req = Request::from_slice(br#"{"op":"new","params":{}}"#).unwrap();
            let _ = service.handle(session, &new_req);

            let (mut stream, _) = listener.accept().expect("accept");
            let hello_bytes = read_frame(&mut stream).expect("read hello");
            let hello: Value = serde_json::from_slice(&hello_bytes).expect("parse hello");
            assert_eq!(hello["type"], "hello");
            assert_eq!(hello["protocol"], 1);
            assert_eq!(hello["token"], TEST_TOKEN);
            assert_eq!(hello["client"], "call");

            let welcome = serde_json::to_vec(&json!({
                "type": "welcome",
                "protocol": 1,
                "session_id": session.as_u64(),
                "docs": [
                    {"doc_id": "d1", "path": "a.om", "revision": 0, "dirty": true}
                ]
            }))
            .expect("welcome");
            write_frame(&mut stream, &welcome).expect("write welcome");

            let ping_bytes = read_frame(&mut stream).expect("read ping");
            let ping: Value = serde_json::from_slice(&ping_bytes).expect("parse ping");
            assert_eq!(ping["type"], "ping");
            write_frame(&mut stream, br#"{"type":"pong"}"#).expect("write pong");

            let req_bytes = read_frame(&mut stream).expect("read request");
            let req_msg: Value = serde_json::from_slice(&req_bytes).expect("parse req");
            assert_eq!(req_msg["type"], "request");
            let req_id = req_msg["id"].as_u64().expect("request id");
            let payload_bytes = serde_json::to_vec(&req_msg["payload"]).expect("payload bytes");
            let parsed_req = Request::from_slice(&payload_bytes).expect("valid request");
            let resp_val: Value =
                serde_json::from_str(&service.handle(session, &parsed_req).to_json()).unwrap();
            let resp = serde_json::to_vec(&json!({
                "type": "response",
                "id": req_id,
                "response": resp_val
            }))
            .expect("response");
            write_frame(&mut stream, &resp).expect("write response");
        });

        let client =
            BridgeClient::connect(ClientKind::Call, Some(&token_path), None).expect("connect");
        assert_eq!(
            client.welcome_docs(),
            &[WelcomeDoc {
                doc_id: "d1".parse::<DocId>().expect("d1"),
                path: Some("a.om".into()),
                revision: 0,
                dirty: true,
            }]
        );
        client.ping().expect("ping/pong");

        let req = Request::from_slice(
            br#"{"op":"inspect","params":{"doc_id":"d1","include":["summary"]}}"#,
        )
        .expect("inspect request parses");
        let resp = client
            .request(Form::Envelope, &req)
            .expect("inspect request");
        assert!(resp.outcome().is_ok(), "{}", resp.to_json());
        assert_eq!(resp.revision(), Some(0));
        drop(client);
        server.join().expect("server thread");

        // Endpoint pointing outside the token's runtime directory or wrong filename is refused.
        let escaped_tok = base.join("escaped.token");
        let elsewhere = temp_dir("elsewhere");
        write_owner_only_dir(&elsewhere);
        let elsewhere_sock = elsewhere.join("agent.sock");
        let _elsewhere_listener = UnixListener::bind(&elsewhere_sock).expect("bind elsewhere");
        write_token_file(&escaped_tok, &elsewhere_sock.to_string_lossy(), 0o600);
        assert!(BridgeClient::connect(ClientKind::Call, Some(&escaped_tok), None).is_err());

        let wrong_name = base.join("evil.sock");
        write_token_file(&escaped_tok, &wrong_name.to_string_lossy(), 0o600);
        assert!(BridgeClient::connect(ClientKind::Call, Some(&escaped_tok), None).is_err());

        let _ = fs::remove_dir_all(&elsewhere);
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    mod windows_tests {
        use super::*;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::{
            ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::Security::Authorization::{SE_FILE_OBJECT, SetSecurityInfo};
        use windows_sys::Win32::Security::{
            ACL, ACL_REVISION, AddAccessAllowedAce, CreateWellKnownSid, DACL_SECURITY_INFORMATION,
            InitializeAcl, InitializeSecurityDescriptor, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
            SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
            SetSecurityDescriptorControl, SetSecurityDescriptorDacl, WinWorldSid,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ALL_ACCESS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING, PIPE_ACCESS_DUPLEX, READ_CONTROL, SYNCHRONIZE, WRITE_DAC,
        };
        use windows_sys::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        };
        use windows_sys::Win32::System::SystemServices::SECURITY_DESCRIPTOR_REVISION;

        fn build_dacl(allow_world: bool) -> (Vec<u8>, Vec<u32>, SECURITY_DESCRIPTOR) {
            let user_sid = super::super::platform_windows::current_user_sid().expect("user sid");
            let mut acl_buf = vec![0u32; 128];
            let acl_bytes = (acl_buf.len() * std::mem::size_of::<u32>()) as u32;
            let acl_ptr = acl_buf.as_mut_ptr().cast::<ACL>();
            assert_ne!(
                unsafe { InitializeAcl(acl_ptr, acl_bytes, ACL_REVISION) },
                0
            );
            assert_ne!(
                unsafe {
                    AddAccessAllowedAce(
                        acl_ptr,
                        ACL_REVISION,
                        FILE_ALL_ACCESS,
                        user_sid.as_ptr() as PSID,
                    )
                },
                0
            );
            if allow_world {
                let mut world_sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
                let mut size = world_sid.len() as u32;
                assert_ne!(
                    unsafe {
                        CreateWellKnownSid(
                            WinWorldSid,
                            null_mut(),
                            world_sid.as_mut_ptr() as PSID,
                            &mut size,
                        )
                    },
                    0
                );
                assert_ne!(
                    unsafe {
                        AddAccessAllowedAce(
                            acl_ptr,
                            ACL_REVISION,
                            FILE_ALL_ACCESS,
                            world_sid.as_ptr() as PSID,
                        )
                    },
                    0
                );
            }
            let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
            let sd_ptr = (&raw mut sd).cast::<core::ffi::c_void>();
            assert_ne!(
                unsafe { InitializeSecurityDescriptor(sd_ptr, SECURITY_DESCRIPTOR_REVISION) },
                0
            );
            assert_ne!(
                unsafe { SetSecurityDescriptorDacl(sd_ptr, 1, acl_ptr, 0) },
                0
            );
            assert_ne!(
                unsafe {
                    SetSecurityDescriptorControl(sd_ptr, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
                },
                0
            );
            (user_sid, acl_buf, sd)
        }

        fn set_protected_dacl(path: &Path, allow_world: bool) {
            use std::os::windows::ffi::OsStrExt;
            let (_sid, acl_buf, _sd) = build_dacl(allow_world);
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let raw = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_DAC | SYNCHRONIZE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    null_mut(),
                )
            };
            assert_ne!(raw, INVALID_HANDLE_VALUE, "open path for DACL");
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            let rc = unsafe {
                SetSecurityInfo(
                    handle.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    acl_buf.as_ptr().cast::<ACL>(),
                    null(),
                )
            };
            assert_eq!(rc, 0, "SetSecurityInfo failed: {rc}");
        }

        #[test]
        fn windows_refuses_directory_and_permissive_dacl_token_files() {
            let base = temp_dir("win_verify");
            let rt = base.join("rt");
            fs::create_dir_all(&rt).expect("mkdir rt");
            set_protected_dacl(&rt, false);

            let pipe_name = format!(
                r"\\.\pipe\omnia-agent-0123456789abcdef-{}",
                std::process::id()
            );
            let token_path = rt.join("agent.token");
            let payload = serde_json::to_vec(&json!({
                "v": 1,
                "pid": std::process::id(),
                "endpoint": pipe_name,
                "token": TEST_TOKEN,
            }))
            .expect("json");
            fs::write(&token_path, &payload).expect("write token");
            set_protected_dacl(&token_path, false);

            let desc = read_verified_token_file(&token_path).expect("owner-only passes");
            assert_eq!(desc.endpoint, pipe_name);

            // Directory in place of token file is refused.
            let dir_token = rt.join("dir.token");
            fs::create_dir_all(&dir_token).expect("mkdir dir token");
            set_protected_dacl(&dir_token, false);
            assert!(read_verified_token_file(&dir_token).is_err());

            // Token file accessible to Everyone (WinWorldSid) is refused without leaking secret.
            set_protected_dacl(&token_path, true);
            let err = read_verified_token_file(&token_path)
                .expect_err("world-accessible token file must be refused");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            assert!(!err.to_string().contains(TEST_TOKEN));

            // Runtime directory accessible to Everyone is refused.
            set_protected_dacl(&token_path, false);
            set_protected_dacl(&rt, true);
            let err = read_verified_token_file(&token_path)
                .expect_err("world-accessible runtime dir must be refused");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

            set_protected_dacl(&rt, false);
            let _ = fs::remove_dir_all(&base);
        }

        #[test]
        fn windows_named_pipe_round_trip_and_endpoint_validation() {
            // Validate suffix rejection against path traversal / extra separators.
            assert!(!super::super::platform_windows::is_valid_pipe_suffix(
                r"..\other"
            ));
            assert!(!super::super::platform_windows::is_valid_pipe_suffix(
                "0123456789abcdef-notpid"
            ));
            assert!(!super::super::platform_windows::is_valid_pipe_suffix(
                "short-123"
            ));
            assert!(super::super::platform_windows::is_valid_pipe_suffix(
                "0123456789abcdef-42"
            ));

            let base = temp_dir("win_pipe");
            let rt = base.join("rt");
            fs::create_dir_all(&rt).expect("mkdir rt");
            set_protected_dacl(&rt, false);

            let pipe_name = format!(
                r"\\.\pipe\omnia-agent-0123456789abcdef-{}",
                std::process::id()
            );
            let token_path = rt.join("agent.token");
            let payload = serde_json::to_vec(&json!({
                "v": 1,
                "pid": std::process::id(),
                "endpoint": pipe_name,
                "token": TEST_TOKEN,
            }))
            .expect("json");
            fs::write(&token_path, &payload).expect("write token");
            set_protected_dacl(&token_path, false);

            let (_sid, _acl, mut sd) = build_dacl(false);
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: (&raw mut sd).cast(),
                bInheritHandle: 0,
            };
            let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
            let raw_pipe = unsafe {
                CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    65_536,
                    65_536,
                    0,
                    &sa,
                )
            };
            assert_ne!(raw_pipe, INVALID_HANDLE_VALUE, "CreateNamedPipeW");
            let pipe_handle = unsafe { OwnedHandle::from_raw_handle(raw_pipe) };

            let server = thread::spawn(move || {
                let connected =
                    unsafe { ConnectNamedPipe(pipe_handle.as_raw_handle(), null_mut()) };
                if connected == 0 {
                    assert_eq!(unsafe { GetLastError() }, ERROR_PIPE_CONNECTED);
                }
                let mut stream = File::from(pipe_handle);
                let mut service = omnia_agent::AgentService::headless();
                let session = service.open_session();
                let _ = service.handle(
                    session,
                    &Request::from_slice(br#"{"op":"new","params":{}}"#).unwrap(),
                );

                let hello: Value =
                    serde_json::from_slice(&read_frame(&mut stream).expect("hello")).expect("json");
                assert_eq!(hello["token"], TEST_TOKEN);
                let welcome = serde_json::to_vec(&json!({
                    "type": "welcome",
                    "protocol": 1,
                    "session_id": session.as_u64(),
                    "docs": [{"doc_id": "d1", "path": "a.om", "revision": 0, "dirty": true}]
                }))
                .unwrap();
                write_frame(&mut stream, &welcome).expect("welcome");

                let ping: Value =
                    serde_json::from_slice(&read_frame(&mut stream).expect("ping")).expect("json");
                assert_eq!(ping["type"], "ping");
                write_frame(&mut stream, br#"{"type":"pong"}"#).expect("pong");

                let req_msg: Value =
                    serde_json::from_slice(&read_frame(&mut stream).expect("req")).expect("json");
                let payload_bytes = serde_json::to_vec(&req_msg["payload"]).unwrap();
                let parsed = Request::from_slice(&payload_bytes).unwrap();
                let resp_val: Value =
                    serde_json::from_str(&service.handle(session, &parsed).to_json()).unwrap();
                write_frame(
                    &mut stream,
                    &serde_json::to_vec(&json!({
                        "type": "response",
                        "id": req_msg["id"],
                        "response": resp_val
                    }))
                    .unwrap(),
                )
                .expect("resp");
            });

            let client =
                BridgeClient::connect(ClientKind::Call, Some(&token_path), None).expect("connect");
            client.ping().expect("ping");
            let req = Request::from_slice(
                br#"{"op":"inspect","params":{"doc_id":"d1","include":["summary"]}}"#,
            )
            .unwrap();
            let resp = client.request(Form::Envelope, &req).expect("inspect");
            assert!(resp.outcome().is_ok());
            drop(client);
            server.join().expect("server");
            let _ = fs::remove_dir_all(&base);
        }
    }
}
