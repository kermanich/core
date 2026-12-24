//! Which installation a command talks to. Somebody with a key to a real one and a VM to try things in must never
//! have to guess.
use crate::{SHORT, What, ask, remote, show::clean};
use crate::{
    SecretCommand, SourceCommand, accounts::CloudCommand, approve::ApproverCommand,
    authority::AuthorityCommand, backup::BackupCommand, ci::CiCommand, cluster::*, operate::*,
    release::ReleaseCommand, remote::KeyCommand, signin::PersonCommand, updates::UpdatesCommand,
};
use kermanich_model::Value;
use kermanich_proto::client::{Reply, Request};

/// `this machine`, or where the key of this computer leads.
pub fn words() -> String {
    if remote::vm().is_some() {
        return "the VM of `kermanich dev`".into();
    }
    if remote::SOCKETS.get().is_none() {
        return match std::env::var("KERMANICH_RUN") {
            Ok(p) => format!("this machine ({})", clean(&p)),
            Err(_) => "this machine".into(),
        };
    }
    let folder = remote::folder().unwrap_or_default();
    let at = std::fs::read_to_string(folder.join("last")).unwrap_or_default();
    let at = if at.trim().is_empty() { "another machine".into() } else { clean(at.trim()) };
    format!("{at}, with the key in {}", folder.display())
}

/// Before a change somewhere else than on this machine: where it goes. On the error output, so that nothing
/// which reads the answer of a command finds it there. A program that asks for JSON knows its place.
pub async fn say(what: &What, json: bool) {
    if json || !changes(what) {
        return;
    }
    let near = remote::SOCKETS.get().is_none();
    // No answer is no reason to stop here: the command itself says that better.
    if let Ok(Reply::Status(v)) = ask(Request::Status, SHORT).await {
        let name = v.get("installation").and_then(Value::as_text).map(clean).unwrap_or_default();
        let test = v.get("mode").and_then(Value::as_text) == Some(kermanich_proto::mode::TEST);
        match (test, near) {
            (true, true) => eprintln!("This goes to the test installation `{name}`"),
            (true, false) => eprintln!("This goes to the test installation `{name}`: {}", words()),
            (false, false) => eprintln!("This goes to the installation `{name}`: {}", words()),
            (false, true) => {}
        }
    }
}

/// Every command is named here, so that nobody adds one without thinking about it.
fn changes(what: &What) -> bool {
    match what {
        What::Apply { .. }
        | What::Sync { .. }
        | What::Exec { .. }
        | What::Run { .. }
        | What::Secret(SecretCommand::Set { .. })
        | What::Cancel { .. }
        | What::Connect(_)
        | What::Claim(_)
        | What::Rollout(_)
        | What::Workflow(WorkflowCommand::Run { .. })
        | What::Undelete(_)
        | What::Operate { .. }
        | What::Source(SourceCommand::Accept { .. }) => true,
        What::Approve(a) => !a.print,
        What::Patch(c) => c.changes(),
        What::Env(c) => c.changes(),
        What::Answer { choice, .. } => choice.is_some(),
        What::Approver(c) => !matches!(c, ApproverCommand::List),
        What::Node(NodeCommand::Power(c)) => !matches!(c, PowerCommand::List | PowerCommand::Check { .. }),
        What::Node(c) => !matches!(c, NodeCommand::List | NodeCommand::Health { .. }),
        What::Storage(StorageCommand::Ceph(c)) => !matches!(c, CephCommand::List),
        What::Member(c) => !matches!(c, MemberCommand::List | MemberCommand::Check),
        What::Role(c) => !matches!(c, RoleCommand::List),
        What::Share(c) => !matches!(c, ShareCommand::List),
        What::Limit(c) => !matches!(c, LimitCommand::List { .. }),
        What::Updates { what } => !matches!(what, None | Some(UpdatesCommand::List)),
        What::Alert { what } => !matches!(what, None | Some(AlertCommand::List)),
        What::Identity { what } => !matches!(what, None | Some(IdentityCommand::Files { .. })),
        What::Authority { what } => {
            matches!(what, Some(AuthorityCommand::New { .. } | AuthorityCommand::Use { .. }))
        }
        What::Key(c) => {
            matches!(c, KeyCommand::Add { .. } | KeyCommand::Administrator { .. } | KeyCommand::Remove { .. })
        }
        What::Person(c) => !matches!(c, PersonCommand::List),
        What::Backup(c) => !matches!(c, BackupCommand::List | BackupCommand::Check { .. }),
        What::Ci(c) => matches!(c, CiCommand::Allow { .. } | CiCommand::Forget { .. }),
        What::Cloud(c) => !matches!(
            c,
            CloudCommand::Start(_) | CloudCommand::Left(_) | CloudCommand::Price(_) | CloudCommand::Costs(_)
        ),
        What::Release(
            ReleaseCommand::List { .. } | ReleaseCommand::Get { .. } | ReleaseCommand::Check { .. },
        ) => false,
        // It is about a machine outside of every installation.
        What::BackupServer(_) => false,
        What::Setup(_)
        | What::Upgrade(_)
        | What::Uninstall(_)
        | What::Machine(_)
        | What::Status { .. }
        | What::Doctor { .. }
        | What::Import { .. }
        | What::Init(_)
        | What::Schema(_)
        | What::Check(_)
        | What::Plan(_)
        | What::Get { .. }
        | What::Explain { .. }
        | What::Why { .. }
        | What::History { .. }
        | What::Logs { .. }
        | What::Sign(_)
        | What::Operations { .. }
        | What::Workflow(WorkflowCommand::Runs { .. })
        | What::Signin(_)
        | What::Store(_)
        | What::Ui { .. }
        | What::Fmt { .. }
        | What::Id
        | What::Completion(_)
        | What::Man(_)
        | What::Complete(_)
        | What::Dev(_)
        | What::Machine_ { .. }
        | What::Inside(_)
        | What::RotateAudit { .. } => false,
    }
}
