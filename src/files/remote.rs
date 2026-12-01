//! A folder on another host, listed and managed through ssh.

use std::{
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
    sync::Mutex,
    time::SystemTime,
};

use anyhow::Context as _;

use super::list::{Entry, Listing, sort};

/// The remote shell's lister: each entry `d` or `f` and its name, NUL-ended, then `Z`; `E` when the folder does not read.
const LISTER: &str = r#"l() { cd -- "$1" 2>/dev/null || { printf 'E\0'; return; }; for f in * .*; do case $f in .|..) continue;; esac; [ -e "$f" ] || [ -L "$f" ] || continue; if [ -d "$f" ]; then printf 'd%s\0' "$f"; else printf 'f%s\0' "$f"; fi; done; printf 'Z\0'; }"#;

/// Quotes `text` safely for a POSIX shell argument.
pub(super) fn quote_posix(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn ssh_command(reach: &[String]) -> Command {
    let mut command = Command::new("ssh");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut command,
        crate::git::CREATE_NO_WINDOW,
    );
    command
        .args(["-T", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes"])
        .args(["-o", "ControlMaster=no", "-o", "RemoteCommand=none"])
        .args(["-o", "ConnectTimeout=10"])
        .args(reach);
    command
}

/// An ssh to a host whose shell lists folders on request.
pub struct Remote {
    pub host: String,
    reach: Vec<String>,
    channel: Mutex<Option<Channel>>,
}

struct Channel {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    errors: Option<ChildStderr>,
}

impl Remote {
    /// Starts ssh with `reach`, its options and destination, with no terminal, forward or password.
    pub fn open(host: String, reach: Vec<String>) -> anyhow::Result<Self> {
        let channel = Self::spawn_channel(&host, &reach)?;
        log::info!("files: an ssh lists {host}'s folders through {reach:?}");
        Ok(Self {
            host,
            reach,
            channel: Mutex::new(Some(channel)),
        })
    }

    fn spawn_channel(host: &str, reach: &[String]) -> anyhow::Result<Channel> {
        let mut child = ssh_command(reach)
            .arg("sh")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("files: ssh to {host} does not start"))?;
        let (input, output) = (child.stdin.take(), child.stdout.take());
        let (Some(mut input), Some(output)) = (input, output) else {
            anyhow::bail!("files: ssh to {host} gave no pipes");
        };
        writeln!(input, "{LISTER}").with_context(|| format!("files: ssh to {host}"))?;
        let errors = child.stderr.take();
        let output = BufReader::new(output);
        Ok(Channel {
            child,
            input,
            output,
            errors,
        })
    }

    /// Whether it reaches `host` as `reach` does.
    pub fn reaches(&self, host: &str, reach: &[String]) -> bool {
        self.host == host && self.reach == reach
    }

    /// `folder`'s entries on the host; reconnects automatically if the channel closed.
    pub(super) fn list(&self, folder: &Path) -> Listing {
        let mut guard = self.channel.lock().map_err(|_| "the ssh channel broke")?;
        if guard.is_none() {
            *guard =
                Some(Self::spawn_channel(&self.host, &self.reach).map_err(|e| format!("{e:#}"))?);
        }
        let channel = guard.as_mut().expect("channel just populated");
        match Self::list_on(&self.host, channel, folder) {
            Ok(entries) => Ok(entries),
            Err(err) => {
                *guard = None;
                Err(err)
            }
        }
    }

    fn list_on(host: &str, channel: &mut Channel, folder: &Path) -> Listing {
        let Some(path) = folder.to_str() else {
            return Err(format!("{} is not UTF-8", folder.display()));
        };
        let quoted = quote_posix(path);
        let asked = writeln!(channel.input, "l {quoted}").and_then(|()| channel.input.flush());
        if let Err(error) = asked {
            return Err(format!("ssh to {host}: {error}; {}", channel.ended()));
        }
        let mut entries = Vec::new();
        let mut record = Vec::new();
        loop {
            record.clear();
            match channel.output.read_until(0, &mut record) {
                Ok(_) if record.last() == Some(&0) => {}
                Ok(_) => return Err(format!("ssh to {host} ended: {}", channel.ended())),
                Err(error) => return Err(format!("ssh to {host}: {error}")),
            }
            record.pop();
            let (kind, name) = record.split_first().ok_or("an empty record")?;
            let name = String::from_utf8_lossy(name).into_owned();
            match kind {
                b'Z' => break,
                b'E' => return Err(format!("{path} does not read on {host}")),
                b'd' | b'f' => entries.push(Entry {
                    name: OsString::from(name),
                    folder: *kind == b'd',
                    modified: SystemTime::UNIX_EPOCH,
                }),
                _ => return Err(format!("{host} answered {record:?}")),
            }
        }
        sort(&mut entries);
        Ok(entries)
    }

    /// Moves `path` to the Freedesktop Trash on the remote host.
    pub fn trash(&self, path: &Path) -> Result<(), String> {
        let path = path.to_str().ok_or("non-UTF-8 remote path")?;
        let script = r#"
p="$1"
if command -v gio >/dev/null 2>&1; then
  gio trash -- "$p" && exit 0
fi
if command -v trash-put >/dev/null 2>&1; then
  trash-put -- "$p" && exit 0
fi
tdir="${XDG_DATA_HOME:-$HOME/.local/share}/Trash"
mkdir -p "$tdir/files" "$tdir/info" || exit 1
base=$(basename -- "$p")
dest="$tdir/files/$base"
name="$base"
n=1
while [ -e "$dest" ] || [ -L "$dest" ]; do
  name="${base}.${n}"
  dest="$tdir/files/$name"
  n=$((n + 1))
done
mv -- "$p" "$dest" || exit 1
printf '[Trash Info]\nPath=%s\nDeletionDate=%s\n' "$p" "$(date +%Y-%m-%dT%H:%M:%S 2>/dev/null || echo 1970-01-01T00:00:00)" > "$tdir/info/$name.trashinfo"
"#;
        self.run_script(script, &[path])
    }

    /// Permanently removes `path` (`rm -rf`) on the remote host.
    pub fn destroy(&self, path: &Path) -> Result<(), String> {
        let path = path.to_str().ok_or("non-UTF-8 remote path")?;
        self.run_script(r#"rm -rf -- "$1""#, &[path])
    }

    /// Downloads a single remote file to `local` atomically via a temp file.
    pub fn download_file(&self, remote: &Path, local: &Path) -> Result<(), String> {
        let remote_str = remote.to_str().ok_or("non-UTF-8 remote path")?;
        let cmd = format!("cat -- {}", quote_posix(remote_str));
        let mut child = ssh_command(&self.reach)
            .arg(&cmd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ssh download failed: {e}"))?;
        let mut out = child.stdout.take().ok_or("ssh gave no stdout")?;
        let tmp = local.with_extension(format!("part-{}", std::process::id()));
        let mut file =
            fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        let copied = std::io::copy(&mut out, &mut file);
        drop(file);
        let output = child
            .wait_with_output()
            .map_err(|e| format!("ssh wait: {e}"))?;
        if let Err(err) = copied {
            let _ = fs::remove_file(&tmp);
            return Err(format!("download write failed: {err}"));
        }
        if !output.status.success() {
            let _ = fs::remove_file(&tmp);
            let msg = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if msg.is_empty() {
                format!("ssh exited with {}", output.status)
            } else {
                msg
            });
        }
        fs::rename(&tmp, local).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("save {}: {e}", local.display())
        })
    }

    /// Downloads a remote directory into `dest_parent` using tar over ssh.
    pub fn download_dir(&self, remote: &Path, dest_parent: &Path) -> Result<(), String> {
        let parent = remote
            .parent()
            .and_then(|p| p.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("/");
        let name = remote
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("cannot download root directory name")?;
        let cmd = format!(
            "tar -C {} -cf - -- {}",
            quote_posix(parent),
            quote_posix(name)
        );
        let mut ssh = ssh_command(&self.reach)
            .arg(&cmd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ssh tar failed: {e}"))?;
        let stdout = ssh.stdout.take().ok_or("ssh gave no stdout")?;
        let untar = Command::new("tar")
            .arg("-xf")
            .arg("-")
            .arg("-C")
            .arg(dest_parent)
            .stdin(stdout)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("local tar failed: {e}"))?;
        let untar_out = untar
            .wait_with_output()
            .map_err(|e| format!("tar wait: {e}"))?;
        let ssh_out = ssh
            .wait_with_output()
            .map_err(|e| format!("ssh wait: {e}"))?;
        if !ssh_out.status.success() {
            let msg = String::from_utf8_lossy(&ssh_out.stderr).trim().to_string();
            return Err(if msg.is_empty() {
                format!("ssh tar exited with {}", ssh_out.status)
            } else {
                msg
            });
        }
        if !untar_out.status.success() {
            let msg = String::from_utf8_lossy(&untar_out.stderr)
                .trim()
                .to_string();
            return Err(if msg.is_empty() {
                format!("tar extract exited with {}", untar_out.status)
            } else {
                msg
            });
        }
        Ok(())
    }

    /// Uploads `local` file into `remote_dir` via ssh stdin.
    pub fn upload_file(&self, local: &Path, remote_dir: &Path) -> Result<(), String> {
        let name = local
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("invalid local file name")?;
        let dir_str = remote_dir.to_str().ok_or("non-UTF-8 remote folder")?;
        let dest = format!("{}/{}", dir_str.trim_end_matches('/'), name);
        let mut src =
            fs::File::open(local).map_err(|e| format!("open {}: {e}", local.display()))?;
        let cmd = format!("cat > {}", quote_posix(&dest));
        let mut child = ssh_command(&self.reach)
            .arg(&cmd)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ssh upload failed: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("ssh gave no stdin")?;
        let copied = std::io::copy(&mut src, &mut stdin);
        drop(stdin);
        let output = child
            .wait_with_output()
            .map_err(|e| format!("ssh wait: {e}"))?;
        if let Err(err) = copied {
            return Err(format!("upload write failed: {err}"));
        }
        if !output.status.success() {
            let msg = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if msg.is_empty() {
                format!("ssh exited with {}", output.status)
            } else {
                msg
            });
        }
        Ok(())
    }

    fn run_script(&self, script: &str, args: &[&str]) -> Result<(), String> {
        let mut cmd = format!("sh -c {} _", quote_posix(script));
        for arg in args {
            cmd.push(' ');
            cmd.push_str(&quote_posix(arg));
        }
        let out = ssh_command(&self.reach)
            .arg(&cmd)
            .output()
            .map_err(|e| format!("ssh command failed: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if msg.is_empty() {
            format!("remote command exited with {}", out.status)
        } else {
            msg
        })
    }
}

impl Channel {
    /// What ssh said as it ended.
    fn ended(&mut self) -> String {
        let mut said = String::new();
        if let Some(mut errors) = self.errors.take()
            && let Err(error) = errors.read_to_string(&mut said)
        {
            said = format!("its errors do not read: {error}");
        }
        match self.child.wait() {
            Ok(status) => format!("{}; {status}", said.trim()),
            Err(error) => format!("{}; it does not end: {error}", said.trim()),
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        match self.child.kill().and_then(|()| self.child.wait()) {
            Ok(status) => log::debug!("files: an ssh lister ends, {status}"),
            Err(error) => log::debug!("files: an ssh lister had ended: {error}"),
        }
    }
}
