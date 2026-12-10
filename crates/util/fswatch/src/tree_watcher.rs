use ignore::WalkBuilder;
use notify::event::{CreateKind, Flag, ModifyKind, RenameMode};
use notify::{
    ErrorKind, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, WatcherKind, recommended_watcher,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::future::pending;
use std::io;
use std::mem::{replace, take};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;
use tokio::select;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::spawn_blocking;
use tokio::time::{Sleep, sleep};

const MAX_EVENTS: usize = 4096;
const MAX_PATHS: usize = 65_536;
// FSEvents keeps flagging a path as created or removed on its later events, and delivers some events again. On macOS
// a creation or a removal is therefore told from the inode the path had when it was last seen, not from the event.
const STALE_EVENTS: bool = cfg!(target_os = "macos");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Created,
    Modified,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Batch {
    Changes(BTreeMap<PathBuf, Change>),
    Rescan,
}

#[derive(Debug, thiserror::Error)]
pub enum TreeWatchError {
    #[error("could not create filesystem watcher")]
    Create(#[source] notify::Error),
    #[error("could not watch {path}")]
    Watch {
        path: PathBuf,
        #[source]
        source: notify::Error,
    },
    #[error(transparent)]
    Walk(#[from] ignore::Error),
    #[error("the filesystem watcher stopped")]
    Stopped,
}

type WalkUpdate = (Vec<WalkBuilder>, oneshot::Sender<Result<(), TreeWatchError>>);

#[derive(Debug)]
pub struct TreeWatcher {
    updates: Option<mpsc::Sender<WalkUpdate>>,
    batches: mpsc::Receiver<Batch>,
}

impl TreeWatcher {
    pub async fn start(walks: Vec<WalkBuilder>, debounce: Duration) -> Result<Self, TreeWatchError> {
        let (events_tx, events) = broadcast::channel(MAX_EVENTS);
        let watches =
            spawn_blocking(move || Watches::new(walks, events_tx)).await.map_err(|_| TreeWatchError::Stopped)??;
        let (batches_tx, batches) = mpsc::channel(1);
        let (updates, update_rx) = mpsc::channel(1);
        tokio::spawn(run(batches_tx, events, watches, update_rx, debounce));
        Ok(Self { batches, updates: Some(updates) })
    }

    pub async fn set_walks(&mut self, walks: Vec<WalkBuilder>) -> Result<(), TreeWatchError> {
        let Some(updates) = &self.updates else { return Ok(()) };
        let (reply, result) = oneshot::channel();
        updates.send((walks, reply)).await.map_err(|_| TreeWatchError::Stopped)?;
        result.await.map_err(|_| TreeWatchError::Stopped)?
    }

    pub async fn recv(&mut self) -> Option<Batch> {
        self.batches.recv().await
    }
}

impl From<mpsc::Receiver<Batch>> for TreeWatcher {
    fn from(batches: mpsc::Receiver<Batch>) -> Self {
        Self { batches, updates: None }
    }
}

async fn run(
    batches: mpsc::Sender<Batch>,
    mut events: broadcast::Receiver<Event>,
    mut watches: Watches,
    mut updates: mpsc::Receiver<WalkUpdate>,
    debounce: Duration,
) {
    let mut pending = Pending::default();
    let mut deadline: Option<Pin<Box<Sleep>>> = None;
    let mut debounced = false;
    loop {
        select! {
            biased;
            () = batches.closed() => return,
            Some((walks, reply)) = updates.recv() => {
                let Ok((rewalked, result)) = spawn_blocking(move || watches.set_walks(walks)).await else { return };
                watches = rewalked;
                let _ = reply.send(result);
            }
            permit = batches.reserve(), if debounced => {
                let Ok(permit) = permit else { return };
                if pending.rescan || pending.rewatch {
                    let Ok(synced) = spawn_blocking(move || watches.sync(pending)).await else { return };
                    (watches, pending) = synced;
                }
                for path in pending.changes.keys() {
                    watches.identify(path);
                }
                permit.send(take(&mut pending).into_batch());
                debounced = false;
            }
            () = elapsed(&mut deadline) => {
                deadline = None;
                debounced = true;
            }
            received = events.recv() => {
                pending.push(received, &watches);
                if !debounced && deadline.is_none() {
                    deadline = Some(Box::pin(sleep(debounce)));
                }
            }
        }
    }
}

async fn elapsed(deadline: &mut Option<Pin<Box<Sleep>>>) {
    match deadline {
        Some(deadline) => deadline.as_mut().await,
        None => pending().await,
    }
}

struct Watches {
    walks: Vec<WalkBuilder>,
    watcher: RecommendedWatcher,
    directories: watch::Sender<BTreeSet<PathBuf>>,
    inodes: BTreeMap<PathBuf, u64>,
}

impl Watches {
    fn new(walks: Vec<WalkBuilder>, events_tx: broadcast::Sender<Event>) -> Result<Self, TreeWatchError> {
        let directories = watch::Sender::new(BTreeSet::new());
        let current = directories.subscribe();
        let watcher = recommended_watcher(move |event: notify::Result<Event>| {
            let event = event.unwrap_or_else(|_| Event::new(EventKind::Any).set_flag(Flag::Rescan));
            if !event.kind.is_access()
                && let Some(event) = retain_watched(event, &current.borrow())
            {
                let _ = events_tx.send(event);
            }
        })
        .map_err(TreeWatchError::Create)?;
        let mut tree = Self { walks, watcher, directories, inodes: BTreeMap::new() };
        tree.watch(&mut Pending::default(), false)?;
        Ok(tree)
    }

    fn set_walks(mut self, walks: Vec<WalkBuilder>) -> (Self, Result<(), TreeWatchError>) {
        let old = replace(&mut self.walks, walks);
        let result = self.watch(&mut Pending::default(), false);
        if result.is_err() {
            self.walks = old;
        }
        (self, result)
    }

    fn sync(mut self, mut pending: Pending) -> (Self, Pending) {
        if self.watch(&mut pending, true).is_err() {
            pending.overflow();
        }
        (self, pending)
    }

    fn watch(&mut self, pending: &mut Pending, report_created: bool) -> Result<(), TreeWatchError> {
        let mut next = BTreeSet::new();
        let result = self.install(pending, report_created, &mut next);
        let current = self.directories.borrow().clone();
        let (stale, kept) = match result {
            Ok(()) => (current.difference(&next).cloned().collect::<Vec<_>>(), next),
            Err(_) => (next.difference(&current).cloned().collect(), current),
        };
        for directory in &stale {
            let _ = self.watcher.unwatch(directory);
        }
        self.inodes.retain(|path, _| covers(&kept, path));
        self.directories.send_replace(kept);
        result
    }

    fn identify(&mut self, path: &Path) -> bool {
        identify(&mut self.inodes, path)
    }

    fn install(
        &mut self,
        pending: &mut Pending,
        report_created: bool,
        next: &mut BTreeSet<PathBuf>,
    ) -> Result<(), TreeWatchError> {
        for entry in self.walks.iter().flat_map(WalkBuilder::build) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error)
                    if error.depth().is_some_and(|depth| depth > 0) && error.io_error().is_some_and(is_unavailable) =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let root = entry.depth() == 0;
            if !root && !entry.file_type().is_some_and(|kind| kind.is_dir()) {
                if entry.path().parent().is_some_and(|parent| !self.watched(pending, parent)) {
                    let path = entry.into_path();
                    if identify(&mut self.inodes, &path) && report_created {
                        pending.record(path, Change::Created);
                    }
                }
                continue;
            }
            let path = entry.into_path();
            if next.contains(&path) {
                continue;
            }
            if self.watched(pending, &path) {
                next.insert(path);
                continue;
            }
            identify(&mut self.inodes, &path);
            if let Some(mode) = watch_mode(root)
                && let Err(source) = self.watcher.watch(&path, mode)
            {
                let unavailable = match &source.kind {
                    ErrorKind::PathNotFound => true,
                    ErrorKind::Io(error) => is_unavailable(error),
                    _ => false,
                };
                if root || !unavailable {
                    return Err(TreeWatchError::Watch { path, source });
                }
                continue;
            }
            next.insert(path);
        }
        Ok(())
    }

    fn watched(&self, pending: &Pending, directory: &Path) -> bool {
        self.directories.borrow().contains(directory)
            && !pending.rescan
            && !directory.ancestors().any(|ancestor| pending.changes.contains_key(ancestor))
    }
}

fn watch_mode(root: bool) -> Option<RecursiveMode> {
    match RecommendedWatcher::kind() {
        WatcherKind::Fsevent => root.then_some(RecursiveMode::Recursive),
        _ => Some(RecursiveMode::NonRecursive),
    }
}

fn retain_watched(mut event: Event, directories: &BTreeSet<PathBuf>) -> Option<Event> {
    if event.need_rescan() || event.paths.is_empty() {
        return Some(event);
    }
    let covered: Vec<bool> = event.paths.iter().map(|path| covers(directories, path)).collect();
    if covered.iter().all(|&covered| covered) {
        return Some(event);
    }
    if event.kind == EventKind::Modify(ModifyKind::Name(RenameMode::Both))
        && let [from, _] = covered[..]
    {
        let mode = if from { RenameMode::From } else { RenameMode::To };
        event.kind = EventKind::Modify(ModifyKind::Name(mode));
    }
    let mut covered = covered.into_iter();
    event.paths.retain(|_| covered.next().unwrap_or(false));
    (!event.paths.is_empty()).then_some(event)
}

fn covers(directories: &BTreeSet<PathBuf>, path: &Path) -> bool {
    directories.contains(path) || path.parent().is_some_and(|parent| directories.contains(parent))
}

fn identify(inodes: &mut BTreeMap<PathBuf, u64>, path: &Path) -> bool {
    if !STALE_EVENTS {
        return true;
    }
    let Some(inode) = inode(path) else {
        inodes.remove(path);
        return true;
    };
    inodes.insert(path.to_path_buf(), inode) != Some(inode)
}

#[cfg(unix)]
fn inode(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path).ok().map(|metadata| metadata.ino())
}

