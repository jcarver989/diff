use crate::daemon::SpawnOptions;
use crate::diagnostics_store::DiagnosticsStore;
use crate::file_watcher::{WatchBatch, WatchEvent, WatchedFiles};
use crate::hooks::{TestHooks, TestPoint};
use crate::language_catalog::{Candidate, DiagnosticsMode, LanguageId, ServerCommand, ServerSpec};
use crate::pending_requests::PendingRequests;
use crate::protocol::{CallError, LspErrorResponse};
use crate::uri::{path_to_uri, uri_to_path};
use crate::workspace_session::Refresh;
use clankerdiff_fswatch::Batch;
use futures::{SinkExt, StreamExt};
use lsp_types::notification::{
    Cancel, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument, Initialized,
    Notification, PublishDiagnostics,
};
use lsp_types::request::{
    Initialize, RegisterCapability, Request, ShowMessageRequest, UnregisterCapability, WorkDoneProgressCreate,
    WorkspaceDiagnosticRefresh,
};
use lsp_types::{
    DidChangeWatchedFilesParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    TextDocumentIdentifier, TextDocumentItem, Uri,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::env;
use std::ffi::OsStr;
use std::hash::{Hash, Hasher};
use std::io::{self, ErrorKind};
use std::iter::once;
use std::mem::take;
use std::path::{Path, PathBuf};
use std::process::{Stdio, id};
use tokio::process::{Child, ChildStdin, ChildStdout, Command as Process};
use tokio::select;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, timeout};
use tokio_util::bytes::{Buf, BytesMut};
use tokio_util::codec::{Decoder, Encoder, FramedRead, FramedWrite};

const INITIALIZE_REQUEST_ID: i64 = 1;
const SERVER_STATUS_METHOD: &str = "experimental/serverStatus";
const REQUEST_RECEIVED_METHOD: &str = "lspd/testing/requestReceived";
const STOPPED_WHILE_STARTING: &str = "it was stopped before it finished starting";

#[derive(Clone, Debug)]
pub(crate) enum Phase {
    Starting,
    Running { diagnostics_mode: DiagnosticsMode, ready: bool },
    Failed { error: String, at: Instant },
    Stopped,
}

impl Phase {
    pub(crate) const fn is_live(&self) -> bool {
        matches!(self, Self::Starting | Self::Running { .. })
    }

    pub(crate) fn finish(&mut self, failure: Option<String>) -> bool {
        match self {
            Self::Starting => {
                let error = failure.unwrap_or_else(|| STOPPED_WHILE_STARTING.to_owned());
                *self = Self::Failed { error, at: Instant::now() };
                true
            }
            Self::Running { .. } => {
                *self = Self::Stopped;
                true
            }
            Self::Failed { .. } | Self::Stopped => false,
        }
    }
}

pub(crate) enum Command {
    Request { method: String, params: Value, reply: oneshot::Sender<Result<Value, CallError>> },
    Open { uri: Uri, content: Option<String>, reply: oneshot::Sender<Opened> },
    Close { uri: Uri },
    MarkWritten { uri: Uri },
}

#[derive(Clone, Copy)]
pub(crate) enum Opened {
    Synced { version_before: u64 },
    Missing,
}

#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) phase: watch::Sender<Phase>,
    pub(crate) diagnostics: DiagnosticsStore,
    pub(crate) refresh: mpsc::UnboundedSender<Refresh>,
    pub(crate) hooks: TestHooks,
}

#[derive(Default)]
struct Document {
    holders: usize,
    content_hash: Option<u64>,
    version_before: u64,
    needs_refresh: bool,
    needs_save: bool,
}

struct Connection {
    process: Child,
    reader: FramedRead<ChildStdout, LspCodec>,
    writer: FramedWrite<ChildStdin, LspCodec>,
}

struct LanguageServer {
    connection: Connection,
    commands: mpsc::Receiver<Command>,
    pending: PendingRequests<Result<Value, CallError>>,
    documents: HashMap<Uri, Document>,
    watched: WatchedFiles,
    deferred_registrations: Vec<Incoming>,
    server: &'static ServerSpec,
    shared: Shared,
}

