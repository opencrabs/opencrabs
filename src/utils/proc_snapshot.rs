//! A portable snapshot of the live process table (#3219).
//!
//! A Bash call can leave work running: `nohup cargo build &`, a server started
//! with `&`, a CLI sub-agent. The shell exits, the tool returns, the turn ends,
//! and OpenCrabs never learns the process existed. Nothing draws a row and
//! nothing reports the result, so the user ends up asking "is it done?", which
//! is the one thing background tasks exist to prevent.
//!
//! This module is the read-only half of the fix: what is running, and how to
//! tell one process from another across time. The manager polls it
//! ([`crate::brain::agent::service::background_tasks`]); nothing here mutates
//! anything.
//!
//! # Identity is pid AND start time
//!
//! A pid is not a name. The kernel reuses pids, so a build that exited a minute
//! ago and an unrelated process that inherited its number are the same pid and
//! different processes. Recording only the number produces a row that never
//! closes, or worse, a completion that names the wrong work. `ps` prints the
//! kernel's start time for a pid, so [`ProcId`] carries both and
//! [`same_process`] compares both.
//!
//! # Why a process group
//!
//! The bash tool spawns every command through `setsid()`
//! (`detach_session_pre_exec`), so the shell is its own session and process
//! group leader: its pid IS the group id, and everything it starts inherits it.
//! That link survives the shell's exit, which is exactly what a snapshot taken
//! AFTER the call returns needs. A command that deliberately escapes with its
//! own `setsid` opens a new group and is out of reach of this scan; so is a
//! `systemd-run --user` unit, whose process belongs to systemd rather than to
//! the session. Both are named in #3219 as follow-ups, and neither is silently
//! claimed here.

/// Identity of one process: the pid plus the moment the kernel started it.
///
/// `start_time` is `ps`'s `lstart` text ("Fri Nov 27 23:05:39 2026"). It is a
/// human string rather than an epoch because that is what every supported `ps`
/// prints; the only thing done with it is equality.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcId {
    pub pid: u32,
    /// The kernel's start time for this pid, as `ps` prints it.
    pub start_time: String,
}

/// One row of the process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcEntry {
    pub id: ProcId,
    /// Process group. A shell spawned with `setsid` is its own group leader,
    /// so its descendants carry its pid here even after the shell is gone.
    pub pgid: u32,
    /// Full command line, for a row's label.
    pub command: String,
}

/// Whether `seen` is the process `expected` refers to.
///
/// The pid alone is not enough: see the module docs. A row adopted for pid 900
/// must not be closed by the death of a different process that happens to be
/// called 900 now.
pub fn same_process(expected: &ProcId, seen: &ProcEntry) -> bool {
    seen.id.pid == expected.pid && seen.id.start_time == expected.start_time
}

/// Whether `id` is still the process it claims to be, per a fresh snapshot.
pub fn is_alive(entries: &[ProcEntry], id: &ProcId) -> bool {
    entries.iter().any(|e| same_process(id, e))
}

/// The live members of process group `pgid`, excluding the group leader.
///
/// The leader is the shell the bash tool spawned, and by the time a call
/// returns it has been waited on; a member equal to it would be a pid-reuse
/// artefact, not work worth tracking. Our own process is excluded too: it is
/// never in a child's group, but a malformed `ps` line must not be able to put
/// a row around the agent itself.
pub fn group_members(entries: &[ProcEntry], pgid: u32) -> Vec<ProcEntry> {
    let own = std::process::id();
    entries
        .iter()
        .filter(|e| e.pgid == pgid && e.id.pid != pgid && e.id.pid != own)
        .cloned()
        .collect()
}

/// The environment variable that marks a process tree as ours to adopt (#3324).
///
/// Under the `claude_cli` provider the Bash tool runs inside the CLI's own
/// process, so a command it leaves running (`nohup cargo build &`) is never
/// seen by the bash tool's survivor adoption: that runs after OUR shell is
/// waited on, and for a CLI turn this process never spawned one. The provider
/// instead stamps its child CLI with this variable, carrying the session id,
/// and everything the CLI leaves behind inherits it. A sweep when the stream
/// ends finds the marked processes and hands them to the survivor machinery,
/// which gives them what any other leftover gets: a row while they run and one
/// receipt when they are gone.
///
/// A `systemd-run --user --unit=...` transient unit is still out of reach: the
/// user manager, not this process, builds the unit's environment, so no marker
/// survives into it. `systemd-run --scope` does reach adoption, because a
/// scope keeps the process inside the caller's tree.
pub const ADOPT_ENV: &str = "OPENCRABS_ADOPT";

