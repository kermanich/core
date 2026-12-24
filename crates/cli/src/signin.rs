//! Signing in from this computer through the console, and the people who come from the sign-in provider.
use crate::{
    Out, ask,
    cluster::cluster,
    remote,
    show::{age, clean, table, time},
    unexpected, usage,
};
use clap::{Args, Subcommand};
use kermanich_model::units;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest},
    signin::{self, PeopleView, PersonChange, Provider},
};
use std::time::Duration;

#[derive(Args)]
pub struct SignIn {
    /// Only the first time: what the console shows under "Another computer". It says where the cores are.
    token: Option<String>,
    /// Sign this computer out.
    #[arg(long, conflicts_with = "token")]
    out: bool,
}
pub async fn sign_in(c: SignIn, json: bool) -> Out {
    let key = remote::new_key()?;
    if let Some(t) = &c.token {
        remote::use_token(t)?;
    }
    if !remote::open().await? {
        return Err(usage("this computer does not know where the cores are")
            .fix("kermanich signin <what the console shows under \"Another computer\">"));
    }
    let call = async |q| match ask(Request::SignIn(q), 30.0).await {
        Ok(Reply::SignIn(r)) => Ok(r),
        Ok(_) => Err(unexpected()),
        Err(f) => Err(f),
    };
    if c.out {
        call(signin::Request::Leave { key }).await?;
        return Ok(("This computer is signed out.\n".into(), 0));
    }
    let name = std::process::Command::new("uname").arg("-n").output().map(|o| o.stdout).unwrap_or_default();
    let name = String::from_utf8_lossy(&name).trim().to_owned();
    let (mut shown, began) = (String::new(), std::time::Instant::now());
    loop {
        match call(signin::Request::Computer { key, name: name.clone() }).await? {
            signin::Reply::Allowed { person, until } => {
                return Ok(match json {
                    true => (format!("{:#}\n", serde_json::json!({"person": person, "until": until})), 0),
                    false => (format!("You are {} here until {}.\n", clean(&person), time(until)), 0),
                });
            }
            // Another one after an election. The code before works no more.
            signin::Reply::Waits { code, address } if code != shown => {
                eprintln!(
                    "Sign in at {}, choose \"Another computer\", and type:\n\n  {}\n\nThe console shows the key of this computer, which is {}.\nWaiting…",
                    clean(&address),
                    clean(&code),
                    key.fingerprint()
                );
                shown = code;
            }
            signin::Reply::Waits { .. } => {}
            _ => return Err(unexpected()),
        }
        if began.elapsed() > Duration::from_secs(600) {
            return Err(Fault::new("Timeout", "nobody has typed the code within 10 minutes"));
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[derive(Subcommand)]
pub enum PersonCommand {
    /// The sign-in provider, who has come from it, and who waits.
    List,
    /// Whoever got this code at the console is this person from now on. Without a role they see nothing.
    Accept {
        code: String,
        /// How they are called here, in roles and in the audit log.
        #[arg(long = "as")]
        name: String,
    },
    /// Signed out at once, on every computer, and cannot sign in.
    Block { name: String },
    /// They may sign in again.
    Unblock { name: String },
    /// Forget them. Take their roles away first.
    Remove { name: String },
    /// Let people sign in with an OpenID Connect provider. Whoever is signed in there is not yet somebody
    /// here: an owner accepts them, or a group has a role (`role grant group:<name> …`).
    Provider(ProviderArgs),
    /// Nobody signs in with a provider any more. Everybody who did is signed out.
    NoProvider,
}
#[derive(Args)]
pub struct ProviderArgs {
    /// https://accounts.google.com
    #[arg(long)]
    issuer: String,
    /// The client ID that the provider gave.
    #[arg(long)]
    client: String,
    /// The `Secret` with the client secret, such as Secret/signin.
    #[arg(long)]
    secret: String,
    #[arg(long, default_value = "client-secret")]
    key: String,
    /// Namespace of the secret.
    #[arg(short, long, default_value = "/")]
    namespace: String,
    /// Address of the console. At the provider, `<address>/signin` is the redirect address.
    #[arg(long)]
    console: String,
    /// Name of the claim that lists groups. Google has none.
    #[arg(long)]
    groups: Option<String>,
    /// Only people with this claim, such as hd=example.com for one company at Google. Can be repeated.
    #[arg(long, value_name = "CLAIM=TEXT")]
    require: Vec<String>,
    /// How long one sign-in lasts.
    #[arg(long = "for", default_value = "12h")]
    time: String,
}
pub async fn people(c: PersonCommand, json: bool) -> Out {
    let change = |name, change| ClusterRequest::ChangePerson { name, change };
    let mut next = None;
    let q = match c {
        PersonCommand::List => ClusterRequest::People,
        PersonCommand::Accept { code, name } => {
            next = Some(first_role(&name));
            change(name, PersonChange::Accept { code })
        }
        PersonCommand::Block { name } => change(name, PersonChange::Block),
        PersonCommand::Unblock { name } => change(name, PersonChange::Unblock),
        PersonCommand::Remove { name } => change(name, PersonChange::Remove),
        PersonCommand::NoProvider => ClusterRequest::SetProvider(None),
        PersonCommand::Provider(a) => {
            let require = a.require.iter().map(|r| r.split_once('=').map(|(k, v)| (k.into(), v.into())));
            let require = require.collect::<Option<Vec<_>>>();
            ClusterRequest::SetProvider(Some(Box::new(Provider {
                issuer: a.issuer,
                client: a.client,
                secret: (crate::path(&a.namespace), a.secret, a.key),
                groups: a.groups,
                require: require.ok_or_else(|| usage("write --require CLAIM=TEXT"))?,
                console: a.console,
                session_ms: units::duration(&a.time)
                    .ok_or_else(|| usage(format!("`{}` is no time, such as 12h", a.time)))?,
            })))
        }
    };
    let ClusterReply::People(p) = cluster(q).await? else { return Err(unexpected()) };
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&p).map_err(|e| usage(e.to_string()))?), 0));
    }
    Ok((next.unwrap_or_default() + &show(&p), 0))
}
/// The narrow form: whoever copies the line gives away no more than they read.
pub(crate) fn first_role(name: &str) -> String {
    format!(
        "They see nothing before they have a role:\n\n  kermanich role grant {name} viewer --namespace /<namespace>\n\n\
         Without --namespace the role counts for everything in this installation.\n\n"
    )
}
fn show(p: &PeopleView) -> String {
    let Some(x) = &p.provider else {
        return "people sign in with `kermanich ui` or a key: there is no sign-in provider\n".into();
    };
    let mut o = format!("provider  {} (client {})\n", clean(&x.issuer), clean(&x.client));
    o += &format!("redirect  {}/signin\n", clean(&x.console));
    o += &format!("lasts     {}\n", kermanich_control::why::duration(x.session_ms));
    if let Some(g) = &x.groups {
        o += &format!("groups    from the claim `{}`\n", clean(g));
    }
    for (k, v) in &x.require {
        o += &format!("only      {} = {}\n", clean(k), clean(v));
    }
    if let Some(w) = &p.wrong {
        o += &format!("nobody can sign in yet: {}\n", clean(w));
    }
    if !p.people.is_empty() {
        let mut rows =
            vec![["PERSON", "AT THE PROVIDER", "GROUPS", "LAST", "SIGNED IN"].map(str::to_owned).to_vec()];
        rows.extend(p.people.iter().map(|p| {
            let last = if p.last == 0 { "never".into() } else { format!("{} ago", age(p.last)) };
            let on = match (p.blocked, p.sessions + p.computers) {
                (true, _) => "blocked".into(),
                (_, 0) => "no".into(),
                _ => format!("{} browsers, {} computers", p.sessions, p.computers),
            };
            vec![clean(&p.name), clean(&p.label), clean(&p.groups.join(", ")), last, on]
        }));
        o += &format!("\n{}", table(&rows));
    }
    for w in &p.waiting {
        o += &format!(
            "\n{} waits since {}, with the code {}:\n\n  kermanich person accept {} --as <name>\n",
            if w.label.is_empty() { "somebody".into() } else { clean(&w.label) },
            age(w.since),
            clean(&w.code),
            clean(&w.code)
        );
    }
    o
}
