//! systemd units of all programs. Every unit restarts for ever: a program that gives up after some
//! crashes is one that a person has to find at night.
use std::path::Path;

pub const LIB: &str = "/usr/local/lib/kermanich";
pub const BAO: &str = "/usr/local/lib/kermanich/openbao/bao";

pub struct Unit {
    pub name: &'static str,
    /// Program whose change means a restart.
    pub program: &'static str,
    /// It runs only while this file is there.
    pub needs: Option<&'static str>,
    pub text: String,
}
impl Unit {
    /// A folder with programs that a person built may lack those for AWS.
    pub fn is_installed(&self) -> bool {
        !crate::AWS.contains(&self.program) || Path::new(LIB).join(self.program).is_file()
    }
    /// Whether it has to run on this machine.
    pub fn is_wanted(&self) -> bool {
        self.is_installed() && self.needs.is_none_or(|f| Path::new(f).is_file())
    }
}
/// The accounts of AWS that the broker may use. With this file its two programs run, and without it they do not.
pub const ACCOUNTS: &str = "/etc/kermanich/accounts.yaml";

/// What every program except the node agent gives up.
const CLOSED: &str = "\
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=read-only
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
ProtectProc=invisible
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged @resources
SystemCallErrorNumber=EPERM
LimitCORE=0
";
/// Where a machine in AWS gets the login of its own role. Only the broker may ask there: with that role it takes
/// on the ones that change things. Containers are kept away by the rules of the node agent.
const NOT_THE_ROLE: &str = "IPAddressDeny=169.254.169.254 fd00:ec2::254\n";
/// What every program gets before any copy, as `(least memory, weight, OOM score)`. The kernel takes
/// nothing below the least memory, a higher weight means more of a busy CPU or disk, and a low score keeps
/// the kernel away when memory runs out. Without the store nothing goes on, the console can wait.
const FIRST: &str = "\
Slice=kermanich.slice
MemoryMin=256M
CPUWeight=1000
IOWeight=1000
OOMScoreAdjust=-900
";
/// For the store: the state is read through the page cache, and that counts as memory of the program.
const FIRST_STORE: &str = "\
Slice=kermanich.slice
MemoryMin=512M
CPUWeight=1000
IOWeight=1000
OOMScoreAdjust=-900
";
const THEN: &str = "\
Slice=kermanich.slice
MemoryMin=32M
CPUWeight=200
IOWeight=200
OOMScoreAdjust=-500
";
/// All programs of kermanich together. Their least memory has to be named here too, because the kernel
/// divides what the group above has. Copies are not in here: they lie in `/sys/fs/cgroup/kermanich`, which
/// the node agent makes and limits.
pub const SLICE: (&str, &str) = (
    "kermanich.slice",
    "# Written by `kermanich setup`. The text is that of `dist/kermanich.slice` in the node repository.
[Unit]
Description=The programs of kermanich itself, before any copy
Before=slices.target

[Slice]
MemoryMin=1G
CPUWeight=1000
IOWeight=1000
",
);
/// Values pass through these two, so their memory never goes to a disk.
const NO_SWAP: &str = "MemorySwapMax=0\nMemoryZSwapMax=0\n";

fn unit(name: &'static str, program: &'static str, about: &str, after: &str, service: &str) -> Unit {
    // These may lie on a disk of their own: see `disk.rs`.
    let mounts = match name {
        "openbao" => "RequiresMountsFor=/var/lib/openbao /var/log/openbao\n",
        "kermanich-core" => "RequiresMountsFor=/var/lib/kermanich\n",
        "kermanich-broker-aws" | "kermanich-engine-aws" => {
            "ConditionPathExists=/etc/kermanich/accounts.yaml\n"
        }
        _ => "",
    };
    let needs = mounts.starts_with("ConditionPathExists").then_some(ACCOUNTS);
    let text = format!(
        "# Written by `kermanich setup`. Put changes into `systemctl edit {name}`.
[Unit]
Description={about}
After={after}
Wants={after}
StartLimitIntervalSec=0
{mounts}
[Service]
Restart=always
RestartSec=1
{service}
[Install]
WantedBy=multi-user.target
"
    );
    Unit { name, program, needs, text }
}

