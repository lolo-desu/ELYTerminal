//! The Commands palette: every command of the keymap, found by its words, run where its keys would run it.

use ely_gpui_component::{
    buttons::{Button, ButtonVariant, IconButton},
    i18n::text,
    menus::{Menu, MenuItem, menu_under},
    navigation::{Command as Row, CommandPalette},
    primitives::{Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, Radius},
};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, ElementId, FocusHandle,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, WindowHandle, div, px,
};

use super::{
    Workspace,
    switch::Palette::{Commands, Sessions},
};
use crate::{
    keymap::{self, Command},
    settings::{SettingsStore, window::SettingsWindow},
    term::input::FIND_INPUT,
};

/// Optical size and vertical alignment adjustment for a footer icon so every glyph reads as the same visual weight.
#[derive(Clone, Copy)]
struct OpticalIcon {
    name: IconName,
    scale: f32,
    y_offset: f32,
}

fn render_optical_icon(icon: OpticalIcon, color: gpui::Hsla) -> Div {
    let mut wrap = div().flex().items_center().justify_center();
    if icon.y_offset < 0.0 {
        wrap = wrap.mb(px(-icon.y_offset));
    } else if icon.y_offset > 0.0 {
        wrap = wrap.mt(px(icon.y_offset));
    }
    wrap.child(
        Icon::new(icon.name)
            .size(IconSize::Sm)
            .scale(icon.scale)
            .color(color),
    )
}

#[derive(IntoElement)]
struct FootIconButton {
    id: ElementId,
    icon: OpticalIcon,
    tooltip: SharedString,
    on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
}

impl FootIconButton {
    fn new(
        id: impl Into<ElementId>,
        icon: OpticalIcon,
        tooltip: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            tooltip: tooltip.into(),
            on_click: Box::new(on_click),
        }
    }
}

impl RenderOnce for FootIconButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let side = theme.control_height(ControlSize::Sm);
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.tooltip.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(side)
            .rounded(theme.radius(Radius::Md))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .hover(|style| style.bg(colors.hover))
            .active(|style| style.bg(colors.active))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(self.on_click)
            .tooltip(Tooltip::text(self.tooltip))
            .child(render_optical_icon(self.icon, colors.fg))
    }
}

#[derive(IntoElement)]
struct FootMenuButton {
    id: ElementId,
    icon: OpticalIcon,
    tooltip: SharedString,
    menu: Menu,
}

impl FootMenuButton {
    fn new(
        id: impl Into<ElementId>,
        icon: OpticalIcon,
        tooltip: impl Into<SharedString>,
        menu: Menu,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            tooltip: tooltip.into(),
            menu,
        }
    }
}

impl RenderOnce for FootMenuButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let icon = self.icon;
        let tooltip = self.tooltip;
        menu_under(
            id.clone(),
            &self.menu,
            |click| {
                FootIconButton::new((id, "button"), icon, tooltip, move |event, window, cx| {
                    click(event, window, cx)
                })
                .into_any_element()
            },
            window,
            cx,
        )
    }
}

