//! `sources.yaml` and `state.yaml` lie on every member, and the one who leads goes by its own. Other files than
//! those of the last leader would silently stop the deploys, or drop the question whether a commit was reviewed.
use crate::leader::{Places, outside};
use kermanich_control::{
    db::{Db, FilesRow},
    sync::Syncer,
};
use kermanich_model::Value;
use kermanich_proto::Fault;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

type Digests = BTreeMap<String, String>;
/// Comments and empty lines do not count. A file that is not there says as much as an empty one.
fn digests(etc: &Path) -> Result<Digests, String> {
    let one = |f: &str| {
        let text = match fs::read_to_string(etc.join(f)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            r => r.map_err(|e| format!("cannot read {}: {e}", etc.join(f).display()))?,
        };
        let lines = text.lines().map(str::trim_end);
        let lines =
            lines.filter(|l| !l.is_empty() && !l.trim_start().starts_with('#') && *l != "sources: []");
        let text = Value::Text(lines.collect::<Vec<_>>().join("\n"));
        Ok((f.to_owned(), text.digest()))
    };
    ["sources.yaml", "state.yaml"].into_iter().map(one).collect()
}

pub struct Watch {
    db: Db,
    syncer: Arc<Syncer>,
    etc: PathBuf,
    member: String,
    /// `state.yaml` cannot be used.
    trouble: Option<String>,
    /// What lay here when this member began to lead.
    begin: Option<Digests>,
    said: Option<String>,
}
impl Watch {
    pub fn new(db: Db, syncer: Arc<Syncer>, at: &Places, trouble: Option<String>) -> Watch {
        let (etc, member) = (at.etc.clone(), at.name.clone());
        let begin = digests(&etc).ok();
        Watch { db, syncer, etc, member, trouble, begin, said: None }
    }
    /// Holds the syncs, or lets them go. Returns the row to write.
    pub fn look(&mut self) -> Option<FilesRow> {
        let found = digests(&self.etc).map(|own| {
            let v = self.db.view();
            // A member of the release before would lead without leaving its files here.
            if v.format() < 2 {
                return Ok(None);
            }
            let old = v.row::<FilesRow>("now");
            // Whoever changes a file of the one who leads means it.
            let meant = self.begin.as_ref() != Some(&own);
            match old {
                Some(r) if r.files == own => Ok(None),
                Some(r) if !meant && r.member != self.member => Err(r),
                r => Ok(Some(FilesRow {
                    rev: r.map_or(0, |r| r.rev),
                    member: self.member.clone(),
                    files: own,
                })),
            }
        });
        let (why, row) = match found {
            Err(e) => (Some(Fault::new("Unreadable", e)), None),
            Ok(Err(r)) => {
                let text = format!(
                    "sources.yaml or state.yaml on {}, which leads, differs from the one on {}, which led before",
                    self.member, r.member
                );
                let fix = format!(
                    "copy the right files to {} on every member. A change on {} counts from then on",
                    self.etc.display(),
                    self.member
                );
                (Some(Fault::new("FilesDiffer", text).fix(fix)), None)
            }
            Ok(Ok(row)) => (None, row),
        };
        let why = match &self.trouble {
            Some(t) => {
                Some(Fault::new("Unreadable", t.clone()).fix("correct it. It is read again every 10 s"))
            }
            None => why,
        };
        let text = why.as_ref().map(|f| f.text.clone());
        if text != self.said {
            match &text {
                Some(t) => eprintln!("core: no commit is applied: {t}"),
                None => eprintln!("core: commits are applied again"),
            }
            self.said = text;
        }
        self.syncer.hold(why);
        row
    }
    /// Ends when `state.yaml` can be used again.
    pub async fn run(mut self, at: &Places) {
        loop {
            if let Some(row) = self.look() {
                let mut tx = self.db.tx("core");
                tx.put(row);
                if let Err(e) = self.db.commit(tx).await {
                    eprintln!("core: cannot note what sources.yaml and state.yaml say: {e}");
                }
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
            if self.trouble.is_some() {
                match outside(at, &self.db) {
                    Ok(_) => return,
                    Err(e) => self.trouble = Some(e),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_control::{
        cloud::budget::Budgets, courier::PlacementFile, engines::Engines, plan::Planner, world::World,
    };

    use kermanich_store::{Batch, Key, Store as _, Write};

    #[tokio::test]
    async fn the_next_leader_needs_the_same_files() {
        let dir = std::env::temp_dir().join(format!("kermanich-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let world = World::simulated(1, 1);
        let store = Arc::new(kermanich_store::MemoryStore::default());
        let format =
            Write::Put(Key { table: "_raft".into(), key: "format".into() }, 2u32.to_le_bytes().to_vec());
        store.commit(Batch { writes: vec![format], ..Batch::default() }).await.unwrap();
        let db = Db::new(store, world.clone());
        let places = |m: &str| {
            let etc = dir.join(m);
            fs::create_dir_all(&etc).unwrap();
            let placements = Arc::new(PlacementFile::new(None));
            let (run, data, installation) = (etc.clone(), etc.clone(), "eu".to_owned());
            Places {
                name: m.into(),
                run,
                data,
                etc,
                installation,
                mode: Default::default(),
                placements,
                budgets: Budgets::new(world.clone()),
                archive: kermanich_control::archive::Archive::open(
                    &dir.join(m).join("audit"),
                    Default::default(),
                )
                .unwrap(),
            }
        };
        let (one, two) = (places("m1"), places("m2"));
        let planner = Arc::new(Planner::new(db.clone(), Arc::new(Engines::default()), "eu"));
        let sources = kermanich_gitsync::GitSources::new(dir.join("none"), dir.join("git"));
        let syncer = Arc::new(Syncer::new(db.clone(), planner, Arc::new(sources)));
        let watch = |at: &Places| {
            let trouble = outside(at, &db).err();
            Watch::new(db.clone(), syncer.clone(), at, trouble)
        };
        let keep = async |r: FilesRow| {
            let mut tx = db.tx("core");
            tx.put(r);
            db.commit(tx).await.unwrap();
        };
        fs::write(one.etc.join("sources.yaml"), "sources:\n  - repository: a\n").unwrap();
        fs::write(two.etc.join("sources.yaml"), "# from setup\nsources: []\n").unwrap();
        let mut w = watch(&one);
        keep(w.look().unwrap()).await;
        assert!(syncer.held().is_none() && w.look().is_none());

        // It leads now, and knows of no repository.
        let mut w = watch(&two);
        assert!(w.look().is_none());
        let why = syncer.held().unwrap();
        assert!(why.text.contains("m1") && why.text.contains("m2"), "{why:?}");
        fs::write(two.etc.join("sources.yaml"), "# same\nsources:\n  - repository: a\n\n").unwrap();
        assert!(w.look().is_none() && syncer.held().is_none(), "it has the same now");
        fs::write(two.etc.join("sources.yaml"), "sources:\n  - repository: b\n").unwrap();
        keep(w.look().unwrap()).await;
        assert!(syncer.held().is_none(), "a change here counts");
        watch(&one).look();
        assert!(syncer.held().is_some(), "and the old one is the odd one now");

        // A mistake holds the syncs, and only those.
        for text in [
            "github: 5\n",
            "github:\n  app: \"1\"\n  key: k\n  webhook:\n    listen: x\n    secret: /none\n",
            "{",
        ] {
            fs::write(two.etc.join("state.yaml"), text).unwrap();
            let mut w = watch(&two);
            assert!(w.trouble.is_some(), "{text}");
            w.look();
            assert!(syncer.held().is_some());
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
