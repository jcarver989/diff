use crate::common::{
    REJECTS_LSP_FLAG, TestResult, TestWorkspace, fake, fake_server_executable, file_uri, hover_text, serve,
    workspace_error_count,
};
use clankerdiff_lspd::testing::{TestDaemon, TestGate, TestPoint};
use clankerdiff_lspd::{ClientError, LanguageId, LspClient, WorkspaceKey};
use futures::future::join_all;
use std::fs;
use std::future::pending;
use std::path::Path;
use std::pin::pin;
use std::time::Duration;
use tokio::time::{pause, resume, timeout};

#[tokio::test]
async fn servers_that_exit_or_reject_initialize_fail_connect_with_installation_help() -> TestResult {
    for args in [["--crash-on", "initialize"], ["--fail-on", "initialize"]] {
        let project = TestWorkspace::new();
        let daemon = fake(project.root(), LanguageId::TypeScript, &args).spawn()?;
        let error = daemon.client().await.err().ok_or("connect should fail")?;
        daemon.shutdown()?;
        let ClientError::InitializationFailed(message) = error else {
            return Err(format!("expected an initialization failure, got {error}").into());
        };
        assert!(message.contains("failed to complete initialization"), "{args:?}: {message}");
        assert!(message.contains("typescript@^7"), "{args:?}: {message}");
    }
    Ok(())
}

#[tokio::test]
async fn typescript_falls_back_past_every_tsc_that_cannot_serve_lsp() -> TestResult {
    let wedged = "#!/bin/sh\nexec sleep 60\n".to_owned();
    for (global_tsc, pulls) in [(fake_server_executable(), true), (REJECTS_LSP_FLAG.to_owned(), false), (wedged, false)]
    {
        let project = TestWorkspace::new()
            .file("index.ts", "const error = 1;\n")
            .executable("node_modules/.bin/tsc", REJECTS_LSP_FLAG);
        let global = TestWorkspace::new()
            .executable("tsc", global_tsc)
            .executable("typescript-language-server", fake_server_executable());
        let builder = TestDaemon::builder(project.root(), LanguageId::TypeScript)
            .search_path(&[global.root()])
            .request_timeout(Duration::from_secs(3))
            .diagnostics_settle(Duration::ZERO);
        let (_daemon, client) = serve(builder).await?;
        let uri = file_uri(&project.path("index.ts"));

        assert_eq!(workspace_error_count(&client.get_diagnostics(Some(uri.clone())).await?), 1);
        let hover = hover_text(client.hover(uri, 0, 0).await?)?;
        assert_eq!(!hover.contains("pull_count=0;"), pulls, "{hover}");
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_start_fails_calls_fast_without_restarting_the_server() -> TestResult {
    let project = TestWorkspace::new();
    let starts = project.path("starts");
    let project =
        project.executable("node_modules/.bin/tsc", format!("#!/bin/sh\necho >> '{}'\nexit 1\n", starts.display()));
    let empty = TestWorkspace::new();
    let _daemon = TestDaemon::builder(project.root(), LanguageId::TypeScript).search_path(&[empty.root()]).spawn()?;
    let client = LspClient::new(WorkspaceKey::resolve(project.root(), LanguageId::TypeScript));

    let uri = file_uri(&project.path("index.ts"));
    let refreshes = join_all((0..5).map(|_| client.queue_diagnostic_refresh(uri.clone())));

    for refresh in timeout(Duration::from_secs(10), refreshes).await? {
        let message = refresh.err().ok_or("refresh should fail")?.to_string();
        assert!(message.contains("failed to complete initialization"), "{message}");
        assert!(message.contains("`typescript-language-server` was not found"), "{message}");
        assert!(message.contains("typescript@^7"), "{message}");
    }
    assert_eq!(fs::read_to_string(starts)?.lines().count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_silent_daemon_times_out_and_the_same_client_can_connect_again() -> TestResult {
    let project = TestWorkspace::new();
    let received = TestGate::default();
    let _daemon = fake(project.root(), LanguageId::Go, &[]).gate(TestPoint::DaemonInitialize, &received).spawn()?;
    let client = LspClient::new(WorkspaceKey::resolve(project.root(), LanguageId::Go));
    let mut connect = pin!(client.connect());
    timeout(Duration::from_secs(10), received.reached_before(connect.as_mut())).await?;

    pause();
    let result = timeout(Duration::from_hours(24), connect).await?;
    resume();
    assert!(
        matches!(result, Err(ClientError::InitializationFailed(ref message)) if message.contains("daemon did not reply")),
        "{result:?}"
    );
    assert!(!client.is_connected());

    received.release();
    timeout(Duration::from_secs(10), client.connect()).await??;
    assert!(client.is_connected());
    Ok(())
}

#[tokio::test]
async fn a_server_that_never_finishes_initializing_is_not_restarted_by_the_next_client() -> TestResult {
    let project = TestWorkspace::new();
    let daemon = fake(project.root(), LanguageId::TypeScript, &["--wedge-on", "initialize"])
        .request_timeout(Duration::from_secs(1))
        .spawn()?;

    let timed_out = daemon.client().await.err().ok_or("connect should time out")?.to_string();
    assert!(timed_out.contains("did not answer `initialize`"), "{timed_out}");

    let retried = timeout(Duration::from_millis(500), daemon.client()).await?;
    let retried = retried.err().ok_or("connect should fail without restarting")?.to_string();
    assert!(retried.contains("it did not respond within 1s"), "{retried}");
    Ok(())
}

#[tokio::test]
async fn answers_a_server_request_before_initialize_completes() -> TestResult {
    let project = TestWorkspace::new();
    let builder = fake(project.root(), LanguageId::Go, &["--ask-during-initialize"]);
    let (_daemon, _client) = serve(builder.request_timeout(Duration::from_secs(3))).await?;
    Ok(())
}

#[tokio::test]
async fn a_pending_watch_install_does_not_delay_the_handshake_or_hover() -> TestResult {
    let project = TestWorkspace::new().file("index.ts", "const ok = 1;");
    let builder = fake(project.root(), LanguageId::TypeScript, &["--pull-diagnostics"]).file_watcher(pending);
    let (_daemon, client) = timeout(Duration::from_secs(5), serve(builder)).await??;
    let hover = timeout(Duration::from_secs(5), client.hover(file_uri(&project.path("index.ts")), 0, 0)).await??;
    assert!(hover_text(hover)?.contains("const ok = 1;"));
    Ok(())
}

#[tokio::test]
async fn a_rejected_handshake_is_reported_without_waiting_for_the_watcher() -> TestResult {
    let project = TestWorkspace::new();
    let daemon = fake(project.root(), LanguageId::Go, &["--fail-on", "initialize"]).file_watcher(pending).spawn()?;
    let result = timeout(Duration::from_secs(5), daemon.client()).await?;
    let error = result.err().ok_or("initialization should fail")?;
    assert!(error.to_string().contains("server rejected `initialize`"), "{error}");
    Ok(())
}

#[tokio::test]
async fn skips_non_executables_and_resolves_relative_search_paths_from_the_workspace() -> TestResult {
    let project =
        TestWorkspace::new().file("shadow/gopls", "not executable").executable("bin/gopls", fake_server_executable());
    let builder =
        TestDaemon::builder(project.root(), LanguageId::Go).search_path(&[Path::new("shadow"), Path::new("bin")]);
    let (_daemon, _client) = serve(builder).await?;
    Ok(())
}
