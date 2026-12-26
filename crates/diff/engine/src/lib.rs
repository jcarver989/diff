mod lookup;

use clankerdiff_core::{BaseSelection, DiffScope, LookupAnswer, LookupRequest, RepositoryAction, ReviewTarget};
use clankerdiff_git::{GitError, GitRepository};
use clankerdiff_watch::{
    RepositoryHandle, RepositoryHandleError, RepositoryState, RepositoryWatcher, WatchError, WatchOptions,
};
pub use lookup::LookupError;
use lookup::Lookups;
use std::{path::Path, sync::Arc, time::Duration};
use thiserror::Error;
use tokio::sync::watch;

const DEFAULT_LOOKUP_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct EngineOptions {
    pub watch: WatchOptions,
    pub lookup_timeout: Duration,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self { watch: WatchOptions::default(), lookup_timeout: DEFAULT_LOOKUP_TIMEOUT }
    }
}

impl EngineOptions {
    #[must_use]
    pub fn with_base(base: BaseSelection) -> Self {
        Self { watch: WatchOptions { base, ..WatchOptions::default() }, ..Self::default() }
    }
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Watch(#[from] WatchError),
    #[error(transparent)]
    Handle(#[from] RepositoryHandleError),
    #[error("repository engine stopped")]
    Stopped,
}

struct Context {
    repository: GitRepository,
    root: String,
    watcher: RepositoryHandle,
    pub lookup_timeout: Duration,
}

pub struct RepositoryEngine {
    owner: Option<RepositoryWatcher>,
    context: Arc<Context>,
    state: watch::Receiver<RepositoryState>,
    lookups: Lookups,
}

impl RepositoryEngine {
    pub async fn open(path: impl AsRef<Path>, options: EngineOptions) -> Result<Self, EngineError> {
        let repository = GitRepository::discover(path).await?;
        let watcher = RepositoryWatcher::spawn(repository.clone(), DiffScope::Both, options.watch).await?;
        let context = Arc::new(Context {
            root: repository.root().to_string_lossy().into_owned(),
            repository,
            watcher: watcher.handle(),
            lookup_timeout: options.lookup_timeout,
        });
        let state = watcher.state_rx.clone();
        Ok(Self { owner: Some(watcher), context, state, lookups: Lookups::default() })
    }

    pub async fn engine(&self, target: ReviewTarget) -> Result<RepositoryEngine, EngineError> {
        let context = self.context.clone();
        let state = context.watcher.subscribe(target).await?;
        Ok(Self { owner: None, context, state, lookups: Lookups::default() })
    }

    #[must_use]
    pub fn repository_root(&self) -> &str {
        &self.context.root
    }

    #[must_use]
    pub fn initial_target(&self, scope: DiffScope, commits: bool) -> ReviewTarget {
        if commits
            && let Some(target) = self.state.borrow().snapshot.commits.as_ref().and_then(|stack| stack.page(0, scope))
        {
            return target;
        }
        ReviewTarget::WorkingTree(scope)
    }

    #[must_use]
    pub fn current(&mut self) -> RepositoryState {
        self.state.borrow_and_update().clone()
    }

    pub async fn changed(&mut self) -> Result<(), EngineError> {
        self.state.changed().await.map_err(|_| EngineError::Stopped)
    }

    pub async fn select(&mut self, target: ReviewTarget) -> Result<(), EngineError> {
        self.state = self.context.watcher.subscribe(target).await?;
        Ok(())
    }

    pub async fn lookup(&mut self, request: LookupRequest) -> Result<LookupAnswer, LookupError> {
        let snapshot = self.state.borrow().snapshot.clone();
        self.lookups.lookup(&self.context, request, snapshot).await
    }

    pub async fn set_base(&self, base: BaseSelection) -> Result<(), EngineError> {
        Ok(self.context.watcher.set_base(base).await?)
    }

    pub async fn refresh(&self) -> Result<(), EngineError> {
        let target = self.state.borrow().snapshot.target.clone();
        Ok(self.context.watcher.refresh(target).await?)
    }

    pub async fn apply(&self, action: RepositoryAction) -> Result<(), EngineError> {
        self.context.repository.apply(action).await?;
        self.refresh().await
    }

    pub async fn shutdown(mut self) -> Result<(), EngineError> {
        if let Some(watcher) = self.owner.take() {
            watcher.shutdown().await?;
        }
        Ok(())
    }
}
