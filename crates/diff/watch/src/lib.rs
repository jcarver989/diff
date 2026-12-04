mod error;
mod filter;
mod repository_watcher;

pub use clankerdiff_fswatch::TreeWatchError;
pub use error::WatchError;
pub use repository_watcher::{
    RepositoryHandle, RepositoryHandleError, RepositoryRequest, RepositoryState, RepositoryWatcher, WatchOptions,
};
