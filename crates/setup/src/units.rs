//! systemd units of all programs. Every unit restarts for ever: a program that gives up after some
//! crashes is one that a person has to find at night.

pub const LIB: &str = "/usr/local/lib/kermanich";
pub const BAO: &str = "/usr/local/lib/kermanich/openbao/bao";

pub struct Unit {
    pub name: &'static str,
    /// Program whose change means a restart.
    pub program: &'static str,
    pub text: String,
}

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
        _ => "",
    };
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
    Unit { name, program, text }
}

pub fn all() -> Vec<Unit> {
    all_of(false)
}
/// `cluster`: OpenBao talks to the ones on other machines.
pub fn all_of(cluster: bool) -> Vec<Unit> {
    let (network, up) = match cluster {
        true => ("", "network-online.target "),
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
{THEN}{NO_SWAP}{CLOSED}"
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
SupplementaryGroups=kermanich-run
ExecStart={LIB}/kermanich-core
ReadWritePaths=/var/lib/kermanich /run/kermanich
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
UMask=0027
LimitNOFILE=65536
{FIRST_STORE}{CLOSED}"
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
{THEN}{CLOSED}"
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

/// Looks at the size of OpenBao's audit files every five minutes, and makes a backup every 15.
pub fn timer() -> [(&'static str, String); 4] {
    let service = "# Written by `kermanich setup`.
[Unit]
Description=Start new audit files for OpenBao when they are large

[Service]
Type=oneshot
ExecStart=/usr/local/lib/kermanich/kermanich rotate-audit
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
    [
        ("kermanich-audit.service", service.into()),
        ("kermanich-audit.timer", timer.into()),
        ("kermanich-backup.service", backup.into()),
        ("kermanich-backup.timer", often.into()),
    ]
}

/// Sockets: each group may make its own, and nobody may remove those of others.
pub const TMPFILES: &str = "\
# Written by `kermanich setup`.
d /run/kermanich 1775 root kermanich-run -
d /run/kermanich/engines 1775 root kermanich-engines -
";
