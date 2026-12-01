use std::time::Instant;

use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    forms::{Input, InputEvent, TextInput},
    i18n::text,
    lists::ListItem,
    menus::{ContextMenu, Menu, MenuItem},
    motion::Reorder,
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, TextSize},
};
use gpui::{
    AnyElement, App, Context, Entity, Focusable, IntoElement, MouseButton, ParentElement,
    SharedString, Styled, Window, div, prelude::*, rems,
};

use super::{Workspace, panel::herdr_orb};
use crate::{
    sessions::shown,
    settings::SettingsStore,
    term::{HerdrState, HerdrTab, herdr_api},
};

impl Workspace {
    pub(super) fn herdr_state(&self, cx: &App) -> Option<HerdrState> {
        self.sessions
            .get(self.active)?
            .terminal()
            .read(cx)
            .herdr_state()
            .cloned()
    }

    pub(super) fn herdr_tab_list(
        &self,
        state: &HerdrState,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let workspace = cx.entity();
        let mut root = div().flex().flex_col().w_full().gap_1();
        if state.workspaces.len() > 1 {
            let ws_bar = div().flex().flex_wrap().gap_1().pb_1().children(
                state.workspaces.iter().enumerate().map(|(ix, ws)| {
                    let switch = workspace.clone();
                    let socket = state.socket.clone();
                    let ws_id = ws.workspace_id.clone();
                    let label = if ws.label.is_empty() {
                        format!("{}", ws.number)
                    } else {
                        ws.label.clone()
                    };
                    Button::new(("herdr-ws", ix), label)
                        .size(ControlSize::Sm)
                        .variant(if ws.focused {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Ghost
                        })
                        .on_click(move |_, window, cx| {
                            let socket = socket.clone();
                            let ws_id = ws_id.clone();
                            switch.update(cx, |this, cx| {
                                this.run_herdr(window, cx, move || {
                                    herdr_api::focus_workspace(&socket, &ws_id)
                                });
                            });
                        })
                }),
            );
            root = root.child(ws_bar);
        }
        let rows: Vec<(String, AnyElement)> = state
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| {
                let row = self.herdr_tab_row(&workspace, state, tab, ix, now, cx);
                (tab.tab_id.clone(), row)
            })
            .collect();
        let socket = state.socket.clone();
        let tabs: Vec<String> = state.tabs.iter().map(|t| t.tab_id.clone()).collect();
        let reorder_ws = workspace.clone();
        let reorder =
            Reorder::new(SharedString::from("herdr-tabs")).on_reorder(move |from, to, _, cx| {
                let Some(tab_id) = tabs.get(from).cloned() else {
                    return;
                };
                let socket = socket.clone();
                reorder_ws.update(cx, |this, cx| {
                    this.run_herdr_bg(cx, move || herdr_api::move_tab(&socket, &tab_id, to));
                });
            });
        let list = rows
            .into_iter()
            .fold(reorder, |list, (key, row)| {
                list.row(key, div().pb_0p5().child(row))
            })
            .into_any_element();
        root.child(list).into_any_element()
    }

    fn herdr_tab_row(
        &self,
        this: &Entity<Self>,
        state: &HerdrState,
        tab: &HerdrTab,
        ix: usize,
        now: Instant,
        cx: &App,
    ) -> AnyElement {
        let tab_id = tab.tab_id.clone();
        let socket = state.socket.clone();
        let home = dirs::home_dir();
        let folder_label = tab.cwd.as_deref().map(|cwd| shown(cwd, home.as_deref()));
        let title = if tab.agent.is_some() {
            tab.agent_title
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| tab.custom_label.clone())
                .or(folder_label)
                .unwrap_or_else(|| {
                    tab.agent
                        .as_ref()
                        .map(|a| a.app.clone())
                        .unwrap_or_default()
                })
        } else {
            tab.custom_label
                .clone()
                .or(folder_label)
                .unwrap_or_else(|| format!("{}", ix + 1))
        };
        let host_line = tab
            .ssh_host
            .as_deref()
            .map(SharedString::from)
            .unwrap_or_else(|| text(cx, "et.herdr.local", &[]));
        let editing = self
            .herdr_renaming
            .as_ref()
            .filter(|(id, _, _)| *id == tab.tab_id);
        let is_editing = editing.is_some();
        let select_ws = this.clone();
        let select_id = tab_id.clone();
        let select_sock = socket.clone();
        let rename_title = tab.custom_label.clone().unwrap_or_else(|| title.clone());
        let theme = cx.theme();
        let colors = &theme.colors;
        let index_badge = div()
            .flex_none()
            .w(rems(1.05))
            .text_center()
            .text_size(theme.text_size(TextSize::Xs))
            .text_color(colors.fg_subtle.alpha(if tab.focused { 0.85 } else { 0.5 }))
            .child(format!("{}", ix + 1));
        let mut item = ListItem::new(("herdr-tab", ix), title)
            .selected(tab.focused)
            .strong(tab.focused)
            .leading(index_badge)
            .description(host_line)
            .on_click(
                move |event, window, cx| match (is_editing, event.click_count()) {
                    (true, _) => {}
                    (false, 2..) => {
                        let rename_id = select_id.clone();
                        let label = rename_title.clone();
                        select_ws.update(cx, |this, cx| {
                            this.herdr_start_rename(rename_id, label, window, cx)
                        });
                    }
                    (false, _) => {
                        let focus_id = select_id.clone();
                        let focus_sock = select_sock.clone();
                        select_ws.update(cx, |this, cx| {
                            this.run_herdr(window, cx, move || {
                                herdr_api::focus_tab(&focus_sock, &focus_id)
                            });
                        });
                    }
                },
            );
        if let Some((_, input, _)) = editing {
            let cancel_ws = this.clone();
            let cancel_id = tab_id.clone();
            let editor = div()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        cancel_ws.update(cx, |this, cx| {
                            this.herdr_end_rename(&cancel_id, false, window, cx)
                        });
                    }
                })
                .child(Input::new(input).size(ControlSize::Sm));
            item = item.editor(editor);
        }
        if let Some(mark) = herdr_orb(tab, ix, now, cx) {
            item = item.trailing(mark);
        }
        let middle_ws = this.clone();
        let middle_id = tab_id.clone();
        let middle_sock = socket.clone();
        let row = div()
            .w_full()
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                cx.stop_propagation();
                let id = middle_id.clone();
                let sock = middle_sock.clone();
                middle_ws.update(cx, |this, cx| {
                    this.run_herdr(window, cx, move || herdr_api::close_tab(&sock, &id));
                });
            })
            .child(item);
        if !SettingsStore::get(cx).session_menu {
            return row.into_any_element();
        }
        let menu = herdr_menu(this, state, tab, cx);
        ContextMenu::new(("herdr-tab-menu", ix), menu)
            .w_full()
            .child(row)
            .into_any_element()
    }

    pub(super) fn herdr_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.herdr_state(cx) else {
            return;
        };
        let cwd = self
            .sessions
            .get(self.active)
            .map(|s| s.pane().folder.clone());
        self.run_herdr(window, cx, move || {
            herdr_api::create_tab(&state.socket, &state.workspace_id, cwd.as_deref())
        });
    }

    pub(super) fn herdr_close_focused_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.herdr_state(cx) else {
            return;
        };
        let Some(tab_id) = state.focused_tab_id.or_else(|| {
            state
                .tabs
                .iter()
                .find(|t| t.focused)
                .map(|t| t.tab_id.clone())
        }) else {
            return;
        };
        self.run_herdr(window, cx, move || {
            herdr_api::close_tab(&state.socket, &tab_id)
        });
    }

    pub(super) fn herdr_step_tab(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.herdr_state(cx) else {
            return;
        };
        let count = state.tabs.len();
        if count <= 1 {
            return;
        }
        let current = state.tabs.iter().position(|t| t.focused).unwrap_or(0);
        let by = if forward { 1 } else { count - 1 };
        let next = state.tabs[(current + by) % count].tab_id.clone();
        self.run_herdr(window, cx, move || {
            herdr_api::focus_tab(&state.socket, &next)
        });
    }

    pub(super) fn herdr_select_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.herdr_state(cx) else {
            return false;
        };
        let Some(tab) = state.tabs.get(index) else {
            return false;
        };
        let tab_id = tab.tab_id.clone();
        self.run_herdr(window, cx, move || {
            herdr_api::focus_tab(&state.socket, &tab_id)
        });
        true
    }

    pub(super) fn herdr_select_last_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.herdr_state(cx) else {
            return;
        };
        if let Some(tab) = state.tabs.last() {
            let tab_id = tab.tab_id.clone();
            self.run_herdr(window, cx, move || {
                herdr_api::focus_tab(&state.socket, &tab_id)
            });
        }
    }

    fn herdr_start_rename(
        &mut self,
        tab_id: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .herdr_renaming
            .as_ref()
            .is_some_and(|(id, _, _)| *id == tab_id)
        {
            return;
        }
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_text(label.clone(), cx);
            input.select(0..label.len(), cx);
            input
        });
        let id_for_sub = tab_id.clone();
        let sub = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            if matches!(event, InputEvent::Submit | InputEvent::Blur) {
                this.herdr_end_rename(&id_for_sub, true, window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.herdr_renaming = Some((tab_id, input, sub));
        cx.notify();
    }

    fn herdr_end_rename(
        &mut self,
        tab_id: &str,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .herdr_renaming
            .as_ref()
            .is_some_and(|(id, _, _)| id == tab_id)
        {
            return;
        }
        let Some((id, input, _)) = self.herdr_renaming.take() else {
            return;
        };
        let held = input.focus_handle(cx).is_focused(window);
        let next = input.read(cx).text().trim().to_string();
        if held && let Some(shown) = self.sessions.get(self.active) {
            window.focus(&shown.terminal().focus_handle(cx), cx);
        }
        if keep
            && !next.is_empty()
            && let Some(state) = self.herdr_state(cx)
        {
            let target = id;
            self.run_herdr_bg(cx, move || {
                herdr_api::rename_tab(&state.socket, &target, &next)
            });
        }
        cx.notify();
    }

    fn run_herdr(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    ) {
        if let Some(shown) = self.sessions.get(self.active) {
            window.focus(&shown.terminal().focus_handle(cx), cx);
        }
        self.run_herdr_bg(cx, action);
    }

    fn run_herdr_bg(
        &self,
        cx: &mut Context<Self>,
        action: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    ) {
        let terminal = self.sessions.get(self.active).map(|s| s.terminal().clone());
        cx.spawn(async move |_, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { action() })
                .await;
            if let Err(err) = res {
                log::error!("herdr: command failed: {err:#}");
            }
            if let Some(terminal) = terminal {
                terminal.update(cx, |view, _| view.refresh_herdr());
            }
        })
        .detach();
    }
}

