use crate::daemon::{DaemonError, DaemonResult, SpawnOptions, Timeouts};
use crate::diagnostics_store::{DiagnosticsStore, Freshness};
use crate::file_watcher::{WatchedFiles, discover};
use crate::hooks::{TestHooks, TestPoint};
use crate::language_catalog::{DiagnosticsMode, ServerSpec};
use crate::language_server::{self, Command, Opened, Phase, Shared};
use crate::protocol::{CallError, LSP_CONTENT_MODIFIED};
use crate::uri::uri_to_path;
use lsp_types::request::{DocumentDiagnosticRequest, Request};
use lsp_types::{
    DocumentDiagnosticReport, DocumentDiagnosticReportResult, PublishDiagnosticsParams, TextDocumentIdentifier, Uri,
};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::mem::take;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::select;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{sleep, timeout};

const LSP_SERVER_CANCELLED: i32 = -32802;
const TRANSIENT_RETRY_LIMIT: u32 = 3;
const TRANSIENT_RETRY_DELAY: Duration = Duration::from_millis(500);
const COMMAND_CAPACITY: usize = 100;

pub(crate) enum Refresh {
    Uri(Uri),
    Stale(Vec<Uri>),
    Barrier(oneshot::Sender<()>),
    Workspace(oneshot::Sender<()>),
}

#[derive(Clone)]
pub(crate) struct WorkspaceSession {
    commands: mpsc::Sender<Command>,
    phase: watch::Sender<Phase>,
    diagnostics: DiagnosticsStore,
    refresh: mpsc::UnboundedSender<Refresh>,
    timeouts: Timeouts,
    hooks: TestHooks,
}

impl WorkspaceSession {
    pub(crate) fn spawn(root: &Path, server: &'static ServerSpec, options: &SpawnOptions) -> Self {
        let phase = watch::Sender::new(Phase::Starting);
        let diagnostics = DiagnosticsStore::new(options.timeouts.diagnostics_settle);
        let (refresh, refresh_rx) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
        let shared = Shared {
            phase: phase.clone(),
            diagnostics: diagnostics.clone(),
            refresh: refresh.clone(),
            hooks: options.hooks.clone(),
        };
        let (watched, installed) = WatchedFiles::new(root, server, &options.watcher);
        language_server::spawn(root, server, options, shared, command_rx, watched);
        let session =
            Self { commands, phase, diagnostics, refresh, timeouts: options.timeouts, hooks: options.hooks.clone() };
        tokio::spawn(session.clone().run_refresh(root.to_path_buf(), server, refresh_rx, installed));
        session
    }

    pub(crate) fn phase(&self) -> Phase {
        self.phase.borrow().clone()
    }

    pub(crate) async fn wait_until_initialized(&self) -> DaemonResult<()> {
        let mut phase = self.phase.subscribe();
        let phase =
            phase.wait_for(|phase| !matches!(phase, Phase::Starting)).await.map_err(|_| DaemonError::ShuttingDown)?;
        match &*phase {
            Phase::Running { .. } => Ok(()),
            Phase::Failed { error, .. } => Err(DaemonError::LspStartFailed(error.clone())),
            Phase::Starting | Phase::Stopped => {
                Err(DaemonError::LspStartFailed("the language server stopped".to_owned()))
            }
        }
    }

    pub(crate) async fn wait_until_ready(&self, bound: Duration) {
        let mut state = self.phase.subscribe();
        let ready = timeout(
            bound,
            state.wait_for(|phase| !phase.is_live() || matches!(phase, Phase::Running { ready: true, .. })),
        );
        if self.hooks.observe_pending(TestPoint::ReadyWait, ready).await.is_err() {
            tracing::warn!("Language server still loading after {}s; sending requests anyway", bound.as_secs());
            self.phase.send_modify(|phase| {
                if let Phase::Running { ready, .. } = phase {
                    *ready = true;
                }
            });
        }
    }

    pub(crate) async fn request(&self, method: &str, params: &Value) -> Result<Value, CallError> {
        let Some(uri) = document_uri(method, params) else {
            return self.request_with_retry(method, params).await;
        };
        let _held = self.open(&uri).await;
        self.request_with_retry(method, params).await
    }

    pub(crate) async fn queue_diagnostic_refresh(&self, uri: Uri) {
        let _ = self.commands.send(Command::MarkWritten { uri: uri.clone() }).await;
        let _ = self.refresh.send(Refresh::Uri(uri));
    }

    pub(crate) async fn get_diagnostics(&self, uri: Option<&Uri>) -> Vec<PublishDiagnosticsParams> {
        match uri {
            Some(uri) if self.refresh_uri(uri).await == Freshness::Fresh => {}
            Some(_) => self.barrier(Refresh::Barrier).await,
            None => self.barrier(Refresh::Workspace).await,
        }
        self.diagnostics.get(uri)
    }

    pub(crate) fn shutdown(&self) {
        self.phase.send_if_modified(|phase| phase.finish(None));
    }

    pub(crate) fn kill(&self, reason: String) {
        self.phase.send_if_modified(|phase| phase.finish(Some(reason)));
    }

    async fn barrier(&self, job: fn(oneshot::Sender<()>) -> Refresh) {
        let (done, finished) = oneshot::channel();
        if self.refresh.send(job(done)).is_ok() {
            let _ = timeout(self.timeouts.diagnostics, finished).await;
        }
    }

    async fn open(&self, uri: &Uri) -> HeldDocument {
        let content = tokio::fs::read_to_string(uri_to_path(uri)).await.ok();
        let Ok(permit) = self.commands.reserve().await else {
            return HeldDocument { opened: Opened::Missing, release: None };
        };
        let (reply, opened) = oneshot::channel();
        permit.send(Command::Open { uri: uri.clone(), content, reply });
        let mut held = HeldDocument { opened: Opened::Missing, release: Some((self.commands.clone(), uri.clone())) };
        held.opened = self
            .hooks
            .observe_pending(TestPoint::DocumentSyncWait(uri.clone()), opened)
            .await
            .unwrap_or(Opened::Missing);
        held
    }

