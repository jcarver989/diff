use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum LanguageId {
    Rust,
    TypeScript,
    TypeScriptReact,
    JavaScript,
    JavaScriptReact,
    Python,
    Go,
    Cpp,
    C,
}

impl LanguageId {
    pub const ALL: &[Self] = &[
        Self::Rust,
        Self::TypeScript,
        Self::TypeScriptReact,
        Self::JavaScript,
        Self::JavaScriptReact,
        Self::Python,
        Self::Go,
        Self::Cpp,
        Self::C,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::TypeScriptReact => "typescriptreact",
            Self::JavaScript => "javascript",
            Self::JavaScriptReact => "javascriptreact",
            Self::Python => "python",
            Self::Go => "go",
            Self::Cpp => "cpp",
            Self::C => "c",
        }
    }

    #[must_use]
    pub(crate) const fn server(self) -> &'static ServerSpec {
        match self {
            Self::Rust => &RUST_ANALYZER,
            Self::TypeScript | Self::TypeScriptReact | Self::JavaScript | Self::JavaScriptReact => &TYPESCRIPT,
            Self::Python => &PYRIGHT,
            Self::Go => &GOPLS,
            Self::Cpp | Self::C => &CLANGD,
        }
    }

    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        Self::ALL.iter().copied().find(|language| language.extensions().contains(&extension))
    }

    const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &["rs"],
            Self::TypeScript => &["ts"],
            Self::TypeScriptReact => &["tsx"],
            Self::JavaScript => &["js", "mjs"],
            Self::JavaScriptReact => &["jsx"],
            Self::Python => &["py", "pyi", "pyw"],
            Self::Go => &["go"],
            Self::Cpp => &["cpp", "cxx", "cc", "hpp", "hxx", "hh"],
            Self::C => &["c", "h"],
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct ServerSpec {
    pub(crate) name: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) installation_instructions: Option<&'static str>,
    pub(crate) candidates: &'static [Candidate],
    pub(crate) project: ProjectMarkers,
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct Candidate {
    pub(crate) program: &'static str,
    pub(crate) args: &'static [&'static str],
    pub(crate) diagnostics_mode: DiagnosticsMode,
    pub(crate) reports_server_status: bool,
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct ProjectMarkers {
    pub(crate) workspace: Option<(&'static str, &'static str)>,
    pub(crate) projects: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DiagnosticsMode {
    Push,
    Pull,
}

#[cfg(feature = "daemon")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerCommand {
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
}

#[cfg(feature = "daemon")]
impl ServerSpec {
    pub(crate) fn serves(&self, path: &Path) -> bool {
        LanguageId::from_path(path).is_some_and(|language| language.server() == self)
    }

    pub(crate) fn unavailable(&self, error: &impl ToString) -> String {
        let error = error.to_string();
        match self.installation_instructions {
            Some(instructions) => format!("{} could not start: {error}. {instructions}", self.display_name),
            None => format!("{} could not start: {error}", self.display_name),
        }
    }
}

#[must_use]
pub fn detect_project_languages(root: &Path) -> Vec<LanguageId> {
    let mut detected: Vec<LanguageId> = Vec::new();
    for &language in LanguageId::ALL {
        let project = &language.server().project;
        let mut markers =
            project.workspace.map(|(manifest, _)| manifest).into_iter().chain(project.projects.iter().copied());
        if !detected.iter().any(|other| other.server() == language.server())
            && markers.any(|marker| root.join(marker).is_file())
        {
            detected.push(language);
        }
    }
    detected
}

const PUSH: Candidate =
    Candidate { program: "", args: &[], diagnostics_mode: DiagnosticsMode::Push, reports_server_status: false };

const RUST_ANALYZER: ServerSpec = ServerSpec {
    name: "rust",
    display_name: "rust-analyzer",
    installation_instructions: None,
    candidates: &[Candidate { program: "rust-analyzer", reports_server_status: true, ..PUSH }],
    project: ProjectMarkers { workspace: Some(("Cargo.toml", "[workspace]")), projects: &["Cargo.toml"] },
};

const TYPESCRIPT: ServerSpec = ServerSpec {
    name: "typescript",
    display_name: "TypeScript language server",
    installation_instructions: Some(
        "It requires TypeScript 7 or newer, or typescript-language-server. Install TypeScript 7 in this workspace \
         with `npm install --save-dev typescript@^7` or globally with `npm install --global typescript@^7`, \
         or run `npm install --global typescript-language-server typescript`, then retry.",
    ),
    candidates: &[
        Candidate { program: "tsc", args: &["--lsp", "--stdio"], diagnostics_mode: DiagnosticsMode::Pull, ..PUSH },
        Candidate { program: "typescript-language-server", args: &["--stdio"], ..PUSH },
    ],
    project: ProjectMarkers {
        workspace: Some(("package.json", "\"workspaces\"")),
        projects: &["package.json", "tsconfig.json"],
    },
};

const PYRIGHT: ServerSpec = ServerSpec {
    name: "python",
    display_name: "Pyright language server",
    installation_instructions: None,
    candidates: &[Candidate { program: "pyright-langserver", args: &["--stdio"], ..PUSH }],
    project: ProjectMarkers {
        workspace: None,
        projects: &["pyproject.toml", "setup.cfg", "setup.py", "requirements.txt"],
    },
};

const GOPLS: ServerSpec = ServerSpec {
    name: "go",
    display_name: "gopls language server",
    installation_instructions: None,
    candidates: &[Candidate { program: "gopls", ..PUSH }],
    project: ProjectMarkers { workspace: Some(("go.work", "")), projects: &["go.mod"] },
};

const CLANGD: ServerSpec = ServerSpec {
    name: "c",
    display_name: "clangd language server",
    installation_instructions: None,
    candidates: &[Candidate { program: "clangd", ..PUSH }],
    project: ProjectMarkers { workspace: Some(("CMakeLists.txt", "")), projects: &[] },
};
