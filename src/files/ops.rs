use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use ely_gpui_component::{
    feedback::Alert, i18n::text, overlays::ConfirmDialog, primitives::Severity,
};
use gpui::{App, Context, PathPromptOptions, Window};

use super::Files;

impl Files {
    /// Moves `path` to Trash on the active target (local or remote ssh).
    pub(super) fn trash_item(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let remote = self.remote.clone();
        self.acting = cx.spawn(async move |files, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    match &remote {
                        Some(remote) => remote.trash(&path),
                        None => trash_local(&path),
                    }
                })
                .await;
            let _ = files.update(cx, |files, cx| match res {
                Ok(()) => {
                    files.notice = None;
                    files.read(cx);
                    files.check(cx);
                }
                Err(err) => {
                    log::error!("files: trash failed: {err}");
                    files.notice = Some((Severity::Danger, err.into()));
                    cx.notify();
                }
            });
        });
    }

    /// Prompts before permanently removing `path` (`rm -rf`).
    pub(super) fn ask_destroy(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.destroying = Some(path);
        cx.notify();
    }

    /// Permanently removes `path` after confirmation.
    pub(super) fn confirm_destroy(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let remote = self.remote.clone();
        self.acting = cx.spawn(async move |files, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    match &remote {
                        Some(remote) => remote.destroy(&path),
                        None => destroy_local(&path),
                    }
                })
                .await;
            let _ = files.update(cx, |files, cx| match res {
                Ok(()) => {
                    files.notice = None;
                    files.read(cx);
                    files.check(cx);
                }
                Err(err) => {
                    log::error!("files: destroy failed: {err}");
                    files.notice = Some((Severity::Danger, err.into()));
                    cx.notify();
                }
            });
        });
    }

    /// Opens a GNOME save/folder dialog and downloads `path` there.
    pub(super) fn download_item(
        &mut self,
        path: PathBuf,
        folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.remote.clone();
        let default_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download")
            .to_string();
        if folder {
            let chosen = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(text(cx, "et.files.choose_download_dir", &[])),
            });
            self.acting = cx.spawn_in(window, async move |files, cx| {
                let picked = chosen.await.ok().and_then(|r| r.ok()).flatten();
                let Some(dest_dir) = picked.and_then(|mut v| v.pop()) else {
                    return;
                };
                let dest = dest_dir.join(&name);
                let local_dest = dest.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        match &remote {
                            Some(remote) => remote.download_dir(&path, &dest_dir),
                            None => copy_local(&path, &local_dest),
                        }
                    })
                    .await;
                let _ = files.update(cx, |files, cx| match res {
                    Ok(()) => {
                        let shown = dest.display().to_string();
                        files.notice = Some((
                            Severity::Success,
                            text(cx, "et.files.downloaded", &[("path", &shown)]),
                        ));
                        cx.notify();
                    }
                    Err(err) => {
                        log::error!("files: download dir failed: {err}");
                        files.notice = Some((Severity::Danger, err.into()));
                        cx.notify();
                    }
                });
            });
        } else {
            let chosen = cx.prompt_for_new_path(&default_dir, Some(&name));
            self.acting = cx.spawn_in(window, async move |files, cx| {
                let picked = chosen.await.ok().and_then(|r| r.ok()).flatten();
                let Some(dest) = picked else {
                    return;
                };
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        match &remote {
                            Some(remote) => remote.download_file(&path, &dest),
                            None => copy_local(&path, &dest),
                        }
                        .map(|()| dest)
                    })
                    .await;
                let _ = files.update(cx, |files, cx| match res {
                    Ok(dest) => {
                        let shown = dest.display().to_string();
                        files.notice = Some((
                            Severity::Success,
                            text(cx, "et.files.downloaded", &[("path", &shown)]),
                        ));
                        cx.notify();
                    }
                    Err(err) => {
                        log::error!("files: download file failed: {err}");
                        files.notice = Some((Severity::Danger, err.into()));
                        cx.notify();
                    }
                });
            });
        }
    }

    /// Opens a GNOME file chooser and uploads selected files into `dir`.
    pub(super) fn upload_here(
        &mut self,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = self.remote.clone();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(text(cx, "et.files.choose_upload", &[])),
        });
        self.acting = cx.spawn_in(window, async move |files, cx| {
            let picked = chosen.await.ok().and_then(|r| r.ok()).flatten();
            let Some(sources) = picked.filter(|v| !v.is_empty()) else {
                return;
            };
            let count = sources.len();
            let res = cx
                .background_executor()
                .spawn(async move {
                    for src in &sources {
                        match &remote {
                            Some(remote) => remote.upload_file(src, &dir)?,
                            None => {
                                let name = src.file_name().ok_or("invalid source file name")?;
                                copy_local(src, &dir.join(name))?;
                            }
                        }
                    }
                    Ok::<usize, String>(count)
                })
                .await;
            let _ = files.update(cx, |files, cx| match res {
                Ok(count) => {
                    let count_str = count.to_string();
                    files.notice = Some((
                        Severity::Success,
                        text(cx, "et.files.uploaded", &[("count", &count_str)]),
                    ));
                    files.read(cx);
                    files.check(cx);
                    cx.notify();
                }
                Err(err) => {
                    log::error!("files: upload failed: {err}");
                    files.notice = Some((Severity::Danger, err.into()));
                    cx.notify();
                }
            });
        });
    }

    pub(super) fn destroy_dialog(&self, cx: &Context<Self>) -> Option<ConfirmDialog> {
        let path = self.destroying.clone()?;
        let (close, confirm) = (cx.entity(), cx.entity());
        let shown = path.display().to_string();
        let title = text(cx, "et.files.destroy_title", &[("path", &shown)]);
        let detail = text(cx, "et.files.destroy_detail", &[]);
        Some(
            ConfirmDialog::new("files-destroy", title, detail, move |_, cx| {
                close.update(cx, |files, cx| {
                    files.destroying = None;
                    cx.notify();
                })
            })
            .confirm(text(cx, "et.files.destroy_confirm", &[]))
            .destructive()
            .on_confirm(move |_: &mut Window, cx: &mut App| {
                let path = path.clone();
                confirm.update(cx, |files, cx| files.confirm_destroy(path, cx));
            }),
        )
    }

    pub(super) fn notice_banner(&self, cx: &Context<Self>) -> Option<Alert> {
        let (severity, msg) = self.notice.as_ref()?;
        let title = match severity {
            Severity::Danger => text(cx, "et.files.action_failed", &[]),
            _ => msg.clone(),
        };
        let dismiss = cx.entity();
        let alert = Alert::new("files-notice", *severity, title).on_dismiss(move |_, cx| {
            dismiss.update(cx, |files, cx| {
                files.notice = None;
                cx.notify();
            })
        });
        Some(match severity {
            Severity::Danger => alert.body(msg.clone()),
            _ => alert,
        })
    }
}