impl Workspace {
    /// The sessions column's keyboard button, which opens the palette.
    pub(super) fn commands_button(&self, cx: &mut Context<Self>) -> IconButton {
        let this = cx.entity();
        IconButton::new("commands", IconName::Keyboard)
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm)
            .tooltip(text(cx, "et.session.commands", &[]))
            .on_click(move |_, _, cx| this.update(cx, |this, cx| this.open_palette(Commands, cx)))
    }

    /// Folder picker button placed beside Commands in the sessions column foot.
    fn choose_folder_button(&self, cx: &mut Context<Self>) -> Option<IconButton> {
        let local = self
            .sessions
            .get(self.active)
            .is_some_and(|s| s.pane().there.is_none());
        if !local {
            return None;
        }
        let this = cx.entity();
        Some(
            IconButton::new("foot-choose-folder", IconName::FolderPlus)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .tooltip(text(cx, "et.files.choose_folder", &[]))
                .disabled(self.choosing_folder)
                .on_click(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.set_files_open(true, cx);
                        this.choose_folder(window, cx);
                    });
                }),
        )
    }

    /// Paste button in the sessions column foot.
    fn paste_button(&self, cx: &mut Context<Self>) -> FootIconButton {
        let this = cx.entity();
        FootIconButton::new(
            "foot-paste",
            OpticalIcon {
                name: IconName::Clipboard,
                scale: 0.95,
                y_offset: -1.0,
            },
            text(cx, "et.menu.paste", &[]),
            move |_, window, cx| {
                let Some(session) = this.read(cx).sessions.get(this.read(cx).active) else {
                    return;
                };
                let terminal = session.terminal().clone();
                let focus = gpui::Focusable::focus_handle(&terminal, cx);
                window.focus(&focus, cx);
                terminal.update(cx, |terminal, cx| terminal.paste(cx));
            },
        )
    }

    /// SSH quick-connect menu reading non-wildcard hosts from `~/.ssh/config`.
    fn ssh_menu_button(&self, cx: &mut Context<Self>) -> Option<FootMenuButton> {
        let hosts = ssh_config_hosts();
        if hosts.is_empty() {
            return None;
        }
        let this = cx.entity();
        let mut menu = Menu::new();
        for (alias, hostname) in hosts {
            let this = this.clone();
            let label: SharedString = match hostname {
                Some(ip) if ip != alias => format!("{alias} ({ip})").into(),
                _ => alias.clone().into(),
            };
            menu = menu.item(MenuItem::new(label).on_click(move |window, cx| {
                let workspace = this.read(cx);
                let Some(session) = workspace.sessions.get(workspace.active) else {
                    return;
                };
                let terminal = session.terminal().clone();
                let focus = gpui::Focusable::focus_handle(&terminal, cx);
                window.focus(&focus, cx);
                terminal.update(cx, |terminal, cx| {
                    terminal.typed(&format!("ssh {alias}"), cx);
                });
            }));
        }
        Some(FootMenuButton::new(
            "foot-ssh-menu",
            OpticalIcon {
                name: IconName::Server,
                scale: 0.90,
                y_offset: 0.0,
            },
            "SSH",
            menu,
        ))
    }

    /// Triggers herdr's edit-current-terminal command (equivalent to `<prefix> e`).
    fn edit_terminal_button(&self, cx: &mut Context<Self>) -> FootIconButton {
        let this = cx.entity();
        let tip: SharedString = self
            .sessions
            .get(self.active)
            .map(|s| {
                format!(
                    "编辑当前终端 ({} e)",
                    s.terminal().read(cx).herdr_prefix_label()
                )
            })
            .unwrap_or_else(|| "编辑当前终端 (Ctrl+X e)".to_string())
            .into();
        FootIconButton::new(
            "foot-edit-terminal",
            OpticalIcon {
                name: IconName::SquarePen,
                scale: 0.98,
                y_offset: 0.0,
            },
            tip,
            move |_, window, cx| {
                let workspace = this.read(cx);
                let Some(session) = workspace.sessions.get(workspace.active) else {
                    return;
                };
                let terminal = session.terminal().clone();
                let focus = gpui::Focusable::focus_handle(&terminal, cx);
                window.focus(&focus, cx);
                terminal.update(cx, |terminal, cx| terminal.edit_in_herdr(cx));
            },
        )
    }

    /// Opens the active pane's current directory (local or SSH remote via SFTP) in GNOME Files.
    fn open_in_files_button(&self, cx: &mut Context<Self>) -> FootIconButton {
        let this = cx.entity();
        FootIconButton::new(
            "foot-open-in-files",
            OpticalIcon {
                name: IconName::ExternalLink,
                scale: 1.04,
                y_offset: -1.5,
            },
            "在文件管理器中打开当前目录",
            move |_, _, cx| {
                let workspace = this.read(cx);
                let Some(session) = workspace.sessions.get(workspace.active) else {
                    return;
                };
                let pane = session.pane();
                let there = pane.there.clone();
                let folder = pane.folder.clone();
                let herdr = session.terminal().read(cx).herdr_state().is_some();
                cx.background_executor()
                    .spawn(async move {
                        open_dir_in_file_manager(there, folder, herdr);
                    })
                    .detach();
            },
        )
    }

    /// The sessions' rows over the Commands button and the pinned commands' buttons.
    pub(super) fn with_pinned(&self, list: AnyElement, cx: &mut Context<Self>) -> Div {
        let rows = div()
            .id("sessions")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .child(list);
        let prefix_active = self.herdr_prefix_active(cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(rows)
            .children(prefix_active.then(|| self.herdr_prefix_hints(cx)))
            // A line above the foot; its clip is its bounds.
            .child(
                div()
                    .flex_shrink_0()
                    .h(gpui::px(1.))
                    .bg(cx.theme().colors.border),
            )
            .child(self.foot(cx))
    }

    /// The Commands button, quick actions, and pinned/snippet buttons at the very bottom of the sidebar.
    pub(super) fn foot(&self, cx: &mut Context<Self>) -> Div {
        let pinned = &SettingsStore::get(cx).pinned;
        let this = cx.entity();
        let buttons: Vec<_> = keymap::commands()
            .into_iter()
            .filter(|command| pinned.contains(&command.name))
            .map(|command| {
                let this = this.clone();
                let id = SharedString::from(format!("pinned-{}", command.name));
                Button::new(id, command.title(cx))
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .on_click(move |_, window, cx| {
                        let workspace = this.read(cx);
                        let Some(session) = workspace.sessions.get(workspace.active) else {
                            return log::warn!("app: {} has no session to run in", command.name);
                        };
                        let terminal = session.terminal().clone();
                        log::info!("app: {} from its pinned button", command.name);
                        let focus = gpui::Focusable::focus_handle(&terminal, cx);
                        run(&command, &focus, window, cx)
                    })
            })
            .collect();
        let choose = self.choose_folder_button(cx);
        let paste = self.paste_button(cx);
        let ssh_menu = self.ssh_menu_button(cx);
        let edit_term = self.edit_terminal_button(cx);
        let open_files = self.open_in_files_button(cx);
        let leading_count = 1
            + usize::from(choose.is_some())
            + 1
            + usize::from(ssh_menu.is_some())
            + 2;
        let snippets = self.snippet_buttons(leading_count + buttons.len(), cx);
        // Outer 4px inset + inner 8px radius = 12px concentric match with ClientFrame::RADIUS.
        // Use a pixel cap (not `relative(0.5)` inside an auto-height wrapper) so buttons never clip in half.
        let inner = div()
            .id("pinned")
            .w_full()
            .max_h(gpui::px(220.0))
            .overflow_y_scroll()
            .track_scroll(&self.foot_scroll)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(gpui::px(2.0))
            .px(gpui::px(4.0))
            .py(gpui::px(3.0))
            .rounded(gpui::px(8.0))
            .child(self.commands_button(cx))
            .children(choose)
            .child(paste)
            .children(ssh_menu)
            .child(edit_term)
            .child(open_files)
            .children(buttons)
            .children(snippets)
            .child(self.foot_ruler());
        div().flex_shrink_0().w_full().p(gpui::px(4.0)).child(inner)
    }

    /// Notes the foot's scroll as each frame draws it.
    fn foot_ruler(&self) -> impl gpui::IntoElement {
        let (scroll, drawn) = (self.foot_scroll.clone(), self.foot_drawn.clone());
        let note = move |_, _, _: &mut Window, _: &mut App| {
            let now = scroll.offset();
            if drawn.replace(Some(now)) != Some(now) {
                log::debug!("app: the foot shows its scroll at {:?}", now.y);
            }
        };
        gpui::canvas(|_, _, _| (), note).absolute().size_0()
    }

    /// A button per snippet, the foot's children from `first` on.
    fn snippet_buttons(&self, first: usize, cx: &mut Context<Self>) -> Vec<Button> {
        let snippets = SettingsStore::get(cx).snippets.clone();
        let this = cx.entity();
        let button = |(index, snippet): (usize, crate::settings::Snippet)| {
            let this = this.clone();
            let scroll = self.foot_scroll.clone();
            let drawn = self.foot_drawn.clone();
            let id = gpui::ElementId::Name(format!("snippet {}", snippet.name).into());
            Button::new(id, snippet.name.clone())
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |event, window, cx| {
                    // A key runs only a snippet drawn whole.
                    if let ClickEvent::Keyboard(key) = event {
                        if drawn.get() != Some(scroll.offset()) {
                            window.refresh();
                            return log::info!(
                                "app: snippet {} waits for its scroll",
                                snippet.name
                            );
                        }
                        if !inside(scroll.bounds(), key.bounds, window.scale_factor()) {
                            scroll.scroll_to_item(first + index);
                            window.refresh();
                            return log::info!("app: snippet {} asks to scroll", snippet.name);
                        }
                    }
                    let workspace = this.read(cx);
                    let Some(session) = workspace.sessions.get(workspace.active) else {
                        return log::warn!(
                            "app: snippet {} has no session to type in",
                            snippet.name
                        );
                    };
                    let terminal = session.terminal().clone();
                    log::info!("app: snippet {} from its button", snippet.name);
                    let focus = gpui::Focusable::focus_handle(&terminal, cx);
                    window.focus(&focus, cx);
                    terminal.update(cx, |terminal, cx| terminal.typed(&snippet.text, cx));
                })
        };
        snippets.into_iter().enumerate().map(button).collect()
    }

    /// The window's content with the palette over it while open, outside the workspace's key context, so its keys stay the palette's.
    pub(super) fn with_commands(&self, root: Div, cx: &mut Context<Self>) -> Div {
        crate::interface::dress(div(), cx)
            .relative()
            .size_full()
            .on_action(
                cx.listener(|this, _: &super::switch::SwitchSession, _, cx| {
                    this.open_palette(Sessions, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &super::switch::OpenCommands, _, cx| {
                this.open_palette(Commands, cx)
            }))
            .child(root)
            .children(
                self.commands_palette(cx)
                    .map(|palette| self.palette.hold(Commands, palette)),
            )
            .children(
                self.switcher(cx)
                    .map(|switcher| self.palette.hold(Sessions, switcher)),
            )
    }

    /// The palette while open: each command a press can run now, in its group with its keys.
    fn commands_palette(&self, cx: &mut Context<Self>) -> Option<CommandPalette> {
        if self.palette.open != Some(super::switch::Palette::Commands) {
            return None;
        }
        let terminal = self.sessions.get(self.active)?.terminal().clone();
        let finding = terminal.read(cx).find_focus(cx);
        let settings = settings_window(cx);
        let shortcuts = &SettingsStore::get(cx).shortcuts;
        let all = keymap::commands();
        let (closer, this) = (cx.entity(), cx.entity());
        let mut palette = CommandPalette::new("commands", move |_, cx| {
            closer.update(cx, |this, cx| {
                this.close_palette(super::switch::Palette::Commands, cx)
            })
        });
        for group in all.chunk_by(|a, b| a.group == b.group) {
            let rows = group
                .iter()
                // Its own opener cannot run while it is open.
                .filter(|command| command.name != "open_commands")
                .filter(|command| place(command, finding.is_some(), settings.is_some()).is_some())
                .map(|command| {
                    let keys = command.keys(shortcuts, &all);
                    let row = Row::new(command.name.clone(), command.title(cx));
                    keys.into_iter().fold(row, Row::keys)
                });
            palette = palette.group(text(cx, group[0].group, &[]), rows);
        }
        Some(palette.on_run(move |name, window, cx| {
            let Some(command) = keymap::commands().into_iter().find(|c| c.name == **name) else {
                log::error!("app: the Commands palette ran {name}, which no command is");
                return;
            };
            let workspace = this.read(cx);
            let Some(terminal) = workspace.sessions.get(workspace.active) else {
                return;
            };
            let terminal = terminal.terminal().clone();
            let finding = terminal.read(cx).find_focus(cx);
            let settings = settings_window(cx);
            log::info!("app: {name} from the Commands palette");
            match place(&command, finding.is_some(), settings.is_some()) {
                Some(Place::Terminal) => {
                    let focus = gpui::Focusable::focus_handle(&terminal, cx);
                    run(&command, &focus, window, cx)
                }
                Some(Place::Find) => run(
                    &command,
                    &finding.expect("the find box is open"),
                    window,
                    cx,
                ),
                Some(Place::Settings) => {
                    let settings = settings.expect("Settings is open");
                    let ran = settings.update(cx, |_, window, cx| {
                        window.dispatch_action(command.action(), cx)
                    });
                    if let Err(error) = ran {
                        log::error!("app: {name} did not reach Settings: {error:#}");
                    }
                }
                None => log::warn!("app: {name} has nowhere to run now"),
            }
        }))
    }
}

/// Where a command runs.
enum Place {
    Terminal,
    Find,
    Settings,
}

/// Where a command runs now: the find box's own while it is open, Settings' own while that is, the rest in the shown terminal.
fn place(command: &Command, finding: bool, settings: bool) -> Option<Place> {
    match command.context() {
        Some(FIND_INPUT) => finding.then_some(Place::Find),
        Some(context) if context == crate::settings::window::CONTEXT => {
            settings.then_some(Place::Settings)
        }
        _ => Some(Place::Terminal),
    }
}

/// Hands `focus` the keys, then runs the command there, as its key would.
fn run(command: &Command, focus: &FocusHandle, window: &mut Window, cx: &mut App) {
    window.focus(focus, cx);
    window.dispatch_action(command.action(), cx);
}

/// The open Settings window.
fn settings_window(cx: &App) -> Option<WindowHandle<SettingsWindow>> {
    cx.windows()
        .into_iter()
        .find_map(|window| window.downcast::<SettingsWindow>())
}

/// Whether `item` lies within `view`, edges in device pixels.
fn inside(view: Bounds<Pixels>, item: Bounds<Pixels>, scale: f32) -> bool {
    let edges = |bounds: Bounds<Pixels>| {
        let device = |at: Pixels| (f32::from(at) * scale).round() as i32;
        let (start, end) = (bounds.origin, bounds.bottom_right());
        (
            device(start.x),
            device(start.y),
            device(end.x),
            device(end.y),
        )
    };
    let ((left, top, right, bottom), (x, y, far_x, far_y)) = (edges(view), edges(item));
    left <= x && top <= y && far_x <= right && far_y <= bottom
}

/// Reads non-wildcard `Host` aliases and optional `HostName`s from `~/.ssh/config`.
fn ssh_config_hosts() -> Vec<(String, Option<String>)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(home.join(".ssh").join("config")) else {
        return Vec::new();
    };
    parse_ssh_config_hosts(&text)
}

