//! What the core needs from Git sync. Git sync reads repositories and never writes to the store;
//! the core decides what a finding means.
use kermanich_file::{FileError, Loaded};
use kermanich_proto::BoxFuture;

/// What the core knows about a target folder. Git sync gets it with every question and needs no
/// memory of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub repository: String,
    pub folder: String,
    /// Last applied commit. A newer one must follow it.
    pub commit: String,
    /// A person accepted this commit although it does not follow the last one.
    pub accept: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Look {
    pub repository: String,
    pub folder: String,
    /// The commit that was looked at, or empty when there is none.
    pub seen: String,
    pub found: Found,
}
#[derive(Clone, Debug)]
pub enum Found {
    /// The commit is the applied one, or follows it without touching an input of this target.
    Unchanged,
    Loaded(Box<Loaded>),
    /// Files that cannot be used. The target holds its last state.
    Broken(Vec<FileError>),
    /// The repository was read without any error, and the folder is not in it.
    /// Only for folders that were applied before.
    Removed,
    /// The commit does not follow the applied one.
    HistoryChanged,
    /// Could not find out. Nothing changes.
    Unreachable(String),
}

pub trait Sources: Send + Sync {
    /// Fetches, then reports every trusted target folder and every folder in `applied`.
    fn look<'a>(&'a self, applied: &'a [Applied]) -> BoxFuture<'a, Vec<Look>>;
}
