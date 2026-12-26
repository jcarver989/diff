use clankerdiff_engine::{EngineOptions, RepositoryEngine};
use clankerdiff_git::testing::RepoFixtureBuilder;

use clankerdiff_core::{BaseSelection, DiffScope, RepositoryAction, ReviewTarget};
use std::error::Error;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn direct_comparisons_share_the_worktree_but_not_the_selected_target() -> Result<(), Box<dyn Error>> {
    let repo = RepoFixtureBuilder::new().file("a", "old\n").committed().build();
    let mut all = RepositoryEngine::open(repo.root(), EngineOptions::default()).await?;
    repo.write("a", "new\n");
    let mut staged = all.engine(DiffScope::Both.into()).await?;
    all.refresh().await?;
    staged.select(DiffScope::Staged.into()).await?;
    assert_eq!(all.current().snapshot.target, DiffScope::Both.into());
    assert_eq!(staged.current().snapshot.target, DiffScope::Staged.into());
    assert_eq!(staged.current().snapshot.files.len(), 0);
    all.apply(RepositoryAction::StageAll).await?;
    staged.refresh().await?;
    assert_eq!(staged.current().snapshot.files.len(), 1);
    assert_eq!(all.current().snapshot.target, DiffScope::Both.into());
    all.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn comparisons_observe_shared_base_changes_and_owner_shutdown() -> Result<(), Box<dyn Error>> {
    let repo = RepoFixtureBuilder::new().file("a", "old\n").committed().build();
    repo.branch_with_commits("older", &["Older work"]);
    repo.branch_with_commits("feature", &["Feature work"]);
    let options = EngineOptions::with_base(BaseSelection::Ref("older".into()));
    let owner = RepositoryEngine::open(repo.root(), options).await?;
    assert!(matches!(owner.initial_target(DiffScope::Both, true), ReviewTarget::Commit(_)));
    let mut staged = owner.engine(DiffScope::Staged.into()).await?;
    assert_eq!(staged.current().snapshot.commits.as_ref().ok_or("stack")?.commits.len(), 1);
    owner.set_base(BaseSelection::Ref("main".into())).await?;
    timeout(Duration::from_secs(5), staged.changed()).await??;
    assert!(owner.set_base(BaseSelection::Ref("missing".into())).await.is_err());
    let snapshot = staged.current().snapshot;
    let stack = snapshot.commits.as_ref().ok_or("stack")?;
    assert_eq!(stack.base_ref, "main");
    assert_eq!(stack.commits.len(), 2);
    assert_eq!(snapshot.target, DiffScope::Staged.into());
    owner.shutdown().await?;
    assert!(timeout(Duration::from_secs(5), staged.changed()).await?.is_err());
    Ok(())
}