/// Whether raw environment bytes carry exactly `ADOPT_ENV=<marker>`.
///
/// Whole-variable equality, not a substring: a variable whose *value* happens
/// to contain the marker text (`PATH=/x:OPENCRABS_ADOPT=zzz`) must not match,
/// or the sweep would adopt unrelated work. Split over the NUL separators
/// `/proc/<pid>/environ` uses, which is also what makes a `ps -E` fallback
/// parseable.
pub fn environ_has(raw: &[u8], marker: &str) -> bool {
    let wanted = format!("{ADOPT_ENV}={marker}");
    raw.split(|b| *b == 0).any(|var| var == wanted.as_bytes())
}

/// The live processes whose environment carries the adoption marker.
///
/// Best-effort, never an error, like every survivor read: Linux reads
/// `/proc`; other unixes fall back to `ps -E`, which is not portable across
/// every build of `ps`, so an empty answer may simply mean the platform
/// cannot read another process's environment. A host with no answer gets no
/// rows and no completions for CLI leftover work, which is the behaviour
/// that shipped before #3324.
pub fn marked_processes(marker: &str) -> Vec<ProcEntry> {
    list_processes()
        .into_iter()
        .filter(|e| environ_has_marker(e.id.pid, marker))
        .collect()
}

/// Whether pid `pid`'s environment carries `ADOPT_ENV=<marker>`.
#[cfg(target_os = "linux")]
fn environ_has_marker(pid: u32, marker: &str) -> bool {
    let mut raw = Vec::new();
    match std::fs::File::open(format!("/proc/{pid}/environ")) {
        Ok(mut f) => {
            std::io::Read::read_to_end(&mut f, &mut raw).is_ok() && environ_has(&raw, marker)
        }
        // A pid from the snapshot that exited between the `ps` call and this
        // read is not a mismatch, it is a process that is already gone.
        Err(_) => false,
    }
}

/// Whether pid `pid`'s environment carries `ADOPT_ENV=<marker>`.
///
/// `ps -E` prints the environment after the command line, so the marker is
/// matched as a substring of the printed line. Whole-variable equality is not
/// available here, which is exactly why this path is best-effort and the
/// Linux one is the exact one.
#[cfg(all(unix, not(target_os = "linux")))]
fn environ_has_marker(pid: u32, marker: &str) -> bool {
    let wanted = format!("{ADOPT_ENV}={marker}");
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-wwE", "-o", "command="])
        .output();
    match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).contains(&wanted),
        _ => false,
    }
}

/// Whether pid `pid`'s environment carries `ADOPT_ENV=<marker>`.
///
/// Windows exposes neither `/proc` nor a `ps` environment flag, so there is
/// no way to read another process's environment here: no marker, no adoption.
#[cfg(not(unix))]
fn environ_has_marker(_pid: u32, _marker: &str) -> bool {
    false
}

/// How far [`descends_from`] climbs before giving up (#3360).
///
/// Real trees are a handful of levels deep (this process, the CLI, a tool
/// shell, the work). The bound exists so a pid reused mid-walk, which can
/// splice a cycle into what `/proc` reports, ends the walk instead of
/// spinning on it.
const MAX_ANCESTRY_DEPTH: usize = 64;

/// Whether `pid` is `ancestor` or sits anywhere below it (#3360).
///
/// `parent_of` answers one hop, so the walk is pure and a fake tree can pin
/// it. An unreadable hop, pid 0, or a process that names itself as its own
/// parent ends the walk with `false`: not knowing the ancestry is not
/// evidence of descent.
pub fn descends_from(pid: u32, ancestor: u32, parent_of: impl Fn(u32) -> Option<u32>) -> bool {
    let mut current = pid;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        if current == ancestor {
            return true;
        }
        match parent_of(current) {
            Some(parent) if parent != 0 && parent != current => current = parent,
            _ => return false,
        }
    }
    false
}