fn herdr_menu(workspace: &Entity<Workspace>, state: &HerdrState, tab: &HerdrTab, cx: &App) -> Menu {
    let rename_ws = workspace.clone();
    let new_ws = workspace.clone();
    let close_ws = workspace.clone();
    let tab_id = tab.tab_id.clone();
    let label = if tab.label.is_empty() {
        format!("{}", tab.number)
    } else {
        tab.label.clone()
    };
    let close_id = tab.tab_id.clone();
    let close_sock = state.socket.clone();
    Menu::new()
        .item(
            MenuItem::new(text(cx, "et.herdr.rename_tab", &[]))
                .icon(IconName::Pencil)
                .on_click(move |window, cx| {
                    rename_ws.update(cx, |this, cx| {
                        this.herdr_start_rename(tab_id.clone(), label.clone(), window, cx)
                    });
                }),
        )
        .item(
            MenuItem::new(text(cx, "et.herdr.new_tab", &[]))
                .icon(IconName::Plus)
                .on_click(move |window, cx| {
                    new_ws.update(cx, |this, cx| this.herdr_new_tab(window, cx));
                }),
        )
        .separator()
        .item(
            MenuItem::new(text(cx, "et.herdr.close_tab", &[]))
                .icon(IconName::X)
                .on_click(move |window, cx| {
                    let id = close_id.clone();
                    let sock = close_sock.clone();
                    close_ws.update(cx, |this, cx| {
                        this.run_herdr(window, cx, move || herdr_api::close_tab(&sock, &id));
                    });
                }),
        )
}
