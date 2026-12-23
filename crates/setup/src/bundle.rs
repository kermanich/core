//! A folder with the programs of one release for one kind of processor, and what is written about it.
//!
//! The checksums find a copy that is broken or mixed. They do not prove who made the programs: whoever can
//! write the folder can write the sums too.
use crate::{AWS, IMAGES, PROGRAMS, fault, files::*, is_plain_file};
use kermanich_proto::{Fault, version::Program};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

pub const MANIFEST: &str = "manifest.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub program: Program,
    /// As Rust calls it: `aarch64`, `x86_64`.
    pub cpu: String,
    /// SHA-256 of every program.
    pub sums: BTreeMap<String, String>,
}
/// From the head of a Linux program.
fn cpu_of(b: &[u8]) -> Option<&'static str> {
    match b.get(..20).filter(|b| b.starts_with(b"\x7fELF"))?[18..] {
        [183, 0] => Some("aarch64"),
        [62, 0] => Some("x86_64"),
        _ => None,
    }
}
impl Manifest {
    /// Of programs that lie there without one. `names` that are missing are left out.
    pub fn of(folder: &Path, program: Program, names: &[&str]) -> Result<Manifest, Fault> {
        let (mut sums, mut cpu) = (BTreeMap::new(), None);
        for n in names {
            let Some(b) = read_if_there(&folder.join(n))? else { continue };
            if is_plain_file(n) {
                sums.insert((*n).to_owned(), sha256(&b));
                continue;
            }
            let is = cpu_of(&b).ok_or_else(|| fault(format!("{n} is no program for Linux")))?;
            if cpu.is_some_and(|c| c != is) {
                return Err(fault(format!("{n} is for {is}, and others are not")));
            }
            cpu = Some(is);
            sums.insert((*n).to_owned(), sha256(&b));
        }
        let cpu = cpu.ok_or_else(|| fault(format!("{} has no programs", folder.display())))?;
        Ok(Manifest { program, cpu: cpu.into(), sums })
    }
    /// For whoever makes a release: describes the programs of this release in this folder.
    pub fn pack(folder: &Path) -> Result<Manifest, Fault> {
        let m = Manifest::of(folder, Program::this(), &[&PROGRAMS[..], &AWS, &[IMAGES]].concat())?;
        // One without the others would be on and could not work.
        let some = AWS.iter().any(|n| m.sums.contains_key(*n));
        if let Some(n) = AWS.iter().find(|n| some && !m.sums.contains_key(**n)) {
            return Err(fault(format!(
                "{} is missing in {}, and other parts for AWS are there",
                n,
                folder.display()
            )));
        }
        if let Some(n) = PROGRAMS.iter().find(|n| !m.sums.contains_key(**n)) {
            return Err(fault(format!("{} is missing in {}", n, folder.display())));
        }
        let to = folder.join(MANIFEST);
        std::fs::write(&to, m.text()).map_err(|e| fault(format!("{}: {e}", to.display())))?;
        Ok(m)
    }
    pub fn text(&self) -> String {
        format!("{:#}\n", serde_json::json!(self))
    }
    pub fn read(folder: &Path) -> Result<Option<Manifest>, Fault> {
        Manifest::read_file(&folder.join(MANIFEST))
    }
    pub fn read_file(p: &Path) -> Result<Option<Manifest>, Fault> {
        let Some(b) = read_if_there(p)? else { return Ok(None) };
        serde_json::from_slice(&b).map(Some).map_err(|e| fault(format!("{} is damaged: {e}", p.display())))
    }
    /// Two bundles with the same programs are the same.
    pub fn id(&self) -> String {
        sha256(self.text().as_bytes())[..16].to_owned()
    }
    /// The programs, read once and checked. What is installed later is what was checked here.
    pub fn programs(&self, folder: &Path, names: &[&str]) -> Result<Vec<(String, Vec<u8>)>, Fault> {
        let mut all = vec![];
        for n in names {
            let Some(sum) = self.sums.get(*n) else {
                return Err(fault(format!("{} does not name {n}", folder.join(MANIFEST).display())));
            };
            let p = folder.join(n);
            let b = read_if_there(&p)?.ok_or_else(|| fault(format!("{} is missing", p.display())))?;
            if sha256(&b) != *sum {
                return Err(fault(format!(
                    "{} does not have the checksum that {MANIFEST} names. Nothing was installed",
                    p.display()
                ))
                .fix("copy the release again"));
            }
            all.push(((*n).to_owned(), b));
        }
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_broken_or_mixed_bundle_is_refused() {
        let d = std::env::temp_dir().join(format!("kerm-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let elf = |cpu: u8, more: &str| [b"\x7fELF", &[0; 14][..], &[cpu, 0], more.as_bytes()].concat();
        for p in PROGRAMS {
            fs::write(d.join(p), elf(183, p)).unwrap();
        }
        // The parts for AWS may be missing, but only all of them.
        assert_eq!(Manifest::pack(&d).unwrap().sums.len(), PROGRAMS.len());
        fs::write(d.join(AWS[0]), elf(183, "")).unwrap();
        assert!(Manifest::pack(&d).unwrap_err().text.contains(AWS[1]));
        fs::write(d.join(AWS[1]), elf(183, "")).unwrap();
        fs::write(d.join(AWS[2]), "no program").unwrap();
        let m = Manifest::pack(&d).unwrap();
        assert_eq!(m.sums.len(), PROGRAMS.len() + AWS.len());
        assert_eq!(Manifest::read(&d).unwrap().unwrap(), m);
        assert_eq!(m.programs(&d, &PROGRAMS).unwrap().len(), PROGRAMS.len());
        // The images are no program, and count like one.
        fs::write(d.join(IMAGES), "images").unwrap();
        let m = Manifest::pack(&d).unwrap();
        assert_eq!(m.programs(&d, &[IMAGES]).unwrap().len(), 1);
        fs::write(d.join(IMAGES), "others").unwrap();
        assert!(m.programs(&d, &[IMAGES]).unwrap_err().text.contains("checksum"));
        // One byte differs.
        fs::write(d.join(PROGRAMS[1]), elf(183, "other")).unwrap();
        let e = m.programs(&d, &PROGRAMS).unwrap_err();
        assert!(e.text.contains(PROGRAMS[1]) && e.text.contains("checksum"), "{e:?}");
        fs::remove_file(d.join(PROGRAMS[1])).unwrap();
        assert!(m.programs(&d, &PROGRAMS).unwrap_err().text.contains("missing"));
        assert!(Manifest::pack(&d).unwrap_err().text.contains("missing"));
        fs::write(d.join(PROGRAMS[1]), elf(62, "")).unwrap();
        assert!(Manifest::pack(&d).is_err(), "for two kinds of processors");
        // A damaged manifest is not a missing one.
        fs::write(d.join(MANIFEST), "{").unwrap();
        assert!(Manifest::read(&d).is_err());
        let _ = fs::remove_dir_all(&d);
    }
}
