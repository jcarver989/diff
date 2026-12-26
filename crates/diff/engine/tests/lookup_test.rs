use clankerdiff_core::{
    DefinitionRequest, DefinitionTarget, DiffScope, DiffSide, Fingerprint, LookupAnswer, LookupFailure, LookupRequest,
    LookupStatus, LookupUnavailable, RepoPath, Resolution, SourceDocument, SourceLocation, SourcePath,
    testing::{external, location, repo, target},
};
use clankerdiff_engine::{EngineOptions, RepositoryEngine};
use clankerdiff_git::testing::{RepoFixture, RepoFixtureBuilder};
use clankerdiff_lspd::{
    LanguageId,
    testing::{TestDaemon, TestWorkspace},
};
use std::{error::Error, sync::Arc, time::Duration};
const WAIT: Duration = Duration::from_secs(10);
use tokio::time::{sleep, timeout};

const COMMITTED: &str = "pub fn build() -> u32 {\n    1\n}\n";
const CHANGED: &str = "pub fn build() -> u32 {\n    helper() + total()\n}\n\nfn total() -> u32 {\n    2\n}\n";
const UTIL: &str = "pub fn helper() -> u32 {\n    1\n}\n";
const EXTERNAL: &str = "// the standard library\npub struct u32;\n";

#[tokio::test]
async fn names_resolve_inside_the_diff_inside_the_repo_and_outside_it() -> Result<(), Box<dyn Error>> {
    let mut lookup = LookupFixture::start().await?;

    let Resolution { targets, hover, status, current_version } =
        lookup.definition(location("src/lib.rs", 2)?, 15).await?;
    assert_eq!(targets.iter().map(|target| target.location.clone()).collect::<Vec<_>>(), [target("src/lib.rs", 5)?]);
    assert!(hover.is_some_and(|hover| hover.contains("line=1; character=15")));
    assert_eq!((status, current_version), (LookupStatus::Complete, false));

    let Resolution { targets, .. } = lookup.definition(location("src/lib.rs", 2)?, 4).await?;
    assert_eq!(targets[0].location, target("src/util.rs", 1)?);
    assert_eq!(targets[0].preview.as_deref(), Some("pub fn helper() -> u32 {"));

    let Resolution { targets, .. } = lookup.definition(location("src/lib.rs", 1)?, 18).await?;
    let external = targets.first().ok_or("u32 should resolve")?.location.clone();
    let SourcePath::External { display, .. } = &external.path else {
        return Err("u32 should resolve outside the repository".into());
    };
    assert!(display.ends_with("sync.rs"), "{display}");
    assert_eq!(external.line_number, 2);
    assert_eq!(lookup.source(external.path).await?.text(), EXTERNAL);
    Ok(())
}

#[tokio::test]
async fn sources_outside_the_allowlist_are_refused() -> Result<(), Box<dyn Error>> {
    let mut lookup = LookupFixture::start().await?;

    assert_eq!(lookup.source(repo("src/util.rs")?).await?.text(), UTIL);
    let unknown = external(99, "std · alloc/src/sync.rs");
    let error = lookup.source(unknown).await.err().ok_or("unknown ids are refused")?;
    assert!(error.to_string().contains("unknown external source 99"), "{error}");
    Ok(())
}

#[tokio::test]
async fn lookups_no_language_server_can_answer_say_why() -> Result<(), Box<dyn Error>> {
    let mut lookup = LookupFixture::start().await?;

    let content = lookup.content("src/lib.rs")?;
    let old = DefinitionRequest {
        at: SourceLocation { side: DiffSide::Old, ..location("src/lib.rs", 1)? },
        column: 7,
        content,
    };
    let unavailable = |reason| Resolution::unavailable(reason);
    assert_eq!(lookup.answer(old).await?, unavailable(LookupUnavailable::NotInCurrentVersion));
    let text = lookup.definition(location("notes.txt", 1)?, 0).await?;
    assert_eq!(text, unavailable(LookupUnavailable::NoLanguageServer));
    Ok(())
}

