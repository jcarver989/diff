use diff_framer::{CRATES, RougeApp};
use framer::github::{Dependabot, DependabotUpdate};
use framer::rust::{Level, Lints};
use framer::toml_edit::{ArrayOfTables, Item, Table};
use framer::{KeyPath, Project, TomlKeys};
use framer_presets::{Ci, CompilingJob, Release, ReleasePlz, Rust, RustMonorepo, Rustfmt, Tools, Workspace};
use std::process::ExitCode;

fn main() -> ExitCode {
    let monorepo = RustMonorepo::new()
        .rust(Rust::new("1.100").toolchain("1.100.0").targets(["wasm32-unknown-unknown"]))
        .workspace(workspace())
        .lints(lints())
        .rustfmt(rustfmt())
        .tools(Tools::new().mise_toml().tool("actionlint", "1.7.12"))
        .ci(ci())
        .dependabot(dependabot())
        .without_conventions()
        .release(release());
    let rouge = RougeApp::new(".").crates(
        CRATES
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| !matches!(*name, "clankerdiff-engine" | "clankerdiff-markdown" | "clankerdiff-symbols")),
    );

    let mut project = Project::new();
    project.apply(monorepo);
    project.apply(rouge);
    project.add(TomlKeys::new("release-plz.toml").set_item("package", Item::ArrayOfTables(released_packages())));
    configure_cargo(&mut project);
    project.synth()
}

fn configure_cargo(project: &mut Project) {
    project
        .toml("Cargo.toml")
        .set("workspace.lints.cargo.unused_dependencies", "deny")
        .set("workspace.lints.cargo.unused_workspace_dependencies", "deny");
    let mut dependencies =
        TomlKeys::new("Cargo.toml").set(KeyPath::new(["workspace", "dependencies", "schemars"]), "1.2.3");
    for name in [
        "clankerdiff-ui-core",
        "arborium-theme",
        "nucleo-matcher",
        "rouge-theme",
        "clankerdiff-engine",
        "clankerdiff-markdown",
        "async-channel",
        "http",
        "rand",
        "clankerdiff-symbols",
        "bitflags",
        "console_error_panic_hook",
        "criterion",
        "crossterm",
        "imbl",
        "log",
        "ratatui",
        "shlex",
        "unicode-segmentation",
        "unicode-width",
        "wasm-bindgen",
        "web-sys",
        "web-time",
        "open",
        "pulldown-cmark",
        "tree-sitter",
    ] {
        dependencies = dependencies.set_item(KeyPath::new(["workspace", "dependencies", name]), Item::None);
    }
    project.add(dependencies);
}

fn workspace() -> Workspace {
    Workspace::new().members(["crates/util/*", "crates/diff/*"]).repository("https://github.com/jcarver989/diff")
}

fn lints() -> Lints {
    Lints::clippy_pedantic()
        .allow_clippy(["missing_errors_doc", "missing_panics_doc"])
        .rust("unsafe_code", Level::Forbid)
}

fn released_packages() -> ArrayOfTables {
    CRATES.iter().map(|(name, path)| released_package(name, path)).collect()
}

fn released_package(name: &str, path: &str) -> Table {
    let mut package = Table::new();
    package["name"] = framer::toml_edit::value(name);
    package["release"] = framer::toml_edit::value(true);
    package["publish"] = framer::toml_edit::value(true);
    if path.starts_with("crates/diff/") {
        package["version_group"] = framer::toml_edit::value("diff");
    }
    package
}

fn rustfmt() -> Rustfmt {
    Rustfmt::new().set("max_width", 120).set("newline_style", "Unix").set("use_small_heuristics", "Max")
}

fn ci() -> Ci {
    Ci::new().compiling_job(features_job())
}

fn dependabot() -> Dependabot {
    let mut dependabot = Dependabot::new();
    for (ecosystem, directory) in
        [("cargo", "/"), ("cargo", "/.framer"), ("github-actions", "/"), ("rust-toolchain", "/")]
    {
        dependabot = dependabot.update(
            DependabotUpdate::new(ecosystem)
                .directory(directory)
                .interval("weekly")
                .cooldown_days(7)
                .commit_message_prefix("chore(deps):")
                .group(format!("{ecosystem}-minor-patch"), ["minor", "patch"]),
        );
    }
    dependabot
}

fn features_job() -> CompilingJob {
    CompilingJob::new("features", "Minimal features", "feature-check")
}

fn release() -> Release {
    let release_plz = ReleasePlz::new()
        .app_token_secrets("RELEASE_AUTOMATION_APP_ID", "RELEASE_AUTOMATION_APP_PRIVATE_KEY")
        .publish_to_crates_io()
        .set("dependencies_update", false)
        .set("release", false)
        .set("git_only", false)
        .set("publish", false)
        .set("semver_check", true);
    Release::new().release_plz(release_plz)
}
