//! Images that Docker or Podman has on this computer, on their way into the VM.
use super::{door, fault, inside::REGISTRY};
use crate::usage;
use kermanich_proto::Fault;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

/// Instead of the images of `repository` take the one that is called `local` here.
#[derive(Clone, Debug, PartialEq)]
pub struct Swap {
    repository: String,
    local: String,
}
pub fn wanted(all: &[String]) -> Result<Vec<Swap>, Fault> {
    let one = |t: &String| match t.split_once('=') {
        Some((r, l)) if !r.is_empty() && !l.is_empty() && !r.contains('@') && !l.starts_with('-') => {
            Ok(Swap { repository: r.into(), local: l.into() })
        }
        _ => Err(usage(format!("--image {t}: write <repository>=<image>"))
            .fix("--image registry.example.com/shop=shop:dev")),
    };
    all.iter().map(one).collect()
}

pub struct Images {
    run: PathBuf,
    all: Vec<Swap>,
    /// ID and place in the VM of what is there already.
    sent: Vec<(String, String)>,
}
/// The first of them that knows the image.
fn id(local: &str) -> Result<(&'static str, String), Fault> {
    let mut why = vec![];
    for tool in ["docker", "podman"] {
        let mut c = Command::new(tool);
        match c.args(["image", "inspect", "--format", "{{.Id}}", local]).stdin(Stdio::null()).output() {
            Ok(o) if o.status.success() => {
                return Ok((tool, String::from_utf8_lossy(&o.stdout).trim().into()));
            }
            Ok(o) => {
                let e = String::from_utf8_lossy(&o.stderr);
                why.push(format!("{tool}: {}", e.lines().last().unwrap_or("it did not say why")));
            }
            Err(_) => {}
        }
    }
    Err(match why.is_empty() {
        true => fault("there is neither Docker nor Podman here, so there is no image to take"),
        false => fault(format!("no image `{local}`. {}", why.join(". "))).fix("build it first"),
    })
}
/// `127.0.0.1:5000/team/shop`: the name stays, so that everybody knows it again in `kermanich get`.
fn place(repository: &str) -> String {
    let name = match repository.split_once('/') {
        Some((host, rest)) if host.contains(['.', ':']) || host == "localhost" => rest,
        _ => repository,
    };
    format!("{REGISTRY}/{name}")
}
impl Images {
    pub fn new(run: PathBuf, all: Vec<Swap>) -> Images {
        Images { run, all, sent: vec![] }
    }
    /// They change when somebody builds again.
    pub fn ids(&self) -> Result<Vec<String>, Fault> {
        self.all.iter().map(|s| id(&s.local).map(|i| i.1)).collect()
    }
    /// Sends what the VM does not have, and gives what to write instead of each repository.
    pub async fn ready(&mut self) -> Result<Vec<(String, String)>, Fault> {
        let mut out = vec![];
        for s in &self.all {
            let (tool, id) = id(&s.local)?;
            let known = self.sent.iter().find(|x| x.0 == id).map(|x| x.1.clone());
            let digest = match known {
                Some(d) => d,
                None => {
                    eprintln!("Sending the image {} into the VM", s.local);
                    let mut c = Command::new(tool);
                    // By its ID: the name may belong to another one a moment later.
                    c.args(["image", "save", &id]).stdin(Stdio::null()).stdout(Stdio::piped());
                    let mut p = c.spawn().map_err(|e| fault(format!("{tool}: {e}")))?;
                    let from = p.stdout.take().ok_or_else(|| fault(format!("{tool} gives nothing")))?;
                    let digest = door::send(&self.run, "image", from).await;
                    let ok = p.wait().is_ok_and(|s| s.success());
                    let digest = digest?.trim().to_owned();
                    if !ok || !digest.starts_with("sha256:") {
                        return Err(fault(format!("{tool} could not save the image {}", s.local)));
                    }
                    self.sent.push((id, digest.clone()));
                    digest
                }
            };
            out.push((s.repository.clone(), format!("{}@{digest}", place(&s.repository))));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_image_keeps_its_name() {
        assert_eq!(place("registry.example.com/team/shop"), "127.0.0.1:5000/team/shop");
        assert_eq!(place("localhost/shop"), "127.0.0.1:5000/shop");
        assert_eq!(place("library/postgres"), "127.0.0.1:5000/library/postgres");
        let w = |t: &str| wanted(&[t.to_owned()]);
        assert_eq!(w("r.example/a=a:dev").unwrap()[0].local, "a:dev");
        for no in ["a", "=a", "a=", "a@sha256:0=b", "a=--output=/etc/passwd"] {
            assert!(w(no).is_err(), "{no}");
        }
    }
}