#[cfg(not(unix))]
fn inode(_path: &Path) -> Option<u64> {
    None
}

fn is_unavailable(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::PermissionDenied)
}

#[derive(Default)]
struct Pending {
    changes: BTreeMap<PathBuf, Change>,
    rescan: bool,
    rewatch: bool,
}

impl Pending {
    fn push(&mut self, received: Result<Event, RecvError>, watches: &Watches) {
        let Ok(event) = received else { return self.overflow() };
        if event.need_rescan() || event.paths.is_empty() {
            return self.overflow();
        }
        self.rewatch |= needs_rewatch(&event);
        let stale = STALE_EVENTS
            && matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
            );
        for (index, path) in event.paths.into_iter().enumerate() {
            if stale {
                match inode(&path) {
                    None => self.record(path, Change::Removed),
                    Some(inode) if watches.inodes.get(&path) == Some(&inode) => {}
                    Some(_) => self.record(path, Change::Created),
                }
                continue;
            }
            let change = match event.kind {
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if index == 0 => Change::Removed,
                EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To | RenameMode::Both)) => {
                    Change::Created
                }
                EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => Change::Removed,
                EventKind::Modify(ModifyKind::Name(_)) if path.exists() => Change::Created,
                EventKind::Modify(ModifyKind::Name(_)) => Change::Removed,
                _ => Change::Modified,
            };
            self.record(path, change);
        }
    }

    fn record(&mut self, path: PathBuf, change: Change) {
        if self.rescan {
            return;
        }
        self.changes.entry(path).and_modify(|previous| *previous = merge(*previous, change)).or_insert(change);
        if self.changes.len() > MAX_PATHS {
            self.overflow();
        }
    }

    fn overflow(&mut self) {
        self.rescan = true;
        self.changes.clear();
    }

    fn into_batch(self) -> Batch {
        if self.rescan { Batch::Rescan } else { Batch::Changes(self.changes) }
    }
}

fn merge(previous: Change, next: Change) -> Change {
    match (previous, next) {
        (Change::Created, Change::Modified) => Change::Created,
        (Change::Removed, Change::Created) => Change::Modified,
        (_, next) => next,
    }
}

fn needs_rewatch(event: &Event) -> bool {
    let changes_ignore_rules = event
        .paths
        .iter()
        .any(|path| path.file_name().is_some_and(|name| name == ".gitignore" || name == "exclude" || name == "config"));
    changes_ignore_rules
        || match event.kind {
            EventKind::Modify(ModifyKind::Name(mode)) => {
                mode != RenameMode::From && event.paths.last().is_none_or(|path| !path.is_file())
            }
            EventKind::Create(CreateKind::File) | EventKind::Modify(_) => false,
            _ => true,
        }
}
