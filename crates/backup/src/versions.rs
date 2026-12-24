//! What the backup server asks of the S3 program on its own machine: the bucket, the rights of each login, and
//! the versions that lie there. With the login of root, which never leaves that machine.
use crate::{
    Credentials, bad,
    s3::{Answer, S3, tags},
};
use hyper::body::Bytes;
use kermanich_proto::Fault;
use serde_json::json;
use std::{path::Path, sync::Arc};

/// One state of one file.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub key: String,
    pub id: String,
    /// Milliseconds since 1970.
    pub made: u64,
    /// It says only that the file was deleted.
    pub mark: bool,
    pub latest: bool,
    /// The same only for the same content. Empty for a mark.
    pub etag: String,
    pub size: u64,
}
/// A large file of which only some parts are there. No list of files shows it, and it takes room all the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Upload {
    pub key: String,
    pub id: String,
    /// When its last part began, in milliseconds since 1970.
    pub made: u64,
    pub size: u64,
}
/// `2026-12-22 18:03 UTC`
pub fn moment(time: u64) -> String {
    let t = jiff::Timestamp::from_millisecond(time as i64).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    t.strftime("%Y-%m-%d %H:%M UTC").to_string()
}
/// Where backups lie in a bucket. Beside it are `good/` and `server/`.
pub const DATA: &str = "data";
/// Both logins of a bucket.
pub struct Rights<'a> {
    pub login: &'a str,
    pub reader: &'a str,
    /// `login` may write backups.
    pub write: bool,
    /// `reader` may say that they are good.
    pub note: bool,
}
#[derive(Clone)]
pub struct Bucket(Arc<S3>);
/// So many files are removed at once. Each has to reach the disk, and many of them reach it together.
const AT_ONCE: usize = 32;
impl Bucket {
    /// `credentials` is a file as AWS writes it, `ca` the authority of the server as PEM.
    pub fn new(name: &str, endpoint: &str, credentials: &Path, ca: Option<String>) -> Result<Bucket, Fault> {
        let s3 = S3 {
            bucket: name.into(),
            region: "us-east-1".into(),
            endpoint: Some(endpoint.into()),
            credentials: Credentials::File(credentials.into()),
            ca,
        };
        s3.check().map(|()| Bucket(Arc::new(s3)))
    }
    async fn ask(
        &self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        body: String,
    ) -> Result<Answer, Fault> {
        self.0.call(method, key, query, &[], Bytes::from(body)).await
    }
    async fn must(
        &self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        body: String,
    ) -> Result<Answer, Fault> {
        let a = self.ask(method, key, query, body).await?;
        if matches!(a.status, 200 | 204) { Ok(a) } else { Err(self.0.refused(method, &a)) }
    }
    /// Makes the bucket if it is not there, and sees to it that it keeps versions.
    pub async fn make(&self) -> Result<(), Fault> {
        if self.ask("GET", "", &[("versioning", "")], String::new()).await?.status == 404 {
            self.must("PUT", "", &[], String::new()).await?;
        }
        if !self.keeps_versions().await? {
            let on = "<VersioningConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Status>Enabled\
                      </Status></VersioningConfiguration>";
            self.must("PUT", "", &[("versioning", "")], on.into()).await?;
        }
        match self.keeps_versions().await? {
            true => Ok(()),
            false => Err(bad("the server says that it keeps versions, and does not")),
        }
    }
    pub async fn keeps_versions(&self) -> Result<bool, Fault> {
        let a = self.must("GET", "", &[("versioning", "")], String::new()).await?;
        Ok(tags(&String::from_utf8_lossy(&a.body), "Status").next() == Some("Enabled"))
    }
    /// Whether the server takes our login. The bucket need not be there.
    pub async fn answers(&self) -> Result<(), Fault> {
        let a = self.ask("GET", "", &[("versioning", "")], String::new()).await?;
        if matches!(a.status, 200 | 404) { Ok(()) } else { Err(self.0.refused("a look", &a)) }
    }
    /// The whole table of rights. What it does not name nobody may do, except for root. The server keeps it in
    /// an attribute of the folder, and ext4 has 4 KiB for all of them: so a bucket is for two logins only.
    pub async fn allow(&self, r: &Rights<'_>) -> Result<(), Fault> {
        self.must("PUT", "", &[("policy", "")], policy(&self.0.bucket, r)).await.map(|_| ())
    }
    /// Uploads that nobody has finished.
    pub async fn uploads(&self) -> Result<Vec<Upload>, Fault> {
        let (mut all, mut from) = (vec![], None::<(String, String)>);
        loop {
            let mut q = vec![("uploads", "")];
            if let Some((key, id)) = &from {
                q.extend([("key-marker", key.as_str()), ("upload-id-marker", id.as_str())]);
            }
            let a = self.must("GET", "", &q, String::new()).await?;
            let next = std::str::from_utf8(&a.body).ok().and_then(|t| begun(t, &mut all)).ok_or_else(odd)?;
            match next {
                None => break,
                Some(n) if Some(&n) == from.as_ref() => return Err(odd()),
                n => from = n,
            }
        }
        for u in &mut all {
            u.size = self.parts(u).await?;
        }
        Ok(all)
    }
    async fn parts(&self, u: &Upload) -> Result<u64, Fault> {
        let (mut sum, mut from) = (0, String::new());
        loop {
            let mut q = vec![("uploadId", u.id.as_str())];
            q.extend((!from.is_empty()).then_some(("part-number-marker", from.as_str())));
            let a = self.ask("GET", &u.key, &q, String::new()).await?;
            match a.status {
                200 => {}
                // Finished or given up in the meantime.
                404 => return Ok(sum),
                _ => return Err(self.0.refused("the parts of an upload", &a)),
            }
            let text = std::str::from_utf8(&a.body).map_err(|_| odd())?;
            for p in tags(text, "Part") {
                sum += tags(p, "Size").next().and_then(|s| s.parse::<u64>().ok()).ok_or_else(odd)?;
            }
            let next = tags(text, "NextPartNumberMarker").next().unwrap_or_default().to_owned();
            match tags(text, "IsTruncated").next() {
                Some("true") if !next.is_empty() && next != from => from = next,
                Some("false") => return Ok(sum),
                _ => return Err(odd()),
            }
        }
    }
    pub async fn give_up(&self, u: &Upload) -> Result<(), Fault> {
        let a = self.ask("DELETE", &u.key, &[("uploadId", &u.id)], String::new()).await?;
        if matches!(a.status, 200 | 204 | 404) { Ok(()) } else { Err(self.0.refused("a delete", &a)) }
    }
    /// Only an empty bucket can go.
    pub async fn unmake(&self) -> Result<(), Fault> {
        let a = self.ask("DELETE", "", &[], String::new()).await?;
        if matches!(a.status, 200 | 204 | 404) { Ok(()) } else { Err(self.0.refused("a delete", &a)) }
    }
    /// All versions of all files whose name begins like this, by name and the newest first.
    ///
    /// Folder by folder: for each page of a list of everything below, the server walks through all files from the
    /// first one on (versity/versitygw v1.12.0, `backend/walk.go`, `WalkVersions`). With 200,000 files that is
    /// 200 times all of them.
    pub async fn versions(&self, prefix: &str) -> Result<Vec<Version>, Fault> {
        let (mut all, mut work) = (vec![], tokio::task::JoinSet::new());
        let (mut seen, mut left) = (std::collections::HashSet::new(), vec![prefix.to_owned()]);
        loop {
            while work.len() < 8
                && let Some(folder) = left.pop()
            {
                let me = self.clone();
                work.spawn(async move { me.folder(&folder).await });
            }
            let Some(r) = work.join_next().await else { break };
            let (files, below) = r.map_err(|e| bad(format!("a list ended: {e}")))??;
            all.extend(files);
            left.extend(below.into_iter().filter(|f| f != prefix && seen.insert(f.clone())));
        }
        sort(&mut all);
        // A page that begins where the one before ended may name something twice.
        all.dedup();
        Ok(all)
    }
    /// What lies in one folder, and the folders in it.
    async fn folder(&self, prefix: &str) -> Result<(Vec<Version>, Vec<String>), Fault> {
        let (mut all, mut below, mut from) = (vec![], vec![], None::<(String, String)>);
        loop {
            let mut q = vec![("versions", ""), ("prefix", prefix), ("delimiter", "/")];
            if let Some((key, id)) = &from {
                q.push(("key-marker", key));
                q.extend((!id.is_empty()).then_some(("version-id-marker", id.as_str())));
            }
            let a = self.must("GET", "", &q, String::new()).await?;
            let text = std::str::from_utf8(&a.body).map_err(|_| odd())?;
            let next = page(text, &mut all).ok_or_else(odd)?;
            for c in tags(text, "CommonPrefixes") {
                below.push(tags(c, "Prefix").next().and_then(plain).ok_or_else(odd)?);
            }
            match next {
                None => return Ok((all, below)),
                // It would go on for ever.
                Some(n) if Some(&n) == from.as_ref() => return Err(odd()),
                n => from = n,
            }
        }
    }
    pub async fn remove(&self, v: &Version) -> Result<(), Fault> {
        // Without a version this call would delete the file itself.
        if v.id.is_empty() {
            return Err(odd());
        }
        let a = self.ask("DELETE", &v.key, &[("versionId", &v.id)], String::new()).await?;
        if matches!(a.status, 200 | 204 | 404) { Ok(()) } else { Err(self.0.refused("a delete", &a)) }
    }
    /// A small file, or nothing if it is not there.
    pub async fn read(&self, key: &str) -> Result<Option<Vec<u8>>, Fault> {
        let a = self.ask("GET", key, &[], String::new()).await?;
        match a.status {
            200 => Ok(Some(a.body.to_vec())),
            404 => Ok(None),
            _ => Err(self.0.refused("reading", &a)),
        }
    }
    pub async fn write(&self, key: &str, text: String) -> Result<(), Fault> {
        self.must("PUT", key, &[], text).await.map(|_| ())
    }
    /// The same for many. Those of one file go one after the other, in the order in which they stand here.
    pub async fn remove_all(&self, all: &[&Version]) -> Result<(), Fault> {
        let mut files: Vec<(&str, Vec<Version>)> = vec![];
        let mut at = std::collections::HashMap::new();
        for v in all {
            let n = *at.entry(v.key.as_str()).or_insert_with(|| {
                files.push((&v.key, vec![]));
                files.len() - 1
            });
            files[n].1.push((*v).clone());
        }
        let (mut work, mut left) = (tokio::task::JoinSet::new(), files.into_iter());
        loop {
            while work.len() < AT_ONCE
                && let Some((_, one)) = left.next()
            {
                let me = self.clone();
                work.spawn(async move {
                    for v in &one {
                        me.remove(v).await?;
                    }
                    Ok(())
                });
            }
            match work.join_next().await {
                None => return Ok(()),
                Some(r) => r.map_err(|e| bad(format!("a delete ended: {e}")))??,
            }
        }
    }
    pub async fn names(&self, prefix: &str) -> Result<Vec<String>, Fault> {
        Ok(self.0.list(prefix).await?.into_iter().map(|(k, _)| k).collect())
    }
}
/// A login without any right, or another secret for one that is there. `at` is the port of the same machine that
/// only administrators reach.
pub async fn account(at: &str, credentials: &Path, key: &str, secret: &str) -> Result<(), Fault> {
    if new_account(at, credentials, key, secret).await? {
        return Ok(());
    }
    let b = Bucket::new("update-user", at, credentials, None)?;
    let other = format!("<MutableProps><Secret>{secret}</Secret></MutableProps>");
    let a = b.ask("PATCH", "", &[("access", key)], other).await?;
    if a.status < 300 { Ok(()) } else { Err(b.0.refused("another secret for a login", &a)) }
}
/// Makes a login without any right, or returns false if there is one, which stays as it is.
pub async fn new_account(at: &str, credentials: &Path, key: &str, secret: &str) -> Result<bool, Fault> {
    // The names of these calls stand where the name of a bucket stands otherwise.
    let b = Bucket::new("create-user", at, credentials, None)?;
    let new = format!("<Account><Access>{key}</Access><Secret>{secret}</Secret><Role>user</Role></Account>");
    let a = b.ask("PATCH", "", &[], new).await?;
    match a.status {
        200..300 => Ok(true),
        409 => Ok(false),
        _ => Err(b.0.refused("a new login", &a)),
    }
}
/// Ends a login. One that is not there is no fault.
pub async fn no_account(at: &str, credentials: &Path, key: &str) -> Result<(), Fault> {
    let b = Bucket::new("delete-user", at, credentials, None)?;
    let a = b.ask("PATCH", "", &[("access", key)], String::new()).await?;
    if a.status < 300 || a.status == 404 { Ok(()) } else { Err(b.0.refused("the end of a login", &a)) }
}
fn odd() -> Fault {
    bad("the list of versions cannot be understood")
}
/// The same for uploads.
#[allow(clippy::option_option)]
fn begun(text: &str, all: &mut Vec<Upload>) -> Option<Option<(String, String)>> {
    let one = |x: &str, name: &str| tags(x, name).next().map(str::to_owned);
    for x in tags(text, "Upload") {
        let time: jiff::Timestamp = one(x, "Initiated")?.parse().ok()?;
        all.push(Upload {
            key: plain(&one(x, "Key")?)?,
            id: one(x, "UploadId").filter(|i| !i.is_empty())?,
            made: u64::try_from(time.as_millisecond()).ok()?,
            size: 0,
        });
    }
    match one(text, "IsTruncated")?.as_str() {
        "false" => Some(None),
        "true" => Some(Some((plain(&one(text, "NextKeyMarker")?)?, one(text, "NextUploadIdMarker")?))),
        _ => None,
    }
}
/// The versions of one answer, and where the next one begins. `None` if anything in it is not clear.
#[allow(clippy::option_option)]
fn page(text: &str, all: &mut Vec<Version>) -> Option<Option<(String, String)>> {
    let one = |x: &str, name: &str| tags(x, name).next().map(str::to_owned);
    for (name, mark) in [("Version", false), ("DeleteMarker", true)] {
        for x in tags(text, name) {
            let time: jiff::Timestamp = one(x, "LastModified")?.parse().ok()?;
            let v = Version {
                key: plain(&one(x, "Key")?)?,
                id: one(x, "VersionId").filter(|i| !i.is_empty())?,
                made: u64::try_from(time.as_millisecond()).ok()?,
                mark,
                latest: match one(x, "IsLatest")?.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return None,
                },
                etag: if mark { String::new() } else { plain(&one(x, "ETag")?)? },
                size: if mark { 0 } else { one(x, "Size")?.parse().ok()? },
            };
            all.push(v);
        }
    }
    match one(text, "IsTruncated")?.as_str() {
        "false" => Some(None),
        // Without a place to go on, half a list would look like a whole one.
        "true" => Some(Some((
            plain(&one(text, "NextKeyMarker")?)?,
            one(text, "NextVersionIdMarker").unwrap_or_default(),
        ))),
        _ => None,
    }
}
/// The answer has first all versions and then all marks. The identifiers of this server begin with the time.
fn sort(all: &mut [Version]) {
    all.sort_by(|a, b| {
        let newest = |v: &Version| (v.latest, v.made, v.id.clone());
        a.key.cmp(&b.key).then_with(|| newest(b).cmp(&newest(a)))
    });
}
/// The text without the marks of XML. `None` for one that we do not know.
fn plain(x: &str) -> Option<String> {
    let mut parts = x.split('&');
    let mut out = parts.next()?.to_owned();
    for p in parts {
        let (word, rest) = p.split_once(';')?;
        out.push(match word {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" | "#34" => '"',
            "apos" | "#39" => '\'',
            _ => return None,
        });
        out += rest;
    }
    Some(out)
}
fn policy(bucket: &str, r: &Rights<'_>) -> String {
    let arn = format!("arn:aws:s3:::{bucket}");
    let allow = |who: &[&str], what: &[&str], on: String| json!({"Effect": "Allow", "Principal": {"AWS": who}, "Action": what, "Resource": on});
    let both = [r.login, r.reader];
    let mut list = allow(&both, &["s3:ListBucket", "s3:ListBucketVersions"], arn.clone());
    list["Condition"] = json!({"StringLike": {"s3:prefix": [format!("{DATA}/*")]}});
    let mut rules = vec![
        list,
        allow(&both, &["s3:GetObject", "s3:GetObjectVersion"], format!("{arn}/{DATA}/*")),
        allow(&both, &["s3:GetObject"], format!("{arn}/server/status")),
    ];
    if r.write {
        // `DeleteObject` hides a file. To remove a version is another right, and nobody has it.
        let write = ["s3:PutObject", "s3:DeleteObject", "s3:AbortMultipartUpload"];
        rules.push(allow(&[r.login], &write, format!("{arn}/{DATA}/*")));
    }
    if r.note {
        // Whoever writes backups must not say that they are good.
        rules.push(allow(&[r.reader], &["s3:PutObject"], format!("{arn}/good/{DATA}/*")));
    }
    json!({"Version": "2012-10-17", "Statement": rules}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    const PAGE: &str = "<ListVersionsResult><Name>b</Name><IsTruncated>false</IsTruncated>\
        <Version><Size>7</Size><ETag>&#34;1&#34;</ETag><IsLatest>false</IsLatest><Key>o/a&amp;b</Key>\
        <LastModified>2026-12-20T10:00:00Z</LastModified><VersionId>01A</VersionId></Version>\
        <Version><Size>7</Size><ETag>&#34;2&#34;</ETag><IsLatest>false</IsLatest><Key>o/a&amp;b</Key>\
        <LastModified>2026-12-21T10:00:00.5Z</LastModified><VersionId>01B</VersionId></Version>\
        <DeleteMarker><IsLatest>true</IsLatest><Key>o/a&amp;b</Key>\
        <LastModified>2026-12-21T10:00:00.5Z</LastModified><VersionId>01C</VersionId></DeleteMarker>\
        </ListVersionsResult>";
    #[test]
    fn reads_the_versions_in_their_order() {
        let mut all = vec![];
        assert_eq!(page(PAGE, &mut all), Some(None));
        sort(&mut all);
        assert_eq!(all.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["01C", "01B", "01A"]);
        assert!(all[0].mark && all[0].latest && all[1].etag == "\"2\"" && all[2].key == "o/a&b");
        assert_eq!(all[1].made - all[2].made, 86_400_500);
    }
    #[test]
    fn half_an_answer_is_none() {
        for (cut, by) in [
            ("<IsTruncated>false</IsTruncated>", ""),
            ("<IsTruncated>false</IsTruncated>", "<IsTruncated>true</IsTruncated>"),
            ("<VersionId>01A</VersionId>", ""),
            ("<VersionId>01A</VersionId>", "<VersionId></VersionId>"),
            ("<IsLatest>true</IsLatest>", ""),
            ("2026-12-20T10:00:00Z", "yesterday"),
            ("&#34;1", "&#x34;1"),
        ] {
            assert_eq!(page(&PAGE.replacen(cut, by, 1), &mut vec![]), None, "{cut}");
        }
    }
    #[test]
    fn only_the_reader_says_that_a_backup_is_good() {
        let of = |write, note| {
            let p = policy("orders", &Rights { login: "w", reader: "r", write, note });
            // Several attributes share the 4 KiB of ext4.
            assert!(p.len() < 1500 && !p.contains("DeleteObjectVersion"), "{}", p.len());
            serde_json::from_str::<serde_json::Value>(&p).unwrap()
        };
        let may = |p: &serde_json::Value, who: &str, what: &str, on: &str| {
            p["Statement"].as_array().unwrap().iter().any(|s| {
                let has = |k: &serde_json::Value, w: &str| k.as_array().unwrap().iter().any(|x| x == w);
                has(&s["Principal"]["AWS"], who)
                    && has(&s["Action"], what)
                    && s["Resource"] == format!("arn:aws:s3:::orders/{on}/*")
            })
        };
        let p = of(true, true);
        assert!(may(&p, "w", "s3:PutObject", "data") && may(&p, "r", "s3:PutObject", "good/data"));
        assert!(!may(&p, "w", "s3:PutObject", "good/data") && !may(&p, "r", "s3:PutObject", "data"));
        // Over its limit: restores go on, and so does the word of the weekly test.
        let p = of(false, true);
        assert!(!may(&p, "w", "s3:PutObject", "data") && !may(&p, "w", "s3:DeleteObject", "data"));
        assert!(may(&p, "w", "s3:GetObject", "data") && may(&p, "r", "s3:PutObject", "good/data"));
        assert!(!may(&of(true, false), "r", "s3:PutObject", "good/data"));
    }
    #[test]
    fn uploads_without_an_end_are_seen() {
        let x = "<R><IsTruncated>true</IsTruncated><NextKeyMarker>data/a</NextKeyMarker>\
            <NextUploadIdMarker>7</NextUploadIdMarker><Upload><Key>data/a</Key><UploadId>7</UploadId>\
            <Initiated>2026-12-20T10:00:00Z</Initiated></Upload></R>";
        let mut all = vec![];
        assert_eq!(begun(x, &mut all), Some(Some(("data/a".into(), "7".into()))));
        assert_eq!((all[0].id.as_str(), all.len()), ("7", 1));
        assert_eq!(begun(&x.replace("<UploadId>7</UploadId>", ""), &mut vec![]), None);
        assert_eq!(begun(&x.replace("<NextUploadIdMarker>7</NextUploadIdMarker>", ""), &mut vec![]), None);
    }
}
