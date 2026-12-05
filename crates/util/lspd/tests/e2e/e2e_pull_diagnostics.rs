use crate::common::{
    TestResult, TestWorkspace, fake, fake_request, file_uri, hover_text, serve, wait_for_workspace_diagnostics,
    workspace_error_count,
};
use clankerdiff_fswatch::{Batch, TreeWatcher};
use clankerdiff_lspd::testing::TestDaemonBuilder;
use clankerdiff_lspd::{LanguageId, LspClient};
use lsp_types::{FileChangeType, Uri};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn diagnostics_are_pulled_and_cancelled_pulls_are_retried() -> TestResult {
    let project = TestWorkspace::new()
        .file("index.ts", "const error = 1;\n")
        .file("retry.ts", "// cancel-first-pull\nconst error = 1;\n");
    let (_daemon, client) = serve(pull_diagnostics(&project)).await?;

    let diagnostics = client.get_diagnostics(Some(file_uri(&project.path("index.ts")))).await?;
    let messages: Vec<_> = diagnostics.iter().flat_map(|params| &params.diagnostics).map(|d| &d.message).collect();
    assert_eq!(messages, ["error token"]);

    let workspace = client.get_diagnostics(None).await?;
    assert_eq!(workspace_error_count(&workspace), 2, "{workspace:?}");
    Ok(())
}

#[tokio::test]
async fn server_refresh_request_re_pulls_dependent_files() -> TestResult {
    let project = dependent_files();
    let (_daemon, client) = serve(pull_diagnostics(&project)).await?;

    let initial = client.get_diagnostics(None).await?;
    assert_eq!((initial.len(), workspace_error_count(&initial)), (2, 0));

    project.write("b.ts", "export const error = 1;\n");

    let refreshed =
        wait_for_workspace_diagnostics(&client, |diagnostics| workspace_error_count(diagnostics) == 2).await?;
    let a_uri = file_uri(&project.path("a.ts"));
    let a_diagnostics = refreshed.iter().find(|params| params.uri == a_uri).ok_or("a.ts diagnostics")?;
    assert_eq!(a_diagnostics.diagnostics[0].message, "dependency error");
    Ok(())
}

