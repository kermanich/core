//! `kermanich init`: files to begin with. It asks only when somebody is there to answer.
use crate::{Out, files::at, usage};
use clap::{Args, ValueEnum};
use kermanich_control::starter::{HELLO, NAME, Starter, Wish, files};
use kermanich_model::Id;
use kermanich_proto::Fault;
use kermanich_setup::IMAGES;
use std::{
    fs,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct Init {
    /// Folder of the repository. It is made when it is not there.
    #[arg(default_value = ".")]
    folder: PathBuf,
    /// What to begin with.
    #[arg(long, value_enum)]
    starter: Option<Kind>,
    /// Name of the installation, as `kermanich status` shows it.
    #[arg(long)]
    installation: Option<String>,
    /// Name of the service. Its namespace is called the same.
    #[arg(long)]
    name: Option<String>,
    /// Name that callers from outside use, such as shop.example.com.
    #[arg(long)]
    host: Option<String>,
    /// What the service runs, with its digest. It has to listen on port 8080 and to answer /health. Without it: a small
    /// program that comes with kermanich.
    #[arg(long)]
    image: Option<String>,
    /// Number of the account of AWS.
    #[arg(long)]
    account: Option<String>,
    /// Region of AWS, such as eu-north-1.
    #[arg(long)]
    region: Option<String>,
}
#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    /// One service.
    Service,
    /// A service with a Postgres database.
    Database,
    /// A service, and a bucket in an account of AWS.
    Aws,
}

/// Questions on standard error, because standard output is the result.
struct Asks(bool);
impl Asks {
    fn ask(&self, question: &str, usual: &str) -> Result<String, Fault> {
        if !self.0 {
            return Ok(usual.into());
        }
        let hint = if usual.is_empty() { String::new() } else { format!(" [{usual}]") };
        eprint!("{question}{hint}: ");
        let _ = io::stderr().flush();
        let mut l = String::new();
        if io::stdin().lock().read_line(&mut l).map_err(|e| usage(e.to_string()))? == 0 {
            return Err(usage("nothing was answered, and nothing was written"));
        }
        let l = l.trim();
        Ok(if l.is_empty() { usual.into() } else { l.into() })
    }
}

