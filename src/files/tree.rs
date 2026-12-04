use std::{
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
};

use ely_gpui_component::{
    data_display::Tone,
    lists::GitStatus,
    motion::Spinner,
    primitives::{Disclosure, DragGhost, Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Ellipsis,
};
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    uniform_list,
};

use super::{Files, here_folder, key, marks::mark_key};
use crate::sessions;

/// Drag payload when a Files tree row is dragged onto the terminal.
pub struct FileDrag {
    pub key: SharedString,
    pub label: SharedString,
}

#[derive(Clone)]
struct FlatRow {
    key: SharedString,
    path: PathBuf,
    label: String,
    depth: usize,
    folder: bool,
    open: bool,
    loading: bool,
    note: Option<&'static str>,
    tone: Option<Tone>,
}

impl Files {
    pub(super) fn render_tree(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The drawer header itself represents `self.root`, so list its direct children at depth 0
        // without duplicating the root folder row underneath.
        self.open.insert(self.root.clone());
        let mut rows = Vec::new();
        self.flatten_children(&self.root, 0, false, &mut rows);
        let rows = Rc::new(rows);
        let count = rows.len();
        let files = cx.entity();
        let selected = self.selected.clone();
        let generation = self.generation;
        let list = uniform_list(("files-list", generation), count, move |range, _, cx| {
            draw_rows(&files, &rows, selected.as_ref(), range, cx)
        })
        .track_scroll(&self.scroll)
        .size_full();
        let base_handle = self.scroll.0.borrow().base_handle.clone();
        crate::smooth::wrap(("files-smooth", generation), &base_handle, list, window, cx)
    }

    fn flatten(
        &self,
        path: &Path,
        label: String,
        depth: usize,
        untracked: bool,
        out: &mut Vec<FlatRow>,
    ) {
        let own = |path: &Path| self.marks.get(mark_key(path).as_ref()).copied();
        let mark = own(path).or(untracked.then_some(GitStatus::Untracked));
        let inside = mark == Some(GitStatus::Untracked);
        let dirty = self.dirty.contains(mark_key(path).as_ref());
        let open = self.open.contains(path);
        let listing = self.listings.get(path);
        let unreadable = matches!(listing, Some(Err(_)));
        let (note, tone) = if unreadable {
            (Some("unreadable"), Some(Tone::Danger))
        } else {
            badge_parts(mark, dirty)
        };
        out.push(FlatRow {
            key: key(path),
            path: path.to_path_buf(),
            label,
            depth,
            folder: true,
            open,
            loading: false,
            note,
            tone,
        });
        if !open {
            return;
        }
        self.flatten_children(path, depth + 1, inside, out);
    }

    fn flatten_children(
        &self,
        path: &Path,
        child_depth: usize,
        untracked: bool,
        out: &mut Vec<FlatRow>,
    ) {
        let own = |path: &Path| self.marks.get(mark_key(path).as_ref()).copied();
        let mark = own(path).or(untracked.then_some(GitStatus::Untracked));
        let inside = mark == Some(GitStatus::Untracked);
        let listing = self.listings.get(path);
        match listing {
            None => out.push(FlatRow {
                key: format!("{}\0loading", key(path)).into(),
                path: path.to_path_buf(),
                label: String::new(),
                depth: child_depth,
                folder: false,
                open: false,
                loading: true,
                note: None,
                tone: None,
            }),
            Some(Err(_)) => {}
            Some(Ok(entries)) => {
                for entry in entries {
                    let child = path.join(&entry.name);
                    let child_label = sessions::one_line(&entry.name.to_string_lossy());
                    if entry.folder {
                        self.flatten(&child, child_label, child_depth, inside, out);
                    } else {
                        let (note, tone) = badge_parts(
                            own(&child).or(inside.then_some(GitStatus::Untracked)),
                            false,
                        );
                        out.push(FlatRow {
                            key: key(&child),
                            path: child,
                            label: child_label,
                            depth: child_depth,
                            folder: false,
                            open: false,
                            loading: false,
                            note,
                            tone,
                        });
                    }
                }
            }
        }
    }
}

fn badge_parts(mark: Option<GitStatus>, dirty: bool) -> (Option<&'static str>, Option<Tone>) {
    match mark {
        Some(GitStatus::Modified) => (Some("M"), Some(Tone::Warning)),
        Some(GitStatus::Added) => (Some("A"), Some(Tone::Success)),
        Some(GitStatus::Deleted) => (Some("D"), Some(Tone::Danger)),
        Some(GitStatus::Untracked) => (Some("U"), Some(Tone::Success)),
        Some(GitStatus::Renamed) => (Some("R"), Some(Tone::Info)),
        Some(GitStatus::Conflicted) => (Some("!"), Some(Tone::Danger)),
        None if dirty => (Some("•"), Some(Tone::Warning)),
        None => (None, None),
    }
}

