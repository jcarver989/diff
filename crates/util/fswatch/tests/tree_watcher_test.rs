use clankerdiff_fswatch::{Batch, Change, TreeWatcher};
use ignore::WalkBuilder;
use std::error::Error;
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use tokio::time::timeout;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const DEBOUNCE: Duration = Duration::from_millis(50);
const WAIT: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(500);
const DIRECTORIES: usize = 256;

#[tokio::test]
async fn changes_are_reported_as_created_modified_or_removed() -> TestResult {
    let (_directory, root) = temp_root()?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;
    let file = root.join("file.txt");

    fs::write(&file, "created")?;
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);
    fs::write(&file, "modified")?;
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Modified);
    fs::remove_file(&file)?;
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Removed);
    Ok(())
}

#[tokio::test]
async fn files_written_into_new_directories_before_they_are_watched_are_reported_as_created() -> TestResult {
    let (_directory, root) = temp_root()?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;
    let file = root.join("a/b/c/file.txt");

    fs::create_dir_all(file.parent().ok_or("file has a parent")?)?;
    fs::write(&file, "created")?;

    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);
    Ok(())
}

#[tokio::test]
async fn files_written_into_a_recreated_directory_are_reported_as_created() -> TestResult {
    let (_directory, root) = temp_root()?;
    let recreated = root.join("recreated");
    fs::create_dir(&recreated)?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;

    fs::remove_dir(&recreated)?;
    fs::create_dir(&recreated)?;
    let file = recreated.join("file.txt");
    fs::write(&file, "created")?;

    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);
    fs::write(&file, "modified")?;
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Modified);
    Ok(())
}

#[tokio::test]
async fn replacing_a_tree_reattaches_watches_to_same_named_descendants() -> TestResult {
    let (_directory, root) = temp_root()?;
    let (_staging, staging) = temp_root()?;
    fs::create_dir_all(root.join("src/nested"))?;
    fs::create_dir_all(staging.join("new/nested"))?;
    fs::write(staging.join("new/nested/file.txt"), "replacement")?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;

    fs::rename(root.join("src"), staging.join("old"))?;
    fs::rename(staging.join("new"), root.join("src"))?;
    let file = root.join("src/nested/file.txt");
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);
    fs::write(&file, "subsequent edit")?;
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Modified);
    Ok(())
}

#[tokio::test]
async fn updating_walks_preserves_edits_already_waiting_for_delivery() -> TestResult {
    let (_directory, root) = temp_root()?;
    let (_additional, additional) = temp_root()?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;
    let file = root.join("before.txt");
    fs::write(&file, "before reconfiguration")?;
    watcher.set_walks(vec![WalkBuilder::new(&root), WalkBuilder::new(&additional)]).await?;
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);
    let added = additional.join("after.txt");
    fs::write(&added, "after reconfiguration")?;
    assert_eq!(next_change(&mut watcher, &added).await?, Change::Created);
    Ok(())
}

#[tokio::test]
async fn symlinked_directory_cycles_are_not_walked() -> TestResult {
    let (_directory, root) = temp_root()?;
    let layers = 24;
    for layer in 0..=layers {
        fs::create_dir_all(root.join(format!("store/{layer}")))?;
        for link in ["a", "b"] {
            symlink(format!("../{}", (layer + 1) % (layers + 1)), root.join(format!("store/{layer}/{link}")))?;
        }
    }

    let mut watcher = timeout(WAIT, TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE)).await??;
    let file = root.join("store/0/file.txt");
    fs::write(&file, "created")?;

    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);
    Ok(())
}

#[tokio::test]
async fn directories_the_walk_filters_out_are_not_watched() -> TestResult {
    let (_directory, root) = temp_root()?;
    fs::create_dir_all(root.join("skipped"))?;
    let mut walk = WalkBuilder::new(&root);
    walk.filter_entry(|entry| entry.file_name() != "skipped");
    let mut watcher = TreeWatcher::start(vec![walk], DEBOUNCE).await?;

    fs::write(root.join("skipped/file.txt"), "ignored")?;
    let file = root.join("file.txt");
    fs::write(&file, "created")?;

    let Batch::Changes(changes) = timeout(WAIT, watcher.recv()).await?.ok_or("watcher stopped")? else {
        return Err("expected changes, got a rescan".into());
    };
    assert_eq!(changes.into_keys().collect::<Vec<_>>(), [file]);
    Ok(())
}

