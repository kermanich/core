//! What the core needs from Git sync. Git sync reads repositories and never writes to the store;
//! the core decides what a finding means.
use kermanich_file::{FileError, Loaded};
use kermanich_proto::{
    BoxFuture, Fault,
    client::{Commit, Source},
};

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
    /// The files are wanted even if nothing has changed since.
    pub again: bool,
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
    /// Files of a trusted target folder, for a person who wants to look at them or plan a change.
    fn source<'a>(&'a self, _: &'a Wanted) -> BoxFuture<'a, Result<Source, Fault>> {
        Box::pin(async { Err(Fault::new("NotHere", "there are no repositories")) })
    }
    /// What this branch would change once it is merged: only folders that differ from what is there
    /// now. An error with the code `Conflict` is a fact about the branch, any other means that nobody
    /// knows, also when the branch is not at `commit` any more.
    fn proposed<'a>(
        &'a self,
        _repository: &'a str,
        _branch: &'a str,
        _commit: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Look>, Fault>> {
        Box::pin(async { Err(Fault::new("NotHere", "there are no repositories")) })
    }
    /// Whether `new` is `old` or follows it.
    fn contains<'a>(
        &'a self,
        _repository: &'a str,
        _old: &'a str,
        _new: &'a str,
    ) -> BoxFuture<'a, Result<bool, Fault>> {
        Box::pin(async { Err(Fault::new("NotHere", "there are no repositories")) })
    }
    /// Newest first.
    fn commits<'a>(&'a self, _: &'a Wanted, _limit: usize) -> BoxFuture<'a, Result<Vec<Commit>, Fault>> {
        Box::pin(async { Err(Fault::new("NotHere", "there are no repositories")) })
    }
}
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    pub repository: String,
    pub folder: String,
    pub branch: Option<String>,
    /// Fetch first.
    pub fresh: bool,
}