pub fn all() -> Vec<Unit> {
    all_of(false)
}
/// `cluster`: OpenBao talks to the ones on other machines.
pub fn all_of(cluster: bool) -> Vec<Unit> {
    let (network, up) = match cluster {
        true => (NOT_THE_ROLE, "network-online.target "),
        // A network of its own with nothing in it: the Unix socket is the only way in.
        false => ("PrivateNetwork=yes\n", ""),
    };
    let local = "systemd-tmpfiles-setup.service";
    vec![
        unit(
            "openbao",
            "openbao/bao",
            "OpenBao, the store for secret values of kermanich",
            &format!("{up}{local}"),
            &format!(
                "Type=notify
User=openbao
ExecStart={BAO} server -config=/etc/openbao/openbao.hcl
ExecReload=/bin/kill -HUP $MAINPID
KillSignal=SIGINT
RuntimeDirectory=openbao
RuntimeDirectoryMode=0750
StateDirectory=openbao
StateDirectoryMode=0700
LogsDirectory=openbao
LogsDirectoryMode=0700
{network}LimitNOFILE=65536
MemoryMax=512M
{FIRST}{NO_SWAP}{CLOSED}# For the owner of its socket. Without a capability it can only give what it may give anyway.
SystemCallFilter=@chown
"
            ),
        ),
        unit(
            "kermanich-courier",
            "kermanich-courier",
            "kermanich courier: hands secrets to the right node",
            &format!("openbao.service {local}"),
            &format!(
                "User=kermanich-secrets
SupplementaryGroups=kermanich-run openbao
ExecStart={LIB}/kermanich-courier
StateDirectory=kermanich-courier
StateDirectoryMode=0700
ReadWritePaths=/run/kermanich
PrivateNetwork=yes
RestrictAddressFamilies=AF_UNIX
UMask=0077
MemoryMax=256M
{FIRST}{NO_SWAP}{CLOSED}"
            ),
        ),
        unit(
            "kermanich-engine-postgres",
            "kermanich-engine-postgres",
            "kermanich engine for PostgreSQL",
            &format!("network-online.target {local}"),
            &format!(
                "User=kermanich-postgres
SupplementaryGroups=kermanich-engines
ExecStart={LIB}/kermanich-engine-postgres
ReadWritePaths=/run/kermanich/engines
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
UMask=0077
MemoryMax=256M
{THEN}{NO_SWAP}{CLOSED}{NOT_THE_ROLE}"
            ),
        ),
        unit(
            "kermanich-broker-aws",
            "kermanich-broker-aws",
            "kermanich broker: lends short-lived logins of AWS to the core",
            &format!("network-online.target {local}"),
            // The only one that sees what proves to AWS who we are.
            &format!(
                "User=kermanich-broker
SupplementaryGroups=kermanich-run
ExecStart={LIB}/kermanich-broker-aws
ReadWritePaths=/run/kermanich
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
UMask=0077
MemoryMax=128M
{THEN}{NO_SWAP}{CLOSED}"
            ),
        ),
        unit(
            "kermanich-engine-aws",
            "kermanich-engine-aws",
            "kermanich engine for AWS",
            &format!("network-online.target {local}"),
            &format!(
                "User=kermanich-aws
SupplementaryGroups=kermanich-engines
ExecStart={LIB}/kermanich-engine-aws
ReadWritePaths=/run/kermanich/engines
InaccessiblePaths=-/etc/kermanich/aws
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
UMask=0077
MemoryMax=1G
{THEN}{NO_SWAP}{CLOSED}{NOT_THE_ROLE}"
            ),
        ),
        unit(
            "kermanich-core",
            "kermanich-core",
            "kermanich core: store, plans and controllers",
            &format!("network-online.target {local}"),
            // New files belong to the group of their folder, so the courier can read the placement table.
            &format!(
                "User=kermanich
SupplementaryGroups=kermanich-run kermanich-engines
ExecStart={LIB}/kermanich-core
ReadWritePaths=/var/lib/kermanich /run/kermanich
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
UMask=0027
LimitNOFILE=65536
{FIRST_STORE}{CLOSED}# For the group of the socket where engines ask before each call. Without a capability it can only give
# what it may give anyway.
SystemCallFilter=@chown
{NOT_THE_ROLE}"
            ),
        ),
        unit(
            "kermanich-node",
            "kermanich-node",
            "kermanich node agent: runs the containers of this machine",
            &format!("network-online.target {local}"),
            // Containers live in control groups of their own and outlive the agent. Without a limit glibc
            // keeps memory in a pool for each of many threads.
            &format!(
                "ExecStart={LIB}/kermanich-node
KillMode=process
Slice=kermanich.slice
OOMScoreAdjust=-900
MemoryMin=64M
Environment=MALLOC_ARENA_MAX=2
CPUWeight=1000
IOWeight=1000
LimitNOFILE=1048576
LimitCORE=0
TasksMax=infinity
"
            ),
        ),
        unit(
            "kermanich-ui",
            "kermanich-ui",
            "kermanich web console, on this machine only",
            // Not the core: the unit would start it, also when a person has switched it off. The console
            // says that the core is away, and connects again by itself.
            local,
            // Its group may talk to the core. Files that this group could read otherwise stay out of
            // sight: the console has credentials of its own, or none.
            &format!(
                "User=kermanich-ui
Group=kermanich
SupplementaryGroups=kermanich-ui
ExecStart={LIB}/kermanich-ui
RuntimeDirectory=kermanich-ui
RuntimeDirectoryMode=0750
StateDirectory=kermanich-ui
StateDirectoryMode=0700
InaccessiblePaths=-/var/lib/kermanich -/etc/kermanich/git -/etc/kermanich/recovery -/etc/openbao
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
UMask=0077
MemoryMax=512M
LimitNOFILE=65536
{THEN}{CLOSED}{NOT_THE_ROLE}"
            ),
        ),
    ]
}

