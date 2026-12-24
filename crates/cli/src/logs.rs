//! `logs` of a whole service: all copies at once, each line with the copy that wrote it. A copy that starts later is
//! followed too, so a rollout can be watched.
use crate::{Out, SHORT, advice, ask, show::clean, sockets, unexpected, usage};
use kermanich_model::Value;
use kermanich_proto::{
    client::{Reply, Request},
    node::SessionEvent,
    wire,
};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Write},
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinSet};

/// More copies at once would only be a stream that nobody reads.
const MOST: usize = 50;
/// How often new copies are looked for.
const LOOK: Duration = Duration::from_secs(2);

pub struct Of {
    pub namespace: String,
    pub label: String,
    pub container: Option<String>,
    pub tail: u32,
    pub follow: bool,
    pub times: bool,
}
/// One line of one copy.
struct Line {
    copy: String,
    at: u64,
    error: bool,
    bytes: Vec<u8>,
}

/// Copies whose output is worth reading, with the names under which their lines stand. The names are as short as
/// they can be without two of them being the same.
fn names(copies: &[Value]) -> BTreeMap<String, String> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).unwrap_or("").to_owned();
    let ids: Vec<String> = copies
        .iter()
        .filter(|c| !["Assigned", "Waiting", "Gone"].contains(&text(c, "state").as_str()))
        .map(|c| text(c, "id"))
        .collect();
    let longest = ids.iter().map(String::len).max().unwrap_or(0);
    // The front of an ID is the time, and copies that start together have the same.
    let end = |id: &String, n: usize| id[id.len().saturating_sub(n)..].to_owned();
    let n = (5..=longest)
        .find(|n| {
            ids.iter().map(|i| end(i, *n)).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
        })
        .unwrap_or(longest);
    ids.iter().map(|i| (i.clone(), end(i, n))).collect()
}

