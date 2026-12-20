//! What a promotion needs from outside: a place where installations leave notes for each other, and
//! repositories whose pins it may raise.
use crate::db::{Db, ExchangeRow, WriteError};
use kermanich_proto::{
    BoxFuture, Fault,
    exchange::{Branch, Exchange, Files, Written},
};
use std::collections::BTreeMap;

/// What one `target.yaml` says about a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    /// The installation that this target belongs to.
    pub installation: String,
    /// `None`: it follows the branch.
    pub commit: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Raised {
    /// Every target has this pin now, whoever wrote it.
    Yes,
    /// A pull request is open, and somebody has to merge it.
    Waits(String),
    /// It will not work at the next try either.
    Never(String),
}
pub struct Raise<'a> {
    pub repository: &'a str,
    pub package: &'a str,
    pub folders: &'a [String],
    pub commit: &'a str,
    pub pull_request: bool,
    /// Who asks, for the message of the commit.
    pub run: &'a str,
}
/// Repositories with pins in them.
pub trait Pins: Send + Sync {
    /// The newest commit that touched the package.
    fn newest<'a>(&'a self, repository: &'a str, package: &'a str) -> BoxFuture<'a, Result<String, Fault>>;
    /// The pins of these folders at a commit, or at the newest one. A folder without a readable
    /// `target.yaml` with this package is an error: not knowing is not the same as having no pin.
    fn read<'a>(
        &'a self,
        repository: &'a str,
        package: &'a str,
        folders: &'a [String],
        at: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BTreeMap<String, Pin>, Fault>>;
    /// Can be repeated: it looks first. An `Err` means that nobody knows yet.
    fn raise<'a>(&'a self, r: Raise<'a>) -> BoxFuture<'a, Result<Raised, Fault>>;
}

/// No repository may be written to.
pub struct NoPins;
fn none<T>() -> Result<T, Fault> {
    Err(Fault::new("NotAllowed", "this installation may not raise pins")
        .fix("name the repository under `commits` in /etc/kermanich/state.yaml"))
}
impl Pins for NoPins {
    fn newest<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<String, Fault>> {
        Box::pin(async { none() })
    }
    fn read<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a [String],
        _: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BTreeMap<String, Pin>, Fault>> {
        Box::pin(async { none() })
    }
    fn raise<'a>(&'a self, _: Raise<'a>) -> BoxFuture<'a, Result<Raised, Fault>> {
        Box::pin(async { none() })
    }
}

/// For an installation that is alone: the notes are rows in its own store.
pub struct OwnStore {
    pub db: Db,
    pub me: String,
}
impl Exchange for OwnStore {
    fn read<'a>(&'a self, branch: &'a str) -> BoxFuture<'a, Result<Option<Branch>, Fault>> {
        Box::pin(async move {
            let row = self.db.view().row::<ExchangeRow>(branch);
            let by = Some(self.me.clone());
            Ok(row.map(|r| Branch { at: r.number.to_string(), files: r.files, by, time: r.time }))
        })
    }
    fn write_if_unchanged<'a>(
        &'a self,
        branch: &'a str,
        old: Option<&'a str>,
        files: &'a Files,
        _: &'a str,
    ) -> BoxFuture<'a, Written> {
        Box::pin(async move {
            let now = self.db.view().row::<ExchangeRow>(branch);
            if now.as_ref().map(|r| r.number.to_string()).as_deref() != old {
                return Written::Refused;
            }
            let mut tx = self.db.tx("core");
            let (rev, number) = now.map_or((0, 1), |r| (r.rev, r.number + 1));
            tx.put(ExchangeRow { rev, branch: branch.into(), number, files: files.clone(), time: tx.now });
            match self.db.commit(tx).await {
                Ok(_) => Written::Yes { at: number.to_string() },
                Err(WriteError::Conflict(_)) => Written::Refused,
                Err(e) => Written::Unclear(e.to_string()),
            }
        })
    }
    fn changes<'a>(&'a self, prefix: &'a str) -> BoxFuture<'a, Result<BTreeMap<String, String>, Fault>> {
        Box::pin(async move {
            let all = self.db.view().rows::<ExchangeRow>(prefix);
            Ok(all.into_iter().map(|r| (r.branch, r.number.to_string())).collect())
        })
    }
}