pub(crate) fn spawn(
    root: &Path,
    server: &'static ServerSpec,
    options: &SpawnOptions,
    shared: Shared,
    commands: mpsc::Receiver<Command>,
    watched: WatchedFiles,
) {
    let root = root.to_path_buf();
    let options = options.clone();
    tokio::spawn(async move {
        let phase = shared.phase.clone();
        let mut stopped = phase.subscribe();
        let failure = select! {
            _ = stopped.wait_for(|phase| !phase.is_live()) => None,
            failure = run(&root, server, &options, shared, commands, watched) => failure,
        };
        phase.send_if_modified(|phase| phase.finish(failure));
    });
}

async fn run(
    root: &Path,
    server: &'static ServerSpec,
    options: &SpawnOptions,
    shared: Shared,
    commands: mpsc::Receiver<Command>,
    watched: WatchedFiles,
) -> Option<String> {
    let deadline = Instant::now() + options.timeouts.request;
    let connected = connect(root, server, options.command.as_ref(), options.search_path.as_deref(), deadline).await;
    let (connection, candidate, early) = match connected {
        Ok(connected) => connected,
        Err(error) => return Some(error),
    };
    let mut actor = LanguageServer {
        connection,
        commands,
        pending: PendingRequests::starting_at(INITIALIZE_REQUEST_ID + 1),
        documents: HashMap::new(),
        watched,
        deferred_registrations: Vec::new(),
        server,
        shared,
    };
    let started = actor.shared.phase.send_if_modified(|phase| {
        let starting = matches!(phase, Phase::Starting);
        if starting {
            *phase = Phase::Running {
                diagnostics_mode: candidate.diagnostics_mode,
                ready: !candidate.reports_server_status,
            };
        }
        starting
    });
    if !started {
        return None;
    }
    for message in early {
        actor.receive(message).await;
    }
    actor.serve().await;
    actor.pending.fail_all(|| Err(CallError::Closed));
    None
}

async fn connect(
    root: &Path,
    server: &'static ServerSpec,
    command: Option<&ServerCommand>,
    search_path: Option<&OsStr>,
    deadline: Instant,
) -> Result<(Connection, &'static Candidate, Vec<Incoming>), String> {
    let mut rejected = Vec::new();
    let mut attempts = Vec::new();
    let candidates = if command.is_some() { &server.candidates[..1] } else { server.candidates };
    for candidate in candidates {
        let (program, args) = match command {
            Some(command) => (command.command.as_str(), command.args.clone()),
            None => (candidate.program, candidate.args.iter().map(ToString::to_string).collect()),
        };
        let programs = locate(root, program, search_path);
        if programs.is_empty() {
            rejected.push(format!("`{program}` was not found in node_modules/.bin or on PATH"));
        }
        attempts.extend(programs.into_iter().map(|program| (candidate, program, args.clone())));
    }
    let count = attempts.len();
    for (index, (candidate, program, args)) in attempts.into_iter().enumerate() {
        let mut connection = match Connection::spawn(root, &program, &args) {
            Ok(connection) => connection,
            Err(err) => {
                rejected.push(format!("`{}` could not be spawned: {err}", program.display()));
                continue;
            }
        };
        let initialize = connection.initialize(root, candidate.diagnostics_mode);
        let left = u32::try_from(count - index).unwrap_or(u32::MAX);
        let result = if left == 1 {
            initialize.await
        } else {
            timeout(deadline.saturating_duration_since(Instant::now()) / left, initialize)
                .await
                .unwrap_or_else(|_| Err(io::Error::new(ErrorKind::TimedOut, "timed out waiting for `initialize`")))
        };
        match result {
            Ok(early) => return Ok((connection, candidate, early)),
            Err(err) => {
                tracing::warn!(program = %program.display(), %err, "Language server failed to initialize");
                rejected.push(format!("`{}` failed to complete initialization: {err}", program.display()));
            }
        }
    }
    Err(rejected.join("; "))
}

fn locate(root: &Path, program: &str, search_path: Option<&OsStr>) -> Vec<PathBuf> {
    let program = Path::new(program);
    if program.components().count() > 1 {
        return vec![root.join(program)];
    }
    let search_path = search_path.map(OsStr::to_os_string).or_else(|| env::var_os("PATH")).unwrap_or_default();
    once(root.join("node_modules").join(".bin"))
        .chain(env::split_paths(&search_path).map(|directory| root.join(directory)))
        .map(|directory| directory.join(program))
        .filter(|candidate| candidate.is_file())
        .collect()
}