    async fn refresh_uri(&self, uri: &Uri) -> Freshness {
        let Phase::Running { diagnostics_mode: mode, .. } = *self.phase.borrow() else {
            return Freshness::Unconfirmed;
        };
        let held = self.open(uri).await;
        let freshness = match (mode, held.opened) {
            (_, Opened::Missing) => Freshness::Unconfirmed,
            (DiagnosticsMode::Push, Opened::Synced { version_before }) => {
                let fresh = self.diagnostics.wait_for_uri_fresh(uri, version_before, self.timeouts.diagnostics);
                self.hooks.observe_pending(TestPoint::DiagnosticsWait(uri.clone()), fresh).await
            }
            (DiagnosticsMode::Pull, _) => self.pull_diagnostics(uri).await,
        };
        drop(held);
        freshness
    }

    async fn pull_diagnostics(&self, uri: &Uri) -> Freshness {
        let params = json!({ "textDocument": TextDocumentIdentifier { uri: uri.clone() } });
        let request = self.request_with_retry(DocumentDiagnosticRequest::METHOD, &params);
        let report = timeout(self.timeouts.diagnostics, request)
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|value| serde_json::from_value(value).ok());
        let Some(DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(report))) = report else {
            tracing::warn!(uri = uri.as_str(), "Language server returned no full diagnostic report");
            return Freshness::Unconfirmed;
        };
        self.diagnostics.publish(PublishDiagnosticsParams {
            uri: uri.clone(),
            diagnostics: report.full_document_diagnostic_report.items,
            version: None,
        });
        Freshness::Fresh
    }

    async fn request_with_retry(&self, method: &str, params: &Value) -> Result<Value, CallError> {
        let mut retries = 0;
        loop {
            let (reply, response) = oneshot::channel();
            let command = Command::Request { method: method.to_owned(), params: params.clone(), reply };
            if self.commands.send(command).await.is_err() {
                return Err(CallError::Closed);
            }
            match response.await.unwrap_or(Err(CallError::Closed)) {
                Err(CallError::Lsp(err))
                    if matches!(err.code, LSP_CONTENT_MODIFIED | LSP_SERVER_CANCELLED)
                        && retries < TRANSIENT_RETRY_LIMIT =>
                {
                    retries += 1;
                    sleep(TRANSIENT_RETRY_DELAY).await;
                }
                result => return result,
            }
        }
    }

    async fn run_refresh(
        self,
        root: PathBuf,
        server: &'static ServerSpec,
        mut jobs: mpsc::UnboundedReceiver<Refresh>,
        installed: oneshot::Receiver<()>,
    ) {
        let mut phase = self.phase.subscribe();
        let started = phase.wait_for(|phase| !matches!(phase, Phase::Starting)).await;
        if !started.is_ok_and(|phase| matches!(*phase, Phase::Running { .. })) {
            return;
        }
        if installed.await.is_err() {
            return;
        }
        let mut queue = Jobs::default();
        queue.push(Refresh::Stale(discover(root, server).await));
        while self.phase.borrow().is_live() {
            while let Ok(job) = jobs.try_recv() {
                queue.push(job);
            }
            match queue.pop() {
                Some(Job::Uri(uri)) => {
                    self.refresh_uri(&uri).await;
                }
                Some(Job::Barrier(done)) => {
                    let _ = done.send(());
                }
                None => select! {
                    job = jobs.recv() => match job {
                        Some(job) => queue.push(job),
                        None => return,
                    },
                    _ = phase.wait_for(|phase| !phase.is_live()) => return,
                },
            }
        }
    }
}

struct HeldDocument {
    opened: Opened,
    release: Option<(mpsc::Sender<Command>, Uri)>,
}

impl Drop for HeldDocument {
    fn drop(&mut self) {
        let Some((commands, uri)) = self.release.take() else {
            return;
        };
        if let Err(TrySendError::Full(close)) = commands.try_send(Command::Close { uri }) {
            tokio::spawn(async move {
                let _ = commands.send(close).await;
            });
        }
    }
}

enum Job {
    Uri(Uri),
    Barrier(oneshot::Sender<()>),
}

#[derive(Default)]
struct Jobs {
    queue: VecDeque<Job>,
    queued: HashSet<Uri>,
    stale: HashSet<Uri>,
}

impl Jobs {
    fn push(&mut self, refresh: Refresh) {
        match refresh {
            Refresh::Uri(uri) => self.enqueue(uri),
            Refresh::Stale(uris) => self.stale.extend(uris),
            Refresh::Barrier(done) => self.queue.push_back(Job::Barrier(done)),
            Refresh::Workspace(done) => {
                for uri in take(&mut self.stale) {
                    self.enqueue(uri);
                }
                self.queue.push_back(Job::Barrier(done));
            }
        }
    }

    fn pop(&mut self) -> Option<Job> {
        let job = self.queue.pop_front()?;
        if let Job::Uri(uri) = &job {
            self.queued.remove(uri);
        }
        Some(job)
    }

    fn enqueue(&mut self, uri: Uri) {
        self.stale.remove(&uri);
        if self.queued.insert(uri.clone()) {
            self.queue.push_back(Job::Uri(uri));
        }
    }
}

fn document_uri(method: &str, params: &Value) -> Option<Uri> {
    if !method.starts_with("textDocument/") {
        return None;
    }
    params.pointer("/textDocument/uri").and_then(Value::as_str).and_then(|uri| uri.parse().ok())
}
