use crate::language_catalog::ServerSpec;
use crate::uri::{path_to_uri, uri_to_path};
use clankerdiff_fswatch::{Batch, Change, TreeWatchError, TreeWatcher};
use futures::future::BoxFuture;
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use lsp_types::notification::{DidChangeWatchedFiles, Notification};
use lsp_types::request::{RegisterCapability, Request};
use lsp_types::{
    DidChangeWatchedFilesRegistrationOptions, FileChangeType, FileEvent, FileSystemWatcher, GlobPattern, OneOf,
    RegistrationParams, UnregistrationParams, Uri, WatchKind,
};
use serde_json::{Value, from_value};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::future::pending;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;

const DEBOUNCE: Duration = Duration::from_millis(200);

type Startup = BoxFuture<'static, Result<TreeWatcher, TreeWatchError>>;

#[derive(Clone)]
pub(crate) struct WatchFactory(pub(crate) Arc<dyn Fn(Vec<WalkBuilder>, Duration) -> Startup + Send + Sync>);

impl Default for WatchFactory {
    fn default() -> Self {
        Self(Arc::new(|walks, debounce| Box::pin(TreeWatcher::start(walks, debounce))))
    }
}

pub(crate) enum WatchEvent {
    Installed,
    Batch(Batch),
}

enum WatchState {
    Starting(Startup),
    Running(TreeWatcher),
    Failed(Arc<TreeWatchError>),
}

pub(crate) struct WatchedFiles {
    root: PathBuf,
    server: &'static ServerSpec,
    registrations: HashMap<String, Vec<FileSystemWatcher>>,
    globs: GlobSet,
    kinds: Vec<WatchKind>,
    prefixes: Vec<PathBuf>,
    watcher: WatchState,
}

#[derive(Default)]
pub(crate) struct WatchBatch {
    pub(crate) changes: Vec<FileEvent>,
    pub(crate) stale: Vec<Uri>,
}

pub(crate) async fn discover(root: PathBuf, server: &'static ServerSpec) -> Vec<Uri> {
    spawn_blocking(move || {
        tree(&root)
            .build()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()) && server.serves(entry.path()))
            .filter_map(|entry| path_to_uri(entry.path()).ok())
            .collect()
    })
    .await
    .unwrap_or_default()
}

impl WatchedFiles {
    pub(crate) fn new(
        root: &Path,
        server: &'static ServerSpec,
        factory: &WatchFactory,
    ) -> (Self, oneshot::Receiver<()>) {
        let startup = (factory.0)(vec![tree(root)], DEBOUNCE);
        let (ready, installed) = oneshot::channel();
        let watcher = WatchState::Starting(Box::pin(async move {
            let result = startup.await;
            let _ = ready.send(());
            result
        }));
        let files = Self {
            root: root.to_owned(),
            server,
            registrations: HashMap::new(),
            globs: GlobSet::empty(),
            kinds: Vec::new(),
            prefixes: Vec::new(),
            watcher,
        };
        (files, installed)
    }

    pub(crate) const fn starting(&self) -> bool {
        matches!(self.watcher, WatchState::Starting(_))
    }

    fn watcher(&mut self) -> Result<&mut TreeWatcher, Arc<TreeWatchError>> {
        match &mut self.watcher {
            WatchState::Running(watcher) => Ok(watcher),
            WatchState::Failed(error) => Err(Arc::clone(error)),
            WatchState::Starting(_) => unreachable!(),
        }
    }

    pub(crate) async fn recv(&mut self) -> WatchEvent {
        match &mut self.watcher {
            WatchState::Starting(startup) => {
                self.watcher = match startup.await {
                    Ok(watcher) => WatchState::Running(watcher),
                    Err(err) => {
                        tracing::error!(%err, "Failed to start file watcher");
                        WatchState::Failed(Arc::new(err))
                    }
                };
                WatchEvent::Installed
            }
            WatchState::Running(watcher) => {
                if let Some(batch) = watcher.recv().await {
                    WatchEvent::Batch(batch)
                } else {
                    self.watcher = WatchState::Failed(Arc::new(TreeWatchError::Stopped));
                    WatchEvent::Batch(Batch::Rescan)
                }
            }
            WatchState::Failed(_) => pending().await,
        }
    }

    pub(crate) fn has_registrations(&self) -> bool {
        !self.globs.is_empty()
    }

