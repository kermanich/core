//! The driver, on the Mac: makes three VMs, builds a cluster in them, breaks them and looks.
//! Every phase prints PASS or FAIL for each check. The exit code is the number of failed checks.
use serde_json::Value;
use std::{
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use tokio::{process::Command, time::sleep};

const VMS: [usize; 3] = [1, 2, 3];
/// Addresses that stay when a VM gets another one from Lima.
fn address(i: usize) -> String {
    format!("10.77.0.{i}")
}
fn vm(i: usize) -> String {
    format!("kerm-cluster-{i}")
}
fn out() -> PathBuf {
    std::env::var_os("KERM_OUT").map(PathBuf::from).expect("KERM_OUT: folder with the Linux programs")
}
fn here() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().into()
}

async fn run_for(seconds: u64, c: &mut Command) -> Result<String, String> {
    let c = c.stdin(Stdio::null()).kill_on_drop(true).output();
    let o = tokio::time::timeout(Duration::from_secs(seconds), c).await;
    let o = o.map_err(|_| format!("no end within {seconds} s"))?.map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    if o.status.success() {
        return Ok(text);
    }
    let e = String::from_utf8_lossy(&o.stderr);
    let e: Vec<&str> = e.lines().filter(|l| !l.contains("level=")).collect();
    Err(format!("{}{}", text, e.join("\n")))
}
/// As root on a machine.
async fn on_for(seconds: u64, i: usize, line: &str) -> Result<String, String> {
    let mut c = Command::new("limactl");
    c.args(["shell", "--workdir", "/", &vm(i), "--", "sudo", "bash", "-c", line]);
    run_for(seconds, &mut c).await
}
async fn on(i: usize, line: &str) -> Result<String, String> {
    on_for(60, i, line).await
}
async fn json(i: usize, line: &str) -> Result<Value, String> {
    let t = on_for(20, i, line).await?;
    serde_json::from_str(&t).map_err(|e| format!("{line}: {e}: {t}"))
}
async fn lima(seconds: u64, args: &[&str]) -> Result<String, String> {
    run_for(seconds, Command::new("limactl").args(["--tty=false"]).args(args)).await
}

/// Several of us share a Mac. `KERM_VM_START` names a program that waits until there is memory for these VMs.
async fn start(machines: &[usize]) -> Result<String, String> {
    let names: Vec<String> = machines.iter().map(|i| vm(*i)).collect();
    if let Some(p) = std::env::var_os("KERM_VM_START") {
        return run_for(1800, Command::new(p).args(&names)).await;
    }
    for n in &names {
        lima(300, &["start", n]).await?;
    }
    Ok(String::new())
}

#[derive(Default)]
struct Test {
    failed: i32,
    since: Option<Instant>,
}
impl Test {
    fn say(&self, what: impl std::fmt::Display) {
        println!("{:7.1}  {what}", self.since.map_or(0.0, |s| s.elapsed().as_secs_f32()));
    }
    fn check(&mut self, what: &str, r: Result<String, String>) -> bool {
        match &r {
            Ok(t) => self.say(format!("PASS  {what}  {}", t.trim())),
            Err(e) => {
                self.failed += 1;
                self.say(format!("FAIL  {what}: {}", e.trim()));
            }
        }
        r.is_ok()
    }
}
/// The last reason if it never succeeds, else the seconds that it took.
async fn until(seconds: u64, mut f: impl AsyncFnMut() -> Result<String, String>) -> Result<String, String> {
    let since = Instant::now();
    loop {
        match f().await {
            Ok(t) => return Ok(format!("after {:.1} s {}", since.elapsed().as_secs_f32(), t.trim())),
            Err(e) if since.elapsed().as_secs() >= seconds => {
                return Err(format!("not within {seconds} s: {e}"));
            }
            Err(_) => sleep(Duration::from_millis(500)).await,
        }
    }
}

/// Members vote and are up to date, nodes are ready, everything wanted is done.
async fn healthy(i: usize, members: usize) -> Result<String, String> {
    let m = json(i, "kermanich member list --json").await?;
    let m = m.as_array().ok_or("no list")?;
    let fit = |m: &&Value| {
        m["votes"] == true && (m["leads"] == true || m["applied"][1].as_u64().is_some_and(|a| a < 4000))
    };
    if m.iter().filter(fit).count() != members || m.len() != members {
        return Err(format!("members: {}", Value::from(m.clone())));
    }
    let n = json(i, "kermanich node list --json").await?;
    let n = n.as_array().ok_or("no list")?;
    if n.iter().filter(|n| n["state"] == "ready").count() != members {
        let states: Vec<_> = n.iter().map(|n| format!("{} {} {}", n["name"], n["state"], n["why"])).collect();
        return Err(format!("nodes: {}", states.join("; ")));
    }
    let s = json(i, "kermanich status --json").await?;
    if s["settled"] != true {
        return Err(format!("not settled: {} {}", s["objects"], s["problems"]));
    }
    Ok(String::new())
}
/// The shop answers through the door of this machine: its proxy runs, and its keys and its tunnel are open.
async fn answers(i: usize) -> Result<String, String> {
    on(i, &format!("curl -q -sS --fail --max-time 3 -H 'Host: shop.test' http://{}/who", address(i))).await
}
/// How many power cuts the TPM of this machine took for guesses. One may be, if it came just when a key was
/// opened. After the third the TPMs of this test open nothing for 1000 s.
async fn guesses(i: usize) -> Result<String, String> {
    let line = "[ ! -e /dev/tpmrm0 ] || TPM2TOOLS_TCTI=device:/dev/tpmrm0 tpm2_getcap properties-variable \
                | awk '/PT_LOCKOUT_COUNTER/ {print $2}'";
    match on(i, line).await?.trim() {
        "" => Ok("no TPM".into()),
        n @ ("0x0" | "0x1") => Ok(n.into()),
        n => Err(format!("{n} on m{i}")),
    }
}
async fn all_answer() -> Result<String, String> {
    for i in VMS {
        answers(i).await.map_err(|e| format!("through m{i}: {e}"))?;
    }
    Ok(String::new())
}
async fn same_content(members: &[usize]) -> Result<String, String> {
    let mut all = vec![];
    for i in members {
        let t = on(*i, "kermanich member check").await?;
        all.push(t.split_once(' ').map(|x| x.1.trim().to_owned()).ok_or(t)?);
    }
    if all.windows(2).all(|w| w[0] == w[1]) { Ok(all[0].clone()) } else { Err(all.join(", ")) }
}

