use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[cfg(test)]
use ely_gpui_component::{data_display::Tone, lists::TreeNode, primitives::IconName};
use ely_gpui_component::{
    lists::GitStatus,
    menus::{ContextMenu, Menu},
    primitives::Severity,
};
use gpui::{
    AppContext, Context, EventEmitter, IntoElement, ParentElement, Pixels, Point, Render,
    SharedString, Styled, Task, UniformListScrollHandle, Window, div,
};

use crate::settings::SettingsStore;

mod list;
mod marks;
mod menu;
mod ops;
mod remote;
mod tree;

#[cfg(test)]
use list::Entry;
use list::{Listing, list};
pub use remote::Remote;
pub use tree::FileDrag;

#[cfg(test)]
use marks::mark_key;
use marks::{Marked, remark};

/// How often Files reads its open folders again.
const POLL: Duration = Duration::from_secs(1);

/// Git's mark on a node: its letter and tint; a dot on a folder that holds changes.
#[cfg(test)]
fn badge(node: TreeNode, mark: Option<GitStatus>, dirty: bool) -> TreeNode {
    let (note, tone) = match mark {
        Some(GitStatus::Modified) => ("M", Tone::Warning),
        Some(GitStatus::Added) => ("A", Tone::Success),
        Some(GitStatus::Deleted) => ("D", Tone::Danger),
        Some(GitStatus::Untracked) => ("U", Tone::Success),
        Some(GitStatus::Renamed) => ("R", Tone::Info),
        Some(GitStatus::Conflicted) => ("!", Tone::Danger),
        None if dirty => ("•", Tone::Warning),
        None => return node,
    };
    node.note(note).tone(tone)
}

/// `path`'s tree key, one to a path: a path not in UTF-8 adds its bytes after a NUL, which no path holds.
fn key(path: &Path) -> SharedString {
    match path.to_str() {
        Some(text) => text.to_string().into(),
        None => {
            let bytes = path.as_os_str().as_encoded_bytes();
            let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("{}\0{hex}", path.to_string_lossy()).into()
        }
    }
}

/// New session here's folder: itself, or a file's parent.
pub(super) fn here_folder(path: &Path, folder: bool) -> PathBuf {
    if folder {
        path.to_path_buf()
    } else {
        path.parent()
            .expect("a listed file lies in a folder")
            .to_path_buf()
    }
}

/// New session here: the folder it starts in.
pub struct Here(pub PathBuf);

/// A right press waiting to open Files' menu.
struct MenuAsk {
    n: u64,
    /// The press's point, until a render hands it on.
    at: Option<Point<Pixels>>,
    path: PathBuf,
    here: PathBuf,
    folder: bool,
}

/// The Files panel: the shown session's folder as a tree, Git's marks on names.
pub struct Files {
    root: PathBuf,
    /// Counts roots, so each root starts a fresh tree.
    generation: usize,
    listings: HashMap<PathBuf, Listing>,
    /// The folders the tree shows open, the root among them.
    open: HashSet<PathBuf>,
    marks: HashMap<PathBuf, GitStatus>,
    /// Folders holding a mark.
    dirty: HashSet<PathBuf>,
    /// Git's changes as last marked, by path.
    changes: Arc<Vec<(PathBuf, GitStatus)>>,
    /// Why Git last failed, while it fails.
    failing: Option<String>,
    reading: Task<()>,
    /// A read under way, so a poll waits for it.
    busy: bool,
    checking: Task<()>,
    /// A Git check running, and whether another follows it.
    marking: (bool, bool),
    polling: Task<()>,
    acting: Task<()>,
    menu: Option<MenuAsk>,
    selected: Option<SharedString>,
    destroying: Option<PathBuf>,
    notice: Option<(Severity, SharedString)>,
    scroll: UniformListScrollHandle,
    /// The host the root lies on, listed through its ssh.
    remote: Option<Arc<Remote>>,
    /// Whether the bottom-left Files drawer is currently expanded.
    visible: bool,
}

impl EventEmitter<Here> for Files {}

impl Files {
    pub fn new(root: PathBuf) -> Self {
        Self {
            open: HashSet::from([root.clone()]),
            root,
            generation: 0,
            listings: HashMap::new(),
            marks: HashMap::new(),
            dirty: HashSet::new(),
            changes: Arc::default(),
            failing: None,
            reading: Task::ready(()),
            busy: false,
            checking: Task::ready(()),
            marking: (false, false),
            polling: Task::ready(()),
            acting: Task::ready(()),
            menu: None,
            selected: None,
            destroying: None,
            notice: None,
            scroll: UniformListScrollHandle::new(),
            remote: None,
            visible: false,
        }
    }

