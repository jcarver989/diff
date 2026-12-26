use framer::{KeyPath, Preset, Project, TomlKeys};

const ROUGE_CRATES: [(&str, &str); 2] = [("rouge-syntax", "0.9.11"), ("rouge-markdown", "0.12.0")];

pub const CRATES: [(&str, &str); 9] = [
    ("clankerdiff-fingerprint", "crates/util/fingerprint"),
    ("clankerdiff-fswatch", "crates/util/fswatch"),
    ("clankerdiff-lspd", "crates/util/lspd"),
    ("clankerdiff-core", "crates/diff/core"),
    ("clankerdiff-git", "crates/diff/git"),
    ("clankerdiff-watch", "crates/diff/watch"),
    ("clankerdiff-engine", "crates/diff/engine"),
    ("clankerdiff-markdown", "crates/diff/markdown"),
    ("clankerdiff-symbols", "crates/diff/symbols"),
];

pub struct RougeApp {
    diff: String,
    crates: Vec<String>,
}

impl RougeApp {
    #[must_use]
    pub fn new(diff: &str) -> Self {
        Self { diff: diff.into(), crates: Vec::new() }
    }

    #[must_use]
    pub fn crates<T: Into<String>>(mut self, names: impl IntoIterator<Item = T>) -> Self {
        self.crates.extend(names.into_iter().map(Into::into));
        self
    }

    fn crate_path(&self, name: &str) -> String {
        let (_, relative) = CRATES
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .unwrap_or_else(|| panic!("`{name}` is not a crate in the diff repository"));
        if self.diff == "." { (*relative).to_owned() } else { format!("{}/{relative}", self.diff) }
    }
}

impl Preset for RougeApp {
    fn apply(self, project: &mut Project) {
        let mut keys = TomlKeys::new("Cargo.toml");
        for (name, version) in ROUGE_CRATES {
            keys = keys.set(KeyPath::new(["workspace", "dependencies", name]), version);
        }
        for name in &self.crates {
            keys = keys.set(KeyPath::new(["workspace", "dependencies", name, "path"]), self.crate_path(name));
        }
        project.add(keys);
    }
}