// ---- load ----

/// What the programs on these machines got from the shop between two moments.
struct Heard {
    good: u64,
    bad: u64,
    /// Longest time without one good answer on a machine.
    gap: f32,
    first: String,
}
async fn clock(i: usize) -> Result<u64, String> {
    on(i, "date +%s%3N").await?.trim().parse().map_err(|_| "no clock".into())
}
async fn heard(machines: &[usize], from: &[u64]) -> Result<Heard, String> {
    let mut h = Heard { good: 0, bad: 0, gap: 0.0, first: String::new() };
    for (i, from) in machines.iter().zip(from) {
        let line = format!("awk '$1 >= {from}' /var/log/kerm-load.log");
        let t = on(*i, &line).await?;
        let mut all: Vec<(u64, &str)> = t
            .lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(a, b)| Some((a.parse().ok()?, b)))
            .collect();
        all.sort();
        let mut last = *from;
        for (at, what) in &all {
            if what.starts_with("ok") {
                h.good += 1;
                h.gap = h.gap.max(at.saturating_sub(last) as f32 / 1000.0);
                last = *at;
            } else {
                h.bad += 1;
                if h.first.is_empty() {
                    h.first = format!("on {i} at {at}: {what}");
                }
            }
        }
        if let Some((at, _)) = all.last() {
            h.gap = h.gap.max(at.saturating_sub(last) as f32 / 1000.0);
        }
    }
    Ok(h)
}
/// Not one failed. A check without requests proves nothing, so it fails.
async fn quiet(machines: &[usize], from: &[u64]) -> Result<String, String> {
    let h = heard(machines, from).await?;
    match h {
        Heard { bad: 0, good, .. } if good > 20 => Ok(format!("none of {good} requests failed")),
        Heard { bad: 0, good, .. } => Err(format!("only {good} requests were sent")),
        h => Err(format!("{} of {} requests failed, first {}", h.bad, h.bad + h.good, h.first)),
    }
}
async fn clocks(machines: &[usize]) -> Vec<u64> {
    let mut v = vec![];
    for i in machines {
        v.push(clock(*i).await.unwrap_or(0));
    }
    v
}

// ---- making the machines ----