impl Connection {
    fn spawn(root: &Path, program: &Path, args: &[String]) -> io::Result<Self> {
        let mut process = Process::new(program)
            .current_dir(root)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let missing = |pipe: &str| io::Error::other(format!("failed to capture {pipe}"));
        let stdin = process.stdin.take().ok_or_else(|| missing("stdin"))?;
        let stdout = process.stdout.take().ok_or_else(|| missing("stdout"))?;
        Ok(Self { process, reader: FramedRead::new(stdout, LspCodec), writer: FramedWrite::new(stdin, LspCodec) })
    }

    async fn initialize(&mut self, root: &Path, mode: DiagnosticsMode) -> io::Result<Vec<Incoming>> {
        let root_uri = path_to_uri(root).map_err(|err| io::Error::new(ErrorKind::InvalidInput, err))?;
        let name = root.file_name().and_then(|name| name.to_str()).unwrap_or("workspace");
        let mut workspace = json!({
            "didChangeWatchedFiles": { "dynamicRegistration": true, "relativePatternSupport": false },
        });
        let mut text_document = json!({
            "publishDiagnostics": { "relatedInformation": true },
            "definition": { "dynamicRegistration": false, "linkSupport": true },
            "references": { "dynamicRegistration": false },
            "hover": { "dynamicRegistration": false, "contentFormat": ["markdown", "plaintext"] },
            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
        });
        if mode == DiagnosticsMode::Pull {
            text_document["diagnostic"] = json!({ "dynamicRegistration": false, "relatedDocumentSupport": false });
            workspace["diagnostics"] = json!({ "refreshSupport": true });
        }
        let params = json!({
            "processId": id(),
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": {
                "general": {},
                "textDocument": text_document,
                "workspace": workspace,
                "experimental": { "serverStatusNotification": true },
            },
        });
        self.send(json!({ "id": INITIALIZE_REQUEST_ID, "method": Initialize::METHOD, "params": params })).await?;
        let mut early = Vec::new();
        while let Some(message) = self.reader.next().await {
            let message = match message {
                Ok(message) => message,
                Err(err) => {
                    tracing::warn!(%err, "Error reading LSP message");
                    continue;
                }
            };
            if message.id.as_ref().and_then(Value::as_i64) == Some(INITIALIZE_REQUEST_ID) && message.method.is_none() {
                if let Some(error) = message.error {
                    return Err(io::Error::other(format!(
                        "server rejected `initialize`: {} (code {})",
                        error.message, error.code
                    )));
                }
                self.send(json!({ "method": Initialized::METHOD, "params": {} })).await?;
                return Ok(early);
            }
            if let (Some(id), Some(method)) = (&message.id, &message.method) {
                self.send(reply(id, method)).await?;
            } else if message.id.is_none() {
                early.push(message);
            }
        }
        Err(io::Error::new(ErrorKind::UnexpectedEof, "the server exited during `initialize`"))
    }

    async fn send(&mut self, mut message: Value) -> io::Result<()> {
        message["jsonrpc"] = json!("2.0");
        self.writer.send(message).await
    }
}

impl LanguageServer {
    async fn serve(&mut self) {
        loop {
            select! {
                message = self.connection.reader.next() => match message {
                    Some(Ok(message)) => self.receive(message).await,
                    Some(Err(err)) => tracing::warn!(%err, "Error reading LSP message"),
                    None => return,
                },
                command = self.commands.recv() => match command {
                    Some(command) => self.handle(command).await,
                    None => return,
                },
                event = self.watched.recv() => {
                    let WatchEvent::Batch(batch) = event else {
                        for message in take(&mut self.deferred_registrations) {
                            self.receive(message).await;
                        }
                        continue;
                    };
                    if batch == Batch::Rescan {
                        if self.watched.has_registrations() {
                            tracing::warn!("File events were lost; restarting the language server on the next request");
                            return;
                        }
                        self.mark_stale(self.shared.diagnostics.uris());
                    }
                    let batch = self.watched.classify(batch).await;
                    self.forward(batch).await;
                }
                id = self.pending.abandoned() => self.cancel(id).await,
                _ = self.connection.process.wait() => return,
            }
        }
    }

