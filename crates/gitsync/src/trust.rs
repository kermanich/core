//! `/etc/kermanich/sources.yaml`: which repositories may describe targets of this installation.
//!
//! ```yaml
//! sources:
//!   - repository: https://git.example.com/shop.git
//!     branch: main                 # the default
//!     folders: [targets]           # every target.yaml below these
//!     credentials: /etc/kermanich/git/shop.credentials   # https: one line as `git credential-store` writes it
//!     key: /etc/kermanich/git/shop.key                   # ssh, with known_hosts next to it
//! ```
use kermanich_file::parse;
use kermanich_model::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Https,
    Ssh,
    File,
}
impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Https => "https",
            Protocol::Ssh => "ssh",
            Protocol::File => "file",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub repository: String,
    pub protocol: Protocol,
    pub branch: String,
    pub folders: Vec<String>,
    pub credentials: Option<String>,
    pub key: Option<String>,
}

/// The protocol of an address, if it is one we use. Everything else, such as `ext::` or an option
/// in disguise, is refused.
pub fn protocol_of(address: &str) -> Result<Protocol, String> {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "'\"\\`$;|&<>".contains(c);
    if address.is_empty() || address.starts_with('-') || address.contains("::") || address.contains(odd) {
        return Err(format!("`{}` is not an address of a repository", address.escape_debug()));
    }
    if let Some(path) = address.strip_prefix("file://") {
        let ok = path.starts_with('/') && !path.split('/').any(|p| p == "..");
        return if ok { Ok(Protocol::File) } else { Err("a local repository needs a full path".into()) };
    }
    let (protocol, host) = if let Some(rest) = address.strip_prefix("https://") {
        (Protocol::Https, rest)
    } else if let Some(rest) = address.strip_prefix("ssh://") {
        (Protocol::Ssh, rest)
    } else if !address.contains("://") && address.split_once(':').is_some_and(|(h, _)| !h.contains('/')) {
        (Protocol::Ssh, address)
    } else {
        return Err(format!("`{address}`: use https://, ssh:// or file:///"));
    };
    let place = host.split('/').next().unwrap_or("");
    if let Some((user, _)) = place.rsplit_once('@')
        && (user.contains(':') || protocol == Protocol::Https)
    {
        return Err("an address with a password or token in it is refused. Use `credentials: <file>`".into());
    }
    let name = place.rsplit('@').next().unwrap_or("");
    if name.is_empty() || name.starts_with('-') || place.starts_with('-') {
        return Err(format!("`{address}` has no host"));
    }
    Ok(protocol)
}

fn plain(s: &str, more: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.split('/').any(|p| p.is_empty() || p == ".." || p == ".")
        && s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c))
}
pub fn branch_name(s: &str) -> bool {
    plain(s, "._-/+") && !s.contains("..") && !s.ends_with(".lock") && s.len() <= 200
}
fn file_path(s: &str) -> bool {
    s.strip_prefix('/').is_some_and(|p| plain(p, "._-/"))
}

pub fn read_sources(name: &str, text: &[u8]) -> Result<Vec<Source>, String> {
    let docs = parse(name, text).map_err(|e| e.to_string())?;
    let [doc] = &docs[..] else { return Err(format!("{name}: needs exactly one document")) };
    let Some(list) = doc.value.get("sources").and_then(Value::as_list) else {
        return Err(format!("{name}: `sources` is missing or not a list"));
    };
    if doc.value.as_map().is_some_and(|m| m.len() > 1) {
        return Err(format!("{name}: only `sources` is known here"));
    }
    let mut out: Vec<Source> = Vec::new();
    for (i, s) in list.iter().enumerate() {
        let bad = |w: &str| format!("{name}:{}: {w}", doc.line_of(&["sources".into(), i.to_string()]));
        let known = ["repository", "branch", "folders", "credentials", "key"];
        match s.as_map() {
            Some(m) => {
                if let Some(k) = m.keys().find(|k| !known.contains(&k.as_str())) {
                    return Err(bad(&format!("`{k}` is not known here")));
                }
            }
            None => return Err(bad("a source is written as {repository: …, folders: […]}")),
        }
        let text = |k: &str| match s.get(k) {
            None => Ok(None),
            Some(Value::Text(t)) => Ok(Some(t.clone())),
            Some(_) => Err(bad(&format!("`{k}` must be text"))),
        };
        let repository = text("repository")?.ok_or_else(|| bad("`repository` is missing"))?;
        let protocol = protocol_of(&repository).map_err(|e| bad(&e))?;
        let branch = text("branch")?.unwrap_or_else(|| "main".into());
        if !branch_name(&branch) {
            return Err(bad("`branch` is not the name of a branch"));
        }
        let folders = match s.get("folders").and_then(Value::as_list) {
            Some(l) if !l.is_empty() => l
                .iter()
                .map(|f| f.as_text().map(|f| f.trim_matches('/').to_owned()).filter(|f| plain(f, "._-/ ")))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| bad("`folders` holds folders of the repository"))?,
            _ => return Err(bad("`folders` is missing: name the folders that this repository may use")),
        };
        let (credentials, key) = (text("credentials")?, text("key")?);
        if ![&credentials, &key].into_iter().flatten().all(|p| file_path(p)) {
            return Err(bad("`credentials` and `key` are full paths with plain characters"));
        }
        if out.iter().any(|o| o.repository == repository) {
            return Err(bad("this repository is listed twice"));
        }
        out.push(Source { repository, protocol, branch, folders, credentials, key });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        for (a, p) in [
            ("https://h.example/x.git", Protocol::Https),
            ("ssh://git@h.example:22/x.git", Protocol::Ssh),
            ("git@h.example:x.git", Protocol::Ssh),
            ("file:///srv/x.git", Protocol::File),
        ] {
            assert_eq!(protocol_of(a), Ok(p), "{a}");
        }
        for a in [
            "",
            "--upload-pack=touch /tmp/x",
            "ext::sh -c id",
            "ext::id",
            "http://h/x",
            "git://h/x",
            "file://../x",
            "file:///a/../b",
            "https://user:token@h/x",
            "https://token@h/x",
            "ssh://-oProxyCommand=id/x",
            "-oProxyCommand=id:x",
            "git@-oProxyCommand=id:x",
            "/srv/x.git",
            "ssh://h/$(id)",
        ] {
            assert!(protocol_of(a).is_err(), "{a}");
        }
    }
    #[test]
    fn file() {
        let read = |t: &str| read_sources("s.yaml", t.as_bytes());
        let s = read("sources:\n  - {repository: \"file:///srv/x.git\", folders: [targets/]}\n").unwrap();
        assert_eq!((s[0].branch.as_str(), &s[0].folders[..]), ("main", &["targets".to_owned()][..]));
        assert_eq!(read("sources: []\n").unwrap(), []);
        for bad in [
            "",
            "{}",
            "sources: 1",
            "sources:\n  - {repository: \"file:///x\"}",
            "sources:\n  - {repository: \"file:///x\", folders: [..]}",
            "sources:\n  - {repository: \"file:///x\", folders: [a], branch: --x}",
            "sources:\n  - {repository: \"file:///x\", folders: [a], key: \"/a b\"}",
            "sources:\n  - {repository: \"file:///x\", folders: [a], kee: x}",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
