//! `kermanich import aws --terraform`: what a root module of Terraform has made, and how it changes hands.
//!
//! It reads the output of `terraform show -json`. That text holds secrets, so it is read here, on the computer of the
//! person, and only addresses and identifiers go any further.
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    cloud::{ImportReport, Place, same_identifier},
};
use serde_json::Value as Json;
use std::{collections::BTreeMap, sync::OnceLock};

const TABLE: &str = include_str!("aws/terraform.yaml");

/// A row of the table.
struct Row {
    kind: String,
    /// It sets something on an object of `kind`, and is none itself.
    part: bool,
    id: String,
    back: String,
    and: Option<(String, String)>,
}
fn table() -> &'static BTreeMap<String, Row> {
    static T: OnceLock<BTreeMap<String, Row>> = OnceLock::new();
    T.get_or_init(|| rows(TABLE).expect("a test reads it"))
}
fn rows(text: &str) -> Option<BTreeMap<String, Row>> {
    let docs = kermanich_file::parse("terraform.yaml", text.as_bytes()).ok()?;
    let word = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).map(str::to_owned);
    let row = |v: &Value| {
        let part = v.get("part").is_some();
        let id = word(v, "id").unwrap_or_else(|| "{id}".into());
        let and = match v.get("and") {
            Some(a) => Some((word(a, "kind")?, word(a, "id")?)),
            None => None,
        };
        let back = word(v, "back").unwrap_or_else(|| id.clone());
        Some(Row { kind: word(v, if part { "part" } else { "kind" })?, part, id, back, and })
    };
    docs.first()?.value.as_map()?.iter().map(|(k, v)| Some((k.clone(), row(v)?))).collect()
}

/// `{a}/{b}` with the attributes of a resource. `None`: one of them is empty.
fn fill(form: &str, values: &Json) -> Option<String> {
    let mut out = String::new();
    let mut rest = form;
    while let Some((before, after)) = rest.split_once('{') {
        let (name, after) = after.split_once('}')?;
        out += before;
        rest = after;
        let (name, may_miss) = name.strip_suffix('?').map_or((name, false), |n| (n, true));
        let word = name.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        let value = match &values[word] {
            Json::String(s) if !s.is_empty() => s.clone(),
            Json::Number(n) => n.to_string(),
            _ if may_miss => continue,
            _ => return None,
        };
        out += &name[..name.len() - word.len()];
        out += &value;
    }
    Some(out + rest)
}

/// One object that Terraform keeps, or a part of one.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub address: String,
    pub kind: String,
    pub id: String,
    pub part: bool,
    /// For `terraform import`, if it can be imported.
    pub back: Option<String>,
}
#[derive(Debug, Default, PartialEq)]
pub struct State {
    pub kept: Vec<Kept>,
    /// What stays in Terraform, and why.
    pub stays: Vec<(String, String)>,
}