fn trash_local(path: &Path) -> Result<(), String> {
    if let Ok(status) = Command::new("gio").arg("trash").arg(path).status()
        && status.success()
    {
        return Ok(());
    }
    let data = dirs::data_local_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".local/share")))
        .ok_or("cannot find Trash directory")?;
    let files_dir = data.join("Trash").join("files");
    let info_dir = data.join("Trash").join("info");
    fs::create_dir_all(&files_dir).map_err(|e| format!("create trash files: {e}"))?;
    fs::create_dir_all(&info_dir).map_err(|e| format!("create trash info: {e}"))?;
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid file name")?;
    let mut name = base.to_string();
    let mut dest = files_dir.join(&name);
    let mut n = 1usize;
    while dest.exists() || fs::symlink_metadata(&dest).is_ok() {
        name = format!("{base}.{n}");
        dest = files_dir.join(&name);
        n += 1;
    }
    if fs::rename(path, &dest).is_err() {
        copy_local(path, &dest)?;
        destroy_local(path)?;
    }
    let info = format!(
        "[Trash Info]\nPath={}\nDeletionDate=1970-01-01T00:00:00\n",
        path.display()
    );
    let _ = fs::write(info_dir.join(format!("{name}.trashinfo")), info);
    Ok(())
}

fn destroy_local(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| format!("remove {}: {e}", path.display()))
    } else {
        fs::remove_file(path).map_err(|e| format!("remove {}: {e}", path.display()))
    }
}

fn copy_local(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = fs::metadata(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
        for entry in fs::read_dir(src).map_err(|e| format!("readdir {}: {e}", src.display()))? {
            let entry = entry.map_err(|e| format!("entry: {e}"))?;
            copy_local(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(src, dst)
            .map(|_| ())
            .map_err(|e| format!("copy to {}: {e}", dst.display()))
    }
}
