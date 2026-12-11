use super::{
    test_result::TestResult,
    wait::{assert_pending, wait_for},
};
use clankerdiff_core::DiffDocument;
use clankerdiff_watch::RepositoryState;
use std::sync::Arc;
use tokio::sync::watch;

/// The retained snapshot, or the load error the watcher is currently reporting.
pub fn healthy(state: &RepositoryState) -> TestResult<Arc<DiffDocument>> {
    match &state.error {
        Some(error) => Err(Arc::clone(error).into()),
        None => Ok(Arc::clone(&state.snapshot)),
    }
}

pub async fn wait_for_snapshot(state: &mut watch::Receiver<RepositoryState>) -> TestResult<Arc<DiffDocument>> {
    wait_for("snapshot publication", state.changed()).await?;
    healthy(&state.borrow_and_update())
}

pub async fn wait_for_snapshot_where(
    state: &mut watch::Receiver<RepositoryState>,
    description: &str,
    mut predicate: impl FnMut(&DiffDocument) -> bool,
) -> TestResult<Arc<DiffDocument>> {
    wait_for(description, async {
        loop {
            let snapshot = healthy(&state.borrow_and_update())?;
            if predicate(&snapshot) {
                return Ok(snapshot);
            }
            state.changed().await?;
        }
    })
    .await
}

pub async fn assert_snapshot_unchanged(state: &mut watch::Receiver<RepositoryState>) {
    state.borrow_and_update();
    assert_pending("snapshot must remain unchanged", state.changed()).await;
}
