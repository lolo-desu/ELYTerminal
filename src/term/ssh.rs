//! The ssh a pane runs, and the options and destination that reach its host again.

use anyhow::Context as _;

use super::{Pty, TerminalView};

impl TerminalView {
    /// The options and destination of the ssh leading its foreground.
    pub fn reach(&self) -> anyhow::Result<Option<Vec<String>>> {
        if let Some(reach) = &self.herdr_ssh {
            return Ok(Some(reach.clone()));
        }
        reach(&self.pty)
    }
}

/// Options that take a value and reach the host: bind, cipher, config, identity, jump, login, MAC, tag, port, control path, PKCS#11, `-o`.
const KEPT: &str = "BbcFiIJlmPpSo";
/// Options that take a value and serve the session alone: forwards, escape, log, control command, stdio, tunnel.
const DROPPED: &str = "DEeLORWw";
/// Flags that reach the host: address family, compression.
const FLAGS: &str = "46C";

/// The options and destination of the ssh leading the pane's foreground, none while no ssh leads it.
pub fn reach(pty: &Pty) -> anyhow::Result<Option<Vec<String>>> {
    let Some(args) = ssh_args(pty)? else {
        return Ok(None);
    };
    let Some(reach) = from_argv(&args) else {
        anyhow::bail!("ssh: {args:?} names no destination");
    };
    log::info!("ssh: pane {} reaches {reach:?}", pty.pid);
    Ok(Some(reach))
}

/// The ssh options and destination from an argv that runs `ssh` directly or under `sshpass`.
pub fn from_argv(args: &[String]) -> Option<Vec<String>> {
    let slice = ssh_slice(args)?;
    options(slice)
}

/// Strips an optional `sshpass` wrapper ahead of `ssh`.
fn ssh_slice(args: &[String]) -> Option<&[String]> {
    let first = args.first()?;
    let name = std::path::Path::new(first)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(first.as_str());
    if name.eq_ignore_ascii_case("ssh") || name.eq_ignore_ascii_case("ssh.exe") {
        return Some(args);
    }
    if !name.eq_ignore_ascii_case("sshpass") {
        return None;
    }
    let mut i = 1;
    while let Some(arg) = args.get(i) {
        if arg == "--" {
            i += 1;
            break;
        }
        if !arg.starts_with('-') {
            break;
        }
        if matches!(arg.as_str(), "-p" | "-f" | "-d" | "-P") {
            i += 2;
        } else {
            i += 1;
        }
    }
    let cmd = args.get(i)?;
    let cmd_name = std::path::Path::new(cmd)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(cmd.as_str());
    (cmd_name.eq_ignore_ascii_case("ssh") || cmd_name.eq_ignore_ascii_case("ssh.exe"))
        .then(|| &args[i..])
}

#[cfg(unix)]
fn ssh_args(pty: &Pty) -> anyhow::Result<Option<Vec<String>>> {
    use super::unix::{args, path};
    let Some(group) = pty.foreground()? else {
        return Ok(None);
    };
    let exe = path(group).with_context(|| format!("ssh: process {group} does not read"))?;
    let Some(name) = exe.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    if name != "ssh" && name != "sshpass" {
        return Ok(None);
    }
    Ok(Some(args(group).with_context(|| {
        format!("ssh: process {group}'s arguments")
    })?))
}

/// Windows has no foreground group: the nearest ssh under the session's shell.
#[cfg(windows)]
fn ssh_args(pty: &Pty) -> anyhow::Result<Option<Vec<String>>> {
    use super::procs::{launch, processes};
    let all = processes()?;
    let (mut under, mut at) = (vec![pty.pid], 0);
    while let Some(&pid) = under.get(at) {
        at += 1;
        let ssh = all
            .iter()
            .any(|(id, _, name)| *id == pid && name.eq_ignore_ascii_case("ssh.exe"));
        if ssh && pid != pty.pid {
            let (args, _) = launch(pid).with_context(|| format!("ssh: process {pid}"))?;
            return Ok(Some(args));
        }
        for (child, ..) in all.iter().filter(|(_, of, _)| *of == pid) {
            if !under.contains(child) {
                under.push(*child);
            }
        }
    }
    Ok(None)
}

/// `args`, ssh's own first, less forwards, flags and the command after the destination.
fn options(args: &[String]) -> Option<Vec<String>> {
    let mut kept = Vec::new();
    let mut words = args.iter().skip(1);
    while let Some(word) = words.next() {
        if word == "--" {
            return words.next().map(|destination| {
                kept.push(destination.clone());
                kept
            });
        }
        let Some(bundle) = word.strip_prefix('-').filter(|bundle| !bundle.is_empty()) else {
            kept.push(word.clone());
            return Some(kept);
        };
        for (at, flag) in bundle.char_indices() {
            if KEPT.contains(flag) || DROPPED.contains(flag) {
                let rest = &bundle[at + flag.len_utf8()..];
                let value = if rest.is_empty() {
                    words.next()?.clone()
                } else {
                    rest.to_string()
                };
                if KEPT.contains(flag) {
                    kept.extend([format!("-{flag}"), value]);
                }
                break;
            }
            if FLAGS.contains(flag) {
                kept.push(format!("-{flag}"));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::options;

    fn reach(line: &str) -> Option<Vec<String>> {
        let args: Vec<String> = line.split(' ').map(String::from).collect();
        options(&args)
    }

    #[test]
    fn the_destination_keeps_what_reaches_it_and_drops_forwards_and_the_command() {
        assert_eq!(reach("ssh host").unwrap(), ["host"]);
        assert_eq!(
            reach("ssh -p 2222 -i key -L 8080:x:80 -tA me@host htop").unwrap(),
            ["-p", "2222", "-i", "key", "me@host"]
        );
        assert_eq!(
            reach("ssh -4Cp22 -oUser=me -J jump host").unwrap(),
            [
                "-4", "-C", "-p", "22", "-o", "User=me", "-J", "jump", "host"
            ]
        );
        assert_eq!(
            reach("ssh -D 1080 -N -- host").unwrap(),
            ["host"],
            "a dynamic forward and -N go"
        );
        assert!(reach("ssh -p").is_none(), "an option without its value");
        assert!(reach("ssh -v").is_none(), "no destination");
        let wrapped: Vec<String> = "sshpass -e ssh -o ConnectTimeout=10 10.80.19.10"
            .split(' ')
            .map(String::from)
            .collect();
        assert_eq!(
            super::from_argv(&wrapped).unwrap(),
            ["-o", "ConnectTimeout=10", "10.80.19.10"]
        );
        let with_pw: Vec<String> = "sshpass -p secret ssh root@192.168.1.100"
            .split(' ')
            .map(String::from)
            .collect();
        assert_eq!(super::from_argv(&with_pw).unwrap(), ["root@192.168.1.100"]);
    }
}