fn draw_rows(
    files: &gpui::Entity<Files>,
    rows: &Rc<Vec<FlatRow>>,
    selected: Option<&SharedString>,
    range: Range<usize>,
    cx: &App,
) -> Vec<AnyElement> {
    range
        .map(|ix| draw_row(files, &rows[ix], ix, selected, cx))
        .collect()
}

fn draw_row(
    files: &gpui::Entity<Files>,
    row: &FlatRow,
    ix: usize,
    selected: Option<&SharedString>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let colors = &theme.colors;
    let indent = theme.tree_indent();
    if row.loading {
        return div()
            .id(("file-loading", ix))
            .h(theme.control_height(ControlSize::Sm))
            .px_2()
            .pl(indent * row.depth as f32)
            .flex()
            .items_center()
            .child(Spinner::new(("file-spin", ix)).size(IconSize::Xs))
            .into_any_element();
    }
    let is_selected = selected == Some(&row.key);
    let ink = row.tone.map(|tone| match tone {
        Tone::Warning => colors.warning,
        Tone::Success => colors.success,
        Tone::Danger => colors.danger,
        Tone::Info => colors.info,
        _ => colors.fg_muted,
    });
    let chevron = div()
        .flex_none()
        .w(indent)
        .ml(indent * row.depth as f32)
        .flex()
        .justify_center()
        .when(row.folder, |slot| {
            let toggle_files = files.clone();
            let path = row.path.clone();
            let next_open = !row.open;
            slot.child(Disclosure::new(("file-chev", ix), row.open))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    toggle_files.update(cx, |files, cx| files.toggle(path.clone(), next_open, cx));
                })
        });
    let icon = Icon::new(if row.folder {
        IconName::Folder
    } else {
        IconName::File
    })
    .size(IconSize::Sm)
    .color(ink.unwrap_or(colors.fg_muted));
    let label = div()
        .flex_1()
        .min_w_0()
        .text_size(theme.text_size(TextSize::Sm))
        .text_color(ink.unwrap_or(colors.fg))
        .child(Ellipsis::new(row.label.clone()));
    let note = row.note.map(|note| {
        div()
            .flex_none()
            .text_size(theme.text_size(TextSize::Xs))
            .text_color(ink.unwrap_or(colors.fg_muted))
            .child(note)
    });
    let click_files = files.clone();
    let right_files = files.clone();
    let key_click = row.key.clone();
    let path_click = row.path.clone();
    let folder = row.folder;
    let next_open = !row.open;
    let path_menu = row.path.clone();
    let drag = FileDrag {
        key: row.key.clone(),
        label: row.label.clone().into(),
    };
    div()
        .id(("file-row", ix))
        .w_full()
        .h(theme.control_height(ControlSize::Sm))
        .px_2()
        .rounded(theme.radius(Radius::Sm))
        .flex()
        .items_center()
        .gap_1p5()
        .when(is_selected, |el| el.bg(colors.active))
        .hover(|el| {
            el.bg(if is_selected {
                colors.active
            } else {
                colors.hover
            })
        })
        .child(chevron)
        .child(icon)
        .child(label)
        .children(note)
        .on_click(move |event, _, cx| {
            click_files.update(cx, |files, cx| {
                files.selected = Some(key_click.clone());
                if event.click_count() >= 2 {
                    if folder {
                        files.toggle(path_click.clone(), next_open, cx);
                    } else if files.remote.is_none() {
                        log::info!("files: opening {}", path_click.display());
                        cx.open_with_system(&path_click);
                    }
                }
                cx.notify();
            });
        })
        .on_mouse_down(MouseButton::Right, move |event, _, cx| {
            right_files.update(cx, |files, cx| {
                files.selected = Some(key(&path_menu));
                files.ask_entry(
                    path_menu.clone(),
                    here_folder(&path_menu, folder),
                    folder,
                    event.position,
                    cx,
                );
            });
        })
        .on_drag(drag, move |drag, _, _, cx| {
            let icon = if folder {
                IconName::Folder
            } else {
                IconName::File
            };
            DragGhost::new(drag.label.clone(), Some(icon), cx)
        })
        .into_any_element()
}
