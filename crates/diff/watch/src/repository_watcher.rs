use crate::{error::WatchError, filter::should_refresh};
use clankerdiff_core::{BaseSelection, CommitStack, DiffDocument, RepoPath, ReviewTarget};
use clankerdiff_fswatch::TreeWatcher;
use clankerdiff_git::{GitError, GitRepository, ReviewStack};
use ignore::WalkBuilder;
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchOptions {
    pub debounce: Duration,
    pub base: BaseSelection,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self { debounce: Duration::from_millis(150), base: BaseSelection::Auto }
    }
}

#[derive(Debug)]
pub enum RepositoryRequest {
    Refresh {
        result_tx: oneshot::Sender<Result<(), Arc<GitError>>>,
    },
    RefreshTarget {
        target: ReviewTarget,
        result_tx: oneshot::Sender<Result<(), Arc<GitError>>>,
    },
    Shutdown,
    Subscribe {
        target: ReviewTarget,
        result_tx: oneshot::Sender<Result<watch::Receiver<RepositoryState>, Arc<GitError>>>,
    },
    SetTarget {
        target: ReviewTarget,
        result_tx: oneshot::Sender<Result<(), Arc<GitError>>>,
    },
    SetBase {
        selection: BaseSelection,
        result_tx: oneshot::Sender<Result<(), Arc<GitError>>>,
    },
}

/// The retained repository state: the last successful snapshot and the health of
/// the most recent load. A failed load keeps the previous snapshot in place.
#[derive(Debug, Clone)]
pub struct RepositoryState {
    pub snapshot: Arc<DiffDocument>,
    pub files: Arc<[RepoPath]>,
    pub error: Option<Arc<GitError>>,
}

impl RepositoryState {
    /// The most recent load failure as a display message, if any.
    #[must_use]
    pub fn error_message(&self) -> Option<String> {
        self.error.as_ref().map(ToString::to_string)
    }

    fn new((snapshot, files): Loaded) -> Self {
        Self { snapshot: Arc::new(snapshot), files: files.into(), error: None }
    }

    fn replace_commits(&mut self, commits: Option<&Arc<CommitStack>>) -> bool {
        if self.snapshot.commits.as_ref() == commits {
            return false;
        }
        Arc::make_mut(&mut self.snapshot).commits = commits.cloned();
        true
    }

