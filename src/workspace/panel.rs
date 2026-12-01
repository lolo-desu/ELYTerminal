use std::time::{Duration, Instant};

use ely_gpui_component::{
    buttons::{ButtonVariant, IconButton},
    i18n::text,
    primitives::{Disclosure, Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::{Caption, Ellipsis},
};
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::*, px, rems,
};

use super::Workspace;
use crate::{
    sessions::{orb, plain, shown},
    term::HerdrTab,
};

/// Expanded height of the bottom-left collapsible Files drawer.
const DRAWER_HEIGHT: Pixels = px(280.0);

impl Workspace {
    /// Bottom-left collapsible Files drawer docked beneath the sessions/herdr tabs list.
    pub(super) fn left_files_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let open = self.files_open;
        let workspace = cx.entity();
        let pane = self.sessions.get(self.active).map(|s| s.pane());
        let quiet = pane.is_some_and(|p| !p.reports);
        let hint: Option<SharedString> = pane.map(|p| match &p.there {
            Some((host, path)) => format!("{host}:{}", path.display()).into(),
            None => shown(&p.folder, dirs::home_dir().as_deref()).into(),
        });
        let local = pane.is_some_and(|p| p.there.is_none());
        let choose_ws = workspace.clone();
        let choose = local.then(|| {
            IconButton::new("left-files-choose", IconName::FolderOpen)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .tooltip(text(cx, "et.files.choose_folder", &[]))
                .disabled(self.choosing_folder)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    choose_ws.update(cx, |this, cx| {
                        this.set_files_open(true, cx);
                        this.choose_folder(window, cx);
                    });
                })
        });
        let header = div()
            .id("left-files-toggle")
            .w_full()
            .h(theme.control_height(ControlSize::Md))
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .rounded(theme.radius(Radius::Sm))
            .hover(|el| el.bg(colors.hover))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(move |_, _, cx| {
                workspace.update(cx, |this, cx| this.set_files_open(!this.files_open, cx))
            })
            .child(Disclosure::new("left-files-chevron", open))
            .child(
                Icon::new(IconName::Folder)
                    .size(IconSize::Sm)
                    .color(colors.fg_muted),
            )
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Sm))
                    .text_color(colors.fg)
                    .child(text(cx, "et.panel.files", &[])),
            )
            .children(hint.map(|label| {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_subtle)
                    .child(Ellipsis::new(label))
            }))
            .children(choose);
        div()
            .flex_none()
            .w_full()
            .border_t_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .child(div().px_1().py_1().child(header))
            .when(open, |box_| {
                box_.child(
                    div()
                        .h(DRAWER_HEIGHT)
                        .w_full()
                        .flex()
                        .flex_col()
                        .border_t_1()
                        .border_color(colors.border)
                        .when(quiet, |body| {
                            body.child(
                                Caption::new(text(cx, "et.panel.no_folder", &[]))
                                    .px_3()
                                    .pt_2(),
                            )
                        })
                        .child(div().flex_1().min_h_0().p_2().child(self.files.clone())),
                )
            })
            .into_any_element()
    }

    pub(super) fn set_files_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.files_open == open {
            return;
        }
        self.files_open = open;
        self.files
            .update(cx, |files, cx| files.set_visible(open, cx));
        cx.notify();
    }

    pub(super) fn git_available(&self, cx: &App) -> bool {
        let local = self
            .sessions
            .get(self.active)
            .is_some_and(|s| s.pane().reports && s.pane().there.is_none());
        local && self.git.read(cx).in_repo()
    }

    pub(super) fn git_shown(&self, cx: &App) -> bool {
        self.git_available(cx) && self.git_manual.unwrap_or(true)
    }

    pub(super) fn toggle_git_panel(&mut self, cx: &mut Context<Self>) {
        if !self.git_available(cx) {
            return;
        }
        self.git_manual = Some(!self.git_shown(cx));
        cx.notify();
    }
}

/// Renders the agent status icon and animated orb on the right of a herdr tab row.
pub(super) fn herdr_orb(tab: &HerdrTab, ix: usize, now: Instant, cx: &App) -> Option<AnyElement> {
    let agent = tab.agent.as_ref()?;
    let theme = cx.theme();
    let colors = &theme.colors;
    let color = match agent.look {
        orb::Look::Working(_) => colors.info,
        orb::Look::Waiting => colors.warning,
        orb::Look::Error => colors.danger,
        orb::Look::Done => colors.success,
        orb::Look::Idle => colors.fg_muted,
    };
    let badge_icon = match agent.app.as_str() {
        "claude" | "agy" | "codex" => IconName::Sparkles,
        _ => IconName::Terminal,
    };
    let since = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
    let lines: Vec<SharedString> = tab
        .agents_hover
        .iter()
        .map(|line| plain(line).into())
        .collect();
    let mut box_el = div()
        .id(("herdr-tab-status", ix))
        .flex()
        .items_center()
        .gap_1()
        .child(Icon::new(badge_icon).size(IconSize::Xs).color(color))
        .child(
            div()
                .size(theme.icon_size(IconSize::Lg))
                .flex()
                .items_center()
                .justify_center()
                .child(orb::lattice(agent.look, color, now, since)),
        );
    if !lines.is_empty() {
        let tip = Tooltip::rich(move |window, _| {
            let room = window.viewport_size().height - rems(3.).to_pixels(window.rem_size());
            div()
                .id("herdr-tab-hover")
                .max_h(room)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(lines.clone())
                .into_any_element()
        });
        box_el = box_el.hoverable_tooltip(tip);
    }
    Some(box_el.into_any_element())
}
