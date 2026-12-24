//! `kermanich cloud connect` and `disconnect`: which account of AWS this installation may use. The rights are a
//! CloudFormation file that a person applies with their own login. That login never comes here.
//!
//! What AWS needs is known to the engine of AWS alone, so this asks its program for the file.
use crate::{
    Out,
    cluster::cluster,
    cost,
    show::clean,
    unexpected,
    upgrade::{How, Site, agreed},
    usage,
};
use clap::{Args, Subcommand, ValueEnum};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cloud::{CloudReply, CloudRequest, CloudStatus},
    cluster::{ClusterReply, ClusterRequest},
    secrets::{self, BROKER},
    wire,
};
use kermanich_setup::{
    accounts::{Connection, Proof, is_account},
    units::LIB,
};
use serde_json::{Value as Json, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::io::AsyncWriteExt;

#[derive(Subcommand)]
pub enum CloudCommand {
    /// The first machines in an empty account: writes a CloudFormation file with a network and one or three bare
    /// machines, and the command with which a person applies it. Runs anywhere, also on a laptop.
    Start(Start),
    /// Connect an account: writes the file with the rights that a person applies there, and tells every member.
    /// Reading only, until you say `--write`. Can be repeated, also to change the rights.
    Connect(Connect),
    /// Forget an account on every member, and say how its rights are taken back. Deletes nothing in it.
    Disconnect(Disconnect),
    /// What kermanich has made in an account and is still there. Before you leave it, and after.
    ///
    /// Exit code: 0 nothing is left, 2 something is there, 1 an error, and then nobody knows.
    Left(cost::LeftIn),
    /// What the files of a target would cost a month, against what is there now. Makes nothing.
    Price(cost::PriceOf),
    /// What the connected accounts have cost, by day and by service.
    Costs(cost::Costs),
}
/// Network and first machines. The same for everybody, what differs are its parameters.
const START: &str = include_str!("aws/start.yaml");
#[derive(Args)]
pub struct Start {
    /// `aws`
    cloud: String,
    /// Name of the installation, such as `prod`.
    #[arg(long)]
    installation: String,
    #[arg(long)]
    region: String,
    /// 1 or 3. Three survive the loss of a zone. One can become three later.
    #[arg(long, default_value_t = 3)]
    members: u8,
    /// Type of the machines, such as `t4g.medium` or `m7i.large`. It has to fit `--processor`.
    #[arg(long, default_value = "t4g.medium")]
    machine: String,
    #[arg(long, default_value = "arm64", value_parser = ["arm64", "amd64"])]
    processor: String,
    /// File with your public key for SSH.
    #[arg(long, value_name = "FILE")]
    ssh_key: PathBuf,
    /// From where SSH is allowed, such as `192.0.2.7/32`.
    #[arg(long, value_name = "ADDRESSES")]
    ssh_from: String,
    /// Cheap spot machines that AWS can stop at any time. Not for data that you need.
    #[arg(long)]
    trial: bool,
    /// Where to write the file.
    #[arg(long, value_name = "FILE")]
    file: Option<PathBuf>,
}
#[derive(Args)]
pub struct Connect {
    /// `aws`
    cloud: String,
    /// Its number, 12 digits.
    #[arg(long)]
    account: String,
    /// Where the file is applied. The rights count in all regions.
    #[arg(long)]
    region: String,
    /// Also allow to change things.
    #[arg(long)]
    write: bool,
    /// Folder with files whose types need rights too, such as targets/prod. Can be repeated.
    #[arg(long, value_name = "FOLDER")]
    from: Vec<PathBuf>,
    /// Service, such as `dynamodb`, that roles made by kermanich may use. Can be repeated.
    #[arg(long, value_name = "SERVICE", requires = "write")]
    also: Vec<String>,
    /// While machines and disks that exist are taken over: the writer may mark every one of the account as ours.
    #[arg(long, requires = "write")]
    take_over: bool,
    /// How the members prove who they are. Without it: `machine` if all of them run in AWS, otherwise `certificate`.
    #[arg(long)]
    proof: Option<Way>,
    /// Where to write the file with the rights.
    #[arg(long, value_name = "FILE")]
    file: Option<PathBuf>,
    #[command(flatten)]
    how: How,
}
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Way {
    /// The role of the machine in AWS.
    Machine,
    /// A certificate of this installation, for an hour (IAM Roles Anywhere).
    Certificate,
}
#[derive(Args)]
pub struct Disconnect {
    /// `aws`
    cloud: String,
    #[arg(long)]
    account: String,
    /// Where the file with the rights was applied.
    #[arg(long)]
    region: String,
    #[command(flatten)]
    how: How,
}

pub async fn run(c: CloudCommand) -> Out {
    match c {
        CloudCommand::Start(s) => start(s),
        CloudCommand::Connect(c) => connect(c).await,
        CloudCommand::Disconnect(c) => disconnect(c).await,
        CloudCommand::Left(l) => cost::left(l).await,
        CloudCommand::Price(p) => cost::price(p).await,
        CloudCommand::Costs(c) => cost::costs(c).await,
    }
}
/// These words go into a command that a person copies.
pub fn aws(cloud: &str, region: &str) -> Result<(), Fault> {
    if cloud != "aws" {
        return Err(usage(format!("`{}`: only `aws` can be used here", clean(cloud))));
    }
    if region.is_empty() || !region.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(usage(format!("`{}` is no region. One is eu-central-1", clean(region))));
    }
    Ok(())
}
fn start(s: Start) -> Out {
    aws(&s.cloud, &s.region)?;
    let small = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    let i = &s.installation;
    if !i.starts_with(|c: char| c.is_ascii_lowercase()) || i.len() > 40 || !i.bytes().all(small) {
        return Err(usage(
            "the name of an installation has small letters, digits and `-`, at most 40, such as `prod`",
        ));
    }
    if ![1, 3].contains(&s.members) {
        return Err(usage("1 or 3 members. Two stop as soon as one of them is gone"));
    }
    if !s.machine.bytes().all(|b| small(b) || b == b'.') || !s.machine.contains('.') {
        return Err(usage(format!("`{}` is no type of a machine. One is t4g.medium", clean(&s.machine))));
    }
    let from = s
        .ssh_from
        .split_once('/')
        .and_then(|(a, n)| Some((a.parse::<std::net::Ipv4Addr>().ok()?, n.parse::<u8>().ok()?)));
    let Some((_, bits @ 0..=32)) = from else {
        return Err(usage(format!("`{}` are no addresses. One is 192.0.2.7/32", clean(&s.ssh_from))));
    };
    let name = s.ssh_key.display();
    let key = std::fs::read_to_string(&s.ssh_key).map_err(|e| usage(format!("{name}: {e}")))?;
    // Without its comment, which can be a name of a person.
    let key: Vec<&str> = key.split_whitespace().take(2).collect();
    let body = |k: &str| k.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
    let key = match key[..] {
        ["ssh-ed25519" | "ssh-rsa", k] if body(k) => key.join(" "),
        _ => {
            return Err(usage(format!("{name} is no public key that AWS takes"))
                .fix("`ssh-keygen -t ed25519` makes one. The file ends with .pub"));
        }
    };
    let file = s.file.unwrap_or_else(|| format!("kermanich-{i}-start.yaml").into());
    let file = file.display();
    std::fs::write(file.to_string(), START).map_err(|e| Fault::new("CannotWrite", format!("{file}: {e}")))?;
    let (region, stack) = (&s.region, format!("kermanich-{i}-start"));
    let mut t = format!(
        "{file} has a network, {} bare with Debian 13, and a role for them that may do nothing yet.\n",
        if s.members == 1 { "one machine" } else { "three machines in three zones," }
    );
    if bits == 0 {
        t += "  note: SSH will be open to the whole internet\n";
    }
    if s.trial {
        t += "  note: AWS can stop these machines at any time, and nothing protects them against deleting\n";
    }
    t += &format!(
        "A person with administrator rights in the account applies it, on any machine with their login. From then on \
         it costs money:\n  aws cloudformation deploy --region {region} --stack-name {stack} --capabilities \
         CAPABILITY_NAMED_IAM --template-file {file} --parameter-overrides Installation={i} Members={} Processor={} \
         InstanceType={} SshFrom={} Trial={} 'SshKey={key}'\nThe addresses of the machines, in the network and \
         public:\n  aws cloudformation describe-stacks --region {region} --stack-name {stack} --query \
         'Stacks[0].Outputs' --output table\nThen set up kermanich on them like on machines of your own. The user for SSH is \
         `admin`, and the empty disk for `--store-disk` is the smaller one in `lsblk`.\n",
        s.members,
        s.processor,
        s.machine,
        s.ssh_from,
        if s.trial { "yes" } else { "no" },
    );
    Ok((t, 0))
}
fn begin(cloud: &str, account: &str, region: &str) -> Result<String, Fault> {
    aws(cloud, region)?;
    is_account(account).map_err(|f| usage(f.text))?;
    if !rustix::process::geteuid().is_root() {
        return Err(Fault::new("NotRoot", "this needs root, on a member").fix("sudo kermanich cloud …"));
    }
    Ok(kermanich_setup::member::installation()?.0)
}
/// Names of the machines that run a core. Only they talk to AWS.
async fn members(site: &Site) -> Result<Vec<String>, Fault> {
    let ClusterReply::Members(m) = cluster(ClusterRequest::Members).await? else { return Err(unexpected()) };
    Ok(m.into_iter().map(|m| m.name).filter(|n| site.hosts.contains_key(n)).collect())
}