#[tokio::test]
async fn a_reviewed_line_that_is_unchanged_on_disk_is_looked_up_in_the_current_version() -> Result<(), Box<dyn Error>> {
    let mut lookup = LookupFixture::start().await?;
    lookup.stage_then_write(&format!("// edited after staging\n{CHANGED}")).await?;

    let Resolution { targets, status, current_version, .. } = lookup.definition(location("src/lib.rs", 2)?, 4).await?;
    assert_eq!(targets.iter().map(|target| target.location.clone()).collect::<Vec<_>>(), [target("src/util.rs", 1)?]);
    assert_eq!((status, current_version), (LookupStatus::Complete, true));
    Ok(())
}

#[tokio::test]
async fn a_reviewed_line_that_changed_on_disk_is_not_sent_to_the_language_server() -> Result<(), Box<dyn Error>> {
    let mut lookup = LookupFixture::start().await?;
    lookup.stage_then_write(&CHANGED.replace("helper() + total()", "helper() * total()")).await?;

    let resolution = lookup.definition(location("src/lib.rs", 2)?, 4).await?;
    assert_eq!(resolution, Resolution::unavailable(LookupUnavailable::ChangedSinceReview));
    Ok(())
}

#[tokio::test]
async fn a_language_server_that_never_initializes_reports_a_timeout() -> Result<(), Box<dyn Error>> {
    let options = EngineOptions { lookup_timeout: Duration::from_millis(500), ..EngineOptions::default() };
    let mut lookup = LookupFixture::start_with(&["--wedge-on", "initialize"], options).await?;

    let resolution = lookup.definition(location("src/lib.rs", 2)?, 4).await?;
    assert_eq!(resolution, Resolution::failed(LookupFailure::TimedOut));
    Ok(())
}

#[tokio::test]
async fn a_hover_that_never_answers_keeps_the_definitions_without_waiting_out_the_timeout() -> Result<(), Box<dyn Error>>
{
    let mut lookup = LookupFixture::start_with(&["--wedge-on", "textDocument/hover"], EngineOptions::default()).await?;

    let Resolution { targets, hover, status, .. } = lookup.definition(location("src/lib.rs", 2)?, 4).await?;
    assert_eq!(targets.iter().map(|target| target.location.clone()).collect::<Vec<_>>(), [target("src/util.rs", 1)?]);
    assert_eq!((hover, status), (None, LookupStatus::Complete));
    Ok(())
}

#[tokio::test]
async fn a_definition_that_never_answers_still_returns_the_hover() -> Result<(), Box<dyn Error>> {
    let options = EngineOptions { lookup_timeout: Duration::from_secs(3), ..EngineOptions::default() };
    let mut lookup = LookupFixture::start_with(&["--wedge-on", "textDocument/definition"], options).await?;

    let Resolution { targets, hover, status, .. } = lookup.definition(location("src/lib.rs", 2)?, 4).await?;
    assert_eq!(targets, NO_TARGETS);
    assert!(hover.is_some_and(|hover| hover.contains("line=1; character=4")));
    assert_eq!(status, LookupStatus::Failed(LookupFailure::TimedOut));
    Ok(())
}