    async fn handle(&mut self, command: Command) {
        match command {
            Command::Request { method, params, reply } => {
                let id = self.pending.insert(reply);
                if let Err(err) = self.send(json!({ "id": id, "method": method, "params": params })).await {
                    tracing::warn!(%err, "Failed to write LSP request");
                    self.pending.resolve(id, Err(CallError::Closed));
                }
            }
            Command::Open { uri, content, reply } => {
                let opened = self.open(uri, content).await;
                let _ = reply.send(opened);
            }
            Command::Close { uri } => self.close(uri).await,
            Command::MarkWritten { uri } => self.documents.entry(uri).or_default().needs_save = true,
        }
    }

    async fn open(&mut self, uri: Uri, content: Option<String>) -> Opened {
        let Some(content) = content else {
            self.documents.remove(&uri);
            self.shared.diagnostics.forget_uri(&uri);
            return Opened::Missing;
        };
        let mut hasher = DefaultHasher::new();
        content.hash(&mut hasher);
        let content_hash = Some(hasher.finish());
        let document = self.documents.entry(uri.clone()).or_default();
        document.holders += 1;
        let mut notifications = Vec::new();
        if document.holders > 1 && document.content_hash != content_hash {
            notifications.push(notification::<DidCloseTextDocument>(&DidCloseTextDocumentParams {
                text_document: TextDocumentIdentifier::new(uri.clone()),
            }));
        }
        if document.holders == 1 || document.content_hash != content_hash {
            let language = LanguageId::from_path(&uri_to_path(&uri)).map_or("plaintext", LanguageId::as_str).to_owned();
            notifications.push(notification::<DidOpenTextDocument>(&DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(uri.clone(), language, 1, content),
            }));
        }
        document.content_hash = content_hash;
        if take(&mut document.needs_save) {
            notifications.push(notification::<DidSaveTextDocument>(&DidSaveTextDocumentParams {
                text_document: TextDocumentIdentifier::new(uri.clone()),
                text: None,
            }));
        }
        if notifications.is_empty() {
            return Opened::Synced { version_before: document.version_before };
        }
        let version_before = self.shared.diagnostics.current_uri_version(&uri);
        document.version_before = version_before;
        self.shared.hooks.pause(TestPoint::DocumentOpen(uri.clone())).await;
        for notification in notifications {
            self.notify(notification).await;
        }
        Opened::Synced { version_before }
    }

    async fn close(&mut self, uri: Uri) {
        let Some(document) = self.documents.get_mut(&uri).filter(|document| document.holders > 0) else {
            return;
        };
        document.holders -= 1;
        if document.holders > 0 {
            return;
        }
        let refresh = take(&mut document.needs_refresh);
        self.notify(notification::<DidCloseTextDocument>(&DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier::new(uri.clone()),
        }))
        .await;
        if refresh {
            self.mark_stale([uri]);
        }
    }

    async fn forward(&mut self, batch: WatchBatch) {
        let changes: Vec<_> = batch
            .changes
            .into_iter()
            .filter(|change| match self.documents.get_mut(&change.uri) {
                Some(document) if document.holders > 0 => {
                    document.needs_refresh = true;
                    false
                }
                _ => true,
            })
            .collect();
        self.mark_stale(changes.iter().map(|change| change.uri.clone()).chain(batch.stale));
        for changes in changes.chunks(256) {
            self.notify(notification::<DidChangeWatchedFiles>(&DidChangeWatchedFilesParams {
                changes: changes.to_vec(),
            }))
            .await;
        }
    }

    fn mark_stale(&self, uris: impl IntoIterator<Item = Uri>) {
        let stale: Vec<_> = uris
            .into_iter()
            .filter(|uri| {
                let path = uri_to_path(uri);
                self.server.serves(&path) && !self.watched.ignores(&path)
            })
            .collect();
        if !stale.is_empty() {
            let _ = self.shared.refresh.send(Refresh::Stale(stale));
        }
    }

    async fn receive(&mut self, message: Incoming) {
        if self.watched.starting()
            && message.id.is_some()
            && matches!(message.method.as_deref(), Some(RegisterCapability::METHOD | UnregisterCapability::METHOD))
        {
            self.deferred_registrations.push(message);
            return;
        }
        match (message.id, message.method) {
            (Some(id), Some(method)) => {
                let response = match method.as_str() {
                    RegisterCapability::METHOD | UnregisterCapability::METHOD => {
                        match self.watched.apply(&method, message.params).await {
                            Ok(()) => json!({ "id": id, "result": null }),
                            Err(err) => json!({ "id": id, "error": { "code": -32603, "message": err.to_string() } }),
                        }
                    }
                    WorkspaceDiagnosticRefresh::METHOD => {
                        self.mark_stale(self.shared.diagnostics.uris());
                        json!({ "id": id, "result": null })
                    }
                    _ => reply(&id, &method),
                };
                let _ = self.send(response).await;
            }
            (Some(id), None) => {
                if let Some(id) = id.as_i64() {
                    self.pending.resolve(id, message.error.map_or(Ok(message.result), |err| Err(CallError::Lsp(err))));
                }
            }
            (None, Some(method)) => match method.as_str() {
                PublishDiagnostics::METHOD => {
                    if let Ok(diagnostics) = serde_json::from_value(message.params) {
                        self.shared.diagnostics.publish(diagnostics);
                    }
                }
                SERVER_STATUS_METHOD => {
                    if let Some(quiescent) = message.params.get("quiescent").and_then(Value::as_bool) {
                        self.shared.phase.send_modify(|phase| {
                            if let Phase::Running { ready, .. } = phase {
                                *ready = quiescent;
                            }
                        });
                    }
                }
                REQUEST_RECEIVED_METHOD => {
                    if let Some(method) = message.params.get("method").and_then(Value::as_str) {
                        self.shared.hooks.pause(TestPoint::RequestReceived(method.to_owned())).await;
                    }
                }
                _ => {}
            },
            (None, None) => {}
        }
    }

    async fn notify(&mut self, notification: Value) {
        if let Err(err) = self.send(notification).await {
            tracing::warn!(%err, "Failed to forward LSP notification");
        }
    }

    async fn cancel(&mut self, id: i64) {
        if let Err(err) = self.send(json!({ "method": Cancel::METHOD, "params": { "id": id } })).await {
            tracing::warn!(%err, "Failed to cancel LSP request");
        }
    }

    async fn send(&mut self, message: Value) -> io::Result<()> {
        self.connection.send(message).await
    }
}