#[tokio::test]
async fn watching_many_directories_does_not_hold_a_file_descriptor_per_directory() -> TestResult {
    let (_directory, root) = temp_root()?;
    for index in 0..DIRECTORIES {
        fs::create_dir_all(root.join(format!("{index}/nested")))?;
    }
    let before = open_file_descriptors()?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;
    let file = root.join(format!("{}/nested/file.txt", DIRECTORIES - 1));
    fs::write(&file, "created")?;
    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);

    let held = open_file_descriptors()?.saturating_sub(before);
    assert!(held < DIRECTORIES, "watching {} directories held {held} file descriptors", DIRECTORIES * 2);
    Ok(())
}

#[tokio::test]
async fn a_flood_of_events_the_watcher_cannot_buffer_is_reported_as_a_rescan() -> TestResult {
    let (_directory, root) = temp_root()?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;

    for index in 0..10_000 {
        fs::write(root.join(format!("file-{index}.txt")), "created")?;
    }

    assert_eq!(timeout(WAIT, watcher.recv()).await?, Some(Batch::Rescan));
    Ok(())
}

#[tokio::test]
async fn every_file_in_a_large_directory_moved_into_the_tree_is_reported_as_created() -> TestResult {
    let (_outside, outside) = temp_root()?;
    for index in 0..1100 {
        fs::write(outside.join(format!("{index}.txt")), "created")?;
    }
    let (_directory, root) = temp_root()?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;

    fs::rename(&outside, root.join("moved"))?;

    assert_eq!(next_change(&mut watcher, &root.join("moved/1099.txt")).await?, Change::Created);
    Ok(())
}

#[tokio::test]
async fn a_missing_root_fails_to_start() -> TestResult {
    let (_directory, root) = temp_root()?;
    assert!(TreeWatcher::start(vec![WalkBuilder::new(root.join("missing"))], DEBOUNCE).await.is_err());
    Ok(())
}

#[tokio::test]
async fn unreadable_directories_do_not_stop_the_watcher() -> TestResult {
    let (_directory, root) = temp_root()?;
    let locked = root.join("locked");
    fs::create_dir(&locked)?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;

    fs::set_permissions(&locked, Permissions::from_mode(0o000))?;
    let file = root.join("after/file.txt");
    fs::create_dir(root.join("after"))?;
    fs::write(&file, "created")?;

    assert_eq!(next_change(&mut watcher, &file).await?, Change::Created);
    fs::remove_dir(locked)?;
    Ok(())
}

#[tokio::test]
async fn reading_files_is_not_a_change() -> TestResult {
    let (_directory, root) = temp_root()?;
    fs::write(root.join("existing.txt"), "content")?;
    let mut watcher = TreeWatcher::start(vec![WalkBuilder::new(&root)], DEBOUNCE).await?;

    for _ in 0..20 {
        assert_eq!(fs::read_to_string(root.join("existing.txt"))?, "content");
    }

    assert!(timeout(QUIET, watcher.recv()).await.is_err());
    Ok(())
}

fn temp_root() -> TestResult<(TempDir, PathBuf)> {
    let directory = TempDir::new()?;
    let root = directory.path().canonicalize()?;
    Ok((directory, root))
}

async fn next_change(watcher: &mut TreeWatcher, path: &Path) -> TestResult<Change> {
    let found = async {
        loop {
            match watcher.recv().await {
                Some(Batch::Changes(mut changes)) => {
                    if let Some(change) = changes.remove(path) {
                        return Ok(change);
                    }
                }
                Some(Batch::Rescan) => return Err("unexpected rescan".into()),
                None => return Err("watcher stopped".into()),
            }
        }
    };
    timeout(WAIT, found).await?
}

fn open_file_descriptors() -> TestResult<usize> {
    Ok(fs::read_dir("/dev/fd")?.count())
}