    pub(crate) async fn classify(&mut self, batch: Batch) -> WatchBatch {
        let changes = match batch {
            Batch::Changes(changes) => changes,
            Batch::Rescan => {
                return WatchBatch { stale: discover(self.root.clone(), self.server).await, ..Default::default() };
            }
        };
        let mut batch = WatchBatch::default();
        for (path, change) in changes {
            let kinds = self.kinds(&path);
            if kinds.is_empty() {
                if !self.ignores(&path)
                    && (change == Change::Removed || !path.is_dir())
                    && let Ok(uri) = path_to_uri(&path)
                {
                    batch.stale.push(uri);
                }
                continue;
            }
            let typ = match change {
                Change::Created if kinds.contains(WatchKind::Create) => FileChangeType::CREATED,
                Change::Modified if kinds.contains(WatchKind::Change) => FileChangeType::CHANGED,
                Change::Removed if kinds.contains(WatchKind::Delete) => FileChangeType::DELETED,
                _ => continue,
            };
            if let Ok(uri) = path_to_uri(&path) {
                batch.changes.push(FileEvent { uri, typ });
            }
        }
        batch
    }

    pub(crate) async fn apply(&mut self, method: &str, params: Value) -> Result<(), Arc<TreeWatchError>> {
        let mut registrations = self.registrations.clone();
        if method == RegisterCapability::METHOD {
            for registration in from_value::<RegistrationParams>(params).map_or_default(|p| p.registrations) {
                if registration.method == DidChangeWatchedFiles::METHOD
                    && let Some(options) = registration.register_options
                    && let Ok(options) = from_value::<DidChangeWatchedFilesRegistrationOptions>(options)
                {
                    registrations.insert(registration.id, options.watchers);
                }
            }
        } else if let Ok(params) = from_value::<UnregistrationParams>(params) {
            for unregistration in params.unregisterations {
                if unregistration.method == DidChangeWatchedFiles::METHOD {
                    registrations.remove(&unregistration.id);
                }
            }
        }
        if registrations == self.registrations {
            return Ok(());
        }
        let (mut globs, mut kinds, mut prefixes) = (GlobSetBuilder::new(), Vec::new(), BTreeSet::new());
        for watcher in registrations.values().flatten() {
            let pattern = match &watcher.glob_pattern {
                GlobPattern::String(pattern) => pattern.clone(),
                GlobPattern::Relative(relative) => {
                    let base = match &relative.base_uri {
                        OneOf::Left(folder) => &folder.uri,
                        OneOf::Right(uri) => uri,
                    };
                    uri_to_path(base).join(&relative.pattern).to_string_lossy().into_owned()
                }
            };
            match Glob::new(&pattern) {
                Ok(glob) => {
                    globs.add(glob);
                    kinds.push(watcher.kind.unwrap_or(WatchKind::all()));
                }
                Err(err) => {
                    tracing::warn!(%pattern, %err, "Invalid watch glob");
                    continue;
                }
            }
            let literal: PathBuf = Path::new(&pattern)
                .components()
                .take_while(|part| !part.as_os_str().to_string_lossy().contains(['*', '?', '[', '{', '\\']))
                .collect();
            let prefix = self.root.join(literal);
            if prefix != self.root && prefix.starts_with(&self.root) {
                prefixes.insert(prefix);
            }
        }
        let globs = globs.build().unwrap_or_else(|err| {
            tracing::error!(%err, "Failed to build glob set");
            GlobSet::empty()
        });
        let prefixes = Vec::from_iter(prefixes);
        if prefixes != self.prefixes {
            let walks = walks(&self.root, &prefixes);
            self.watcher()?.set_walks(walks).await?;
        } else if !globs.is_empty() {
            self.watcher()?;
        }
        self.registrations = registrations;
        self.globs = globs;
        self.kinds = kinds;
        self.prefixes = prefixes;
        Ok(())
    }

    pub(crate) fn ignores(&self, path: &Path) -> bool {
        path.strip_prefix(&self.root).is_ok_and(|relative| {
            relative
                .components()
                .any(|component| matches!(component, Component::Normal(name) if is_ignored_directory_name(name)))
        })
    }

    fn kinds(&self, path: &Path) -> WatchKind {
        let relative = path.strip_prefix(&self.root).ok();
        self.globs
            .matches(path)
            .into_iter()
            .chain(relative.into_iter().flat_map(|relative| self.globs.matches(relative)))
            .fold(WatchKind::empty(), |kinds, index| kinds | self.kinds[index])
    }
}

fn tree(root: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false)
        .ignore(false)
        .filter_entry(|entry| entry.depth() == 0 || !is_ignored_directory_name(entry.file_name()));
    walk
}

fn walks(root: &Path, prefixes: &[PathBuf]) -> Vec<WalkBuilder> {
    if prefixes.is_empty() {
        return vec![tree(root)];
    }
    let prefixes = prefixes.to_vec();
    let mut explicit = WalkBuilder::new(root);
    explicit.standard_filters(false).filter_entry(move |entry| {
        prefixes.iter().any(|prefix| entry.path().starts_with(prefix) || prefix.starts_with(entry.path()))
    });
    vec![tree(root), explicit]
}

fn is_ignored_directory_name(name: &OsStr) -> bool {
    matches!(name.to_string_lossy().as_ref(), ".git" | "node_modules" | ".next" | "dist" | "build" | "target")
}
