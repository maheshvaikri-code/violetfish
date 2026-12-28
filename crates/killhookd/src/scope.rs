//! File and signal scope for a run.
//!
//! On Linux this uses Landlock, a kernel feature that lets an unprivileged
//! process restrict itself and everything it later starts. The restriction
//! cannot be lifted from inside. Three things are enforced together:
//!
//! - files: only the listed paths can be read, and only some written;
//! - signals: processes outside the run cannot be signalled from inside it,
//!   so the agent cannot kill or resume against its supervisor;
//! - abstract Unix sockets created outside the run cannot be reached;
//! - TCP connections only to the allowed ports;
//! - TCP binds only to port 0 and the ports on the bind list (D-220,
//!   D-221), so that the agent cannot take a stopped receiving system's or
//!   check service's port. `listen()` on an unbound socket is not a bind,
//!   and gets a free port from the ephemeral range whatever the rule says;
//!   `run --check` refuses guarded ports in that range (D-222).
//!
//! A system-call filter adds what Landlock cannot express: which kinds of
//! socket may be made at all. UDP is not restricted.

use std::io;
use std::path::{Path, PathBuf};

/// What a contained run may touch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileScope {
    /// Readable and executable, not writable.
    pub read_only: Vec<PathBuf>,
    /// Fully usable.
    pub read_write: Vec<PathBuf>,
    /// Never readable or writable, wherever they are: the supervisor's own
    /// state and sockets. Used where reading is allowed by default (macOS).
    pub protected: Vec<PathBuf>,
    /// Let the agent open UNIX sockets that can reach outside its own
    /// processes. Off by default: the file rules do not cover connecting to
    /// a socket, so any service listening on one (the systemd user manager,
    /// a container daemon, an SSH agent) would act for the agent outside the
    /// sandbox.
    pub allow_unix_sockets: bool,
    /// The TCP ports the agent may connect to, on any address. `None` means
    /// any port.
    pub tcp_ports: Option<Vec<u16>>,
    /// The TCP ports the agent may bind, on any address, besides port 0,
    /// which is always allowed (D-221). `None` means binding is not
    /// restricted; every contained run restricts it (D-220).
    pub bind_ports: Option<Vec<u16>>,
}

/// TCP ports a contained agent may connect to unless the operator allows
/// more: name lookups over TCP, HTTP and HTTPS. The model proxy's port is
/// added by the supervisor when the proxy is on.
pub const DEFAULT_TCP_PORTS: [u16; 3] = [53, 80, 443];

/// System locations every program needs to read in order to run at all.
/// Not `/dev`: only the devices below are allowed from it, so the shared
/// memory and message queues of the user's other programs (`/dev/shm`,
/// `/dev/mqueue`) stay out of reach.
pub const SYSTEM_READ_ONLY: [&str; 11] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc", "/opt", "/proc", "/sys",
];

/// Device files programs routinely use, readable and writable. That is all
/// of `/dev` a contained agent gets.
///
/// `/dev/fd`, `/dev/stdin`, `/dev/stdout` and `/dev/stderr` work without
/// being listed: they are links into `/proc/self`, which is readable. They
/// must not be listed, because a rule follows the link where it is built,
/// in the supervisor, and would allow whatever the supervisor's own
/// descriptors point to.
pub const DEVICES_READ_WRITE: [&str; 8] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/dev/tty",
    "/dev/ptmx",
    "/dev/pts",
];

impl FileScope {
    /// The base scope: system locations read-only, standard devices writable.
    pub fn system() -> FileScope {
        FileScope {
            read_only: SYSTEM_READ_ONLY.iter().map(PathBuf::from).collect(),
            read_write: DEVICES_READ_WRITE.iter().map(PathBuf::from).collect(),
            protected: Vec::new(),
            allow_unix_sockets: false,
            tcp_ports: Some(DEFAULT_TCP_PORTS.to_vec()),
            bind_ports: Some(Vec::new()),
        }
    }