#[tokio::test]
async fn file_changes_still_reach_a_server_that_re_registers_its_watchers() -> TestResult {
    let project = dependent_files();
    let (_daemon, client) = serve(pull_diagnostics(&project)).await?;
    assert_eq!(workspace_error_count(&client.get_diagnostics(None).await?), 0);

    fake_request(&client, "fake/reregisterWatchers").await?;
    project.write("b.ts", "export const error = 1;\n");

    wait_for_workspace_diagnostics(&client, |diagnostics| workspace_error_count(diagnostics) == 2).await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_requests_a_refresh_on_every_pull_is_only_pulled_when_diagnostics_are_requested() -> TestResult {
    let project = dependent_files();
    let builder = fake(project.root(), LanguageId::TypeScript, &["--pull-diagnostics", "--refresh-on-pull"]);
    let (_daemon, client) = serve(builder).await?;

    client.get_diagnostics(None).await?;

    let hover = hover_text(client.hover(file_uri(&project.path("a.ts")), 0, 0).await?)?;
    assert!(hover.contains("pull_count=2;"), "{hover}");
    Ok(())
}

#[tokio::test]
async fn changes_inside_ignored_directories_are_never_pulled() -> TestResult {
    let project = dependent_files();
    let (_daemon, client) = serve(pull_diagnostics(&project)).await?;
    assert_eq!(workspace_error_count(&client.get_diagnostics(None).await?), 0);

    project.write("node_modules/dep/index.ts", "export const error = 1;\n");
    project.write("b.ts", "export const error = 1;\n");

    let b_uri = file_uri(&project.path("b.ts"));
    let refreshed = wait_for_workspace_diagnostics(&client, |diagnostics| {
        diagnostics.iter().any(|params| params.uri == b_uri && !params.diagnostics.is_empty())
    })
    .await?;
    let pulled: Vec<_> = refreshed.iter().map(|params| params.uri.as_str()).collect();
    assert!(pulled.iter().all(|uri| !uri.contains("node_modules")), "{pulled:?}");
    Ok(())
}

#[tokio::test]
async fn a_large_directory_moved_into_the_workspace_is_forwarded_file_by_file_and_its_sources_pulled() -> TestResult {
    let project = TestWorkspace::new().file("index.ts", "export const ok = 1;");
    let incoming = TestWorkspace::new().file("generated/new.ts", "export const error = 1;");
    for i in 0..1100 {
        incoming.write(format!("generated/{i}.txt"), "");
    }
    let (_daemon, client) = serve(pull_diagnostics(&project)).await?;
    assert_eq!(workspace_error_count(&client.get_diagnostics(None).await?), 0);

    fs::rename(incoming.path("generated"), project.path("generated"))?;
    let uri = file_uri(&project.path("generated/new.ts"));
    let watched = file_uri(&project.path("generated/42.txt"));
    wait_for_watch_change(&client, &watched, FileChangeType::CREATED).await?;
    wait_for_workspace_diagnostics(&client, |reports| {
        reports.iter().any(|report| report.uri == uri && !report.diagnostics.is_empty())
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn explicit_watches_inside_build_are_forwarded_without_pulling_build_sources() -> TestResult {
    let project =
        TestWorkspace::new().file("index.ts", "// depends: build/generated.ts").file("build/generated.ts", "ok");
    let builder =
        fake(project.root(), LanguageId::TypeScript, &["--pull-diagnostics", "--watch", "build/generated.ts"]);
    let (_daemon, client) = serve(builder).await?;
    assert_eq!(workspace_error_count(&client.get_diagnostics(None).await?), 0);

    let generated = file_uri(&project.write("build/generated.ts", "error"));
    wait_for_watch_change(&client, &generated, FileChangeType::CHANGED).await?;
    let reports = wait_for_workspace_diagnostics(&client, |reports| workspace_error_count(reports) == 1).await?;
    assert!(reports.iter().all(|report| report.uri != generated));
    Ok(())
}

#[tokio::test]
async fn a_registration_can_watch_a_file_under_a_project_gitignore_rule() -> TestResult {
    let project = TestWorkspace::new()
        .file(".git/HEAD", "ref: refs/heads/main")
        .file(".gitignore", "generated/\n")
        .file("generated/schema.json", "{}");
    let builder =
        fake(project.root(), LanguageId::TypeScript, &["--pull-diagnostics", "--watch", "generated/schema.json"]);
    let (_daemon, client) = serve(builder).await?;
    fake_request(&client, "fake/waitForWatchRegistration").await?;

    let uri = file_uri(&project.write("generated/schema.json", "{\"changed\":true}"));
    wait_for_watch_change(&client, &uri, FileChangeType::CHANGED).await?;
    Ok(())
}

#[tokio::test]
async fn a_pending_change_survives_adding_an_explicit_watch() -> TestResult {
    let project = TestWorkspace::new().file("schema.json", "{}").file("build/generated.ts", "");
    let (_daemon, client) = serve(pull_diagnostics(&project)).await?;
    fake_request(&client, "fake/waitForWatchRegistration").await?;

    let uri = file_uri(&project.write("schema.json", "changed"));
    client.call("fake/reregisterWatchers", &json!({"alsoWatch": "build/generated.ts"}), || ()).await?;
    wait_for_watch_change(&client, &uri, FileChangeType::CHANGED).await?;
    Ok(())
}

#[tokio::test]
async fn losing_registered_events_reloads_server_configuration_from_disk() -> TestResult {
    let project = TestWorkspace::new().file("tsconfig.json", "before");
    let (sessions, mut watchers) = mpsc::unbounded_channel();
    let builder = fake(project.root(), LanguageId::TypeScript, &["--pull-diagnostics", "--watch", "tsconfig.json"])
        .file_watcher(move || {
            let (events, batches) = mpsc::channel(1);
            let _ = sessions.send(events);
            async move { Ok(TreeWatcher::from(batches)) }
        });
    let (_daemon, client) = serve(builder).await?;
    fake_request(&client, "fake/waitForWatchRegistration").await?;
    assert_eq!(client.call("fake/startupConfig", &json!({}), String::new).await?, "before");
    let events = watchers.recv().await.ok_or("missing watcher")?;

    project.write("tsconfig.json", "after");
    events.send(Batch::Rescan).await?;
    timeout(Duration::from_secs(10), events.closed()).await?;
    assert_eq!(client.call("fake/startupConfig", &json!({}), String::new).await?, "after");
    Ok(())
}

async fn wait_for_watch_change(client: &LspClient, uri: &Uri, expected: FileChangeType) -> TestResult {
    timeout(Duration::from_secs(10), async {
        loop {
            let changes: HashMap<String, Vec<FileChangeType>> =
                client.call("fake/watchedChanges", &json!({}), HashMap::new).await?;
            if changes.get(uri.as_str()).is_some_and(|kinds| kinds.contains(&expected)) {
                return Ok(());
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?
}

fn dependent_files() -> TestWorkspace {
    TestWorkspace::new().file("a.ts", "// depends: b.ts\n").file("b.ts", "export const ok = 1;\n")
}

fn pull_diagnostics(project: &TestWorkspace) -> TestDaemonBuilder {
    fake(project.root(), LanguageId::TypeScript, &["--pull-diagnostics"])
}