fn reply(id: &Value, method: &str) -> Value {
    match method {
        ShowMessageRequest::METHOD | WorkDoneProgressCreate::METHOD => json!({ "id": id, "result": null }),
        _ => json!({ "id": id, "error": { "code": -32601, "message": format!("Method not found: {method}") } }),
    }
}

fn notification<T: Notification>(params: &T::Params) -> Value {
    json!({ "method": T::METHOD, "params": params })
}

#[derive(Deserialize)]
struct Incoming {
    id: Option<Value>,
    method: Option<String>,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    result: Value,
    error: Option<LspErrorResponse>,
}

struct LspCodec;

impl Decoder for LspCodec {
    type Item = Incoming;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> io::Result<Option<Incoming>> {
        loop {
            let Some(header_len) = src.windows(4).position(|window| window == b"\r\n\r\n") else {
                return Ok(None);
            };
            let body_start = header_len + 4;
            let content_length = String::from_utf8_lossy(&src[..header_len])
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: ")?.trim().parse::<usize>().ok());
            let Some(content_length) = content_length else {
                tracing::warn!("Skipping LSP message without a Content-Length header");
                src.advance(body_start);
                continue;
            };
            if src.len() < body_start + content_length {
                src.reserve(body_start + content_length - src.len());
                return Ok(None);
            }
            let frame = src.split_to(body_start + content_length);
            match serde_json::from_slice(&frame[body_start..]) {
                Ok(message) => return Ok(Some(message)),
                Err(err) => tracing::warn!(%err, "Skipping invalid LSP message"),
            }
        }
    }
}

impl Encoder<Value> for LspCodec {
    type Error = io::Error;

    fn encode(&mut self, message: Value, dst: &mut BytesMut) -> io::Result<()> {
        let body = serde_json::to_vec(&message)?;
        dst.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        dst.extend_from_slice(&body);
        Ok(())
    }
}
