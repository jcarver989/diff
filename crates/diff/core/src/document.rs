use crate::{CommitStack, DiffDocument, FileDiff, RepoPath, ReviewCapabilities, ReviewTarget};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DocumentError {
    #[error("update refers to a file the replica does not hold, or repeats a path")]
    Files,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileEntry {
    Unchanged(RepoPath),
    Changed(Arc<FileDiff>),
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentUpdate {
    pub target: ReviewTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<Arc<CommitStack>>,
    pub repo_root: String,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Default)]
pub struct SentDocument {
    files: BTreeMap<RepoPath, Arc<FileDiff>>,
}

impl SentDocument {
    pub fn encode(&mut self, document: &DiffDocument) -> DocumentUpdate {
        let mut files = Vec::with_capacity(document.files.len());
        let mut sent = BTreeMap::new();
        for file in &document.files {
            let entry = match self.files.get(&file.path) {
                Some(held) if held.as_ref() == file => {
                    sent.insert(file.path.clone(), Arc::clone(held));
                    FileEntry::Unchanged(file.path.clone())
                }
                _ => {
                    let file = Arc::new(file.clone());
                    sent.insert(file.path.clone(), Arc::clone(&file));
                    FileEntry::Changed(file)
                }
            };
            files.push(entry);
        }
        self.files = sent;
        DocumentUpdate {
            target: document.target.clone(),
            commits: document.commits.clone(),
            repo_root: document.repo_root.clone(),
            files,
        }
    }
}

#[derive(Debug, Default)]
pub struct DocumentReplica {
    document: Arc<DiffDocument>,
    index: BTreeMap<RepoPath, usize>,
}

impl From<Arc<DiffDocument>> for DocumentReplica {
    fn from(document: Arc<DiffDocument>) -> Self {
        let index = document.files.iter().enumerate().map(|(i, file)| (file.path.clone(), i)).collect();
        Self { document, index }
    }
}

impl DocumentReplica {
    pub fn apply(&mut self, update: &DocumentUpdate) -> Result<Arc<DiffDocument>, DocumentError> {
        let mut files = Vec::with_capacity(update.files.len());
        let mut index = BTreeMap::new();
        for entry in &update.files {
            let file = match entry {
                FileEntry::Unchanged(path) => self
                    .index
                    .get(path)
                    .and_then(|index| self.document.files.get(*index))
                    .ok_or(DocumentError::Files)?
                    .clone(),
                FileEntry::Changed(file) => file.as_ref().clone(),
            };
            if index.insert(file.path.clone(), files.len()).is_some() {
                return Err(DocumentError::Files);
            }
            files.push(file);
        }
        self.document = Arc::new(DiffDocument {
            repo_root: update.repo_root.clone(),
            target: update.target.clone(),
            commits: update.commits.clone(),
            files,
        });
        self.index = index;
        Ok(Arc::clone(&self.document))
    }
}

#[must_use]
pub fn capabilities(connected: bool, document: Option<&DiffDocument>) -> ReviewCapabilities {
    let working_tree = document.is_none_or(|document| document.target.scope().is_some());
    ReviewCapabilities {
        repository: connected && working_tree,
        refresh: connected,
        scope: connected,
        submit: document.is_some(),
        lookups: connected,
        ..ReviewCapabilities::default()
    }
}