    /// Folds one load result in; returns whether anything observable changed.
    fn apply(&mut self, result: Result<Loaded, Arc<GitError>>) -> bool {
        match result {
            Ok((snapshot, files)) => {
                let mut changed = self.error.take().is_some();
                if *self.snapshot != snapshot {
                    self.snapshot = Arc::new(snapshot);
                    changed = true;
                }
                if *self.files != *files {
                    self.files = files.into();
                    changed = true;
                }
                changed
            }
            Err(error) => {
                if self.error_message() == Some(error.to_string()) {
                    return false;
                }
                self.error = Some(error);
                true
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RepositoryHandleError {
    #[error(transparent)]
    Git(#[from] Arc<GitError>),
    #[error("the repository watcher has stopped")]
    Stopped,
}

#[derive(Debug, Clone)]
pub struct RepositoryHandle {
    request_tx: mpsc::Sender<RepositoryRequest>,
}

impl RepositoryHandle {
    pub async fn subscribe(
        &self,
        target: impl Into<ReviewTarget>,
    ) -> Result<watch::Receiver<RepositoryState>, RepositoryHandleError> {
        self.request(|result_tx| RepositoryRequest::Subscribe { target: target.into(), result_tx }).await
    }

    pub async fn set_base(&self, selection: BaseSelection) -> Result<(), RepositoryHandleError> {
        self.request(|result_tx| RepositoryRequest::SetBase { selection, result_tx }).await
    }

    pub async fn refresh(&self, target: impl Into<ReviewTarget>) -> Result<(), RepositoryHandleError> {
        self.request(|result_tx| RepositoryRequest::RefreshTarget { target: target.into(), result_tx }).await
    }

    async fn request<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, Arc<GitError>>>) -> RepositoryRequest,
    ) -> Result<T, RepositoryHandleError> {
        let (tx, rx) = oneshot::channel();
        self.request_tx.send(make(tx)).await.map_err(|_| RepositoryHandleError::Stopped)?;
        rx.await.map_err(|_| RepositoryHandleError::Stopped)?.map_err(RepositoryHandleError::Git)
    }
}

#[derive(Debug)]
pub struct RepositoryWatcher {
    pub request_tx: mpsc::Sender<RepositoryRequest>,
    pub state_rx: watch::Receiver<RepositoryState>,
    task: JoinHandle<()>,
}

impl RepositoryWatcher {
    pub async fn spawn(
        repository: GitRepository,
        target: impl Into<ReviewTarget>,
        options: WatchOptions,
    ) -> Result<Self, WatchError> {
        let metadata_directories = repository.metadata_directories().await?;
        let watcher = TreeWatcher::start(walks(&repository, &metadata_directories), options.debounce).await?;
        Self::start(repository, target.into(), options.base, watcher, metadata_directories).await
    }

    #[cfg(feature = "test-support")]
    pub async fn spawn_with_watcher(
        repository: GitRepository,
        target: impl Into<ReviewTarget>,
        base: BaseSelection,
        watcher: TreeWatcher,
    ) -> Result<Self, WatchError> {
        let metadata_directories = repository.metadata_directories().await?;
        Self::start(repository, target.into(), base, watcher, metadata_directories).await
    }

    async fn start(
        repository: GitRepository,
        target: ReviewTarget,
        base: BaseSelection,
        watcher: TreeWatcher,
        metadata_directories: Vec<PathBuf>,
    ) -> Result<Self, WatchError> {
        let mut stack = ReviewStack::new(repository.clone());
        let commits = stack.update(Some(base)).await?;
        let loaded = load(&repository, &target, commits, true).await?;
        let (request_tx, request_rx) = mpsc::channel(64);
        let (state_tx, state_rx) = watch::channel(RepositoryState::new(loaded));
        let actor = RepositoryActor {
            repository,
            metadata_directories,
            target,
            stack,
            request_rx,
            state_tx,
            subscriptions: HashMap::new(),
        };
        Ok(Self { request_tx, state_rx, task: tokio::spawn(actor.run(watcher)) })
    }

    #[must_use]
    pub fn handle(&self) -> RepositoryHandle {
        RepositoryHandle { request_tx: self.request_tx.clone() }
    }

    pub async fn shutdown(mut self) -> Result<(), WatchError> {
        self.request_tx.send(RepositoryRequest::Shutdown).await.map_err(|_| WatchError::Stopped)?;
        (&mut self.task).await.map_err(|_| WatchError::Stopped)
    }
}

impl Drop for RepositoryWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct RepositoryActor {
    repository: GitRepository,
    metadata_directories: Vec<PathBuf>,
    target: ReviewTarget,
    stack: ReviewStack,
    request_rx: mpsc::Receiver<RepositoryRequest>,
    state_tx: watch::Sender<RepositoryState>,
    subscriptions: HashMap<ReviewTarget, watch::Sender<RepositoryState>>,
}

impl RepositoryActor {
    async fn run(mut self, mut watcher: TreeWatcher) {
        let mut watching = true;
        loop {
            tokio::select! {
                biased;
                request = self.request_rx.recv() => match request {
                    Some(RepositoryRequest::SetTarget { target, result_tx }) => {
                        self.target = target.clone();
                        let _ = result_tx.send(self.refresh_target(&target, true).await);
                    }
                    Some(RepositoryRequest::Refresh { result_tx }) => {
                        let target = self.target.clone();
                        let _ = result_tx.send(self.refresh_target(&target, true).await);
                    }
                    Some(RepositoryRequest::RefreshTarget { target, result_tx }) => {
                        let _ = result_tx.send(self.refresh_target(&target, true).await);
                    }
                    Some(RepositoryRequest::SetBase { selection, result_tx }) => {
                        let _ = result_tx.send(self.update_commits(Some(selection)).await.map(drop));
                    }
                    Some(RepositoryRequest::Subscribe { target, result_tx }) => {
                        let _ = result_tx.send(self.subscribe(target).await);
                    }
                    Some(RepositoryRequest::Shutdown) | None => return,
                },
                batch = watcher.recv(), if watching => match batch {
                    Some(batch) => {
                        if should_refresh(&self.repository, &self.metadata_directories, batch).await {
                            self.refresh_active().await;
                        }
                    }
                    None => watching = false,
                },
            }
        }
    }

    async fn subscribe(&mut self, target: ReviewTarget) -> Result<watch::Receiver<RepositoryState>, Arc<GitError>> {
        if target == self.target {
            return Ok(self.state_tx.subscribe());
        }
        if let Some(state) = self.subscriptions.get(&target) {
            return Ok(state.subscribe());
        }
        let commits = self.update_commits(None).await?;
        let loaded = load(&self.repository, &target, commits, true).await.map_err(Arc::new)?;
        let (state, receiver) = watch::channel(RepositoryState::new(loaded));
        self.subscriptions.insert(target, state);
        Ok(receiver)
    }

    async fn refresh_active(&mut self) {
        let commits = self.update_commits(None).await;
        let targets = self
            .subscriptions
            .keys()
            .filter(|target| **target != self.target)
            .chain([&self.target])
            .filter(|target| target.commit().is_none())
            .cloned()
            .collect::<Vec<_>>();
        for target in targets {
            let _ = self.reload(&target, &commits, false).await;
        }
    }

    async fn refresh_target(&mut self, target: &ReviewTarget, retry: bool) -> Result<(), Arc<GitError>> {
        let commits = self.update_commits(None).await;
        self.reload(target, &commits, retry).await
    }

    async fn update_commits(&mut self, request: Option<BaseSelection>) -> Commits {
        self.subscriptions.retain(|_, state| state.receiver_count() > 0);
        let all_targets = request.is_some();
        let commits = self.stack.update(request).await?;
        let pages = self
            .subscriptions
            .iter()
            .chain([(&self.target, &self.state_tx)])
            .filter(|(target, _)| (all_targets && **target != ReviewTarget::Branch) || target.commit().is_some());
        for (_, state) in pages {
            state.send_if_modified(|current| current.replace_commits(commits.as_ref()));
        }
        if all_targets
            && (self.target == ReviewTarget::Branch || self.subscriptions.contains_key(&ReviewTarget::Branch))
        {
            self.reload(&ReviewTarget::Branch, &Ok(commits.clone()), true).await?;
        }
        Ok(commits)
    }

    async fn reload(&self, target: &ReviewTarget, commits: &Commits, retry: bool) -> Result<(), Arc<GitError>> {
        let result = match commits {
            Ok(commits) => load(&self.repository, target, commits.clone(), retry).await.map_err(Arc::new),
            Err(error) => Err(Arc::clone(error)),
        };
        let outcome = result.as_ref().map(|_| ()).map_err(Arc::clone);
        if *target == self.target {
            self.state_tx.send_if_modified(|state| state.apply(result.clone()));
        }
        if let Some(state) = self.subscriptions.get(target) {
            state.send_if_modified(|current| current.apply(result));
        }
        outcome
    }
}

fn walks(repository: &GitRepository, metadata_directories: &[PathBuf]) -> Vec<WalkBuilder> {
    let mut worktree = WalkBuilder::new(repository.root());
    worktree.hidden(false).ignore(false).filter_entry(|entry| entry.file_name() != ".git");
    let mut walks = vec![worktree];
    if let Some((first, rest)) = metadata_directories.split_first() {
        let mut metadata = WalkBuilder::new(first);
        for directory in rest {
            metadata.add(directory);
        }
        metadata
            .standard_filters(false)
            .filter_entry(|entry| entry.depth() != 1 || matches!(entry.file_name().to_str(), Some("refs" | "info")));
        walks.push(metadata);
    }
    walks
}

type Loaded = (DiffDocument, Vec<RepoPath>);
type Commits = Result<Option<Arc<CommitStack>>, Arc<GitError>>;

async fn load(
    repository: &GitRepository,
    target: &ReviewTarget,
    commits: Option<Arc<CommitStack>>,
    retry: bool,
) -> Result<Loaded, GitError> {
    let branch =
        commits.as_deref().filter(|_| *target == ReviewTarget::Branch).map(|stack| repository.for_review(stack));
    let repository = branch.as_ref().unwrap_or(repository);
    let snapshot = async {
        if retry {
            return repository.snapshot_with_sources(target.clone()).await;
        }
        match repository.try_snapshot_with_sources(target.clone()).await {
            Err(GitError::UnstableSnapshot) => repository.snapshot(target.clone()).await,
            result => result,
        }
    };
    let (snapshot, files) = tokio::join!(snapshot, repository.worktree_files());
    Ok((DiffDocument { commits, ..snapshot? }, files?))
}