async fn connect(c: Connect) -> Out {
    let installation = begin(&c.cloud, &c.account, &c.region)?;
    let site = Site::find(c.how.clone()).await?;
    let members = members(&site).await?;
    let way = match c.proof {
        Some(w) => w,
        None => way(&site, &members).await?,
    };
    let mut has_role = false;
    let (proof, broker) = match way {
        Way::Machine => {
            let role = role(&site, &members).await?;
            // The one that an earlier file has made is in the next one as well, or AWS would delete it.
            let own = role.is_empty() || role.ends_with("-member") && role.starts_with("kermanich-");
            let role = if own { role } else { format!("arn:aws:iam::{}:role/{role}", c.account) };
            has_role = !role.is_empty();
            (json!({"machine": {"role": if own { "" } else { &role }}}), None)
        }
        Way::Certificate => {
            let socket = crate::sockets().join("courier.sock");
            let a = wire::call::<_, secrets::Reply>(&socket, &secrets::Request::Authority).await?;
            let secrets::Reply::Authority { ca, broker } = a else { return Err(unexpected()) };
            (json!({"certificate": {"authority": ca, "name": BROKER, "uri": broker}}), Some(broker))
        }
    };
    let mut kinds = in_use(&status().await?, &c.account)?;
    let used = kinds.len();
    for f in &c.from {
        kinds_in(f, &mut kinds)?;
    }
    let options = json!({
        "account": c.account, "installation": installation, "kinds": kinds, "write": c.write,
        "takeOver": c.take_over, "also": c.also, "way": proof,
    });
    let a = access(&options).await?;
    let text = |k: &str| a[k].as_str().map(str::to_owned).ok_or_else(unexpected);
    let (stack, stem) = (text("stack")?, text("stem")?);
    let file = c.file.clone().unwrap_or_else(|| format!("{stack}.json").into());
    let at = |e: std::io::Error| Fault::new("CannotWrite", format!("{}: {e}", file.display()));
    std::fs::write(&file, text("file")?).map_err(at)?;

    let does = if c.write { "read and change what is there" } else { "read" };
    let mut plan =
        format!("The rights are in {}: {} may {does} in {}.\n", file.display(), installation, c.account);
    match &broker {
        Some(b) => {
            plan += &format!("Members show a certificate for one hour with the name {b}. No key is stored.\n")
        }
        None => plan += "Members use the role of their machine. No key is stored.\n",
    }
    if used > 0 {
        plan += &format!(
            "  note: with rights for the {used} types of AWS that objects in this account have now\n"
        );
    }
    for n in a["notes"].as_array().into_iter().flatten().filter_map(Json::as_str) {
        plan += &format!("  note: {}\n", clean(n));
    }
    if !c.write {
        plan +=
            "  note: this file allows no changes. If an earlier one did, applying this one takes that back\n";
    }
    plan += &format!("Members that are told about the account: {}\n", members.join(", "));
    if c.how.plan {
        return Ok((plan, 0));
    }
    agreed(&plan, c.how.yes)?;
    let proof = match way {
        Way::Machine => Proof::Machine,
        Way::Certificate => Proof::Certificate { region: c.region.clone(), alias: stem.clone() },
    };
    let to =
        Connection { account: c.account.clone(), reader: text("reader")?, writer: text("writer")?, proof };
    tell(&site, &members, &format!("machine connect {}", to.words().join(" "))).await?;

    let (account, region) = (&c.account, &c.region);
    let mut next = format!(
        "Every member knows the account. Now a person with administrator rights in it applies the file, on any \
         machine with their login:\n  aws cloudformation deploy --region {region} --stack-name {stack} \
         --capabilities CAPABILITY_NAMED_IAM --template-file {}\n",
        file.display()
    );
    if way == Way::Machine && !has_role {
        next += &format!(
            "Then each member gets its role, once:\n  aws ec2 associate-iam-instance-profile --region <its region> \
             --instance-id <its ID> --iam-instance-profile Name={stem}-member\n"
        );
    }
    next += &format!("Check it with:\n  kermanich doctor aws --account {account} --region {region}\n");
    Ok((next, 0))
}
/// Machines tell in their firmware who made them.
async fn way(site: &Site, members: &[String]) -> Result<Way, Fault> {
    let mut inside = 0;
    for m in members {
        let maker = site.run(m, "cat /sys/class/dmi/id/sys_vendor 2>/dev/null || true", 30).await;
        let maker = maker.map_err(|e| unreached(m, &e))?;
        inside += usize::from(maker.trim() == "Amazon EC2");
    }
    Ok(if inside == members.len() && inside > 0 { Way::Machine } else { Way::Certificate })
}
/// The role that all these machines have in AWS. Empty: none has one.
async fn role(site: &Site, members: &[String]) -> Result<String, Fault> {
    let mut found = BTreeSet::new();
    for m in members {
        let r = site.run(m, &format!("{LIB}/kermanich-broker-aws role"), 30).await;
        found.insert(r.map_err(|e| unreached(m, &e))?.trim().to_owned());
    }
    match found.len() {
        0 | 1 => Ok(found.pop_first().unwrap_or_default()),
        _ => {
            let all: Vec<String> =
                found.iter().map(|r| if r.is_empty() { "none".into() } else { clean(r) }).collect();
            Err(Fault::new(
                "TwoRoles",
                format!("the members have different roles in AWS: {}", all.join(", ")),
            )
            .fix("give all of them the same instance profile, then run the command again"))
        }
    }
}
fn unreached(machine: &str, why: &str) -> Fault {
    Fault::new("NotReached", format!("{machine}: {why}"))
        .fix("correct that and run the same command again. `--at NAME=HOST`, `--user` and `--ssh` say how to get there")
}
/// All of them, or it says which one is missing. Doing it twice does no harm.
async fn tell(site: &Site, members: &[String], line: &str) -> Result<(), Fault> {
    let mut bad = Vec::new();
    for m in members {
        if let Err(e) = site.run(m, &format!("{LIB}/kermanich {line}"), 120).await {
            bad.push(format!("{m}: {e}"));
        }
    }
    match bad.is_empty() {
        true => Ok(()),
        false => Err(unreached("not every member was told", &bad.join("; "))),
    }
}
async fn access(options: &Json) -> Result<Json, Fault> {
    let folder = std::env::var("KERMANICH_PROGRAMS").unwrap_or_else(|_| LIB.into());
    let program = Path::new(&folder).join("kermanich-engine-aws");
    let bad = |e: String| Fault::new("NoEngine", format!("{}: {e}", program.display()));
    let mut c = tokio::process::Command::new(&program);
    c.arg("access").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut c = c.spawn().map_err(|e| {
        bad(e.to_string())
            .fix("these programs have no part for AWS. `kermanich upgrade` with a release brings it")
    })?;
    if let Some(mut i) = c.stdin.take() {
        i.write_all(options.to_string().as_bytes()).await.map_err(|e| bad(e.to_string()))?;
    }
    let o = c.wait_with_output().await.map_err(|e| bad(e.to_string()))?;
    if !o.status.success() {
        return Err(Fault::new("NoRights", clean(String::from_utf8_lossy(&o.stderr).trim())));
    }
    serde_json::from_slice(&o.stdout).map_err(|e| bad(e.to_string()))
}
async fn status() -> Result<CloudStatus, Fault> {
    match crate::ask(Request::Cloud(CloudRequest::Status), 20.0).await? {
        Reply::Cloud(CloudReply::Status(s)) => Ok(s),
        _ => Err(unexpected()),
    }
}
/// Types of the objects that are in the account already. A new file without them would take their rights away.
fn in_use(s: &CloudStatus, account: &str) -> Result<BTreeSet<String>, Fault> {
    let here = || s.accounts.iter().filter(|a| a.place.account == account);
    if here().any(|a| a.objects > 0 && a.kinds.is_empty()) {
        return Err(Fault::new("OldCore", "the core does not say which types of AWS are in use")
            .fix("finish the upgrade on every member, then run this again"));
    }
    Ok(here().flat_map(|a| a.kinds.clone()).collect())
}
/// Types of AWS that the files in a folder name.
fn kinds_in(folder: &Path, kinds: &mut BTreeSet<String>) -> Result<(), Fault> {
    let at = |e: &dyn std::fmt::Display| usage(format!("{}: {e}", folder.display()));
    for e in std::fs::read_dir(folder).map_err(|e| at(&e))? {
        let p = e.map_err(|e| at(&e))?.path();
        let kind = std::fs::symlink_metadata(&p).map_err(|e| at(&e))?.file_type();
        if kind.is_dir() && !p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b".")) {
            kinds_in(&p, kinds)?;
        } else if kind.is_file() && p.extension().is_some_and(|e| e == "yaml" || e == "yml") {
            let name = p.display().to_string();
            let text = std::fs::read(&p).map_err(|e| usage(format!("{name}: {e}")))?;
            let docs = kermanich_file::parse(&name, &text).map_err(|e| usage(e.to_string()))?;
            let all = docs.iter().filter_map(|d| d.value.get("kind").and_then(Value::as_text));
            kinds.extend(all.filter(|k| k.starts_with("AWS::")).map(str::to_owned));
            // A group of machines that join by themselves makes a role for them.
            let role = |v: &Value| {
                let named = v.get("spec.aws.role").and_then(Value::as_text).is_some_and(|r| !r.is_empty());
                named && v.get("kind").and_then(Value::as_text) == Some("NodeGroup")
            };
            if docs.iter().any(|d| role(&d.value)) {
                kinds.extend(["AWS::IAM::Role", "AWS::IAM::InstanceProfile"].map(str::to_owned));
            }
        }
    }
    Ok(())
}