async fn machines(t: &mut Test, which: &[usize]) {
    for i in which {
        let name = vm(*i);
        let clone =
            ["clone", "kerm-base", &name, "--memory", "3", "--cpus", "4", "--network", "lima:user-v2"];
        t.check(&format!("clone {name}"), lima(300, &clone).await.map(|_| String::new()));
    }
    t.check(&format!("start {which:?}"), start(which).await.map(|_| String::new()));
    for i in which {
        prepare(t, *i).await;
    }
}
async fn up(t: &mut Test) {
    machines(t, &VMS).await;
    for i in VMS {
        for j in VMS {
            t.check(
                &format!("{i} reaches {j}"),
                on(i, &format!("ping -qc1 -W3 {}", address(j))).await.map(|_| String::new()),
            );
        }
    }
}
/// What somebody would have on a machine before: an address, a name, and programs to install.
async fn prepare(t: &mut Test, i: usize) {
    let (tool, programs) = (out().join("kerm-e2e"), out());
    let line = format!(
        r#"set -e
hostnamectl set-hostname m{i}
grep -q ' m{i}$' /etc/hosts || echo '127.0.1.1 m{i}' >> /etc/hosts
install -m 755 {tool} /usr/local/bin/kerm-e2e
# As a real server has it. An address that networkd does not know goes away when it starts again.
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p $d
printf '[Network]\nAddress={a}/24\n' > $d/address.conf
networkctl reload; networkctl reconfigure eth0
cat > /etc/systemd/system/test-registry.service <<U
[Service]
ExecStart=/usr/local/bin/kerm-e2e registry
Restart=always
[Install]
WantedBy=multi-user.target
U
systemctl daemon-reload
systemctl enable --now test-registry 2>/dev/null
mkdir -p /etc/kermanich /root/from
cp {programs}/kermanich* /root/from/
printf 'plainHttpRegistries: ["127.0.0.1:5555"]\naddress: {a}\n' > /etc/kermanich/node.yaml
command -v git >/dev/null || {{ apt-get -qq update; apt-get -qqy install git; }} >/dev/null 2>&1
[ -d /srv/shop.git ] || git init -q --bare -b main /srv/shop.git
"#,
        tool = tool.display(),
        programs = programs.display(),
        a = address(i)
    );
    t.check(&format!("prepare {}", vm(i)), on_for(400, i, &line).await);
}
/// The same commit on every machine, because a folder is the simplest repository without a server.
async fn publish(t: &mut Test, machines: &[usize], change: &str) {
    let image = on(machines[0], "kerm-e2e image").await.unwrap_or_default();
    let line = format!(
        r#"set -e
export GIT_AUTHOR_DATE='2026-12-20T00:00:00Z' GIT_COMMITTER_DATE='2026-12-20T00:00:00Z'
export GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
[ -d /root/shop ] || git clone -q /srv/shop.git /root/shop 2>/dev/null
cd /root/shop; git checkout -qB main
[ -e targets ] || {{ cp -r {repo}/. .; sed -i 's|IMAGE|{image}|' targets/dev/*.yaml; git add -A; git commit -qm first; }}
{change}
git add -A; git diff --cached --quiet || git commit -qm change; git push -q origin main; git rev-parse HEAD"#,
        repo = here().join("repo").display(),
        image = image.trim(),
    );
    let mut ids = vec![];
    for i in machines {
        ids.push(on(*i, &line).await);
    }
    let same = ids.windows(2).all(|w| w[0] == w[1]) && ids.iter().all(Result::is_ok);
    t.check("the commit is on every machine", if same { ids.remove(0) } else { Err(format!("{ids:?}")) });
    let _ = on(machines[0], "kermanich sync").await;
}
/// Calls come in the way of people: port 80 of a machine, and the host name of the Route.
async fn start_load(i: usize) -> Result<String, String> {
    let to = address(i);
    let line = format!(
        "cat > /etc/systemd/system/test-load.service <<U\n[Service]\nExecStart=/usr/local/bin/kerm-e2e load {to}:80\n\
         StandardOutput=append:/var/log/kerm-load.log\nRestart=always\n[Install]\nWantedBy=multi-user.target\nU\n\
         systemctl daemon-reload; systemctl enable --now test-load 2>/dev/null"
    );
    on(i, &line).await?;
    sleep(Duration::from_secs(4)).await;
    let from = clock(i).await?;
    sleep(Duration::from_secs(4)).await;
    quiet(&[i], &[from]).await
}

async fn one(t: &mut Test) {
    let line = format!(
        "/root/from/kermanich setup --from /root/from --installation e2e --source file:///srv/shop.git --address {} 2>&1",
        address(1)
    );
    if !t.check("setup of the first machine", on_for(600, 1, &line).await.map(|_| String::new())) {
        return;
    }
    publish(t, &[1], "").await;
    t.check("everything on one machine", until(300, async || healthy(1, 1).await).await);
    // The image of the proxy may still be on its way.
    t.check("the shop answers from outside", until(300, async || answers(1).await).await);
}
/// Token and keys go the way that a person would carry them.
async fn join(t: &mut Test, first: usize, i: usize, as_name: &str) -> bool {
    let token = on(first, &format!("kermanich member add {as_name} --json")).await;
    let token =
        token.ok().and_then(|x| serde_json::from_str::<Value>(&x).ok()?["token"].as_str().map(str::to_owned));
    let Some(token) = token else { return t.check("a token", Err("none".into())) };
    let kit =
        on(first, "kermanich member kit /root/kit >/dev/null && base64 -w0 /root/kit && rm /root/kit").await;
    let Ok(kit) = kit else { return t.check("the kit", kit) };
    let line = format!(
        "umask 077; echo {} | base64 -d > /root/kit; /root/from/kermanich setup --from /root/from --source file:///srv/shop.git \
         --address {} --kit /root/kit --member {} 2>&1; r=$?; rm -f /root/kit; exit $r",
        kit.trim(),
        address(i),
        token.trim()
    );
    let accept = async {
        loop {
            sleep(Duration::from_secs(2)).await;
            let Ok(l) = json(first, "kermanich node list --json").await else { continue };
            let n =
                l.as_array().and_then(|l| l.iter().find(|n| n["name"] == as_name && n["state"] == "joining"));
            if let Some(f) = n.and_then(|n| n["fingerprint"].as_str()).filter(|f| !f.is_empty()) {
                let _ = on(first, &format!("kermanich node accept {as_name} '{f}'")).await;
            }
        }
    };
    let r = tokio::select! { r = on_for(600, i, &line) => r, () = accept => unreachable!() };
    t.check(&format!("setup of machine {i} as {as_name}"), r.map(|_| String::new()))
}
async fn grow(t: &mut Test) {
    t.check("load on the first machine", start_load(1).await);
    sleep(Duration::from_secs(3)).await;
    let since = clocks(&[1]).await;
    for i in [2, 3] {
        publish(t, &[1, i], "").await;
        if !join(t, 1, i, &format!("m{i}")).await {
            return;
        }
    }
    t.check("1 three members, three nodes", until(300, async || healthy(1, 3).await).await);
    t.check("1 growing from one to three", quiet(&[1], &since).await);
    for i in [2, 3] {
        // The image of the proxy may still be on its way there too.
        t.check("the shop answers through another machine", until(300, async || answers(i).await).await);
        t.check("load on another machine", start_load(i).await);
    }
    t.check("1 the same content on all three", until(30, async || same_content(&VMS).await).await);
}

/// Numbered copies, each with a disk, once there are machines to spread them over.
async fn later(t: &mut Test) {
    let line = format!(
        "sed \"s|IMAGE|$(kerm-e2e image)|\" {}/later/disks.yaml > targets/dev/disks.yaml",
        here().display()
    );
    publish(t, &VMS, &line).await;
    let there = until(200, async || {
        healthy(1, 3).await?;
        disks(1).await.and_then(|d| if d.len() == 3 { Ok(String::new()) } else { Err(format!("{d:?}")) })
    });
    t.check("numbered copies with disks", there.await);
}
/// What ran on the first machine alone moves to the others by itself, ten minutes later.
async fn spread(t: &mut Test) {
    let from = clocks(&VMS).await;
    let even = until(1500, async || {
        let s = on(1, "for i in $(seq 30); do curl -q -sS --fail --max-time 3 -H 'Host: shop.test' http://10.77.0.1/who; done | awk '{print $2}' | sort -u | xargs").await?;
        if s.trim() == "m1 m2 m3" { Ok(s) } else { Err(s) }
    });
    t.check("1 the shop spreads over the new machines", even.await);
    t.check("1 whole after that", until(100, async || healthy(1, 3).await).await);
    t.check("1 spreading", quiet(&VMS, &from).await);
}

// ---- breaking ----

const CUT: &str = "nft 'add table inet cut; add chain inet cut i { type filter hook input priority -300; }; \
    add chain inet cut o { type filter hook output priority -300; }; \
    add rule inet cut i ip saddr 10.77.0.0/24 drop; add rule inet cut o ip daddr 10.77.0.0/24 drop'";
const PROGRAMS: &str = "kermanich-core openbao kermanich-courier kermanich-node";

async fn boot(i: usize) -> Result<String, String> {
    until(120, async || on_for(10, i, "true").await).await
}
/// What the writer wrote last, as machine `i` shows it.
async fn label(i: usize) -> Result<Option<u64>, String> {
    let l = json(i, "kermanich node list --json").await?;
    let m = l.as_array().and_then(|l| l.iter().find(|n| n["name"] == "m1"));
    Ok(m.and_then(|m| m["labels"]["n"].as_str()?.parse().ok()))
}
/// How busy this Mac is: VMs without CPU look like broken ones.
async fn load() -> String {
    let o = tokio::process::Command::new("sysctl").args(["-n", "vm.loadavg"]).output().await;
    let o = o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    o.split(' ').nth(1).unwrap_or("?").to_owned()
}
/// Whether a program grows over time.
async fn memory(t: &Test) {
    for i in VMS {
        let line = "for p in kermanich-core kermanich-node kermanich-courier openbao kermanich-ui; do \
            echo -n \"$p $(ps -o rss= -C $p | sort -n | tail -1 | awk '{print int($1/1024)}')  \"; done";
        t.say(format!("m{i} uses MiB: {}", on(i, line).await.unwrap_or_else(|e| e).trim()));
    }
}
async fn faults(t: &mut Test, rounds: u64, seed: u64) {
    let mut rng = fastrand::Rng::with_seed(seed);
    t.say(format!("{rounds} faults, seed {seed}"));
    // Counting goes on where an earlier part ended. Its high number would hide a change that is lost now.
    let before = match label(1).await {
        Ok(n) => n.unwrap_or(0),
        Err(e) => {
            t.check("2 the last change is readable before the faults", Err(e));
            return;
        }
    };
    let confirmed = Arc::new(AtomicU64::new(before));
    memory(t).await;
    let (down, stop) = (Arc::new(Mutex::new(None::<usize>)), Arc::new(AtomicBool::new(false)));
    // A label is the register. Every change that somebody was told is done has to be there at the end.
    let writer = {
        let (confirmed, down, stop) = (confirmed.clone(), down.clone(), stop.clone());
        tokio::spawn(async move {
            let mut n = before;
            let mut waits = Duration::ZERO;
            let mut since = Instant::now();
            while !stop.load(SeqCst) {
                let off = *down.lock().unwrap();
                let i = VMS[(n % 3) as usize];
                n += 1;
                if Some(i) == off {
                    continue;
                }
                if on_for(15, i, &format!("kermanich node label m1 n={n}")).await.is_ok() {
                    confirmed.fetch_max(n, SeqCst);
                    waits = waits.max(since.elapsed());
                    since = Instant::now();
                }
            }
            waits
        })
    };
    let (mut gaps, mut back, mut bad, mut good) = (vec![], vec![], 0, 0);
    for round in 1..=rounds {
        let i = VMS[rng.usize(..3)];
        let others: Vec<usize> = VMS.into_iter().filter(|x| *x != i).collect();
        let from = clocks(&others).await;
        *down.lock().unwrap() = Some(i);
        let hold = Duration::from_millis(rng.u64(1000..25_000));
        let what = rng.usize(..20);
        let (name, r) = match what {
            0 | 1 => {
                let mut r = lima(60, &["stop", "-f", &vm(i)]).await;
                sleep(hold / 2).await;
                r = r.and(start(&[i]).await);
                ("power cut", r)
            }
            2..=4 => {
                let _ = on_for(5, i, "systemctl reboot").await;
                sleep(Duration::from_secs(5)).await;
                ("restart", boot(i).await)
            }
            5..=9 => {
                // After a kill the programs are away for a second, and what does not run cannot be frozen.
                let up = format!(
                    "timeout 20 sh -c 'for p in {PROGRAMS}; do until systemctl -q is-active $p; do sleep 0.1; done; done'"
                );
                let r = on(i, &format!("{up}; systemctl freeze {PROGRAMS}")).await;
                sleep(hold).await;
                ("freeze", r.and(on(i, &format!("systemctl thaw {PROGRAMS}")).await))
            }
            10..=14 => {
                let r = on(i, CUT).await;
                sleep(hold).await;
                ("cut off", r.and(on(i, "nft delete table inet cut").await))
            }
            _ => ("kill", on(i, &format!("systemctl kill -s KILL {PROGRAMS}")).await),
        };
        *down.lock().unwrap() = None;
        // A node that falls silent counts as ready for 15 s more, so an answer right now may be old.
        // After every other fault the next one comes at once: then two of them overlap.
        let sure = round % 2 == 0 || round == rounds;
        if sure {
            sleep(Duration::from_secs(16)).await;
        }
        // What it waited for, each reason once, with the time at which it was first seen.
        let (mut why, began) = (Vec::<String>::new(), Instant::now());
        let whole = until(240, async || {
            let r = match healthy(others[0], 3).await {
                Ok(_) if sure => match healthy(i, 3).await {
                    Ok(_) => all_answer().await,
                    Err(e) => Err(format!("m{i} says {e}")),
                },
                r => r,
            };
            if let Err(e) = &r
                && !why.last().is_some_and(|w| w.ends_with(e.as_str()))
            {
                why.push(format!("{:.0} s: {e}", began.elapsed().as_secs_f32()));
            }
            r
        });
        let whole = whole.await;
        if began.elapsed() > Duration::from_secs(10) {
            why.truncate(12);
            t.say(format!("    it waited for\n      {}", why.join("\n      ")));
        }
        let h = heard(&others, &from).await;
        let sure = if sure { "whole" } else { "perhaps whole" };
        let line = match &h {
            Ok(h) => {
                gaps.push(h.gap);
                (bad, good) = (bad + h.bad, good + h.good);
                format!("{} of {} requests failed, longest silence {:.1} s", h.bad, h.good + h.bad, h.gap)
            }
            Err(e) => e.clone(),
        };
        let load = load().await;
        t.say(format!(
            "{round:3} {name} m{i} {:.0} s: {sure} {whole:?}; {line}; load {load}",
            hold.as_secs_f32()
        ));
        if let Err(e) = r.and(whole.clone()).and(h.map(|_| String::new())) {
            t.check(&format!("2 round {round}, {name} of m{i}"), Err(e));
            if until(300, async || healthy(others[0], 3).await).await.is_err() {
                t.say("it stays broken, so nothing more is tried");
                break;
            }
        } else if let Some(s) = whole.ok().and_then(|w| w.split(' ').nth(1)?.parse::<f32>().ok()) {
            back.push(s);
        }
    }
    stop.store(true, SeqCst);
    for i in VMS {
        t.check(&format!("2 the TPM of m{i} took no power cut for a guess"), guesses(i).await);
    }
    let slowest = writer.await.unwrap_or_default();
    let last = confirmed.load(SeqCst);
    gaps.sort_by(f32::total_cmp);
    back.sort_by(f32::total_cmp);
    let mid = |v: &[f32]| v.get(v.len() / 2).copied().unwrap_or(0.0);
    let most = |v: &[f32]| v.last().copied().unwrap_or(0.0);
    t.say(format!(
        "{bad} of {} requests failed. Silence: middle {:.1} s, longest {:.1} s. Whole again: middle {:.1} s, longest {:.1} s. \
         {last} confirmed changes, longest time without one {:.1} s",
        bad + good, mid(&gaps), most(&gaps), mid(&back), most(&back), slowest.as_secs_f32()
    ));
    for i in VMS {
        // Then the kernel drops new connections, and nobody is to blame but the size of its table.
        let full = on(i, "journalctl -k --no-pager | grep -c 'table full' || true").await;
        t.say(format!("m{i}: lines `table full` in the kernel's log: {}", full.unwrap_or_else(|e| e).trim()));
    }
    memory(t).await;
    let gap = most(&gaps);
    t.check(
        "2 the shop never was silent for 5 s",
        if gap < 5.0 { Ok(String::new()) } else { Err(format!("{gap} s")) },
    );
    for i in VMS {
        let r = match label(i).await.ok().flatten() {
            Some(n) if last > before && n >= last => Ok(format!("{n} of {last}")),
            n => Err(format!("{n:?} of {last}")),
        };
        t.check(&format!("2 no confirmed change is lost, seen from m{i}"), r);
    }
    t.check("2 the same content on all three", until(60, async || same_content(&VMS).await).await);
}

/// The numbered copies and what their disks hold: number, node, address.
async fn disks(i: usize) -> Result<Vec<(String, String)>, String> {
    let s = json(i, "kermanich get StatefulService/disks -n /shop --json").await?;
    let s = if s.is_array() { s[0].clone() } else { s };
    let m = s["status"]["addresses"].as_object().ok_or(format!("no addresses: {s}"))?;
    Ok(m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_owned())).collect())
}
/// From inside a copy that a policy lets in.
async fn fetch(i: usize, at: &str, path: &str, put: Option<&str>) -> Result<String, String> {
    let put = put.unwrap_or("");
    on(i, &format!("kermanich exec Service/stranger -n /shop -- /shop fetch {at}:8080 {path} {put}")).await
}
async fn volumes(t: &mut Test) {
    let all = match disks(1).await {
        Ok(a) if a.len() == 3 => a,
        a => {
            t.check("5 three numbered copies", Err(format!("{a:?}")));
            return;
        }
    };
    for (name, at) in &all {
        t.check(&format!("5 {name} stores its name"), fetch(1, at, "/value", Some(name)).await);
    }
    // One whose machine is neither the first, where the questions are asked, nor unknown.
    let mut gone = None;
    for (name, at) in &all {
        let who = fetch(1, at, "/who", None).await.unwrap_or_default();
        let node = who.split_whitespace().nth(1).unwrap_or("").to_owned();
        t.say(format!("{name} is at {at} on {node}"));
        if node == "m2" || node == "m3" {
            gone = Some((name.clone(), at.clone(), node[1..].parse::<usize>().unwrap()));
        }
    }
    let Some((name, at, i)) = gone else {
        t.check("5 a copy elsewhere", Err("none".into()));
        return;
    };
    let from = clocks(&[1]).await;
    t.check(
        &format!("5 the machine m{i} is off"),
        lima(60, &["stop", "-f", &vm(i)]).await.map(|_| String::new()),
    );
    let lost = until(120, async || {
        let n = json(1, "kermanich node list --json").await?;
        let n = n.as_array().and_then(|l| l.iter().find(|n| n["name"] == format!("m{i}")).cloned());
        let n = n.ok_or("not in the list")?;
        if n["state"] == "lost" { Ok(String::new()) } else { Err(format!("{} {}", n["state"], n["why"])) }
    });
    t.check("5 the node counts as lost", lost.await);
    let full = until(60, async || {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..12 {
            seen.insert(
                on(1, "curl -q -sS --fail --max-time 3 -H 'Host: shop.test' http://10.77.0.1/who").await?,
            );
        }
        if seen.len() == 3 { Ok(String::new()) } else { Err(format!("{seen:?}")) }
    });
    t.check("3 the shop has three copies again", full.await);
    // Long enough for the minute after which a numbered copy may ask for a proof.
    sleep(Duration::from_secs(90)).await;
    // "Nobody leads just now" says nothing about the disk, so that is asked again.
    let r = until(20, async || match fetch(1, &at, "/value", None).await {
        Err(e) if e.contains("NO ANSWER") => Ok(e),
        x => Err(format!("{x:?}")),
    });
    t.check(&format!("5 {name} does not answer with an empty disk"), r.await);
    let why = on(1, "kermanich why StatefulService/disks -n /shop").await.unwrap_or_default();
    t.say(format!("why: {}", why.trim().replace('\n', "\n         ")));
    let r = if why.contains("confirm-dead") || why.contains("lost") { Ok(String::new()) } else { Err(why) };
    t.check("5 why says what is missing", r);
    t.check(&format!("5 m{i} is on again"), start(&[i]).await.map(|_| String::new()));
    t.check("5 everything is whole again", until(300, async || healthy(1, 3).await).await);
    let r = fetch(1, &at, "/value", None).await;
    let right = r.as_ref().is_ok_and(|x| x.trim() == name);
    t.check(&format!("5 {name} has its own disk"), if right { r } else { Err(format!("{r:?}")) });
    if let Ok(h) = heard(&[1], &from).await {
        t.say(format!("{} of {} requests failed, longest silence {:.1} s", h.bad, h.bad + h.good, h.gap));
    }
}

/// Two of three are off.
async fn minority(t: &mut Test, minutes: u64) {
    // A machine that was off just before has no copy yet: they move one by one, after 10 calm minutes. What
    // is not on the third machine cannot go on there.
    let there = until(1500, async || {
        let s = on(3, "for i in $(seq 30); do curl -q -sS --fail --max-time 3 -H 'Host: shop.test' http://10.77.0.3/who; done | awk '{print $2}' | sort -u | xargs").await?;
        if s.split_whitespace().any(|n| n == "m3") { Ok(s) } else { Err(s) }
    });
    t.check("3 the third machine has a copy", there.await);
    let from = clocks(&[3]).await;
    for i in [1, 2] {
        t.check(&format!("3 m{i} is off"), lima(60, &["stop", "-f", &vm(i)]).await.map(|_| String::new()));
    }
    sleep(Duration::from_secs(minutes * 60)).await;
    let r = on(3, "kermanich node label m1 never=1 2>&1").await;
    t.check(
        "3 nothing can be changed",
        if r.is_err() { Ok(String::new()) } else { Err("it was changed".into()) },
    );
    t.check("3 reading still works", on_for(30, 3, "kermanich status | head -3").await);
    match heard(&[3], &from).await {
        Ok(h) => {
            t.say(format!("{} of {} requests failed, longest silence {:.1} s", h.bad, h.bad + h.good, h.gap));
            let r = if h.gap < 30.0 { Ok(String::new()) } else { Err(format!("silent for {} s", h.gap)) };
            t.check("3 programs on the third go on", r);
        }
        Err(e) => _ = t.check("3 programs on the third go on", Err(e)),
    }
    t.check("3 both are on", start(&[1, 2]).await.map(|_| String::new()));
    t.check("3 everything recovers without a person", until(300, async || healthy(3, 3).await).await);
}
async fn power(t: &mut Test) {
    let off = |i| tokio::spawn(async move { lima(60, &["stop", "-f", &vm(i)]).await });
    for o in VMS.map(off) {
        t.check("7 off", o.await.unwrap().map(|_| String::new()));
    }
    sleep(Duration::from_secs(10)).await;
    let since = Instant::now();
    t.check("7 on", start(&VMS).await.map(|_| String::new()));
    t.check("7 everything is back without a person", until(300, async || healthy(1, 3).await).await);
    let s = since.elapsed().as_secs_f32();
    t.check("7 within 5 minutes", if s < 300.0 { Ok(format!("{s:.0} s")) } else { Err(format!("{s:.0} s")) });
    t.check("7 the same content on all three", until(60, async || same_content(&VMS).await).await);
}

async fn drain(t: &mut Test) {
    let from = clocks(&VMS).await;
    // A numbered copy with its own disk cannot leave, so for this test there are none.
    publish(t, &VMS, "rm targets/dev/disks.yaml").await;
    // Root adds the first approver. This key is only a file, so it has to be said.
    let key = "[ -e /root/approver ] || { ssh-keygen -q -t ed25519 -N '' -f /root/approver && \
               kermanich approver add root /root/approver.pub --software; }";
    t.check("4 somebody may approve", on(1, key).await.map(|_| String::new()));
    let gone = until(120, async || {
        let ops = on(1, "kermanich status | grep -o 'kermanich approve [a-z0-9-]*' | cut -d' ' -f3")
            .await
            .unwrap_or_default();
        for op in ops.split_whitespace() {
            let _ = on(1, &format!("kermanich approve {op} --yes --key /root/approver")).await;
        }
        healthy(1, 3).await
    });
    t.check("4 the numbered copies are gone", gone.await);
    t.check("4 m3 is empty", on_for(400, 1, "kermanich node drain m3 --why 'a new disk' --wait 2>&1").await);
    t.check("4 draining", quiet(&VMS, &from).await);
}
/// After `drain`: the machine goes, and an empty one with another name takes its place. Last, because the
/// other phases know only the first three.
async fn replace(t: &mut Test) {
    let from = clocks(&[1, 2]).await;
    t.check("4 m3 is thrown away", lima(120, &["delete", "-f", &vm(3)]).await.map(|_| String::new()));
    // A numbered copy had its disk there, and a deleted disk is kept for 7 days.
    let r = match on(1, "kermanich node remove m3 2>&1").await {
        Err(e) if e.contains("still has Volume/") => Ok(e),
        r => Err(format!("{r:?}")),
    };
    t.check("4 the machine with a disk that is kept is not forgotten", r);
    machines(t, &[4]).await;
    let folder = on(1, "tar -C /srv -cz shop.git | base64 -w0").await.unwrap_or_default();
    let line = format!("rm -rf /srv/shop.git; echo {} | base64 -d | tar -C /srv -xz", folder.trim());
    t.check("4 the repository on m4", on(4, &line).await);
    if !join(t, 1, 4, "m4").await {
        return;
    }
    let gone = until(180, async || on(1, "kermanich member retire m3 2>&1").await);
    t.check("4 the member m3 is retired", gone.await);
    t.check("4 three again", until(300, async || healthy(1, 3).await).await);
    t.check("4 replacing", quiet(&[1, 2], &from).await);
    t.check("4 the same content", until(60, async || same_content(&[1, 2, 4]).await).await);
}
async fn policy(t: &mut Test) {
    let ask = |from: &'static str, to: &'static str| async move {
        on(1, &format!("kermanich exec {from} -n /shop -- /shop ask {to}")).await
    };
    t.check(
        "6 the shop reaches what it uses",
        until(30, async || ask("Service/shop", "agent:80").await).await,
    );
    let r = ask("Service/stranger", "shop:80").await;
    t.check(
        "6 the stranger does not reach the shop",
        match r {
            Err(e) => Ok(e),
            Ok(x) => Err(format!("it does: {x}")),
        },
    );
    let why = on(1, "kermanich why Service/stranger --to Service/shop -n /shop").await;
    let says = why.as_ref().is_ok_and(|w| w.contains("NetworkPolicy") || w.contains("uses"));
    t.check("6 why explains it", if says { why } else { Err(format!("{why:?}")) });
}

/// A person on machine 2, as if no core ran there: only the network and a key lead to one.
async fn people(t: &mut Test) {
    let far = async |line: &str| {
        let line = format!("mount -t tmpfs none /run && HOME=/root/far kermanich {line}");
        on(2, &format!("unshare --mount sh -c '{line}'")).await
    };
    let refused = |r: Result<String, String>, code: &str| match r {
        Err(e) if e.contains(code) => Ok(String::new()),
        r => Err(format!("{r:?}")),
    };
    let r = async {
        on(2, "rm -rf /root/far; mkdir /root/far").await?;
        let word = |t: &str, after: &str| {
            let rest = t.split(after).nth(1)?;
            rest.split_whitespace().next().map(str::to_owned)
        };
        let key = far("key new").await?;
        let key = word(&key, "<login> ").ok_or(key)?;
        let t = on(1, &format!("kermanich key add ann {key}")).await?;
        let t = word(&t, "key use ").ok_or(t)?;
        far(&format!("key use {t}")).await
    };
    let r = r.await;
    let ok = r.is_ok();
    t.check("people: a key is added", r);
    if !ok {
        return;
    }
    t.check(
        "people: a key without a role opens nothing",
        refused(far("status").await, "this needs the role"),
    );
    let r = on(1, "kermanich role grant ann viewer -n /").await;
    t.check("people: ann gets a role", r);
    t.check("people: ann sees the cluster from elsewhere", far("node list").await);
    let r = far("node label m1 x=1").await;
    t.check("people: and may not change it", refused(r, "this needs the role"));
    let r = on(1, "kermanich role grant ann owner -n /").await.map(|_| ());
    let r = match r {
        Ok(()) => far("node label m1 x=1").await,
        Err(e) => Err(e),
    };
    t.check("people: an owner may", r);
    let r = async {
        on(1, "rm -rf /root/admin; kermanich key administrator /root/admin").await?;
        let files = on(1, "tar -C /root -c admin | base64 -w0").await?;
        on(2, &format!("rm -rf /root/admin; echo {} | base64 -d | tar -C /root -x", files.trim())).await?;
        let line =
            "mount -t tmpfs none /run && KERMANICH_REMOTE=/root/admin kermanich role grant ann owner -n /";
        on(2, &format!("unshare --mount sh -c '{line}'")).await?;
        on(3, "kermanich status | grep 'administrator key'").await
    };
    let r = r.await;
    t.check("people: the administrator key may do everything, and everybody sees it", r);
    let r = async {
        let l = json(1, "kermanich key list --json").await?;
        let ann = l.as_array().and_then(|l| l.iter().find(|k| k["person"] == "ann")).unwrap_or(&Value::Null);
        let print = ann["fingerprint"].as_str().ok_or_else(|| l.to_string())?.to_owned();
        on(1, &format!("kermanich key remove {print}")).await
    };
    let r = r.await;
    t.check("people: the key is taken back", r);
    let r = match far("node list").await {
        Err(e) => Ok(e),
        Ok(x) => Err(x),
    };
    t.check("people: and opens nothing any more", r);
    // Without a role everybody in the group may do everything again, as the next phases expect.
    let r = on(1, "kermanich role revoke ann -n /").await;
    t.check("people: the roles are gone", r.map(|_| String::new()));
}

// ---- another release ----

/// `KERM_NEW`: folder with the programs of the new release. `KERM_OUT` has those from before.
const UPGRADE: &str = "/root/new/kermanich upgrade --ssh 'ssh -i /root/.ssh/upgrade -o StrictHostKeyChecking=accept-new' ";
async fn holders(i: usize) -> Result<String, String> {
    // With the moment of their start, so that a number that is used again is noticed.
    on(i, "ps -eo pid,lstart,comm | grep kermanich-hold | sort -n").await
}
async fn releases() -> Result<String, String> {
    let m = json(1, "kermanich member list --json").await?;
    let n = json(1, "kermanich node list --json").await?;
    let all = [m, n].into_iter().flat_map(|l| l.as_array().cloned().unwrap_or_default());
    Ok(all.map(|x| format!("{} {}", x["name"], x["program"]["name"])).collect::<Vec<_>>().join(", "))
}
async fn upgrade(t: &mut Test) {
    let new = PathBuf::from(std::env::var_os("KERM_NEW").expect("KERM_NEW: folder with the new programs"));
    let key = async {
        on(1, "test -f /root/.ssh/upgrade || ssh-keygen -qt ed25519 -N '' -f /root/.ssh/upgrade").await?;
        let public = on(1, "cat /root/.ssh/upgrade.pub").await?;
        for i in VMS {
            let line = format!(
                "mkdir -p -m 700 /root/.ssh; echo '{}' >> /root/.ssh/authorized_keys; chmod 600 /root/.ssh/authorized_keys",
                public.trim()
            );
            on(i, &line).await?;
        }
        Ok(String::new())
    };
    let r: Result<String, String> = key.await;
    t.check("upgrade: SSH between the machines", r);
    let line = format!(
        "rm -rf /root/new /root/broken /root/damaged; mkdir /root/new; cp {}/kermanich* /root/new/; cp -r /root/new \
         /root/broken; cp -r /root/new /root/damaged; cp /bin/false /root/broken/kermanich-core; \
         for d in new broken damaged; do /root/new/kermanich upgrade pack /root/$d; done; \
         printf x >> /root/damaged/kermanich-ui",
        new.display()
    );
    if !t.check("upgrade: the bundles", on_for(120, 1, &line).await) {
        return;
    }
    let before = on(1, "kermanich member check").await;
    let refused = |r: Result<String, String>, word: &str| match r {
        Err(e) if e.contains(word) => Ok(e.lines().last().unwrap_or_default().to_owned()),
        r => Err(format!("{r:?}")),
    };
    let r = on_for(120, 1, &format!("{UPGRADE} --from /root/damaged --yes 2>&1")).await;
    t.check("upgrade: a damaged bundle is refused", refused(r, "checksum"));
    let plan = on_for(120, 1, &format!("{UPGRADE} --from /root/new --plan 2>&1")).await;
    if let Ok(p) = &plan {
        println!("{p}");
    }
    t.check("upgrade: a plan", plan.map(|p| format!("{} lines", p.lines().count())));
    let same = async {
        let all: Result<Vec<String>, String> = async {
            let mut v = vec![];
            for i in VMS {
                v.push(on(i, "ls /usr/local/lib/kermanich/*.json 2>/dev/null | wc -l").await?.trim().to_owned());
            }
            Ok(v)
        }
        .await;
        all.and_then(|v| if v.iter().all(|x| x == "0") { Ok(String::new()) } else { Err(format!("{v:?}")) })
    };
    let r = same.await;
    t.check("upgrade: and nothing was changed by it", r.and(before));

    let mut held = vec![];
    for i in VMS {
        held.push(holders(i).await.unwrap_or_default());
    }
    let since = clocks(&VMS).await;
    // The new core ends at once: the first machine stays ill, and no other one is touched.
    let r = on_for(400, 1, &format!("{UPGRADE} --from /root/broken --yes --patience 40 2>&1")).await;
    if let Err(e) = &r {
        println!("{e}");
    }
    t.check("upgrade: a core that does not start stops it", r.map_or_else(|e| Ok(e.lines().last().unwrap_or_default().into()), Err));
    let up = async {
        let mut up = 0;
        for i in VMS {
            up += usize::from(on(i, "systemctl is-active kermanich-core").await.is_ok());
        }
        if up == 2 { Ok("two cores go on".to_owned()) } else { Err(format!("{up} cores run")) }
    };
    let r = up.await;
    t.check("upgrade: the others were not touched", r);
    let r = on_for(400, 1, &format!("{UPGRADE} back --yes 2>&1")).await;
    t.check("upgrade: back heals it", r.map(|_| String::new()));
    t.check("upgrade: three members again", until(60, async || healthy(1, 3).await).await);

    for round in ["first", "second"] {
        let from = Instant::now();
        let r = on_for(1500, 1, &format!("{UPGRADE} --from /root/new --yes 2>&1")).await;
        println!("{}", r.as_ref().unwrap_or_else(|e| e));
        t.check(&format!("upgrade: forward, the {round} time"), r.map(|_| format!("{} s", from.elapsed().as_secs())));
        t.check("upgrade: all have the new release", releases().await.and_then(|r| {
            if r.matches("0.2").count() == 6 { Ok(r) } else { Err(r) }
        }));
        t.check("upgrade: healthy", until(60, async || healthy(1, 3).await).await);
        if round == "first" {
            let from = Instant::now();
            let r = on_for(1500, 1, &format!("{UPGRADE} back --yes 2>&1")).await;
            println!("{}", r.as_ref().unwrap_or_else(|e| e));
            t.check("upgrade: back", r.map(|_| format!("{} s", from.elapsed().as_secs())));
            t.check("upgrade: healthy with the programs from before", until(60, async || healthy(1, 3).await).await);
        }
    }
    let r = on_for(300, 1, &format!("{UPGRADE} finish --yes 2>&1")).await;
    if let Ok(p) = &r {
        println!("{p}");
    }
    t.check("upgrade: finished", r.map(|_| String::new()));
    let r = on_for(120, 1, &format!("{UPGRADE} back --yes 2>&1")).await;
    t.check("upgrade: no way back after that", r.map_or_else(|e| Ok(e), |t| if t.contains("Nothing is left") { Ok(t) } else { Err(t) }));
    t.check("upgrade: the same content everywhere", until(60, async || same_content(&VMS).await).await);
    let r = heard(&VMS, &since).await;
    t.check("upgrade: every request was answered", quiet(&VMS, &since).await);
    if let Ok(h) = r {
        t.say(format!("longest time without a good answer: {:.2} s", h.gap));
    }
    for (i, before) in VMS.iter().zip(held) {
        let now = holders(*i).await.unwrap_or_default();
        let lost = before.lines().filter(|l| !now.contains(*l)).count();
        let n = before.lines().count();
        let r = if lost == 0 && n > 0 { Ok(format!("{n} go on")) } else { Err(format!("{lost} of {n} are gone")) };
        t.check(&format!("upgrade: no program on {i} was restarted"), r);
    }
}

pub async fn run(what: &[&str]) -> i32 {
    let mut t = Test { failed: 0, since: Some(Instant::now()) };
    let mut what = what.iter();
    while let Some(w) = what.next() {
        let mut n = |or: u64| what.next().and_then(|n| n.parse().ok()).unwrap_or(or);
        match *w {
            "up" => up(&mut t).await,
            "one" => one(&mut t).await,
            // The files of the repository as if nobody had pushed yet.
            "fresh" => {
                let _ =
                    on(1, "rm -rf /root/shop /srv/shop.git; git init -q --bare -b main /srv/shop.git").await;
                publish(&mut t, &[1], "").await;
                t.check("everything on one machine", until(300, async || healthy(1, 1).await).await);
            }
            "grow" => grow(&mut t).await,
            "faults" => {
                let (rounds, seed) = (n(200), n(1));
                faults(&mut t, rounds, seed).await;
            }
            "disks" => later(&mut t).await,
            "spread" => spread(&mut t).await,
            "volumes" => volumes(&mut t).await,
            "minority" => {
                let m = n(10);
                minority(&mut t, m).await;
            }
            "power" => power(&mut t).await,
            "drain" => drain(&mut t).await,
            "replace" => replace(&mut t).await,
            "policy" => policy(&mut t).await,
            "people" => people(&mut t).await,
            // Only with the programs from before in KERM_OUT.
            "upgrade" => upgrade(&mut t).await,
            "down" => {
                for i in [1, 2, 3, 4] {
                    let _ = lima(120, &["delete", "-f", &vm(i)]).await;
                }
            }
            w => {
                eprintln!("no phase `{w}`");
                return 2;
            }
        }
    }
    t.say(format!("{} failed", t.failed));
    t.failed
}
