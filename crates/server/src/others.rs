//! What installations tell each other: `state.yaml`, and the key that signs for this one.
use kermanich_control::{
    db::Db,
    exchange::{NoPins, OwnStore, Pins},
};
use kermanich_gitsync::state::{Config, GitExchange, GitPins, PullRequests, own_key, read_config};
use kermanich_proto::exchange::Exchange;
use kermanich_sign::Public;
use std::{fs, io, path::Path, sync::Arc};

pub type Others = (bool, Arc<dyn Exchange>, Arc<dyn Pins>);
/// The state repository and the repositories with pins. A file that cannot be read stops the start:
/// to go on alone would mean to begin a run that another installation has begun already.
pub fn others(
    etc: &Path,
    data: &Path,
    me: &str,
    db: &Db,
    opens: Option<Arc<dyn PullRequests>>,
) -> Result<Others, String> {
    let file = etc.join("state.yaml");
    let name = file.display().to_string();
    let c = match fs::read(&file) {
        Ok(text) => read_config(&name, &text)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(format!("cannot read {name}: {e}")),
    };
    let file = data.join("state.key");
    let there = file.try_exists().map_err(|e| format!("cannot look at {}: {e}", file.display()))?;
    // All members sign with one key. One that a new member made for itself is listed nowhere.
    if !there && etc.join("join").exists() {
        return match c.state.is_none() && c.commits.is_empty() {
            true => Ok((true, Arc::new(OwnStore { db: db.clone(), me: me.into() }), Arc::new(NoPins))),
            false => Err("this member was set up without the key of the installation: make a new kit".into()),
        };
    }
    let key = own_key(&file)?;
    let exchange: Arc<dyn Exchange> = match &c.state {
        None => Arc::new(OwnStore { db: db.clone(), me: me.into() }),
        Some(s) => {
            if c.installations.get(me) != Some(&Public::from_key(&key)) {
                let public = data.join("state.key.pub");
                eprintln!(
                    "core: nobody will hear us: {name} needs under `installations` the line in {} for {me}",
                    public.display()
                );
            }
            Arc::new(GitExchange::new(&data.join("state"), s, me, key.clone(), c.installations.clone()))
        }
    };
    let pins: Arc<dyn Pins> = match c.commits.is_empty() {
        true => Arc::new(NoPins),
        false => Arc::new(
            GitPins::new(&data.join("pins"), &c.commits, me, key, opens).reviewed(c.reviewed.clone()),
        ),
    };
    Ok((c.state.is_none(), exchange, pins))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_control::world::World;

    #[test]
    fn a_member_that_joined_makes_no_key_of_its_own() {
        let dir = std::env::temp_dir().join(format!("kermanich-others-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (etc, data) = (dir.join("etc"), dir.join("data"));
        fs::create_dir_all(&etc).unwrap();
        fs::create_dir_all(&data).unwrap();
        let db = Db::new(Arc::new(kermanich_store::MemoryStore::default()), World::simulated(1, 1));
        let ask = || others(&etc, &data, "eu", &db, None).map(|o| o.0);

        fs::write(etc.join("join"), "x").unwrap();
        // Nobody to talk to: it may lead.
        assert_eq!(ask(), Ok(true));
        assert!(!data.join("state.key").exists());
        fs::write(etc.join("state.yaml"), "repository: \"file:///nowhere\"\ninstallations: {}\n").unwrap();
        assert!(ask().unwrap_err().contains("make a new kit"));
        assert!(!data.join("state.key").exists());
        // The first machine of an installation makes it, and with the key the other one goes on.
        fs::remove_file(etc.join("join")).unwrap();
        assert_eq!(ask(), Ok(false));
        assert!(data.join("state.key").exists());
        fs::write(etc.join("join"), "x").unwrap();
        assert_eq!(ask(), Ok(false));
        fs::remove_dir_all(&dir).unwrap();
    }
}