pub fn run(i: Init) -> Out {
    let asks = Asks(io::stdin().is_terminal() && io::stderr().is_terminal());
    let starter = match i.starter {
        Some(Kind::Service) => Starter::Service,
        Some(Kind::Database) => Starter::Database,
        Some(Kind::Aws) => Starter::Aws,
        None => choose(&asks)?,
    };
    let or = |given: Option<String>, question: &str, usual: &str| match given {
        Some(g) => Ok(g),
        None => asks.ask(question, usual),
    };
    let installation = or(i.installation, "Name of the installation", "dev")?;
    let name = or(i.name, "Name of the service", "hello")?;
    let host = or(i.host, "Name for callers from outside, such as shop.example.com (empty: none)", "")?;
    let account = match starter {
        Starter::Aws => {
            let account = or(i.account, "Number of the account of AWS", "")?;
            let region = or(i.region, "Region", "eu-central-1")?;
            if account.is_empty() {
                return Err(usage("the number of the account is missing").fix("add --account 123456789012"));
            }
            Some((account, region))
        }
        _ => None,
    };
    let image = i.image.or_else(ours);
    let host = Some(host).filter(|h| !h.is_empty());
    let w = Wish { starter, installation, name, host, image, account };
    let id = Id::fresh();
    let all = files(&w, &id).map_err(usage)?;
    // The same check as for everybody else, before anything is written.
    let folder = format!("targets/{}", w.installation);
    // Without an image they are not right yet. That is said below, and everything else is looked at.
    let any = format!("{NAME}@sha256:{}", "1".repeat(64));
    let whole = Wish { image: w.image.clone().or(Some(any)), ..w.clone() };
    let whole = files(&whole, &id).map_err(usage)?;
    let checked = kermanich_control::check::target(&folder, &mut |_| Ok(whole.clone()));
    if let Some(p) = checked.problems.first() {
        return Err(usage(p.text.clone()).fix("correct the answer. Nothing was written"));
    }
    if let Some(there) = all.keys().map(|n| i.folder.join(n)).find(|p| p.exists()) {
        let text = format!("{} exists already. Nothing was written", there.display());
        return Err(usage(text).fix("choose another folder, or another --installation"));
    }
    let mut out = String::from("Written:\n");
    for (n, text) in &all {
        let p = i.folder.join(n);
        let dir = p.parent().unwrap_or(&i.folder);
        fs::create_dir_all(dir).map_err(at(dir))?;
        fs::write(&p, text).map_err(at(&p))?;
        out += &format!("  {}\n", p.display());
    }
    let place = i.folder.join(&folder);
    if w.image.is_none() {
        out += &format!(
            "\nOne thing is missing: an image. This kermanich does not know the small one that comes with the programs for servers.\nPut its digest into {} after `hello@`, or name an image of your own there.\n- Programs built with core/release/build.sh: the digest is in the file `hello` beside them.\n- Programs built in another way: make the image on Linux with `core/release/hello.sh <folder with the programs>`. It prints the name. Machines that run already need that folder once more: kermanich setup --from <folder>\n",
            place.join(format!("{}.yaml", w.name)).display()
        );
    }
    let place = place.display();
    out += &format!(
        "\nNext:\n  kermanich check {place}    what is wrong, without an installation\n  kermanich plan {place}     what would change in `{}`\n  kermanich apply {place}    do it\n",
        w.installation
    );
    if let Some((account, _)) = &w.account {
        out += &format!(
            "An owner of / allows the account first: kermanich share account {account} /{}\nNothing is made in it before target.yaml says `manage: true`.\n",
            w.name
        );
    }
    out += "To have every commit applied by itself, keep these files in Git and name the repository with `kermanich setup --source`.\n";
    Ok((out, 0))
}
/// The image to begin with: a release knows it. Whoever built by hand may have it beside the programs.
fn ours() -> Option<String> {
    let exe = std::env::current_exe().and_then(fs::canonicalize).ok();
    let beside = exe.as_deref().and_then(Path::parent).map(Path::to_owned);
    let places = [beside, Some(kermanich_setup::units::LIB.into())].into_iter().flatten();
    HELLO.map(str::to_owned).or_else(|| places.map(|d| d.join(IMAGES)).find_map(|f| only_image(&f)))
}
/// The name of the image in an OCI layout that is one tar. `None` if it is not there, or not alone, or not readable.
fn only_image(file: &Path) -> Option<String> {
    let mut tar = tar::Archive::new(fs::File::open(file).ok()?);
    let mut all = tar.entries_with_seek().ok()?.filter_map(Result::ok);
    let index = all.find(|e| e.path().is_ok_and(|p| p == Path::new("index.json")))?;
    let v: serde_json::Value = serde_json::from_reader(index.take(1 << 20)).ok()?;
    let [one] = &v["manifests"].as_array()?[..] else { return None };
    let digest = one["digest"].as_str()?;
    let hex = digest.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| format!("{NAME}@{digest}"))
}
fn choose(asks: &Asks) -> Result<Starter, Fault> {
    if !asks.0 {
        return Err(usage("say what to begin with").fix("add --starter service, database or aws"));
    }
    for (n, (_, _, about)) in Starter::ALL.iter().enumerate() {
        eprintln!("  {}  {about}", n + 1);
    }
    let a = asks.ask("What to begin with", "1")?;
    let by = |(n, (name, s, _)): (usize, &(&str, Starter, &str))| {
        (a == (n + 1).to_string() || a == *name).then_some(*s)
    };
    Starter::ALL.iter().enumerate().find_map(by).ok_or_else(|| usage(format!("`{a}` is none of them")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_beside_the_programs_has_a_name() {
        let file = std::env::temp_dir().join(format!("kerm-init-{}.tar", Id::fresh()));
        let write = |index: &str| {
            let mut t = tar::Builder::new(vec![]);
            for (name, text) in [("blobs/sha256/aa", "x"), ("index.json", index)] {
                let mut h = tar::Header::new_gnu();
                h.set_size(text.len() as u64);
                h.set_mode(0o644);
                t.append_data(&mut h, name, text.as_bytes()).unwrap();
            }
            fs::write(&file, t.into_inner().unwrap()).unwrap();
            only_image(&file)
        };
        let one = format!(r#"{{"digest":"sha256:{}"}}"#, "a".repeat(64));
        let name = format!("{NAME}@sha256:{}", "a".repeat(64));
        assert_eq!(write(&format!(r#"{{"manifests":[{one}]}}"#)), Some(name));
        // Nobody can say which of two it is.
        assert_eq!(write(&format!(r#"{{"manifests":[{one},{one}]}}"#)), None);
        for bad in [r#"{"manifests":[{"digest":"sha256:x"}]}"#, "{}", "no JSON"] {
            assert_eq!(write(bad), None, "{bad}");
        }
        fs::remove_file(&file).unwrap();
        assert_eq!(only_image(&file), None);
    }
}