    /// Updates visibility so background polling and refreshes run when the drawer expands.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible && !self.busy {
            self.read(cx);
        }
        cx.notify();
    }

    /// Quietly syncs visibility during layout changes without re-notifying.
    pub fn set_visible_quiet(&mut self, visible: bool) {
        self.visible = visible;
    }

    /// Reads open folders and Git's marks each second, shown.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        self.polling = cx.spawn(async move |files, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if files.update(cx, |files, cx| files.tick(cx)).is_err() {
                    break;
                }
            }
        });
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let showing = self.visible && cx.has_global::<SettingsStore>();
        if !showing {
            return;
        }
        if !self.busy {
            self.read(cx);
        }
        // A change deep in a closed folder moves no listing.
        if !self.marking.0 {
            self.check(cx);
        }
    }

    /// Open folders whose folders above are open too.
    fn shown(&self) -> Vec<PathBuf> {
        let within = |folder: &&PathBuf| {
            let up = folder.ancestors().skip(1);
            up.take_while(|above| above.starts_with(&self.root))
                .all(|above| self.open.contains(above))
        };
        let shown = self.open.iter().filter(within).cloned();
        // The root, closed too, so one gone and back shows.
        let root = std::iter::once(self.root.clone());
        root.chain(shown.filter(|folder| *folder != self.root))
            .collect()
    }

    /// The tree opened or closed `folder`; opened, it reads.
    fn toggle(&mut self, folder: PathBuf, open: bool, cx: &mut Context<Self>) {
        log::debug!(
            "files: {} {}",
            folder.display(),
            if open { "opened" } else { "closed" }
        );
        if open {
            self.open.insert(folder);
            self.read(cx);
        } else {
            self.open.remove(&folder);
        }
    }

    /// Shows `folder`, on `remote`'s host when given, read afresh with its marks; a new folder starts a new tree.
    pub fn show(&mut self, folder: &Path, remote: Option<Arc<Remote>>, cx: &mut Context<Self>) {
        let host = |remote: &Option<Arc<Remote>>| remote.as_ref().map(|remote| remote.host.clone());
        if folder != self.root || host(&remote) != host(&self.remote) {
            let on = host(&remote).map_or(String::new(), |host| format!(" on {host}"));
            log::info!("files: the tree shows {}{on}", folder.display());
            let polling = std::mem::replace(&mut self.polling, Task::ready(()));
            *self = Self {
                generation: self.generation + 1,
                polling,
                ..Self::new(folder.to_path_buf())
            };
        }
        self.remote = remote;
        self.read(cx);
        self.check(cx);
    }

    /// The host the tree lies on, when another.
    pub fn remote(&self) -> Option<&Arc<Remote>> {
        self.remote.as_ref()
    }

    /// Reads Git's marks in the background, one at a time.
    fn check(&mut self, cx: &mut Context<Self>) {
        // Git runs on this host alone.
        if self.remote.is_some() {
            return;
        }
        if self.marking.0 {
            self.marking.1 = true;
            return;
        }
        self.marking = (true, false);
        let (root, last) = (self.root.clone(), self.changes.clone());
        let marked = cx.background_spawn(async move { remark(&root, &last) });
        self.checking = cx.spawn(async move |files, cx| {
            let marked = marked.await;
            files.update(cx, |files, cx| files.mark(marked, cx)).ok();
        });
    }

    /// Wears new marks, then runs a check asked meanwhile.
    fn mark(&mut self, marked: Result<Option<Marked>, String>, cx: &mut Context<Self>) {
        let root = self.root.display();
        // A failure keeps the last marks, logged once.
        let marked = match marked {
            Err(why) => {
                if self.failing.as_ref() != Some(&why) {
                    log::error!("files: no Git marks in {root}, the last kept: {why}");
                }
                self.failing = Some(why);
                None
            }
            Ok(marked) => {
                if self.failing.take().is_some() {
                    log::info!("files: Git marks {root} again");
                }
                marked
            }
        };
        if let Some((changes, marks, dirty)) = marked {
            log::debug!(
                "files: {} Git marks in {}",
                marks.len(),
                self.root.display()
            );
            (self.changes, self.marks, self.dirty) = (changes, marks, dirty);
            cx.notify();
        }
        let (_, again) = std::mem::take(&mut self.marking);
        if again {
            self.check(cx);
        }
    }

    /// Reads the root and open folders off the main thread.
    fn read(&mut self, cx: &mut Context<Self>) {
        let (folders, remote) = (self.shown(), self.remote.clone());
        let read = cx.background_spawn(async move {
            let listed = |folder: &Path| match &remote {
                Some(remote) => remote.list(folder),
                None => list(folder),
            };
            let read = folders.into_iter().map(|folder| (listed(&folder), folder));
            read.collect::<Vec<_>>()
        });
        self.busy = true;
        self.reading = cx.spawn(async move |files, cx| {
            let read = read.await;
            files
                .update(cx, |files, cx| {
                    files.busy = false;
                    files.store(read, cx);
                })
                .ok();
        });
    }

    /// Keeps what was read.
    fn store(&mut self, read: Vec<(Listing, PathBuf)>, cx: &mut Context<Self>) {
        let mut changed = false;
        for (listing, folder) in read {
            if self.listings.get(&folder) == Some(&listing) {
                continue;
            }
            match &listing {
                Ok(entries) => {
                    log::debug!("files: {} holds {}", folder.display(), entries.len())
                }
                Err(error) => log::warn!("files: {} is unreadable: {error}", folder.display()),
            }
            self.listings.insert(folder, listing);
            changed = true;
        }
        if changed {
            self.prune();
            cx.notify();
        }
    }

    /// Drops each folder, open or read before, that is gone.
    fn prune(&mut self) {
        let mut gone: Vec<PathBuf> = (self.open.iter().chain(self.listings.keys()))
            .filter(|folder| self.gone(folder))
            .cloned()
            .collect();
        gone.sort();
        gone.dedup();
        for folder in &gone {
            log::debug!("files: {} is gone", folder.display());
            self.open.remove(folder);
            self.listings.remove(folder);
        }
    }

    /// Whether a listing no longer names `folder` or one above.
    fn gone(&self, folder: &Path) -> bool {
        let mut up = folder.ancestors().take_while(|path| *path != self.root);
        up.any(|path| {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                return false;
            };
            match self.listings.get(parent) {
                Some(Ok(entries)) => !entries.iter().any(|e| e.folder && e.name == name),
                // An unreadable folder, a deleted root too, shows nothing.
                Some(Err(_)) => true,
                None => false,
            }
        })
    }

    /// Opens the menu for `path` at the pointer.
    fn ask_entry(
        &mut self,
        path: PathBuf,
        here: PathBuf,
        folder: bool,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let n = self.menu.as_ref().map_or(0, |ask| ask.n).saturating_add(1);
        log::info!("files: menu for {}", path.display());
        self.menu = Some(MenuAsk {
            n,
            at: Some(at),
            path,
            here,
            folder,
        });
        cx.notify();
    }

    /// The menu's request, once: a remounted menu would replay it.
    fn request(&mut self) -> Option<(u64, Point<Pixels>)> {
        let ask = self.menu.as_mut()?;
        Some((ask.n, ask.at.take()?))
    }

    /// The path a tree key stands for: the root, or an entry read.
    pub fn path(&self, of: &str) -> Option<PathBuf> {
        self.named(of).map(|(path, _)| path)
    }

    /// A tree key's path, and whether it is a folder.
    fn named(&self, of: &str) -> Option<(PathBuf, bool)> {
        if key(&self.root).as_ref() == of {
            return Some((self.root.clone(), true));
        }
        self.listings.iter().find_map(|(folder, listing)| {
            listing.iter().flatten().find_map(|entry| {
                let path = folder.join(&entry.name);
                (key(&path).as_ref() == of).then_some((path, entry.folder))
            })
        })
    }

    /// Folder `path`'s node, its entries once read; `untracked` when an untracked folder holds it.
    #[cfg(test)]
    fn folder(&self, path: &Path, label: String, untracked: bool) -> TreeNode {
        let own = |path: &Path| self.marks.get(mark_key(path).as_ref()).copied();
        let mark = own(path).or(untracked.then_some(GitStatus::Untracked));
        let inside = mark == Some(GitStatus::Untracked);
        let node = TreeNode::new(key(path), label).icon(IconName::Folder);
        let node = match self.listings.get(path) {
            None => node.pending(),
            Some(Err(_)) => return node.children([]).note("unreadable").tone(Tone::Danger),
            Some(Ok(entries)) => node.children(entries.iter().map(|entry| {
                let path = path.join(&entry.name);
                let label = crate::sessions::one_line(&entry.name.to_string_lossy());
                if entry.folder {
                    return self.folder(&path, label, inside);
                }
                let file = TreeNode::new(key(&path), label).icon(IconName::File);
                badge(
                    file,
                    own(&path).or(inside.then_some(GitStatus::Untracked)),
                    false,
                )
            })),
        };
        badge(node, mark, self.dirty.contains(mark_key(path).as_ref()))
    }
}

impl Render for Files {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tree = self.render_tree(window, cx);
        let notice = self.notice_banner(cx);
        let dialog = self.destroy_dialog(cx);
        let body = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .children(notice)
            .child(div().flex_1().min_h_0().child(tree))
            .children(dialog);
        if !SettingsStore::get(cx).files_menu {
            return body.into_any_element();
        }
        let local = self.remote.is_none();
        let items = match &self.menu {
            Some(ask) => menu::row(
                &cx.entity(),
                ask.path.clone(),
                ask.here.clone(),
                ask.folder,
                local,
                ask.path == self.root,
                cx,
            ),
            None => Menu::new(),
        };
        let request = self.request();
        ContextMenu::new(("files-menu", self.generation), items)
            .manual(request)
            .size_full()
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