fn parse_ssh_config_hosts(text: &str) -> Vec<(String, Option<String>)> {
    let mut hosts: Vec<(String, Option<String>)> = Vec::new();
    let mut current_indices: Vec<usize> = Vec::new();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        if key.eq_ignore_ascii_case("Host") {
            current_indices.clear();
            let aliases: Vec<&str> = parts.collect();
            // Skip multi-host shared rule blocks (like RemoteForward groups) and wildcards.
            if aliases.len() != 1 {
                continue;
            }
            let alias = aliases[0];
            if alias.contains('*') || alias.contains('?') || alias.starts_with('!') {
                continue;
            }
            if let Some(pos) = hosts.iter().position(|(a, _)| a == alias) {
                current_indices.push(pos);
            } else {
                hosts.push((alias.to_string(), None));
                current_indices.push(hosts.len() - 1);
            }
        } else if key.eq_ignore_ascii_case("HostName")
            && let Some(val) = parts.next()
        {
            for &ix in &current_indices {
                if hosts[ix].1.is_none() {
                    hosts[ix].1 = Some(val.to_string());
                }
            }
        }
    }
    hosts
}

/// Opens a local directory or SSH remote directory in GNOME Files / system file manager.
fn open_dir_in_file_manager(
    there: Option<(String, std::path::PathBuf)>,
    folder: std::path::PathBuf,
    herdr: bool,
) {
    if let Some((host, remote_path)) = there {
        if let Some(home) = dirs::home_dir() {
            let script = home.join(".local/bin/herdr-open-remote");
            if script.exists() {
                let _ = std::process::Command::new(&script)
                    .env("ELY_SSH_HOST", &host)
                    .env("ELY_SSH_PATH", remote_path.to_string_lossy().as_ref())
                    .spawn();
                return;
            }
        }
    } else if herdr
        && let Some(home) = dirs::home_dir()
    {
        let script = home.join(".local/bin/herdr-open-remote");
        if script.exists() {
            let _ = std::process::Command::new(&script).spawn();
            return;
        }
    }
    let path = folder.to_string_lossy().to_string();
    for (bin, args) in [
        ("/usr/bin/gio", vec!["open", path.as_str()]),
        ("/usr/bin/nautilus", vec![path.as_str()]),
        ("/usr/bin/xdg-open", vec![path.as_str()]),
    ] {
        if std::path::Path::new(bin).exists() {
            let _ = std::process::Command::new(bin).args(args).spawn();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    #[test]
    fn parses_ssh_config_hosts_skipping_wildcards_and_shared_blocks() {
        let cfg = "\
Host 20.121
    HostName 10.80.20.121
    User aaa

Host 20.126
    HostName 10.80.20.126

Host 20.121 20.126 10.80.20.*
    RemoteForward 127.0.0.1:17881 127.0.0.1:17881

Host *
    User aaa
";
        let parsed = parse_ssh_config_hosts(cfg);
        assert_eq!(
            parsed,
            vec![
                ("20.121".into(), Some("10.80.20.121".into())),
                ("20.126".into(), Some("10.80.20.126".into())),
            ]
        );
    }

    #[test]
    fn a_button_whole_at_125_percent_is_inside() {
        let at = |x: f32, width: f32| {
            Bounds::new(point(px(x / 1.25), px(0.)), size(px(width / 1.25), px(20.)))
        };
        let view = at(0., 400.);
        assert!(
            inside(view, at(10., 71.), 1.25),
            "whole, 10 and 71 device pixels"
        );
        assert!(!inside(view, at(380., 71.), 1.25), "cut at the right");
    }

    #[test]
    fn each_command_runs_where_its_keys_would_and_only_there() {
        let commands = keymap::commands();
        let at = |name: &str, finding, settings| {
            let command = commands.iter().find(|c| c.name == name).expect(name);
            place(command, finding, settings).map(|place| matches!(place, Place::Terminal))
        };
        for name in [
            "new_session",
            "session_8",
            "last_session",
            "copy",
            "next_prompt",
            "quit",
        ] {
            assert_eq!(at(name, false, false), Some(true), "{name}");
        }
        assert_eq!(at("find_newer", false, true), None, "no find box open");
        assert_eq!(at("find_newer", true, false), Some(false));
        assert_eq!(at("close_settings", true, false), None, "no Settings open");
        assert_eq!(at("close_settings", false, true), Some(false));
    }
}