/// Reads what `terraform show -json` or `tofu show -json` prints.
pub fn read(text: &str, place: &Place) -> Result<State, Fault> {
    let no =
        |t: &str| Fault::new("NoState", t).fix("terraform show -json | kermanich import aws … --terraform -");
    // The error of the parser would repeat a piece of the text, and that can be a secret.
    let j: Json =
        serde_json::from_str(text).map_err(|_| no("this is not what `terraform show -json` prints"))?;
    if !j["planned_values"].is_null() {
        return Err(no("this is a plan and not the state"));
    }
    if !j["format_version"].as_str().is_some_and(|v| v.starts_with("1.")) {
        return Err(no("this is not what `terraform show -json` prints, or a newer form of it"));
    }
    let mut out = State::default();
    let mut modules = vec![&j["values"]["root_module"]];
    while let Some(m) = modules.pop() {
        modules.extend(m["child_modules"].as_array().into_iter().flatten());
        for r in m["resources"].as_array().into_iter().flatten() {
            // Only `managed` ones were made. Data sources were only read.
            if r["mode"] == "managed" {
                resource(r, place, &mut out)
                    .ok_or_else(|| no("a resource in it has no address or no type"))?;
            }
        }
    }
    if out == State::default() {
        return Err(no("there is no resource in it"));
    }
    out.kept.sort_by(|a, b| a.address.cmp(&b.address));
    out.stays.sort();
    Ok(out)
}
fn resource(r: &Json, place: &Place, out: &mut State) -> Option<()> {
    let (address, kind, v) = (r["address"].as_str()?.to_owned(), r["type"].as_str()?, &r["values"]);
    let mut stays = |why: &str| {
        out.stays.push((address.clone(), why.into()));
        Some(())
    };
    if !r["deposed_key"].is_null() {
        return stays("Terraform has replaced it and still has to delete it");
    }
    if !kind.starts_with("aws_") {
        return stays("not from the provider `aws`");
    }
    // One state can have several providers for several accounts. An ARN says where something is.
    let arn: Vec<&str> = v["arn"].as_str().unwrap_or_default().split(':').collect();
    let other = |x: Option<&str>, ours: &str| x.is_some_and(|x| !x.is_empty() && x != ours);
    if other(arn.get(3).copied(), &place.region)
        || other(arn.get(4).copied(), &place.account)
        || other(v["region"].as_str(), &place.region)
    {
        return stays("in another account or region. That is another target");
    }
    let Some(row) = table().get(kind) else {
        return stays("kermanich does not know this type of Terraform");
    };
    let Some(id) = fill(&row.id, v) else {
        return stays(
            "the state does not say which one it is, or it has a form that kermanich does not know",
        );
    };
    let back = (row.back != "-").then(|| fill(&row.back, v)).flatten();
    let one = Kept { address: address.clone(), kind: row.kind.clone(), id, part: row.part, back };
    if let Some((kind, id)) = &row.and
        && let Some(id) = fill(id, v)
    {
        out.kept.push(Kept { kind: kind.clone(), id, ..one.clone() });
    }
    out.kept.push(one);
    Some(())
}
impl State {
    /// Kinds and identifiers for the core. Nothing else of the state leaves this computer.
    pub fn wanted(&self) -> Vec<(String, String)> {
        let mut all: Vec<_> =
            self.kept.iter().filter(|k| !k.part).map(|k| (k.kind.clone(), k.id.clone())).collect();
        all.sort();
        all.dedup();
        all
    }
    /// What leaves Terraform with these files, by address with the object here, and everything that stays.
    pub fn hand_over(&self, r: &ImportReport) -> HandOver {
        let mut why: BTreeMap<&str, String> = BTreeMap::new();
        for (l, text) in [
            (&r.unreadable, "could not be read"),
            (&r.made_by_cloud, "AWS has made it itself"),
            (&r.others, "belongs to another installation of kermanich"),
            (&r.secrets, "has a value that looks like a secret"),
        ] {
            why.extend(l.iter().map(|(id, more)| {
                (id.as_str(), if more.is_empty() { text.into() } else { format!("{text}: {more}") })
            }));
        }
        let label = |k: &Kept| {
            let one = r.imported.iter().find(|i| i.kind == k.kind && same_identifier(&i.identifier, &k.id));
            let Some(i) = one else {
                let text = why.iter().find(|(id, _)| {
                    id.split_once(' ').is_some_and(|(kind, id)| kind == k.kind && same_identifier(id, &k.id))
                });
                return Err(text.map_or("it is not in the account".into(), |x| x.1.clone()));
            };
            let label = format!("{}/{}", i.kind, i.name);
            if r.not_empty.iter().any(|(o, _)| *o == label) {
                return Err("a plan of it would change something".into());
            }
            Ok(label)
        };
        let mut out = HandOver { stays: self.stays.clone(), ..Default::default() };
        let mut by: BTreeMap<&str, Vec<&Kept>> = BTreeMap::new();
        self.kept.iter().for_each(|k| by.entry(&k.address).or_default().push(k));
        for (address, all) in by {
            // Two objects in one resource go together or not at all.
            match all.iter().map(|k| label(k)).collect::<Result<Vec<_>, _>>() {
                Ok(l) => out.goes.push(Goes {
                    address: address.into(),
                    to: l.join(" and "),
                    part: all[0].part,
                    back: all[0].back.clone(),
                }),
                Err(why) if all[0].part => {
                    let text = format!("a part of {} {}, and that stays: {why}", all[0].kind, all[0].id);
                    out.stays.push((address.into(), text));
                }
                Err(why) => out.stays.push((address.into(), why)),
            }
        }
        out.stays.sort();
        out
    }
}
#[derive(Debug, PartialEq)]
pub struct Goes {
    pub address: String,
    pub to: String,
    pub part: bool,
    pub back: Option<String>,
}
#[derive(Debug, Default, PartialEq)]
pub struct HandOver {
    pub goes: Vec<Goes>,
    pub stays: Vec<(String, String)>,
}
/// For a shell, whatever is in it.
fn quoted(t: &str) -> String {
    format!("'{}'", t.replace('\'', r"'\''"))
}
/// For a text in a file of Terraform, whatever is in it.
fn text(t: &str) -> String {
    let t = t.replace('\\', r"\\").replace('"', "\\\"").replace("${", "$${").replace("%{", "%%{");
    format!("\"{}\"", t.replace('\n', "\\n"))
}
impl HandOver {
    /// A script for the folder of the root module.
    pub fn leave(&self, folder: &str) -> String {
        let mut o = format!(
            "#!/bin/sh\n\
             # Takes out of the state of Terraform what kermanich has in {folder}. Nothing changes in AWS.\n\
             #\n\
             # 1. Delete the blocks of these resources in the code, but do not apply that.\n\
             # 2. Run this in the folder of the root module. For OpenTofu: TERRAFORM=tofu sh <this file>\n\
             # 3. At the end stands a plan. It has to say that nothing changes. If it wants to create or destroy\n\
             #    something, do not apply it: a block is still there, or one is missing.\n\
             set -eu\n\
             tf=\"${{TERRAFORM:-terraform}}\"\n\
             # The way back. It holds secrets, so put it into a safe place.\n\
             umask 077\n\
             before=\"terraform-before-$(date +%Y%m%d-%H%M%S).tfstate\"\n\
             \"$tf\" state pull > \"$before\"\n\
             [ -s \"$before\" ]\n\n",
            folder = one_line(folder)
        );
        for part in self.goes.chunks(50) {
            o += "\"$tf\" state rm";
            part.iter().for_each(|g| o += &format!(" \\\n  {}", quoted(&g.address)));
            o += "\n";
        }
        o + "\n\"$tf\" plan\n"
    }
    /// Blocks that give everything back to Terraform.
    pub fn back(&self, folder: &str) -> String {
        let mut o = format!(
            "# The way back from kermanich ({}) to Terraform.\n\
             #\n\
             # 1. Write `manage: false` into target.yaml and apply that. From then on kermanich writes nothing there.\n\
             # 2. Bring the blocks of the resources back into the code, and put this file beside them.\n\
             # 3. Write this into the provider, or Terraform wants to remove our tags:\n\
             #      ignore_tags {{ key_prefixes = [\"kermanich:\"] }}\n\
             # 4. `terraform plan` has to say that it imports and changes nothing. Then apply it, and delete this file.\n\
             # 5. Write `retire: true` into target.yaml and apply that. Because of `manage: false` kermanich only\n\
             #    forgets these objects and deletes nothing. For many at once it wants a signature: `kermanich status`.\n",
            one_line(folder)
        );
        for g in &self.goes {
            o += &match &g.back {
                Some(id) => {
                    format!("\nimport {{\n  to = {}\n  id = {}\n}}\n", one_line(&g.address), text(id))
                }
                None => format!(
                    "\n# {}: how this one is imported, or if it can be, stands in the guide of the provider.\n",
                    one_line(&g.address)
                ),
            };
        }
        o
    }
}
fn one_line(t: &str) -> String {
    t.replace(|c: char| c.is_control(), " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::cloud::Imported;
    use serde_json::json;

    fn place() -> Place {
        Place { cloud: "aws".into(), account: "123456789012".into(), region: "eu-central-1".into() }
    }
    fn resource(address: &str, values: Json) -> Json {
        let kind = address.rsplit_once('.').unwrap().0.rsplit('.').next().unwrap();
        json!({"address": address, "mode": "managed", "type": kind, "values": values})
    }
    fn state(root: Vec<Json>, child: Vec<Json>) -> String {
        json!({"format_version": "1.0", "values": {"root_module": {
            "resources": root, "child_modules": [{"address": "module.m", "resources": child}]}}})
        .to_string()
    }
    #[test]
    fn the_table_can_be_read() {
        let t = rows(TABLE).unwrap();
        assert!(t.len() > 80 && t["aws_s3_bucket_versioning"].part && !t["aws_vpc"].part);
        // A part belongs to something that can be taken over at all.
        for (name, r) in t.iter().filter(|r| r.1.part) {
            assert!(t.values().any(|w| !w.part && w.kind == r.kind), "{name}");
        }
    }
    #[test]
    fn forms_are_filled_and_a_gap_is_no_empty_text() {
        let v = json!({"a": "x", "n": 80, "no": null, "empty": ""});
        assert_eq!(fill("{a}|{n}", &v).unwrap(), "x|80");
        assert_eq!(fill("{a}{_no?}{,n?}{empty?}", &v).unwrap(), "x,80");
        assert_eq!((fill("{a}{no}", &v), fill("{empty}", &v), fill("{gone}", &v)), (None, None, None));
    }
    #[test]
    fn what_goes_and_what_stays() {
        let arn = "arn:aws:kms:us-east-1:123456789012:key/k";
        let text = state(
            vec![
                resource("aws_vpc.main", json!({"id": "vpc-1"})),
                resource("aws_kms_key.far", json!({"arn": arn, "key_id": "k"})),
                resource("random_password.db", json!({"result": "a-made-up-value"})),
                resource("aws_cloudwatch_event_rule.r", json!({"name": "r"})),
                json!({"address": "data.aws_ami.x", "mode": "data", "type": "aws_ami", "values": {}}),
                resource("aws_iam_role_policy.p", json!({"role": "lost", "name": "p"})),
                resource("aws_iam_role.lost", json!({"name": "lost"})),
            ],
            vec![
                resource("module.m.aws_s3_bucket.b", json!({"bucket": "it's"})),
                resource("module.m.aws_s3_bucket_versioning.b", json!({"bucket": "it's"})),
            ],
        );
        let s = read(&text, &place()).unwrap();
        assert!(!format!("{s:?}").contains("a-made-up-value"));
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let want =
            [pair("AWS::EC2::VPC", "vpc-1"), pair("AWS::IAM::Role", "lost"), pair("AWS::S3::Bucket", "it's")];
        assert_eq!(s.wanted(), want);
        let got = |kind: &str, name: &str, id: &str| Imported {
            kind: kind.into(),
            name: name.into(),
            identifier: id.into(),
        };
        let r = ImportReport {
            imported: vec![got("AWS::EC2::VPC", "main", "vpc-1"), got("AWS::S3::Bucket", "b", "it's")],
            unreadable: vec![pair("AWS::IAM::Role lost", "AccessDenied")],
            ..Default::default()
        };
        let h = s.hand_over(&r);
        let goes: Vec<_> = h.goes.iter().map(|g| (g.address.as_str(), g.to.as_str(), g.part)).collect();
        let bucket = "AWS::S3::Bucket/b";
        assert_eq!(
            goes,
            [
                ("aws_vpc.main", "AWS::EC2::VPC/main", false),
                ("module.m.aws_s3_bucket.b", bucket, false),
                ("module.m.aws_s3_bucket_versioning.b", bucket, true)
            ]
        );
        // The data source was never made, so nobody has to know about it.
        let stays: Vec<_> = h.stays.iter().map(|x| x.0.as_str()).collect();
        let want = [
            "aws_cloudwatch_event_rule.r",
            "aws_iam_role.lost",
            "aws_iam_role_policy.p",
            "aws_kms_key.far",
            "random_password.db",
        ];
        assert_eq!(stays, want);
        assert_eq!(h.stays[1].1, "could not be read: AccessDenied");
        let (leave, back) = (h.leave("targets/a"), h.back("targets/a"));
        assert!(leave.contains("state rm \\\n  'aws_vpc.main' \\\n") && !leave.contains("lost"), "{leave}");
        assert!(back.contains("to = module.m.aws_s3_bucket_versioning.b\n  id = \"it's\""), "{back}");
        // What a plan would change stays, and its parts with it.
        let h = s.hand_over(&ImportReport { not_empty: vec![pair(bucket, "x")], ..r });
        assert_eq!(h.goes.len(), 1);
    }
    #[test]
    fn nothing_in_a_state_can_leave_its_quotes() {
        let g = |a: &str, id: &str| Goes {
            address: a.into(),
            to: String::new(),
            part: false,
            back: Some(id.into()),
        };
        let one = g("aws_vpc.a[\"x'; echo out #\"]", "a\"${file(\"x\")}\\");
        let h = HandOver { goes: vec![one], stays: vec![] };
        assert!(h.leave("t").contains(r#"'aws_vpc.a["x'\''; echo out #"]'"#), "{}", h.leave("t"));
        assert!(h.back("t").contains(r#"id = "a\"$${file(\"x\")}\\""#), "{}", h.back("t"));
        assert!(!h.leave("a\necho out").contains("\necho"));
    }
    #[test]
    fn something_else_than_a_state_is_refused_and_not_repeated() {
        let plan = json!({"format_version": "1.2", "planned_values": {}}).to_string();
        let file = json!({"version": 4, "resources": []}).to_string();
        for t in ["", "w0rd", "{\"a\": w0rd}", &plan, &file, &state(vec![], vec![])] {
            let f = read(t, &place()).unwrap_err();
            assert!(f.code == "NoState" && !f.text.contains("w0rd"), "{f:?}");
        }
    }
}
