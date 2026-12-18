//! `launch.py` lines 848-1131 — Safe single-instance detection (`--is-running`) and grace stop
//! (`--stop`) scoped strictly to processes belonging to this OpenAmika folder via `/proc` + `logs/instance.json`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use openamika_brain::memory::{atomic_write_json, read_json};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackedProc {
    pub pid: u32,
    pub name: String,
    pub exe: String,
    #[serde(default)]
    pub start_ticks: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceRecord {
    pub launcher_pid: u32,
    pub launcher_exe: String,
    pub root: String,
    #[serde(default)]
    pub processes: Vec<TrackedProc>,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub pid: u32,
    pub exe: String,
    pub cwd: String,
    pub cmdline: String,
    pub argv: Vec<String>,
    pub state: char,
    pub group: i32,
    pub session: i32,
    pub start_ticks: u64,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
const CORE_SCRIPTS: &[&str] = &[
    "launch.py",
    "brain/webui.py",
    "speech/api.py",
    "brain/embed_server.py",
    "vision/vlm_service.py",
    "messengers/service.py",
    "pet.py",
];

pub fn instance_path(root: &Path) -> PathBuf {
    root.join("logs").join("instance.json")
}

pub fn proc_stat(pid: u32) -> Option<(char, i32, i32, u64)> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = raw.rfind(')')?;
    let rest = raw.get(rparen + 2..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // fields[0] = state (field 3 in /proc/pid/stat), [2] = pgrp (field 5), [3] = session (field 6), [19] = starttime (field 22)
    let state = fields.first()?.chars().next()?;
    let group: i32 = fields.get(2)?.parse().ok()?;
    let session: i32 = fields.get(3)?.parse().ok()?;
    let start_ticks: u64 = fields.get(19)?.parse().ok()?;
    Some((state, group, session, start_ticks))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn linux_processes() -> Vec<ProcEntry> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for ent in entries.flatten() {
        let name = ent.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        let Some((state, group, session, start_ticks)) = proc_stat(pid) else {
            continue;
        };
        let pdir = ent.path();
        let exe = fs::read_link(pdir.join("exe"))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let cwd = fs::read_link(pdir.join("cwd"))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let argv: Vec<String> = fs::read(pdir.join("cmdline"))
            .map(|bytes| {
                bytes
                    .split(|b| *b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let cmdline = argv.join(" ");
        out.push(ProcEntry {
            pid,
            exe,
            cwd,
            cmdline,
            argv,
            state,
            group,
            session,
            start_ticks,
        });
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn owned_from_instance(root: &Path, procs: &[ProcEntry]) -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    let path = instance_path(root);
    let Ok(rec) = read_json::<InstanceRecord>(&path) else {
        return out;
    };
    let canonical_root = root
        .canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .into_owned();
    if !rec.root.is_empty() && rec.root != canonical_root && Path::new(&rec.root) != root {
        return out;
    }
    let by_pid: BTreeMap<u32, &ProcEntry> = procs.iter().map(|p| (p.pid, p)).collect();
    if let Some(lp) = by_pid.get(&rec.launcher_pid)
        && lp.exe == rec.launcher_exe
        && lp.state != 'Z'
    {
        out.insert(rec.launcher_pid, "openamika".into());
    }
    for t in &rec.processes {
        if let Some(live) = by_pid.get(&t.pid)
            && live.state != 'Z'
            && live.exe == t.exe
            && t.start_ticks.is_none_or(|st| st == live.start_ticks)
        {
            out.insert(t.pid, t.name.clone());
        }
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn owned_legacy_or_rust(root: &Path, procs: &[ProcEntry]) -> BTreeMap<u32, String> {
    let mut owned = owned_from_instance(root, procs);
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let me = std::process::id();

    let own_scripts: HashSet<PathBuf> = CORE_SCRIPTS.iter().map(|s| canon_root.join(s)).collect();
    let own_exe_prefix = canon_root.join("rust");

    for p in procs {
        if p.pid == me || p.state == 'Z' {
            continue;
        }
        // Check legacy Python scripts under this folder
        if p.exe.contains("python") && p.argv.len() >= 2 {
            for arg in &p.argv[1..] {
                if arg.starts_with('-') {
                    continue;
                }
                let target = if Path::new(arg).is_absolute() {
                    PathBuf::from(arg)
                } else {
                    Path::new(&p.cwd).join(arg)
                };
                if let Ok(ct) = target.canonicalize()
                    && own_scripts.contains(&ct)
                {
                    let name = if ct.ends_with("launch.py") {
                        if p.argv.iter().any(|a| {
                            matches!(
                                a.as_str(),
                                "--check"
                                    | "--diagnose"
                                    | "--stop"
                                    | "--is-running"
                                    | "--wipe-memory"
                            )
                        }) {
                            continue;
                        }
                        "launcher"
                    } else {
                        ct.file_stem().and_then(|s| s.to_str()).unwrap_or("legacy")
                    };
                    owned.entry(p.pid).or_insert_with(|| name.to_string());
                }
                break;
            }
        }
        // Check Rust binaries built inside <root>/rust/target/ or launched with --root <root>
        if !p.exe.is_empty()
            && Path::new(&p.exe).starts_with(&own_exe_prefix)
            && !p.argv.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "--check"
                        | "--diagnose"
                        | "--stop"
                        | "--is-running"
                        | "--wipe-memory"
                        | "check"
                        | "stop"
                        | "is-running"
                        | "wipe-memory"
                        | "status"
                        | "diagnose"
                        | "setup"
                )
            })
        {
            let bname = Path::new(&p.exe)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("openamika")
                .to_string();
            owned.entry(p.pid).or_insert(bname);
        }
        // Also stop local MekaHime_Amika TTS server started for this instance on :8002
        if p.cmdline.contains("main.py")
            && p.cmdline.contains("MekaHime_Amika")
            && p.cmdline.contains("8002")
        {
            owned.entry(p.pid).or_insert_with(|| "tts".to_string());
        }
    }
    owned
}

pub fn check_is_running(root: &Path) -> Result<Option<String>, String> {
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        check_is_running_from_record(root)
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if !Path::new("/proc").is_dir() {
            return Err("Cannot inspect Linux /proc".into());
        }
        let me = std::process::id();
        let procs = linux_processes();
        let mut owned = owned_legacy_or_rust(root, &procs);
        owned.remove(&me);
        if owned.is_empty() {
            return Ok(None);
        }
        let summary: Vec<String> = owned
            .iter()
            .map(|(pid, name)| format!("{pid} ({name})"))
            .collect();
        Ok(Some(format!(
            "OpenAmika is running from this folder (PIDs: {}).",
            summary.join(", ")
        )))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn os_pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let filter = format!("PID eq {pid}");
        Command::new("tasklist")
            .args(["/FI", &filter, "/NH"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).contains(&pid.to_string())
            })
    }
    #[cfg(not(windows))]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn check_is_running_from_record(root: &Path) -> Result<Option<String>, String> {
    let Ok(rec) = read_json::<InstanceRecord>(&instance_path(root)) else {
        return Ok(None);
    };
    let me = std::process::id();
    let mut alive = Vec::new();
    if rec.launcher_pid != me && os_pid_alive(rec.launcher_pid) {
        alive.push(format!("{} (openamika)", rec.launcher_pid));
    }
    for p in rec.processes {
        if p.pid != me && os_pid_alive(p.pid) {
            alive.push(format!("{} ({})", p.pid, p.name));
        }
    }
    if alive.is_empty() {
        Ok(None)
    } else {
        Ok(Some(format!(
            "OpenAmika is running from this folder (PIDs: {}).",
            alive.join(", ")
        )))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn stop_from_record(root: &Path) -> Result<BTreeMap<u32, String>, String> {
    let Ok(rec) = read_json::<InstanceRecord>(&instance_path(root)) else {
        return Ok(BTreeMap::new());
    };
    let me = std::process::id();
    let mut stopped = BTreeMap::new();
    let mut targets = Vec::new();
    if rec.launcher_pid != me {
        targets.push((rec.launcher_pid, "openamika".to_string()));
    }
    for p in rec.processes {
        if p.pid != me {
            targets.push((p.pid, p.name));
        }
    }
    for (pid, name) in targets {
        if !os_pid_alive(pid) {
            continue;
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T"])
                .output();
            thread::sleep(Duration::from_millis(250));
            if os_pid_alive(pid) {
                let _ = Command::new("taskkill")
                    .args(["/F", "/PID", &pid.to_string(), "/T"])
                    .output();
            }
        }
        #[cfg(not(windows))]
        {
            send_signal(pid, false, "-TERM");
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && os_pid_alive(pid) {
                thread::sleep(Duration::from_millis(50));
            }
            if os_pid_alive(pid) {
                send_signal(pid, false, "-KILL");
            }
        }
        stopped.insert(pid, name);
    }
    let _ = fs::remove_file(instance_path(root));
    Ok(stopped)
}

#[cfg(not(windows))]
fn send_signal(pid: u32, group: bool, sig: &str) {
    let target = if group {
        format!("-{pid}")
    } else {
        pid.to_string()
    };
    let _ = Command::new("kill").args([sig, "--", &target]).output();
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn pid_alive_matching(pid: u32, start_ticks: u64) -> bool {
    proc_stat(pid).is_some_and(|(st, _, _, ticks)| st != 'Z' && ticks == start_ticks)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn kill_tree_safe(pid: u32, group: bool, start_ticks: u64, timeout: Duration) {
    if !pid_alive_matching(pid, start_ticks) {
        return;
    }
    send_signal(pid, group, "-TERM");
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !pid_alive_matching(pid, start_ticks) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if pid_alive_matching(pid, start_ticks) {
        send_signal(pid, group, "-KILL");
        let kdeadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < kdeadline {
            if !pid_alive_matching(pid, start_ticks) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

pub fn stop_stack(root: &Path) -> Result<BTreeMap<u32, String>, String> {
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        stop_from_record(root)
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if !Path::new("/proc").is_dir() {
            return Err("Cannot inspect Linux /proc".into());
        }
        let me = std::process::id();
        let procs = linux_processes();
        let by_pid: BTreeMap<u32, ProcEntry> = procs.iter().map(|p| (p.pid, p.clone())).collect();
        let mut owned = owned_legacy_or_rust(root, &procs);
        owned.remove(&me);

        let mut stopped = BTreeMap::new();
        // Stop launchers first cleanly
        for (&pid, name) in &owned {
            if (name == "launcher" || name == "openamika")
                && let Some(p) = by_pid.get(&pid)
            {
                kill_tree_safe(pid, false, p.start_ticks, Duration::from_secs(10));
                stopped.insert(pid, name.clone());
            }
        }
        // Then re-scan for any surviving child/core processes
        let after_procs = linux_processes();
        let mut survivors = owned_legacy_or_rust(root, &after_procs);
        survivors.remove(&me);
        let after_by_pid: BTreeMap<u32, ProcEntry> =
            after_procs.into_iter().map(|p| (p.pid, p)).collect();
        for (pid, name) in survivors {
            if let Some(p) = after_by_pid.get(&pid) {
                let is_group = (p.group as u32) == pid && (p.session as u32) == pid;
                kill_tree_safe(pid, is_group, p.start_ticks, Duration::from_secs(5));
                stopped.insert(pid, name);
            }
        }
        let _ = fs::remove_file(instance_path(root));
        Ok(stopped)
    }
}

pub fn write_instance_record(root: &Path, children: Vec<TrackedProc>) {
    let me = std::process::id();
    let exe = std::env::current_exe()
        .ok()
        .or_else(|| fs::read_link("/proc/self/exe").ok())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let canon_root = root
        .canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let _ = atomic_write_json(
        &instance_path(root),
        &json!({
            "launcher_pid": me,
            "launcher_exe": exe,
            "root": canon_root,
            "processes": children,
        }),
    );
}

pub fn remove_instance_record(root: &Path) {
    let _ = fs::remove_file(instance_path(root));
}