/// The parent pid of `pid`, or `None` when it cannot be read (#3360).
///
/// `/proc/<pid>/stat` puts the command name in parentheses, and that name
/// may itself contain spaces or `)`, so the fields are read after the LAST
/// `)`: state first, then the parent pid.
#[cfg(target_os = "linux")]
pub fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The parent pid of `pid`, or `None` when it cannot be read (#3360).
#[cfg(all(unix, not(target_os = "linux")))]
pub fn parent_pid(pid: u32) -> Option<u32> {
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "ppid="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// The parent pid of `pid`: never readable here, like the environment.
#[cfg(not(unix))]
pub fn parent_pid(_pid: u32) -> Option<u32> {
    None
}

/// Every process the platform will report, or an empty list when it cannot be
/// asked.
///
/// Empty is an ordinary answer, never an error: a machine without `ps` simply
/// gets no survivor tracking, which is the behaviour that shipped before
/// #3219. Nothing here is allowed to fail a Bash call.
pub fn list_processes() -> Vec<ProcEntry> {
    #[cfg(unix)]
    {
        // One call, three columns plus the command: `ps` is cheap but a call
        // per tracked pid would not be. `lstart` is five whitespace-separated
        // tokens (weekday month day time year) on both BSD and procps, which
        // is what makes the rest of the line unambiguously the command.
        let out = std::process::Command::new("ps")
            .args(["-A", "-o", "pid=,pgid=,lstart=,command="])
            .output();
        match out {
            Ok(out) if out.status.success() => parse_ps(&String::from_utf8_lossy(&out.stdout)),
            Ok(out) => {
                tracing::debug!(
                    target: "background_task",
                    "ps exited {} while listing processes; no survivor tracking this call",
                    out.status
                );
                Vec::new()
            }
            Err(e) => {
                tracing::debug!(
                    target: "background_task",
                    "could not run ps to list processes: {e}"
                );
                Vec::new()
            }
        }
    }
    #[cfg(not(unix))]
    {
        // Windows has no `ps`, and `tasklist` reports neither a start time nor
        // a process group, so the two things this module is built on are both
        // missing. Returning nothing means no rows and no completions, which
        // is honest; inventing an identity from the pid alone would not be.
        Vec::new()
    }
}

/// Parse `ps -A -o pid=,pgid=,lstart=,command=` output.
///
/// Split out so the shape of a real `ps` line is pinned by a test instead of
/// only by a running machine: a line that fails to parse is dropped, and a
/// parser that quietly drops everything looks identical to a machine with
/// nothing running.
pub(crate) fn parse_ps(text: &str) -> Vec<ProcEntry> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(pid) = fields.next().and_then(|f| f.parse::<u32>().ok()) else {
            continue;
        };
        let Some(pgid) = fields.next().and_then(|f| f.parse::<u32>().ok()) else {
            continue;
        };
        // lstart is exactly five tokens; a line with fewer is truncated and
        // carries no usable identity, so it is dropped rather than guessed at.
        let start: Vec<&str> = fields.by_ref().take(5).collect();
        if start.len() < 5 {
            continue;
        }
        let command = fields.collect::<Vec<_>>().join(" ");
        entries.push(ProcEntry {
            id: ProcId {
                pid,
                start_time: start.join(" "),
            },
            pgid,
            command,
        });
    }
    entries
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_real_snapshot_contains_this_process() {
        // The parser is only useful if it agrees with the machine it runs on.
        // Our own pid is the one row every supported unix is guaranteed to
        // report, so it doubles as a witness that `ps` was actually readable.
        let entries = list_processes();
        assert!(
            entries.iter().any(|e| e.id.pid == std::process::id()),
            "ps listed {} processes, none of them this one: {:?}",
            entries.len(),
            entries.first()
        );
    }

    /// A fake tree: 100 is this process, 200 the CLI it spawned, 300 an MCP
    /// server under the CLI, 400 a `nohup` job reparented to init (#3360).
    fn fake_parent(pid: u32) -> Option<u32> {
        match pid {
            100 => Some(1),
            200 => Some(100),
            300 => Some(200),
            400 => Some(1),
            1 => Some(0),
            // 7 and 8 name each other: a cycle a reused pid could splice in.
            7 => Some(8),
            8 => Some(7),
            _ => None,
        }
    }

    #[test]
    fn descent_follows_the_tree_and_stops_at_its_edges() {
        assert!(
            descends_from(100, 100, fake_parent),
            "a pid is its own root"
        );
        assert!(descends_from(200, 100, fake_parent), "the live CLI");
        assert!(
            descends_from(300, 100, fake_parent),
            "a process under the CLI"
        );
        assert!(
            !descends_from(400, 100, fake_parent),
            "an orphan reparented to init is outside the tree"
        );
        assert!(!descends_from(999, 100, fake_parent), "unreadable ancestry");
        assert!(!descends_from(7, 100, fake_parent), "a cycle ends the walk");
    }

    #[test]
    fn this_process_descends_from_itself_and_its_child_from_it() {
        let me = std::process::id();
        assert!(descends_from(me, me, parent_pid));
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        assert_eq!(parent_pid(child.id()), Some(me), "the kernel names us");
        assert!(descends_from(child.id(), me, parent_pid));
        let _ = child.kill();
        let _ = child.wait();
    }
}