pub async fn run(o: Of) -> Out {
    let copies = async || match ask(copies_of(&o), SHORT).await? {
        Reply::Copies(c) => Ok(c),
        _ => Err(unexpected()),
    };
    let mut known: HashMap<String, String> = HashMap::new();
    let (to, mut lines) = mpsc::channel::<Line>(256);
    let mut tasks: JoinSet<Result<(), kermanich_proto::Fault>> = JoinSet::new();
    let begin = |tasks: &mut JoinSet<_>, copy: &str, tail: u32| {
        tasks.spawn(read(copy.to_owned(), of_copy(&o, copy, tail, o.follow), to.clone()));
    };
    let first = names(&copies().await?);
    if first.is_empty() {
        return Err(kermanich_proto::Fault::new("NotFound", format!("{} has no copy that ran", o.label))
            .fix(format!("kermanich why {}", o.label)));
    }
    if first.len() > MOST {
        return Err(usage(format!("{} has {} copies, and this shows at most {MOST}", o.label, first.len()))
            .fix("name one with --copy, see `kermanich get`"));
    }
    for (id, name) in &first {
        begin(&mut tasks, id, o.tail);
        known.insert(id.clone(), name.clone());
    }
    if !o.follow {
        // What they wrote in the past, in the order of the time.
        drop(to);
        let mut all = vec![];
        while let Some(l) = lines.recv().await {
            all.push(l);
        }
        all.sort_by_key(|l| l.at);
        for l in &all {
            if !print(l, &known, o.times) {
                break;
            }
        }
        let mut bad = 0;
        while let Some(r) = tasks.join_next().await {
            if let Ok(Err(f)) = r {
                eprintln!("{}", clean(&f.text));
                bad = 1;
            }
        }
        return Ok((String::new(), bad));
    }
    let mut look = tokio::time::interval(LOOK);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            Some(l) = lines.recv() => {
                if !print(&l, &known, o.times) {
                    return Ok((String::new(), 0));
                }
            }
            _ = tokio::signal::ctrl_c() => return Ok((String::new(), 0)),
            _ = look.tick() => {
                // A core that is away for a moment ends nothing here.
                let Ok(now) = copies().await else { continue };
                for (id, name) in names(&now) {
                    if !known.contains_key(&id) && tasks.len() < MOST {
                        eprintln!("-- {name} has started");
                        // From its first line on: nobody has seen any of them.
                        begin(&mut tasks, &id, 100_000);
                        known.insert(id, name);
                    }
                }
                while let Some(r) = tasks.try_join_next() {
                    if let Ok(Err(f)) = r {
                        eprintln!("-- {}", clean(&f.text));
                    }
                }
            }
        }
    }
}
/// The last lines of all copies that there are now, for a report.
pub async fn past(o: &Of) -> Result<String, kermanich_proto::Fault> {
    let Reply::Copies(copies) = ask(copies_of(o), SHORT).await? else { return Err(unexpected()) };
    let all = names(&copies);
    let (to, mut lines) = mpsc::channel::<Line>(256);
    let mut tasks = JoinSet::new();
    for id in all.keys().take(MOST) {
        tasks.spawn(read(id.clone(), of_copy(o, id, o.tail, false), to.clone()));
    }
    drop(to);
    let mut got = vec![];
    while let Some(l) = lines.recv().await {
        got.push(l);
    }
    got.sort_by_key(|l| l.at);
    let mut out = String::new();
    for l in got {
        if all.len() > 1 {
            out += &format!("{}  ", all.get(&l.copy).map_or("?", String::as_str));
        }
        out += &String::from_utf8_lossy(&l.bytes);
    }
    // What can be read is worth more than a complaint about a copy that is just going.
    while let Some(r) = tasks.join_next().await {
        if let (Ok(Err(f)), true) = (r, out.is_empty()) {
            return Err(f);
        }
    }
    Ok(out)
}
fn of_copy(o: &Of, copy: &str, tail: u32, follow: bool) -> Request {
    Request::Logs {
        namespace: o.namespace.clone(),
        label: o.label.clone(),
        container: o.container.clone(),
        copy: Some(copy.to_owned()),
        tail,
        follow,
    }
}
fn copies_of(o: &Of) -> Request {
    Request::Copies { namespace: o.namespace.clone(), label: o.label.clone() }
}
async fn read(copy: String, q: Request, to: mpsc::Sender<Line>) -> Result<(), kermanich_proto::Fault> {
    let mut a = wire::ask::<_, Reply>(&sockets().join("client.sock"), &q).await.map_err(advice)?;
    // An old agent may cut a line into several pieces, so whole lines are put together here.
    let mut rest: [Vec<u8>; 2] = Default::default();
    while let Some(r) = a.next().await? {
        match r {
            Reply::Session(SessionEvent::Output { error, bytes, at }) => {
                let b = &mut rest[usize::from(error)];
                b.extend(bytes);
                while let Some(n) = b.iter().position(|b| *b == b'\n') {
                    let bytes = b.drain(..=n).collect();
                    if to.send(Line { copy: copy.clone(), at, error, bytes }).await.is_err() {
                        return Ok(());
                    }
                }
            }
            Reply::Session(SessionEvent::Ended { .. }) => break,
            Reply::Done(_) => {}
            _ => return Err(unexpected()),
        }
    }
    for (n, mut bytes) in rest.into_iter().enumerate().filter(|r| !r.1.is_empty()) {
        bytes.push(b'\n');
        let _ = to.send(Line { copy: copy.clone(), at: u64::MAX, error: n == 1, bytes }).await;
    }
    Ok(())
}
/// `false`: nobody reads any more.
fn print(l: &Line, names: &HashMap<String, String>, times: bool) -> bool {
    let mut b = vec![];
    // With a single copy every line is from that one.
    if names.len() > 1 {
        b.extend(format!("{}  ", names.get(&l.copy).map_or("?", String::as_str)).into_bytes());
    }
    if times && (1..u64::MAX).contains(&l.at) {
        b.extend(format!("{}  ", crate::show::time(l.at)).into_bytes());
    }
    b.extend(&l.bytes);
    match l.error {
        true => io::stderr().write_all(&b).is_ok(),
        false => io::stdout().write_all(&b).and_then(|()| io::stdout().flush()).is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_copy_has_a_short_name_of_its_own() {
        let c = |id: &str, state: &str| Value::map([("id", id.into()), ("state", state.into())]);
        let n =
            names(&[c("01k9abcde11111", "Running"), c("01k9abcde21111", "Running"), c("01k9x", "Assigned")]);
        assert_eq!(n.values().collect::<Vec<_>>(), ["11111", "21111"]);
        let n = names(&[c("01k9a0000000", "Running"), c("01k9b0000000", "Running")]);
        assert_eq!(n["01k9a0000000"], "a0000000");
        assert!(names(&[]).is_empty());
    }
}