/// Stops all copies in order when the machine goes down, as the agent itself leaves them alone. Not in
/// `all`, because it must never be restarted: its end is the end of every copy.
/// The text is that of `dist/kermanich-copies.service` in the node repository.
pub fn copies() -> (&'static str, String) {
    let text = format!(
        "# Written by `kermanich setup`.
[Unit]
Description=Orderly end of all kermanich copies when the machine goes down
Before=kermanich-node.service
After=network-online.target local-fs.target
Wants=network-online.target
RefuseManualStop=yes

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/true
ExecStop={LIB}/kermanich-node halt
TimeoutStopSec=75

[Install]
WantedBy=multi-user.target
"
    );
    ("kermanich-copies.service", text)
}

/// What the agent needs beside its own unit.
pub fn for_agent() -> [(&'static str, String); 2] {
    [copies(), (SLICE.0, SLICE.1.into())]
}

/// Looks at the size of OpenBao's audit files every five minutes, and makes a backup every 15.
pub fn timer() -> [(&'static str, String); 8] {
    let service = "# Written by `kermanich setup`.
[Unit]
Description=Start new audit files for OpenBao when they are large

[Service]
Type=oneshot
ExecStart=/usr/local/lib/kermanich/kermanich rotate-audit
TimeoutStartSec=2min
";
    let timer = "# Written by `kermanich setup`.
[Unit]
Description=Start new audit files for OpenBao when they are large

[Timer]
OnBootSec=5min
OnUnitActiveSec=5min

[Install]
WantedBy=timers.target
";
    // The login lies below /run. After a start of the machine nothing can be saved or brought back before it is there
    // again, so this does not wait five minutes, and tries again soon when the network is not there yet.
    let login = "# Written by `kermanich setup`.
[Unit]
Description=Give the courier the login of the place where backups go
After=network-online.target kermanich-courier.service

[Service]
Type=oneshot
ExecStart=/usr/local/lib/kermanich/kermanich backup login
TimeoutStartSec=2min
Restart=on-failure
RestartSec=20
ProtectHome=read-only
LimitCORE=0
";
    let login_often = "# Written by `kermanich setup`.
[Unit]
Description=Give the courier the login of the place where backups go

[Timer]
OnBootSec=5
OnUnitInactiveSec=5min

[Install]
WantedBy=timers.target
";
    let backup = "# Written by `kermanich setup`.
[Unit]
Description=Backup of kermanich, if this member leads and something changed
ConditionPathExists=/etc/kermanich/backup.yaml
After=network-online.target kermanich-core.service

[Service]
Type=oneshot
ExecStart=/usr/local/lib/kermanich/kermanich backup now --if-changed
TimeoutStartSec=2h
Nice=10
IOSchedulingClass=idle
CPUWeight=20
MemoryMax=2G
ProtectHome=read-only
PrivateTmp=yes
LimitCORE=0
";
    let often = "# Written by `kermanich setup`.
[Unit]
Description=Backup of kermanich, if this member leads and something changed

[Timer]
OnBootSec=5min
OnUnitActiveSec=15min
RandomizedDelaySec=30

[Install]
WantedBy=timers.target
";
    let volumes = "# Written by `kermanich setup`.
[Unit]
Description=Backups of volumes: make a place for them, and take old ones away, if this member leads
ConditionPathExists=|/etc/kermanich/backup.yaml
ConditionPathExists=|/etc/kermanich/backup-old.yaml
ConditionPathExists=/usr/local/lib/kermanich/restic/restic
After=network-online.target kermanich-core.service

[Service]
Type=oneshot
ExecStart=/usr/local/lib/kermanich/kermanich backup volumes
TimeoutStartSec=13h
Nice=10
CPUWeight=20
ProtectHome=read-only
LimitCORE=0
";
    let volumes_often = "# Written by `kermanich setup`.
[Unit]
Description=Backups of volumes: make a place for them, and take old ones away, if this member leads

[Timer]
OnBootSec=6min
OnUnitInactiveSec=5min
RandomizedDelaySec=30

[Install]
WantedBy=timers.target
";
    [
        ("kermanich-audit.service", service.into()),
        ("kermanich-audit.timer", timer.into()),
        ("kermanich-backup-login.service", login.into()),
        ("kermanich-backup-login.timer", login_often.into()),
        ("kermanich-backup.service", backup.into()),
        ("kermanich-backup.timer", often.into()),
        ("kermanich-volume-backups.service", volumes.into()),
        ("kermanich-volume-backups.timer", volumes_often.into()),
    ]
}

/// Sockets: each group may make its own, and nobody may remove those of others.
pub const TMPFILES: &str = "\
# Written by `kermanich setup`.
d /run/kermanich 1775 root kermanich-run -
d /run/kermanich/engines 1775 root kermanich-engines -
d /run/kermanich-backup 0750 root kermanich-secrets -
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_broker_and_the_agent_reach_the_role_of_the_machine() {
        for u in all_of(false).into_iter().chain(all_of(true)) {
            let kept_away = u.text.contains(NOT_THE_ROLE) || u.text.contains("PrivateNetwork=yes");
            let may = ["kermanich-broker-aws", "kermanich-node"].contains(&u.name);
            assert_eq!(kept_away, !may, "{}", u.name);
        }
    }
    #[test]
    fn the_two_for_aws_wait_for_an_account() {
        for u in all() {
            let aws = u.name.ends_with("-aws");
            assert_eq!(u.needs, aws.then_some(ACCOUNTS), "{}", u.name);
            assert_eq!(u.text.contains(&format!("ConditionPathExists={ACCOUNTS}\n")), aws, "{}", u.name);
            // The condition belongs to [Unit].
            assert!(!aws || u.text.find("Condition") < u.text.find("[Service]"));
        }
    }
}
