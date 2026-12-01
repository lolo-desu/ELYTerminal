use std::time::Instant;

use ely_gpui_component::{
    buttons::{ButtonVariant, IconButton},
    i18n::text,
    primitives::IconName,
    shell::ShellColumn,
    theme::{ActiveTheme, ControlSize, TextSize},
    typography::Caption,
};
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, StatefulInteractiveElement, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use super::{Workspace, rename, wallpaper};
use crate::settings::SettingsStore;

/// Active section inside the VS Code-style portrait bottom panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BottomTab {
    #[default]
    Tabs,
    Files,
    Git,
}

impl Workspace {
    /// Full-width top-terminal / bottom-panel layout used automatically in portrait aspect ratios.
    pub(super) fn portrait_column(
        &self,
        shown: Option<Div>,
        end: Div,
        git_available: bool,
        now: Instant,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ShellColumn {
        let workspace = cx.entity();
        let herdr = self.herdr_state(cx);
        let new_tip = if herdr.is_some() {
            text(cx, "et.herdr.new_tab", &[])
        } else {
            text(cx, "et.session.new", &[])
        };
        let new_btn = IconButton::new("portrait-head-new", IconName::Plus)
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm)
            .tooltip(new_tip)
            .on_click(move |_, window, cx| {
                workspace.update(cx, |this, cx| this.on_new_session(window, cx))
            });
        ShellColumn::new("terminal")
            .title(self.title().to_string())
            .title_menu(rename::header(&cx.entity(), cx))
            .leading(self.commands_button(cx))
            .action(new_btn)
            .action(crate::profiles::button(&cx.entity(), &self.found, cx))
            .action(end)
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .relative()
                            .children(shown)
                            .child(wallpaper::ruler()),
                    )
                    .child(self.bottom_panel(git_available, now, window, cx)),
            )
    }

    fn bottom_panel(
        &self,
        git_available: bool,
        now: Instant,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = match self.bottom_tab {
            BottomTab::Git if !git_available => BottomTab::Tabs,
            other => other,
        };
        let border_color = cx.theme().colors.border;
        let theme = cx.theme();
        let colors = &theme.colors;
        let workspace = cx.entity();
        let herdr = self.herdr_state(cx);
        let tab_count = herdr
            .as_ref()
            .map_or_else(|| self.sessions.len(), |s| s.tabs.len());
        let tabs_title = if herdr.is_some() {
            format!("{} ({tab_count})", text(cx, "et.herdr.tabs", &[]))
        } else {
            format!("{} ({tab_count})", text(cx, "et.keys.sessions", &[]))
        };
        let tab_btn = |id: &'static str, kind: BottomTab, label: String| {
            let is_active = self.bottom_open && active == kind;
            let ws = workspace.clone();
            div()
                .id(id)
                .h_full()
                .px_2()
                .flex()
                .items_center()
                .cursor_pointer()
                .border_b_2()
                .border_color(if is_active {
                    colors.accent
                } else {
                    gpui::transparent_black()
                })
                .text_size(theme.text_size(TextSize::Xs))
                .font_weight(if is_active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if is_active {
                    colors.fg
                } else {
                    colors.fg_muted
                })
                .hover(|el| el.text_color(colors.fg))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |_, _, cx| {
                    ws.update(cx, |this, cx| this.select_bottom_tab(kind, cx))
                })
                .child(label)
        };
        let pane = self.sessions.get(self.active).map(|s| s.pane());
        let local = pane.is_some_and(|p| p.there.is_none());
        let quiet = pane.is_some_and(|p| !p.reports);
        let right_action = match active {
            BottomTab::Tabs => {
                let ws = workspace.clone();
                let tip = if herdr.is_some() {
                    text(cx, "et.herdr.new_tab", &[])
                } else {
                    text(cx, "et.session.new", &[])
                };
                Some(
                    IconButton::new("bottom-new-tab", IconName::Plus)
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Sm)
                        .tooltip(tip)
                        .on_click(move |_, window, cx| {
                            ws.update(cx, |this, cx| this.on_new_session(window, cx))
                        }),
                )
            }
            BottomTab::Files if local => {
                let ws = workspace.clone();
                Some(
                    IconButton::new("bottom-choose-folder", IconName::FolderOpen)
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Sm)
                        .tooltip(text(cx, "et.files.choose_folder", &[]))
                        .disabled(self.choosing_folder)
                        .on_click(move |_, window, cx| {
                            ws.update(cx, |this, cx| this.choose_folder(window, cx))
                        }),
                )
            }
            _ => None,
        };
        let flip_ws = workspace.clone();
        let chevron = IconButton::new(
            "bottom-panel-toggle",
            if self.bottom_open {
                IconName::ChevronDown
            } else {
                IconName::ChevronUp
            },
        )
        .variant(ButtonVariant::Ghost)
        .size(ControlSize::Sm)
        .on_click(move |_, _, cx| {
            flip_ws.update(cx, |this, cx| {
                this.bottom_open = !this.bottom_open;
                let files_visible = this.bottom_open && this.bottom_tab == BottomTab::Files;
                this.files
                    .update(cx, |files, cx| files.set_visible(files_visible, cx));
                cx.notify();
            })
        });
        let header = div()
            .flex_none()
            .h(px(34.0))
            .w_full()
            .px_2()
            .bg(colors.sunken)
            .border_t_1()
            .border_color(colors.border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(tab_btn("bottom-tab-sessions", BottomTab::Tabs, tabs_title))
                    .child(tab_btn(
                        "bottom-tab-files",
                        BottomTab::Files,
                        text(cx, "et.panel.files", &[]).to_string(),
                    ))
                    .when(git_available, |strip| {
                        strip.child(tab_btn(
                            "bottom-tab-git",
                            BottomTab::Git,
                            text(cx, "et.panel.git", &[]).to_string(),
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(right_action)
                    .child(chevron),
            );
        if !self.bottom_open {
            return header.into_any_element();
        }
        let body_h: Pixels = (window.viewport_size().height * 0.34).clamp(px(190.0), px(360.0));
        let body = match active {
            BottomTab::Tabs => {
                let drag = SettingsStore::get(cx).drag_sessions;
                let list = match herdr {
                    Some(ref state) => self.herdr_tab_list(state, now, cx),
                    None => self.session_list(drag, now, cx),
                };
                self.with_pinned(list, cx).into_any_element()
            }
            BottomTab::Files => div()
                .size_full()
                .flex()
                .flex_col()
                .when(quiet, |el| {
                    el.child(
                        Caption::new(text(cx, "et.panel.no_folder", &[]))
                            .px_3()
                            .pt_2(),
                    )
                })
                .child(div().flex_1().min_h_0().p_2().child(self.files.clone()))
                .into_any_element(),
            BottomTab::Git => {
                let fill = StyleRefinement::default().size_full();
                div()
                    .size_full()
                    .p_2()
                    .child(self.git.clone().cached(fill))
                    .into_any_element()
            }
        };
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .h(body_h)
                    .w_full()
                    .border_t_1()
                    .border_color(border_color)
                    .child(body),
            )
            .into_any_element()
    }

    fn select_bottom_tab(&mut self, kind: BottomTab, cx: &mut Context<Self>) {
        if self.bottom_open && self.bottom_tab == kind {
            self.bottom_open = false;
        } else {
            self.bottom_tab = kind;
            self.bottom_open = true;
        }
        let files_visible = self.bottom_open && self.bottom_tab == BottomTab::Files;
        self.files
            .update(cx, |files, cx| files.set_visible(files_visible, cx));
        cx.notify();
    }
}
