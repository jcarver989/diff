use crate::{CommitTitle, LineStat, ReviewTarget};

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;
const MONTH: u64 = 30 * DAY;
const YEAR: u64 = 365 * DAY;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitPage {
    pub number: usize,
    pub target: ReviewTarget,
    pub short_id: Option<String>,
    pub subject: String,
    pub title: CommitTitle,
    pub body: String,
    pub stat: Option<LineStat>,
    pub age: Option<String>,
    pub comments: usize,
    pub current: bool,
}

impl CommitPage {
    #[must_use]
    pub const fn is_working_tree(&self) -> bool {
        matches!(self.target, ReviewTarget::WorkingTree(_))
    }

    #[must_use]
    pub fn id_label(&self) -> &str {
        self.short_id.as_deref().unwrap_or(if self.is_working_tree() { "working tree" } else { "branch" })
    }
}

#[must_use]
pub fn format_age(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..MINUTE => return "now".to_owned(),
        MINUTE..HOUR => (seconds / MINUTE, "m"),
        HOUR..DAY => (seconds / HOUR, "h"),
        DAY..WEEK => (seconds / DAY, "d"),
        WEEK..MONTH => (seconds / WEEK, "w"),
        MONTH..YEAR => (seconds / MONTH, "mo"),
        _ => (seconds / YEAR, "y"),
    };
    format!("{count}{unit}")
}