#[tokio::test]
#[ignore = "requires rust-analyzer on PATH"]
async fn rust_analyzer_resolves_std_names_into_the_sysroot() -> Result<(), Box<dyn Error>> {
    let repo = RepoFixtureBuilder::new()
        .file("Cargo.toml", "[package]\nname = \"smoke\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .file("src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n")
        .committed()
        .build();
    repo.write("src/lib.rs", "use std::sync::Arc;\n\npub fn shared() -> Arc<u32> {\n    Arc::new(1)\n}\n");
    let _daemon = TestDaemon::builder(repo.root(), LanguageId::Rust).spawn()?;
    let mut engine = RepositoryEngine::open(repo.root(), EngineOptions::default()).await?;
    let snapshot = engine.current().snapshot;
    let request = DefinitionRequest::at(&snapshot, location("src/lib.rs", 4)?, 4)?;
    for _ in 0..120 {
        if let LookupAnswer::Definition(resolution) = engine.lookup(request.clone().into()).await?
            && let Some(target) = resolution.targets.first()
        {
            let SourcePath::External { display, .. } = &target.location.path else {
                return Err(format!("Arc should resolve outside the repository: {target:?}").into());
            };
            assert!(display.starts_with("std · ") && display.ends_with("sync.rs"), "{display}");
            return Ok(());
        }
        sleep(Duration::from_millis(500)).await;
    }
    Err("rust-analyzer never resolved Arc".into())
}

const NO_TARGETS: [DefinitionTarget; 0] = [];

struct LookupFixture {
    engine: RepositoryEngine,
    repo: RepoFixture,
    _daemon: TestDaemon,
    _external: TestWorkspace,
}

impl LookupFixture {
    async fn start() -> Result<Self, Box<dyn Error>> {
        Self::start_with(&[], EngineOptions::default()).await
    }

    async fn start_with(server_args: &[&str], options: EngineOptions) -> Result<Self, Box<dyn Error>> {
        let repo = RepoFixtureBuilder::new()
            .file("Cargo.toml", "[package]\nname = \"lookups\"\nversion = \"0.1.0\"\n")
            .file("src/lib.rs", COMMITTED)
            .file("src/util.rs", UTIL)
            .committed()
            .build();
        repo.write("src/lib.rs", CHANGED);
        repo.write("notes.txt", "helper\n");
        let external = TestWorkspace::new().file("sync.rs", EXTERNAL);
        let daemon = daemon(&repo, &external, server_args)?;
        let engine = RepositoryEngine::open(repo.root(), options).await?;
        Ok(Self { engine, repo, _daemon: daemon, _external: external })
    }

    async fn stage_then_write(&mut self, worktree: &str) -> Result<(), Box<dyn Error>> {
        self.repo.git(&["add", "src/lib.rs"]);
        self.repo.write("src/lib.rs", worktree);
        self.engine.select(DiffScope::Staged.into()).await?;
        Ok(())
    }

    fn content(&mut self, path: &str) -> Result<Fingerprint, Box<dyn Error>> {
        let snapshot = self.engine.current().snapshot;
        Ok(snapshot.source(&RepoPath::new(path)?, DiffSide::New).ok_or("a new-side source")?.content_id())
    }

    async fn definition(&mut self, at: SourceLocation, column: usize) -> Result<Resolution, Box<dyn Error>> {
        let snapshot = self.engine.current().snapshot;
        let request = DefinitionRequest::at(&snapshot, at, column)?;
        self.answer(request).await
    }

    async fn answer(&mut self, request: DefinitionRequest) -> Result<Resolution, Box<dyn Error>> {
        match timeout(WAIT, self.engine.lookup(request.into())).await?? {
            LookupAnswer::Definition(resolution) => Ok(resolution),
            LookupAnswer::Source(_) => Err("a definition lookup answered with a source".into()),
        }
    }

    async fn source(&mut self, path: SourcePath) -> Result<Arc<SourceDocument>, Box<dyn Error>> {
        match timeout(WAIT, self.engine.lookup(LookupRequest::Source(path))).await?? {
            LookupAnswer::Source(source) => Ok(source),
            LookupAnswer::Definition(_) => Err("a source lookup answered with a definition".into()),
        }
    }
}

fn daemon(repo: &RepoFixture, external: &TestWorkspace, server_args: &[&str]) -> Result<TestDaemon, Box<dyn Error>> {
    let root = repo.root().canonicalize()?;
    Ok(TestDaemon::builder(repo.root(), LanguageId::Rust)
        .fake_server(server_args)
        .define("total", &root.join("src/lib.rs"), 5)
        .define("helper", &root.join("src/util.rs"), 1)
        .define("u32", &external.root().canonicalize()?.join("sync.rs"), 2)
        .spawn()?)
}