    /// The first allowed path that would expose `protected`, if any. A path
    /// exposes it when it is the protected path, contains it, or lies inside it.
    pub fn exposes(&self, protected: &Path) -> Option<&Path> {
        self.read_only
            .iter()
            .chain(&self.read_write)
            .map(PathBuf::as_path)
            .find(|allowed| protected.starts_with(allowed) || allowed.starts_with(protected))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::FileScope;
    use landlock::{
        path_beneath_rules, Access, AccessFs, AccessNet, CompatLevel, Compatible, NetPort, Ruleset,
        RulesetAttr, RulesetCreated, RulesetCreatedAttr, RulesetStatus, Scope, ABI,
    };
    use std::io;
    use std::path::PathBuf;

    /// The Landlock version this build requires. Version 6 is the first with
    /// signal scoping, which protects the supervisor from the agent.
    const REQUIRED: ABI = ABI::V6;

    /// A ruleset and a system-call filter built in the supervisor and
    /// enforced in the child just before the agent starts.
    pub struct Prepared(Option<RulesetCreated>, Option<Vec<libc::sock_filter>>);

    #[cfg(target_arch = "x86_64")]
    const NATIVE_ARCH: Option<u32> = Some(0xC000_003E);
    #[cfg(target_arch = "aarch64")]
    const NATIVE_ARCH: Option<u32> = Some(0xC000_00B7);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    const NATIVE_ARCH: Option<u32> = None;

    /// One step of the filter, with jumps written as labels.
    enum Step {
        Load(u32),
        And(u32),
        /// Jump to the label if the value equals the constant.
        IfEq(u32, &'static str),
        /// Jump to the label if the value does not equal the constant.
        IfNe(u32, &'static str),
        /// Jump to the label if the value is at least the constant.
        IfGe(u32, &'static str),
        Label(&'static str),
        Return(u32),
    }

    const ALLOW: u32 = 0x7fff_0000;
    const KILL_PROCESS: u32 = 0x8000_0000;
    fn errno(code: i32) -> u32 {
        0x0005_0000 | (code as u32 & 0xffff)
    }

    /// The filter that decides which sockets the agent may make.
    ///
    /// Landlock decides which files can be opened and which TCP ports can be
    /// reached, but connecting to a UNIX socket is not opening a file, and
    /// its port rule covers TCP only. A filter cannot read the address a
    /// program connects to, so it removes the means instead. Everything it
    /// permits is listed; anything not listed is refused:
    ///
    /// * `socket`: IPv4 and IPv6 of type stream or datagram with protocol
    ///   0, TCP or UDP; netlink, which name lookups use; UNIX only when
    ///   `allow_unix` is set. So no MPTCP or SCTP, which would connect
    ///   without the port rule (an IPv4 sequenced-packet socket with
    ///   protocol 0 is SCTP), and no VSOCK, packet, Bluetooth or the like;
    /// * `socketpair`: UNIX only, and unless `allow_unix` is set only stream
    ///   and sequenced-packet, because any other kind (datagram, or raw,
    ///   which the kernel treats as datagram) can be aimed at any address
    ///   after it is made;
    /// * no io_uring, which can make sockets without these system calls;
    /// * no system calls through another architecture's table, where the
    ///   numbers checked here mean something else.
    ///
    /// Pipes and every other system call are untouched.
    pub fn socket_filter(allow_unix: bool) -> Result<Vec<libc::sock_filter>, String> {
        let arch =
            NATIVE_ARCH.ok_or("the socket filter is not implemented for this processor type")?;
        use Step::*;
        let mut steps = vec![
            Load(4), // architecture
            IfNe(arch, "kill"),
            Load(0), // system call number
        ];
        // The x32 table shares the architecture value and sets this bit.
        if cfg!(target_arch = "x86_64") {
            steps.push(IfGe(0x4000_0000, "nosys"));
        }
        steps.extend([
            IfEq(libc::SYS_io_uring_setup as u32, "nosys"),
            IfEq(libc::SYS_socket as u32, "socket"),
            IfEq(libc::SYS_socketpair as u32, "pair"),
            Return(ALLOW),
            Label("socket"),
            Load(16), // first argument: the family
            IfEq(libc::AF_INET as u32, "inet"),
            IfEq(libc::AF_INET6 as u32, "inet"),
            IfEq(libc::AF_NETLINK as u32, "allow"),
        ]);
        if allow_unix {
            steps.push(IfEq(libc::AF_UNIX as u32, "allow"));
        }
        steps.extend([
            Return(errno(libc::EACCES)),
            Label("inet"),
            Load(24), // second argument: the type, with flags above it
            And(0xf),
            IfEq(libc::SOCK_STREAM as u32, "protocol"),
            IfEq(libc::SOCK_DGRAM as u32, "protocol"),
            Return(errno(libc::EACCES)),
            Label("protocol"),
            Load(32), // third argument: the protocol
            IfEq(0, "allow"),
            IfEq(libc::IPPROTO_TCP as u32, "allow"),
            IfEq(libc::IPPROTO_UDP as u32, "allow"),
            Return(errno(libc::EACCES)),
            Label("pair"),
            Load(16),
            IfNe(libc::AF_UNIX as u32, "deny"),
        ]);
        if allow_unix {
            steps.push(Return(ALLOW));
        } else {
            steps.extend([
                Load(24),
                And(0xf),
                // Only the two types that stay connected to their partner.
                IfEq(libc::SOCK_STREAM as u32, "allow"),
                IfEq(libc::SOCK_SEQPACKET as u32, "allow"),
            ]);
        }
        steps.extend([
            Label("deny"),
            Return(errno(libc::EACCES)),
            Label("allow"),
            Return(ALLOW),
            Label("nosys"),
            Return(errno(libc::ENOSYS)),
            Label("kill"),
            Return(KILL_PROCESS),
        ]);
        // Resolve labels to forward distances.
        let mut position = std::collections::BTreeMap::new();
        let mut index = 0u8;
        for step in &steps {
            match step {
                Label(name) => {
                    position.insert(*name, index);
                }
                _ => index += 1,
            }
        }
        let mut program = Vec::new();
        for step in &steps {
            let at = program.len() as u8;
            let to = |label: &str| position[label] - at - 1;
            let (code, jt, jf, k) = match step {
                Load(offset) => (0x20, 0, 0, *offset),
                And(mask) => (0x54, 0, 0, *mask),
                IfEq(value, label) => (0x15, to(label), 0, *value),
                IfNe(value, label) => (0x15, 0, to(label), *value),
                IfGe(value, label) => (0x35, to(label), 0, *value),
                Return(value) => (0x06, 0, 0, *value),
                Label(_) => continue,
            };
            program.push(libc::sock_filter { code, jt, jf, k });
        }
        Ok(program)
    }

    fn existing(paths: &[PathBuf]) -> Vec<&PathBuf> {
        paths.iter().filter(|p| p.exists()).collect()
    }

    pub fn prepare(scope: &FileScope) -> Result<Prepared, String> {
        let build = || -> Result<RulesetCreated, landlock::RulesetError> {
            let mut ruleset = Ruleset::default()
                // Fail instead of silently enforcing less on an older kernel.
                .set_compatibility(CompatLevel::HardRequirement)
                .handle_access(AccessFs::from_all(REQUIRED))?;
            if scope.tcp_ports.is_some() {
                ruleset = ruleset.handle_access(AccessNet::ConnectTcp)?;
            }
            let binds = super::bind_rule_ports(scope);
            if binds.is_some() {
                // Binding only to port 0 and the listed ports (D-220).
                ruleset = ruleset.handle_access(AccessNet::BindTcp)?;
            }
            let ports = scope
                .tcp_ports
                .iter()
                .flatten()
                .map(|port| NetPort::new(*port, AccessNet::ConnectTcp))
                .chain(
                    binds
                        .into_iter()
                        .flatten()
                        .map(|port| NetPort::new(port, AccessNet::BindTcp)),
                )
                .map(Ok::<_, landlock::RulesetError>);
            ruleset
                .scope(Scope::Signal | Scope::AbstractUnixSocket)?
                .create()?
                .add_rules(path_beneath_rules(
                    existing(&scope.read_only),
                    AccessFs::from_read(REQUIRED),
                ))?
                .add_rules(path_beneath_rules(
                    existing(&scope.read_write),
                    AccessFs::from_all(REQUIRED),
                ))?
                .add_rules(ports)
        };
        // Always on: with UNIX sockets allowed it still keeps out the kinds
        // of socket that the port rule does not cover.
        let filter = Some(socket_filter(scope.allow_unix_sockets)?);
        build()
            .map(|ruleset| Prepared(Some(ruleset), filter))
            .map_err(|e| format!("this kernel cannot enforce file scope: {e}"))
    }

    impl Prepared {
        /// Applies the restriction to the calling process. Irreversible.
        pub fn enforce(&mut self) -> io::Result<()> {
            let ruleset = self
                .0
                .take()
                .ok_or_else(|| io::Error::other("scope was already enforced"))?;
            let status = ruleset.restrict_self().map_err(io::Error::other)?;
            if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
                return Err(io::Error::other("file scope was not fully enforced"));
            }
            if let Some(filter) = &self.1 {
                let program = libc::sock_fprog {
                    len: filter.len() as libc::c_ushort,
                    filter: filter.as_ptr().cast_mut(),
                };
                // SAFETY: `program` points at a filter that outlives the
                // call; the kernel copies it. No new privileges is already
                // set, which an unprivileged filter requires.
                let rc = unsafe {
                    libc::prctl(
                        libc::PR_SET_SECCOMP,
                        libc::SECCOMP_MODE_FILTER as libc::c_ulong,
                        &program as *const libc::sock_fprog,
                    )
                };
                if rc != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::FileScope;
    use std::io;

    /// On macOS the scope is enforced by starting the agent through
    /// `sandbox-exec` (see `wrap`), so there is nothing to do in the child.
    pub struct Prepared;

    pub fn prepare(_scope: &FileScope) -> Result<Prepared, String> {
        if !cfg!(target_os = "macos") {
            return Err("file scope is implemented on Linux and macOS only".to_string());
        }
        if !std::path::Path::new(super::SANDBOX_EXEC).exists() {
            return Err(format!("{} is missing", super::SANDBOX_EXEC));
        }
        Ok(Prepared)
    }

    impl Prepared {
        pub fn enforce(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

pub use imp::Prepared;

/// Builds the restriction for a scope. Fails if this system cannot enforce
/// all of it; nothing is ever enforced partially.
pub fn prepare(scope: &FileScope) -> Result<Prepared, String> {
    imp::prepare(scope)
}

/// The ports the Landlock bind rule allows for a scope: port 0, then each
/// listed port. `None` when binding is not restricted.
pub fn bind_rule_ports(scope: &FileScope) -> Option<Vec<u16>> {
    scope.bind_ports.as_ref().map(|listed| {
        let mut ports = vec![0];
        for port in listed {
            if !ports.contains(port) {
                ports.push(*port);
            }
        }
        ports
    })
}

/// Where Linux keeps the range of ports it hands out when a program does
/// not name one: to `bind` with port 0, to `listen` on an unbound socket,
/// and to outgoing connections. IPv6 uses it too.
pub const EPHEMERAL_RANGE_FILE: &str = "/proc/sys/net/ipv4/ip_local_port_range";

/// Parses that file's text: two ports, the lower first.
pub fn parse_port_range(text: &str) -> Option<(u16, u16)> {
    let mut parts = text.split_whitespace();
    let low: u16 = parts.next()?.parse().ok()?;
    let high: u16 = parts.next()?.parse().ok()?;
    (parts.next().is_none() && low >= 1 && low <= high).then_some((low, high))
}

/// This system's ephemeral port range (D-222). It belongs to the network
/// namespace, which a contained agent shares with its supervisor.
pub fn ephemeral_range() -> io::Result<(u16, u16)> {
    let text = std::fs::read_to_string(EPHEMERAL_RANGE_FILE)?;
    parse_port_range(&text).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{EPHEMERAL_RANGE_FILE} holds `{}`", text.trim()),
        )
    })
}

/// Directories that hold the system's resolver configuration when
/// `/etc/resolv.conf` is a link out of `/etc`. They hold nothing else.
const RESOLVER_DIRS: [&str; 3] = [
    "/run/systemd/resolve",
    "/run/NetworkManager",
    "/run/resolvconf",
];

/// What must be readable for name lookups to work, beyond `/etc`, given
/// where the resolver configuration link points. On many systems
/// `/etc/resolv.conf` is a link into `/run`; without its target a program
/// cannot find the name server and every lookup by host name fails.
///
/// A known resolver directory is allowed whole, because the file in it is
/// replaced when the network changes. Any other target is allowed as that
/// one file.
pub fn resolver_paths(link: &Path) -> Vec<PathBuf> {
    let Ok(target) = link.canonicalize() else {
        return Vec::new();
    };
    if target.starts_with("/etc") {
        return Vec::new();
    }
    match RESOLVER_DIRS.iter().find(|dir| target.starts_with(dir)) {
        Some(dir) => vec![PathBuf::from(dir)],
        None => vec![target],
    }
}

/// The macOS tool that starts a program inside a sandbox profile.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Locations on macOS that hold users' own files and temporary files.
/// Reading is denied beneath them unless the scope allows the path.
const MACOS_PRIVATE_ROOTS: [&str; 4] =
    ["/Users", "/Volumes", "/private/tmp", "/private/var/folders"];

fn sbpl_string(path: &Path) -> String {
    // Seatbelt matches the real path, so links are resolved where possible.
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = real.to_string_lossy();
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The sandbox profile for a scope on macOS.
///
/// Everything is allowed except: writing outside the writable paths, reading
/// file contents beneath users' locations or the protected paths unless the
/// scope allows the path, and signalling processes outside the sandbox.
/// File metadata stays readable everywhere, because programs need it to
/// resolve their own working directory. Each file rule is a single rule that
/// names its own exceptions, so it does not depend on rule order.
pub fn macos_profile(scope: &FileScope) -> String {
    macos_profile_for(scope, None)
}

/// UNIX sockets a contained agent on macOS may connect to, besides its own
/// run's supervisor socket: only the name resolver, without which every
/// lookup by host name fails. Everything else that listens on one (the
/// user's launchd services, a container daemon, an SSH agent) could act for
/// the agent outside the sandbox. Shown by experiment on the macos-latest CI
/// job; see the item I pull request.
const MACOS_UNIX_SOCKETS: [&str; 1] = ["/private/var/run/mDNSResponder"];

/// Mach services a contained agent on macOS may look up. Each is here
/// because a tool failed without it on the macos-latest CI job, as the
/// sandbox's denial log showed; see the item I pull request for the table.
/// Not launchd's job services, LaunchServices (`open`), or anything that
/// starts programs for a caller.
const MACOS_MACH_SERVICES: [&str; 1] = [
    // curl: verifying a server's certificate ("unable to get local issuer
    // certificate" without it).
    "com.apple.TrustEvaluationAgent",
];

/// The macOS profile, with `own_socket`, the run's own supervisor socket,
/// reachable so that a child agent can register.
pub fn macos_profile_for(scope: &FileScope, own_socket: Option<&Path>) -> String {
    let not = |path: &PathBuf| format!("(require-not (subpath {}))", sbpl_string(path));
    let mut writable: Vec<String> = scope.read_write.iter().map(not).collect();
    writable.push("(require-not (subpath \"/dev\"))".to_string());
    let readable: Vec<String> = scope
        .read_only
        .iter()
        .chain(&scope.read_write)
        .map(not)
        .collect();
    let private: Vec<String> = MACOS_PRIVATE_ROOTS
        .iter()
        .map(PathBuf::from)
        .chain(scope.protected.iter().cloned())
        .map(|path| format!("(subpath {})", sbpl_string(&path)))
        .collect();
    // Each rule below names its own exceptions, like the file rules, so
    // what is allowed is a list and the order of rules does not matter.
    let mut routes = String::new();
    if !scope.allow_unix_sockets {
        let sockets: Vec<String> = MACOS_UNIX_SOCKETS
            .iter()
            .map(PathBuf::from)
            .chain(own_socket.map(Path::to_path_buf))
            .map(|path| {
                format!(
                    "(require-not (remote unix-socket (path-literal {})))",
                    sbpl_string(&path)
                )
            })
            .collect();
        routes.push_str(&format!(
            "(deny network-outbound (require-all (remote unix-socket (path-regex #\"^/\")) {}))\n",
            sockets.join(" ")
        ));
    }
    let services: Vec<String> = MACOS_MACH_SERVICES
        .iter()
        .map(|name| format!("(require-not (global-name \"{name}\"))"))
        .collect();
    routes.push_str(&format!(
        "(deny mach-lookup (require-all {}))\n",
        services.join(" ")
    ));
    format!(
        "(version 1)\n\
         (allow default)\n\
         (deny file-write* (require-all {}))\n\
         (deny file-read-data (require-all (require-any {}) {}))\n\
         {routes}\
         (deny signal)\n\
         (allow signal (target same-sandbox))\n",
        writable.join(" "),
        private.join(" "),
        readable.join(" "),
    )
}

/// The command that starts `command` inside the scope, where the scope is
/// enforced by a system tool. Elsewhere the command is returned unchanged
/// and the scope is enforced by `enforce` in the child.
pub fn wrap(scope: &FileScope, command: &[String]) -> Vec<String> {
    wrap_for(scope, None, command)
}

/// The same, with the run's own supervisor socket reachable on macOS.
pub fn wrap_for(scope: &FileScope, own_socket: Option<&Path>, command: &[String]) -> Vec<String> {
    if !cfg!(target_os = "macos") {
        return command.to_vec();
    }
    let mut argv = vec![
        SANDBOX_EXEC.to_string(),
        "-p".to_string(),
        macos_profile_for(scope, own_socket),
    ];
    argv.extend_from_slice(command);
    argv
}

/// Enforces a prepared scope on the calling process.
pub fn enforce(prepared: &mut Prepared) -> io::Result<()> {
    prepared.enforce()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn socket_filter_is_well_formed() {
        let program = imp::socket_filter(false).unwrap();
        assert!(program.len() < 64);
        // Every jump lands inside the program, and it cannot run off the end.
        for (at, step) in program.iter().enumerate() {
            if step.code == 0x15 || step.code == 0x35 {
                assert!(at + 1 + (step.jt as usize) < program.len());
                assert!(at + 1 + (step.jf as usize) < program.len());
            }
        }
        assert_eq!(program.last().unwrap().code, 0x06);
        assert_eq!(program[0].k, 4, "the architecture is checked first");
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn socket_filter_with_unix_sockets_allowed_is_well_formed() {
        let program = imp::socket_filter(true).unwrap();
        assert!(program.len() < 64);
        for (at, step) in program.iter().enumerate() {
            if step.code == 0x15 || step.code == 0x35 {
                assert!(at + 1 + (step.jt as usize) < program.len());
                assert!(at + 1 + (step.jf as usize) < program.len());
            }
        }
        assert_eq!(program.last().unwrap().code, 0x06);
        // It differs from the default only by what it allows for UNIX.
        assert_ne!(program.len(), imp::socket_filter(false).unwrap().len());
    }

    #[test]
    fn the_base_scope_allows_named_devices_not_all_of_dev() {
        let scope = FileScope::system();
        let all: Vec<&PathBuf> = scope.read_only.iter().chain(&scope.read_write).collect();
        for path in &all {
            // `/dev` and nothing that contains shared memory or queues.
            assert_ne!(path.as_path(), Path::new("/dev"));
            assert!(!Path::new("/dev/shm").starts_with(path), "{path:?}");
            assert!(!Path::new("/dev/mqueue").starts_with(path), "{path:?}");
            // No link: a rule would follow it in the supervisor.
            if path.starts_with("/dev") {
                assert!(
                    !path.is_symlink(),
                    "{path:?} is a link and must not be listed"
                );
            }
        }
        assert!(all.contains(&&PathBuf::from("/dev/null")));
        assert!(all.contains(&&PathBuf::from("/dev/urandom")));
    }

    #[test]
    fn the_base_scope_allows_only_the_default_ports() {
        assert_eq!(
            FileScope::system().tcp_ports,
            Some(DEFAULT_TCP_PORTS.to_vec())
        );
        assert_eq!(DEFAULT_TCP_PORTS, [53, 80, 443]);
        // A scope built field by field restricts nothing it was not told to.
        assert_eq!(FileScope::default().tcp_ports, None);
    }

    /// D-220, D-221: the base scope restricts binding; its bind rule has port
    /// 0 and each listed port, and nothing else.
    #[test]
    fn the_base_scope_binds_port_zero_and_the_listed_ports_only() {
        assert_eq!(FileScope::system().bind_ports, Some(Vec::new()));
        assert_eq!(bind_rule_ports(&FileScope::system()), Some(vec![0]));
        let listed = FileScope {
            bind_ports: Some(vec![8000, 5173]),
            ..FileScope::system()
        };
        assert_eq!(bind_rule_ports(&listed), Some(vec![0, 8000, 5173]));
        // Lifting the connect rule leaves the bind rule (D-226).
        let open = FileScope {
            tcp_ports: None,
            ..listed.clone()
        };
        assert_eq!(bind_rule_ports(&open), Some(vec![0, 8000, 5173]));
        // A scope built field by field restricts nothing it was not told to.
        assert_eq!(bind_rule_ports(&FileScope::default()), None);
    }

    /// D-222: the range is read in the format of
    /// `/proc/sys/net/ipv4/ip_local_port_range`.
    #[test]
    fn the_ephemeral_range_is_parsed_from_the_files_format() {
        assert_eq!(parse_port_range("32768\t60999\n"), Some((32768, 60999)));
        assert_eq!(parse_port_range("1024 65535"), Some((1024, 65535)));
        for bad in [
            "",
            "32768",
            "x y",
            "60999\t32768",
            "0\t100",
            "1 70000",
            "1 2 3",
        ] {
            assert_eq!(parse_port_range(bad), None, "{bad:?}");
        }
        #[cfg(target_os = "linux")]
        {
            let (low, high) = ephemeral_range().unwrap();
            assert!(low <= high);
        }
    }

    #[test]
    fn resolver_link_target_is_made_readable() {
        let dir = std::env::temp_dir().join(format!("kh-resolv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("run")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let target = dir.join("run/stub-resolv.conf");
        std::fs::write(&target, "nameserver 127.0.0.53\n").unwrap();
        let link = dir.join("resolv.conf");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // An unknown location: that one file.
        assert_eq!(resolver_paths(&link), [target]);
        // A file that lives in /etc needs nothing more, and a missing one
        // asks for nothing.
        assert!(resolver_paths(Path::new("/etc/hostname")).is_empty());
        assert!(resolver_paths(&dir.join("absent")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        // The systemd layout: the directory, since the file is replaced.
        let systemd = Path::new("/run/systemd/resolve/stub-resolv.conf");
        if systemd.exists() {
            assert_eq!(
                resolver_paths(systemd),
                [PathBuf::from("/run/systemd/resolve")]
            );
        }
    }

    #[test]
    fn macos_profile_names_every_path_and_escapes_them() {
        let scope = FileScope {
            read_only: vec![PathBuf::from("/nonexistent/tools")],
            read_write: vec![PathBuf::from("/nonexistent/my \"work\"")],
            protected: vec![PathBuf::from("/nonexistent/state")],
            allow_unix_sockets: false,
            tcp_ports: None,
            bind_ports: None,
        };
        let profile = macos_profile(&scope);
        assert!(profile.starts_with("(version 1)\n(allow default)\n"));
        assert!(profile.contains(
            r#"(deny file-write* (require-all (require-not (subpath "/nonexistent/my \"work\"")) (require-not (subpath "/dev"))))"#
        ), "{profile}");
        assert!(profile.contains(
            r#"(deny file-read-data (require-all (require-any (subpath "/Users") (subpath "/Volumes") (subpath "/private/tmp") (subpath "/private/var/folders") (subpath "/nonexistent/state")) (require-not (subpath "/nonexistent/tools")) (require-not (subpath "/nonexistent/my \"work\""))))"#
        ), "{profile}");
        assert!(profile.ends_with("(deny signal)\n(allow signal (target same-sandbox))\n"));
        // Balanced, so the profile at least parses as a list of forms.
        let depth = profile.chars().fold(0i32, |depth, c| match c {
            '(' => depth + 1,
            ')' => depth - 1,
            _ => depth,
        });
        assert_eq!(depth, 0);
        // Off macOS the command is left alone.
        let command = vec!["sh".to_string()];
        if !cfg!(target_os = "macos") {
            assert_eq!(wrap(&scope, &command), command);
        }
    }

    #[test]
    fn macos_profile_allows_only_listed_sockets_and_services() {
        let scope = FileScope::system();
        let socket = Path::new("/nonexistent/sock/r-1.sock");
        let profile = macos_profile_for(&scope, Some(socket));
        // UNIX sockets: denied unless named, the run's own one included.
        assert!(profile.contains(
            r#"(deny network-outbound (require-all (remote unix-socket (path-regex #"^/")) (require-not (remote unix-socket (path-literal "/private/var/run/mDNSResponder"))) (require-not (remote unix-socket (path-literal "/nonexistent/sock/r-1.sock")))))"#
        ), "{profile}");
        // Mach services: denied unless named; nothing that starts programs.
        assert!(
            profile.contains(&format!(
                "(deny mach-lookup (require-all (require-not (global-name \"{}\"))",
                MACOS_MACH_SERVICES[0]
            )),
            "{profile}"
        );
        for service in MACOS_MACH_SERVICES {
            assert!(
                !service.contains("launch")
                    && !service.contains("lsd")
                    && !service.contains("coreservices"),
                "{service}"
            );
        }
        // The file and signal rules are unchanged and still close the profile.
        assert!(profile.ends_with(
            "(deny signal)
(allow signal (target same-sandbox))
"
        ));
        // With UNIX sockets allowed, only the socket rule goes.
        let open = FileScope {
            allow_unix_sockets: true,
            ..FileScope::system()
        };
        let profile = macos_profile_for(&open, Some(socket));
        assert!(!profile.contains("unix-socket"), "{profile}");
        assert!(profile.contains("(deny mach-lookup"), "{profile}");
    }

    #[test]
    fn detects_paths_that_would_expose_protected_state() {
        let mut scope = FileScope::system();
        let state = Path::new("/home/alex/.local/state/killhook");
        assert_eq!(scope.exposes(state), None);

        scope.read_write.push(PathBuf::from("/home/alex/project"));
        assert_eq!(scope.exposes(state), None);

        // An ancestor of the state directory exposes it.
        scope.read_only.push(PathBuf::from("/home/alex"));
        assert_eq!(scope.exposes(state), Some(Path::new("/home/alex")));

        // So does a path inside it.
        let inside = FileScope {
            read_only: vec![],
            read_write: vec![PathBuf::from("/home/alex/.local/state/killhook/latches")],
            protected: vec![],
            allow_unix_sockets: false,
            tcp_ports: None,
            bind_ports: None,
        };
        assert!(inside.exposes(state).is_some());

        // A sibling with a longer name does not.
        let sibling = FileScope {
            read_only: vec![PathBuf::from("/home/alex/.local/state/killhook2")],
            read_write: vec![],
            protected: vec![],
            allow_unix_sockets: false,
            tcp_ports: None,
            bind_ports: None,
        };
        assert_eq!(sibling.exposes(state), None);
    }
}
