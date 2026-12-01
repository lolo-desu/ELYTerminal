use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::json;

use super::api::{PaneSnapshot, rpc};
use crate::term::ssh;

/// SSH session detected inside herdr's focused pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HerdrSsh {
    pub host: String,
    pub reach: Vec<String>,
    pub folder: PathBuf,
}

#[derive(Deserialize)]
struct ProcessReply {
    result: Option<ProcessResult>,
}

#[derive(Deserialize)]
struct ProcessResult {
    process_info: ProcessInfo,
}

#[derive(Deserialize)]
struct ProcessInfo {
    #[serde(default)]
    foreground_processes: Vec<Process>,
}

#[derive(Deserialize)]
struct Process {
    #[serde(default)]
    argv: Vec<String>,
}

#[derive(Deserialize)]
struct ReadReply {
    result: Option<ReadResult>,
}

#[derive(Deserialize)]
struct ReadResult {
    read: ReadBody,
}

#[derive(Deserialize)]
struct ReadBody {
    text: String,
}

/// Checks whether `pane` in herdr is running SSH, and resolves its remote folder.
pub fn inspect(
    socket: &Path,
    pane: &PaneSnapshot,
    cache: &mut HashMap<(String, String), PathBuf>,
) -> Option<HerdrSsh> {
    let reach = foreground_ssh(socket, &pane.pane_id)?;
    let host = reach.last()?.clone();
    let folder = resolve_folder(socket, pane, &host, &reach, cache);
    Some(HerdrSsh {
        host,
        reach,
        folder,
    })
}

fn foreground_ssh(socket: &Path, pane_id: &str) -> Option<Vec<String>> {
    let mut payload = serde_json::to_vec(&json!({
        "id": "elyterminal-proc",
        "method": "pane.process_info",
        "params": { "pane_id": pane_id },
    }))
    .ok()?;
    payload.push(b'\n');
    let reply = rpc(socket, &payload).ok()?;
    let parsed: ProcessReply = serde_json::from_str(&reply).ok()?;
    let procs = parsed.result?.process_info.foreground_processes;
    procs.iter().find_map(|proc| ssh::from_argv(&proc.argv))
}

fn resolve_folder(
    socket: &Path,
    pane: &PaneSnapshot,
    host: &str,
    reach: &[String],
    cache: &mut HashMap<(String, String), PathBuf>,
) -> PathBuf {
    let key = (pane.pane_id.clone(), host.to_string());
    let raw = if let Some(path) = pane.title.as_deref().and_then(title_folder) {
        cache.insert(key, path.clone());
        path
    } else if let Some(cwd) = &pane.cwd
        && pane.foreground_cwd.as_ref() != Some(cwd)
    {
        cache.insert(key, cwd.clone());
        cwd.clone()
    } else if let Some(path) = read_prompt_folder(socket, &pane.pane_id) {
        cache.insert(key, path.clone());
        path
    } else {
        cache
            .get(&key)
            .cloned()
            .unwrap_or_else(|| PathBuf::from("~"))
    };
    expand_tilde(raw, host, reach, cache)
}

fn expand_tilde(
    path: PathBuf,
    host: &str,
    reach: &[String],
    cache: &mut HashMap<(String, String), PathBuf>,
) -> PathBuf {
    let Ok(rest) = path.strip_prefix("~") else {
        return path;
    };
    let home_key = ("__home__".to_string(), host.to_string());
    let home = if let Some(cached) = cache.get(&home_key) {
        cached.clone()
    } else {
        let out = std::process::Command::new("ssh")
            .args(["-T", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes"])
            .args(["-o", "ControlMaster=no", "-o", "RemoteCommand=none"])
            .args(["-o", "ConnectTimeout=5"])
            .args(reach)
            .arg(r#"printf '%s' "$HOME""#)
            .output();
        let resolved = out
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| s.starts_with('/'))
            .map(PathBuf::from);
        if let Some(ref home) = resolved {
            cache.insert(home_key, home.clone());
        }
        match resolved {
            Some(home) => home,
            None => return path,
        }
    };
    if rest.as_os_str().is_empty() {
        home
    } else {
        home.join(rest)
    }
}

fn read_prompt_folder(socket: &Path, pane_id: &str) -> Option<PathBuf> {
    let mut payload = serde_json::to_vec(&json!({
        "id": "elyterminal-read",
        "method": "pane.read",
        "params": { "pane_id": pane_id, "source": "visible", "lines": 15 },
    }))
    .ok()?;
    payload.push(b'\n');
    let reply = rpc(socket, &payload).ok()?;
    let parsed: ReadReply = serde_json::from_str(&reply).ok()?;
    prompt_folder(&parsed.result?.read.text)
}

/// Extracts `<path>` from a shell title formatted as `user@host: <path>`.
pub(crate) fn title_folder(title: &str) -> Option<PathBuf> {
    let title = title.trim();
    let (prefix, rest) = title.split_once(':')?;
    let at = prefix.find('@')?;
    if at == 0 || at + 1 >= prefix.len() || prefix.contains(char::is_whitespace) {
        return None;
    }
    let path = rest.trim();
    (path.starts_with('/') || path.starts_with('~')).then(|| PathBuf::from(path))
}

/// Extracts `<path>` from visible prompt lines like `aaa@aaa:~/dir$ ` or `root@host:/var# `.
pub(crate) fn prompt_folder(text: &str) -> Option<PathBuf> {
    for raw in text.lines().rev() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(path) = parse_prompt_line(line) {
            return Some(path);
        }
    }
    None
}

fn parse_prompt_line(line: &str) -> Option<PathBuf> {
    let without_sigil = line.trim_end();
    let last = without_sigil.chars().last()?;
    if !matches!(last, '$' | '#' | '%' | '>') {
        return None;
    }
    let body = without_sigil[..without_sigil.len() - last.len_utf8()].trim_end();
    let body = body.strip_suffix(']').unwrap_or(body);
    // Walk tokens from the end to find `user@host:path` or `host path`.
    let candidate = body.rsplit(char::is_whitespace).next()?;
    if let Some((prefix, path)) = candidate.split_once(':')
        && let Some(at) = prefix.find('@')
        && at > 0
        && at + 1 < prefix.len()
        && (path.starts_with('/') || path.starts_with('~'))
    {
        return Some(PathBuf::from(path));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_title_and_prompt_folders() {
        assert_eq!(
            title_folder("aaa@10.80.19.10: ~/parking_door"),
            Some(PathBuf::from("~/parking_door"))
        );
        assert_eq!(title_folder("ssh 10.80.19.10"), None);
        assert_eq!(
            prompt_folder("some output\naaa@aaa:~/dev/app$ \n"),
            Some(PathBuf::from("~/dev/app"))
        );
        assert_eq!(
            prompt_folder("root@hobot:/userdata/logs# ls\nfoo\nroot@hobot:/userdata/logs#\n"),
            Some(PathBuf::from("/userdata/logs"))
        );
        assert_eq!(prompt_folder("aaa@aaa:~$ "), Some(PathBuf::from("~")));
    }
}
