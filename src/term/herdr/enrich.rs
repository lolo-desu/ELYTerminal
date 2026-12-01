use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use serde::Deserialize;
use serde_json::json;

use super::{
    api::{HerdrState, TabAgent, rpc},
    ssh::HerdrSsh,
};
use crate::{sessions::orb::Look, term::ssh};

type FileStamp = (SystemTime, u64);

/// Cached AGY conversation summaries and SSH config hostname resolutions.
#[derive(Default)]
pub struct EnrichCache {
    hosts: HashMap<String, String>,
    db_stamp: Option<(FileStamp, Option<FileStamp>)>,
    agy_titles: HashMap<String, (String, bool)>,
}

#[derive(Deserialize)]
struct ProcReply {
    result: Option<ProcResult>,
}

#[derive(Deserialize)]
struct ProcResult {
    process_info: ProcInfo,
}

#[derive(Deserialize)]
struct ProcInfo {
    #[serde(default)]
    foreground_processes: Vec<ProcRow>,
}

#[derive(Deserialize)]
struct ProcRow {
    #[serde(default)]
    pid: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    argv: Vec<String>,
}

/// Enriches tabs in `state` with live SSH host IPs and AGY conversation titles/statuses.
pub fn tabs(
    socket: &Path,
    state: &mut HerdrState,
    remote: Option<&HerdrSsh>,
    cache: &mut EnrichCache,
) {
    let focused_pane = state.focused_pane_id.as_deref();
    let mut agy_pids: Vec<(usize, u32)> = Vec::new();
    for (ix, tab) in state.tabs.iter_mut().enumerate() {
        if let (Some(tab_pane), Some(fp), Some(r)) = (&tab.pane_id, focused_pane, remote)
            && tab_pane == fp
        {
            tab.cwd = Some(r.folder.clone());
            tab.ssh_host = Some(resolve_ip(&r.host, cache));
            continue;
        }
        let Some(pane_id) = tab.pane_id.clone() else {
            continue;
        };
        let procs = pane_procs(socket, &pane_id);
        if let Some(reach) = procs.iter().find_map(|p| ssh::from_argv(&p.argv))
            && let Some(raw_host) = reach.last()
        {
            tab.ssh_host = Some(resolve_ip(raw_host, cache));
        }
        if let Some(agy) = procs.iter().find(|p| is_agy(p))
            && agy.pid > 0
        {
            agy_pids.push((ix, agy.pid));
        }
    }
    if agy_pids.is_empty() {
        return;
    }
    refresh_agy_db(cache);
    for (ix, pid) in agy_pids {
        let Some(conv_id) = agy_conv_from_pid(pid) else {
            continue;
        };
        let Some((title, working)) = cache.agy_titles.get(&conv_id) else {
            continue;
        };
        let tab = &mut state.tabs[ix];
        if !title.is_empty() {
            tab.agent_title = Some(title.clone());
        }
        let look = if *working {
            Look::Working(None)
        } else {
            tab.agent.as_ref().map_or(Look::Idle, |a| a.look)
        };
        tab.agent = Some(TabAgent {
            app: "agy".to_string(),
            look,
        });
        let state_word = if matches!(look, Look::Working(_)) {
            "working"
        } else {
            "idle"
        };
        if tab.agents_hover.is_empty() && !title.is_empty() {
            tab.agents_hover
                .push(format!("agy: {title} ({state_word})"));
        } else if let Some(first) = tab.agents_hover.first_mut()
            && !title.is_empty()
            && !first.contains(title)
        {
            *first = format!("agy: {title} ({state_word})");
        }
    }
}

fn is_agy(proc: &ProcRow) -> bool {
    proc.name == "agy"
        || proc
            .argv
            .first()
            .is_some_and(|a| a == "agy" || a.ends_with("/agy"))
}

fn pane_procs(socket: &Path, pane_id: &str) -> Vec<ProcRow> {
    let Ok(mut payload) = serde_json::to_vec(&json!({
        "id": "elyterminal-tab-proc",
        "method": "pane.process_info",
        "params": { "pane_id": pane_id },
    })) else {
        return Vec::new();
    };
    payload.push(b'\n');
    let Ok(reply) = rpc(socket, &payload) else {
        return Vec::new();
    };
    serde_json::from_str::<ProcReply>(&reply)
        .ok()
        .and_then(|r| r.result)
        .map(|r| r.process_info.foreground_processes)
        .unwrap_or_default()
}

fn resolve_ip(target: &str, cache: &mut EnrichCache) -> String {
    let host_part = target.rsplit_once('@').map_or(target, |(_, h)| h);
    if let Some(cached) = cache.hosts.get(host_part) {
        return cached.clone();
    }
    let resolved = Command::new("ssh")
        .args(["-G", target])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|out| {
            out.lines()
                .find_map(|line| line.strip_prefix("hostname "))
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| host_part.to_string());
    cache.hosts.insert(host_part.to_string(), resolved.clone());
    resolved
}

#[cfg(target_os = "linux")]
fn agy_conv_from_pid(pid: u32) -> Option<String> {
    let entries = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    for entry in entries.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let Some(name) = target.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let path_str = target.to_string_lossy();
        if path_str.contains("antigravity-cli/presence/")
            && let Some(id) = name.strip_suffix(".lock")
        {
            return Some(id.to_string());
        }
        if path_str.contains("antigravity-cli/conversations/")
            && let Some(id) = name.strip_suffix(".db")
        {
            return Some(id.to_string());
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn agy_conv_from_pid(_pid: u32) -> Option<String> {
    None
}

fn agy_db_path() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let path = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("conversation_summaries.db");
    path.exists().then_some(path)
}

fn refresh_agy_db(cache: &mut EnrichCache) {
    let Some(path) = agy_db_path() else {
        return;
    };
    let Ok(meta) = fs::metadata(&path) else {
        return;
    };
    let wal_path = path.with_file_name("conversation_summaries.db-wal");
    let wal_stamp = fs::metadata(&wal_path)
        .ok()
        .and_then(|m| Some((m.modified().ok()?, m.len())));
    let stamp = meta.modified().ok().map(|m| ((m, meta.len()), wal_stamp));
    if stamp.is_some() && stamp == cache.db_stamp {
        return;
    }
    let script = "import json,sqlite3,sys; con=sqlite3.connect(f'file:{sys.argv[1]}?mode=ro',uri=True); print(json.dumps([(r[0],r[1],bool(r[2])) for r in con.execute('SELECT conversation_id,title,not_fully_idle FROM conversation_summaries')]))";
    let out = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(&path)
        .output();
    let Some(out) = out.ok().filter(|o| o.status.success()) else {
        return;
    };
    let Ok(rows) = serde_json::from_slice::<Vec<(String, String, bool)>>(&out.stdout) else {
        return;
    };
    cache.agy_titles.clear();
    for (id, title, working) in rows {
        cache.agy_titles.insert(id, (title, working));
    }
    cache.db_stamp = stamp;
}