async fn disconnect(c: Disconnect) -> Out {
    let installation = begin(&c.cloud, &c.account, &c.region)?;
    let site = Site::find(c.how.clone()).await?;
    let members = members(&site).await?;
    let s = status().await?;
    let mut plan = format!("{} forgets the account {}. Nothing in it is changed.\n", installation, c.account);
    for a in s.accounts.iter().filter(|a| a.place.account == c.account) {
        plan += &format!(
            "  {} still names it, with {} objects in {}. Nobody looks after them any more\n",
            clean(&a.folder),
            a.objects,
            clean(&a.place.region)
        );
    }
    plan += &format!("Members that are told: {}\n", members.join(", "));
    if c.how.plan {
        return Ok((plan, 0));
    }
    agreed(&plan, c.how.yes)?;
    // The names of the stack follow from the installation alone.
    let way = json!({"machine": {"role": ""}});
    let a =
        access(&json!({"account": c.account, "installation": installation, "kinds": [], "way": way})).await?;
    let stack = a["stack"].as_str().ok_or_else(unexpected)?;
    tell(&site, &members, &format!("machine disconnect {}", c.account)).await?;
    Ok((
        format!(
            "No member uses the account any more. The rights end when a person with administrator rights deletes \
             the stack:\n  aws cloudformation delete-stack --region {0} --stack-name {stack}\n  aws \
             cloudformation wait stack-delete-complete --region {0} --stack-name {stack}\nIf that fails, roles \
             that kermanich made still have its boundary. Delete these first:\n  aws iam list-roles \
             --path-prefix /kermanich/{installation}/\n",
            c.region
        ),
        0,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names<'a>(v: &'a Value, refs: &mut Vec<&'a str>, texts: &mut Vec<&'a str>) {
        match v {
            Value::List(l) => l.iter().for_each(|v| names(v, refs, texts)),
            Value::Map(m) => {
                for (k, v) in m {
                    match (&**k, v) {
                        ("Ref" | "Condition", Value::Text(t)) => refs.push(t),
                        ("DependsOn", Value::Text(t)) => refs.push(t),
                        ("DependsOn", Value::List(l)) => refs.extend(l.iter().filter_map(Value::as_text)),
                        ("Fn::GetAtt" | "Fn::If", Value::List(l)) => {
                            refs.extend(l.first().and_then(Value::as_text));
                            names(v, refs, texts);
                        }
                        ("Fn::Sub", Value::Text(t)) => texts.push(t),
                        _ => names(v, refs, texts),
                    }
                }
            }
            _ => {}
        }
    }
    #[test]
    fn the_file_for_the_first_machines_names_only_what_is_in_it() {
        let docs = kermanich_file::parse("start.yaml", START.as_bytes()).unwrap();
        let d = &docs[0].value;
        let known: BTreeSet<&str> = ["Parameters", "Conditions", "Resources"]
            .iter()
            .filter_map(|p| d.get(p)?.as_map())
            .flat_map(|m| m.keys().map(|k| &**k))
            .collect();
        let (mut refs, mut texts) = (vec![], vec![]);
        names(d, &mut refs, &mut texts);
        let inside = |t: &'static str| t.split("${").skip(1).filter_map(|p| p.split(['}', '.']).next());
        let texts: Vec<&'static str> = texts.iter().map(|t| &*t.to_string().leak()).collect();
        let all: Vec<&str> = refs.into_iter().chain(texts.into_iter().flat_map(inside)).collect();
        assert!(all.len() > 60, "{}", all.len());
        for r in all {
            assert!(known.contains(r) || r.starts_with("AWS::"), "{r} is not in the file");
        }
        assert!(START.len() < 51_200, "AWS takes a longer one only from a bucket");
    }
    #[test]
    fn the_command_for_the_first_machines() {
        let d = std::env::temp_dir().join(format!("kermanich-start-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let key = d.join("k.pub");
        std::fs::write(&key, "ssh-ed25519 AAAAC3Nz somebody@example.com\n").unwrap();
        let s = |members, from: &str| Start {
            cloud: "aws".into(),
            installation: "prod".into(),
            region: "eu-central-1".into(),
            members,
            machine: "t4g.medium".into(),
            processor: "arm64".into(),
            ssh_key: key.clone(),
            ssh_from: from.into(),
            trial: false,
            file: Some(d.join("start.yaml")),
        };
        let (t, _) = start(s(3, "192.0.2.7/32")).unwrap();
        assert!(
            t.contains("--stack-name kermanich-prod-start") && t.contains("'SshKey=ssh-ed25519 AAAAC3Nz'"),
            "{t}"
        );
        assert!(!t.contains("somebody") && !t.contains("note:"), "{t}");
        assert!(start(s(1, "0.0.0.0/0")).unwrap().0.contains("open to the whole internet"));
        assert_eq!(std::fs::read_to_string(d.join("start.yaml")).unwrap(), START);
        for bad in [s(2, "192.0.2.7/32"), s(3, "192.0.2.7"), s(3, "192.0.2.7/33"), s(3, "$(id)/32")] {
            assert!(start(bad).is_err());
        }
        let bad = Start { machine: "t4g.medium;id".into(), ..s(3, "192.0.2.7/32") };
        assert!(start(bad).is_err());
        std::fs::write(&key, "ssh-ed25519 'AAAA'").unwrap();
        assert!(start(s(3, "192.0.2.7/32")).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn rights_of_what_is_there_are_not_taken_away() {
        use kermanich_proto::cloud::{AccountUse, Place};
        let with = |account: &str, objects: u32, kinds: &[&str]| AccountUse {
            place: Place { cloud: "aws".into(), account: account.into(), region: "eu-central-1".into() },
            folder: "targets/a".into(),
            manage: true,
            correct: false,
            objects,
            oldest_look: 0,
            kinds: kinds.iter().map(|k| (*k).into()).collect(),
            missing: vec![],
        };
        let s = |accounts| CloudStatus { accounts, ..Default::default() };
        let all = s(vec![
            with("1", 1, &["AWS::SQS::Queue"]),
            with("1", 2, &["AWS::KMS::Key"]),
            with("1", 0, &[]),
            with("2", 1, &["AWS::SNS::Topic"]),
        ]);
        let got: Vec<_> = in_use(&all, "1").unwrap().into_iter().collect();
        assert_eq!(got, ["AWS::KMS::Key", "AWS::SQS::Queue"]);
        assert_eq!(in_use(&s(vec![with("1", 3, &[])]), "1").unwrap_err().code, "OldCore");
        assert!(in_use(&all, "3").unwrap().is_empty());
    }
    #[test]
    fn types_of_a_folder() {
        let d = std::env::temp_dir().join(format!("kermanich-kinds-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a/.git")).unwrap();
        std::fs::write(d.join("a/x.yaml"), "kind: AWS::SQS::Queue\nname: q\n---\nkind: Service\nname: s\n")
            .unwrap();
        std::fs::write(d.join("y.yml"), "kind: AWS::DynamoDB::Table\nname: t\n").unwrap();
        std::fs::write(d.join("a/.git/z.yaml"), "kind: AWS::KMS::Key\n").unwrap();
        std::fs::write(d.join("notes.txt"), "kind: AWS::KMS::Key\n").unwrap();
        let mut k = BTreeSet::new();
        kinds_in(&d, &mut k).unwrap();
        assert_eq!(k.into_iter().collect::<Vec<_>>(), ["AWS::DynamoDB::Table", "AWS::SQS::Queue"]);
        std::fs::write(d.join("g.yaml"), "kind: NodeGroup\nname: g\nspec: {aws: {role: web}}\n").unwrap();
        let mut k = BTreeSet::new();
        kinds_in(&d, &mut k).unwrap();
        assert!(k.contains("AWS::IAM::Role") && k.contains("AWS::IAM::InstanceProfile"), "{k:?}");
        std::fs::write(d.join("bad.yaml"), "kind: [").unwrap();
        assert!(kinds_in(&d, &mut BTreeSet::new()).is_err(), "a file that cannot be read is not left out");
        std::fs::remove_dir_all(d).unwrap();
    }
}
