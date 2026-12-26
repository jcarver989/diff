#![cfg(feature = "test-support")]
use clankerdiff_core::{
    DiffDocument, DiffScope, DocumentError, DocumentReplica, DocumentUpdate, FileEntry, ReviewTarget, SentDocument,
    SourceUnavailable, StageState,
    testing::{DocumentBuilder, commit_id},
};
use std::{error::Error, sync::Arc};

#[test]
fn round_trip_preserves_metadata_custom_patches_and_order() -> Result<(), Box<dyn Error>> {
    let mut pair = SyncPair::default();
    let first = DocumentBuilder::new().changed("a", "old\r\n", "new🦀\n").untracked("b", "added\n").build();
    assert_eq!(pair.publish(&first)?.received, first);

    let mut second =
        DocumentBuilder::new().deleted("c", "gone").renamed("a", "d", "old\r\n", "new\r\n").binary("b").build();
    let files = &mut Arc::make_mut(&mut second).files;
    files[0].hunks[0].header = "custom header".to_owned();
    files[0].no_newline_at_end = false;
    files[1].staged = StageState::PartiallyStaged;
    files[1].omitted_bytes = Some(32);
    files[2].old_source = Err(SourceUnavailable::TooLarge { bytes: 900_000_000 });
    assert_eq!(pair.publish(&second)?.received, second);
    Ok(())
}

#[test]
fn unchanged_files_are_not_resent() -> Result<(), Box<dyn Error>> {
    let mut pair = SyncPair::default();
    let document = DocumentBuilder::new().changed("a", "old", "new").changed("b", "old", "new").build();
    pair.publish(&document)?;

    let mut edited = document.clone();
    Arc::make_mut(&mut edited).files[0] = clankerdiff_core::FileDiff::from_texts("a", "old", "y")?;
    let published = pair.publish(&edited)?;
    assert!(matches!(published.update.files.as_slice(), [FileEntry::Changed(_), FileEntry::Unchanged(_)]));

    let published = pair.publish(&document)?;
    assert!(matches!(published.update.files.as_slice(), [FileEntry::Changed(_), FileEntry::Unchanged(_)]));
    Ok(())
}

#[test]
fn a_target_change_alone_reuses_every_file() -> Result<(), Box<dyn Error>> {
    let mut pair = SyncPair::default();
    let builder = DocumentBuilder::new().changed("a", "old", "new");
    pair.publish(&builder.clone().build())?;
    let published = pair.publish(&builder.target(DiffScope::Staged).build())?;
    assert_eq!(published.received.target, ReviewTarget::WorkingTree(DiffScope::Staged));
    assert!(matches!(published.update.files.as_slice(), [FileEntry::Unchanged(_)]));
    Ok(())
}

#[test]
fn commit_stacks_travel_with_documents() -> Result<(), Box<dyn Error>> {
    let mut sent = SentDocument::default();
    let mut cache = DocumentReplica::default();
    let document = DocumentBuilder::stale_review().missing_pin("deleted").target(commit_id(1)).build();
    let bytes = serde_json::to_vec(&sent.encode(&document))?;
    let received = cache.apply(&serde_json::from_slice(&bytes)?)?;
    assert_eq!(received, document);
    Ok(())
}

#[test]
fn updates_referring_to_absent_or_repeated_files_are_rejected() {
    let document = DocumentBuilder::new().changed("a", "old", "new").build();
    let missing = update(vec![FileEntry::Unchanged(document.files[0].path.clone())]);
    assert!(DocumentReplica::default().apply(&missing).is_err());

    let file = Arc::new(document.files[0].clone());
    let repeated = update(vec![FileEntry::Changed(Arc::clone(&file)), FileEntry::Changed(file)]);
    assert!(DocumentReplica::default().apply(&repeated).is_err());
}

#[test]
fn a_failed_update_leaves_the_previous_document_installed() -> Result<(), Box<dyn Error>> {
    let mut cache = DocumentReplica::default();
    let document = DocumentBuilder::new().changed("a", "old", "new").build();
    let installed = cache.apply(&bootstrap(&document))?;
    let mut broken = bootstrap(&document);
    broken.files.push(FileEntry::Unchanged(document.files[0].path.clone()));
    assert!(cache.apply(&broken).is_err());
    let reused = update(vec![FileEntry::Unchanged(document.files[0].path.clone())]);
    assert_eq!(cache.apply(&reused)?, installed);
    Ok(())
}

#[test]
fn a_replica_can_resume_from_an_installed_snapshot() -> Result<(), Box<dyn Error>> {
    let document = DocumentBuilder::new().changed("a", "old", "new").build();
    let mut replica = DocumentReplica::from(document.clone());
    let mut sent = SentDocument::default();
    sent.encode(&document);
    let delta = sent.encode(&document);
    assert!(matches!(delta.files.as_slice(), [FileEntry::Unchanged(_)]));
    assert_eq!(replica.apply(&delta)?, document);
    Ok(())
}

#[derive(Debug, Default)]
struct SyncPair {
    sent: SentDocument,
    cache: DocumentReplica,
}

impl SyncPair {
    fn publish(&mut self, document: &DiffDocument) -> Result<Publication, DocumentError> {
        let update = self.sent.encode(document);
        let received = self.cache.apply(&update)?;
        Ok(Publication { update, received })
    }
}

struct Publication {
    update: DocumentUpdate,
    received: Arc<DiffDocument>,
}

fn update(files: Vec<FileEntry>) -> DocumentUpdate {
    DocumentUpdate { target: ReviewTarget::default(), commits: None, repo_root: "/repo".to_owned(), files }
}

fn bootstrap(document: &DiffDocument) -> DocumentUpdate {
    update(document.files.iter().map(|file| FileEntry::Changed(Arc::new(file.clone()))).collect())
}
