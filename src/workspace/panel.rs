use std::time::{Duration, Instant};

use ely_gpui_component::{
    i18n::text,
    primitives::{Disclosure, Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::{Caption, Ellipsis},
};
use gpui::{
    AnyElement, App, Context, DispatchPhase, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Task, Window, div, prelude::*, px, rems,
};

use super::Workspace;
use crate::{
    sessions::{orb, plain, shown},
    term::HerdrTab,
};

/// Default expanded height of the bottom-left collapsible Files drawer.
pub(super) const DRAWER_DEFAULT_HEIGHT: f32 = 280.0;
const DRAWER_MIN_HEIGHT: f32 = 100.0;
const DRAWER_MAX_HEIGHT: f32 = 560.0;
const ANIM_STEP: Duration = Duration::from_millis(8);

/// Nonlinear cubic ease-out animator for sidebars and collapsible drawers.
pub(super) struct PanelAnim {
    target: bool,
    from: f32,
    value: f32,
    started: Option<Instant>,
    duration: Duration,
    task: Option<Task<()>>,
}

impl PanelAnim {
    pub(super) fn new(open: bool, duration: Duration) -> Self {
        let value = if open { 1.0 } else { 0.0 };
        Self {
            target: open,
            from: value,
            value,
            started: None,
            duration,
            task: None,
        }
    }

    /// Current eased progress in `0.0..=1.0`.
    pub(super) fn value(&self) -> f32 {
        self.value
    }

    /// Transitions smoothly toward `open` using a cubic ease-out curve.
    pub(super) fn set_target(
        &mut self,
        open: bool,
        drive: impl FnOnce(Duration) -> Task<()>,
    ) {
        if self.target == open {
            return;
        }
        self.target = open;
        self.from = self.value;
        self.started = Some(Instant::now());
        self.task = Some(drive(self.duration));
    }

    /// Advances the cubic ease-out curve; returns `true` while still animating.
    pub(super) fn tick(&mut self, now: Instant) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        let to = if self.target { 1.0 } else { 0.0 };
        let secs = self.duration.as_secs_f32().max(0.001);
        let t = (now.saturating_duration_since(started).as_secs_f32() / secs).clamp(0.0, 1.0);
        // Cubic ease-out: snappy initial launch, silky nonlinear deceleration.
        let eased = 1.0 - (1.0 - t).powi(3);
        self.value = self.from + (to - self.from) * eased;
        if t >= 1.0 {
            self.value = to;
            self.started = None;
            self.task = None;
            false
        } else {
            true
        }
    }
}

/// Spawns a 120 Hz animation driver task that steps one `PanelAnim` field on `Workspace`.
pub(super) fn drive_anim(
    cx: &mut Context<Workspace>,
    mut step: impl FnMut(&mut Workspace, Instant) -> bool + 'static,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(ANIM_STEP).await;
            let Ok(keep) = this.update(cx, |this, cx| {
                let keep = step(this, Instant::now());
                cx.notify();
                keep
            }) else {
                break;
            };
            if !keep {
                break;
            }
        }
    })
}

/// Tracks pointer movement while the user drags the Files drawer resize handle.
pub(super) fn follow_files_resize(
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &App,
) {
    if workspace.read(cx).files_resizing.is_none() {
        return;
    }
    let move_ws = workspace.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        move_ws.update(cx, |this, cx| {
            let Some((start_y, start_h)) = this.files_resizing else {
                return;
            };
            if event.pressed_button != Some(MouseButton::Left) {
                this.files_resizing = None;
                cx.notify();
                return;
            }
            let delta = start_y - f32::from(event.position.y);
            let next = (start_h + delta).clamp(DRAWER_MIN_HEIGHT, DRAWER_MAX_HEIGHT);
            if (next - this.files_drawer_height).abs() >= 0.5 {
                this.files_drawer_height = next;
                cx.notify();
            }
        });
    });
    let up_ws = workspace.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
            return;
        }
        up_ws.update(cx, |this, cx| {
            if this.files_resizing.take().is_some() {
                cx.notify();
            }
        });
    });
}

impl Workspace {
    /// Bottom-left collapsible Files drawer docked beneath the sessions/herdr tabs list.
    pub(super) fn left_files_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let open = self.files_open;
        let frac = self.files_anim.value();
        let workspace = cx.entity();
        let pane = self.sessions.get(self.active).map(|s| s.pane());
        let quiet = pane.is_some_and(|p| !p.reports);
        let root_label: SharedString = pane
            .map(|p| match &p.there {
                Some((host, path)) => format!("{host}:{}", path.display()).into(),
                None => shown(&p.folder, dirs::home_dir().as_deref()).into(),
            })
            .unwrap_or_else(|| text(cx, "et.panel.files", &[]));
        let resizing = self.files_resizing.is_some();
        let resize_ws = workspace.clone();
        let resize_handle = (frac > 0.01).then(|| {
            div()
                .id("left-files-resize-handle")
                .w_full()
                .h(px(6.0))
                .cursor_row_resize()
                .flex()
                .items_center()
                .justify_center()
                .group("files-resize")
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    resize_ws.update(cx, |this, cx| {
                        this.files_resizing =
                            Some((f32::from(event.position.y), this.files_drawer_height));
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .w_full()
                        .h(px(if resizing { 2.0 } else { 1.0 }))
                        .bg(if resizing {
                            colors.accent
                        } else {
                            colors.border
                        })
                        .group_hover("files-resize", |el| el.h(px(2.0)).bg(colors.accent)),
                )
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
            .rounded(px(6.0))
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
                    .flex_1()
                    .min_w_0()
                    .text_size(theme.text_size(TextSize::Sm))
                    .text_color(colors.fg)
                    .child(Ellipsis::new(root_label)),
            );

        let animated_height = (self.files_drawer_height * frac).max(0.0);
        div()
            .flex_none()
            .w_full()
            .when(frac <= 0.01, |el| el.border_t_1().border_color(colors.border))
            .flex()
            .flex_col()
            .children(resize_handle)
            .child(div().p(px(4.0)).child(header))
            .when(frac > 0.001, |box_| {
                box_.child(
                    div()
                        .h(px(animated_height))
                        .w_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .h(px(self.files_drawer_height))
                                .w_full()
                                .flex()
                                .flex_col()
                                .when(quiet, |body| {
                                    body.child(
                                        Caption::new(text(cx, "et.panel.no_folder", &[]))
                                            .px_3()
                                            .pt_2(),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .px(px(6.0))
                                        .py(px(4.0))
                                        .child(self.files.clone()),
                                ),
                        ),
                )
            })
            .into_any_element()
    }

    /// Whether the active session's herdr instance is currently awaiting a prefix command key.
    pub(super) fn herdr_prefix_active(&self, cx: &App) -> bool {
        self.sessions
            .get(self.active)
            .is_some_and(|s| s.terminal().read(cx).herdr_prefix_active())
    }

    /// Compact herdr prefix keybinding strip shown above the footer while prefix mode is active.
    pub(super) fn herdr_prefix_hints(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let mono = theme.mono_family.clone();
        let cap_radius = theme.radius(Radius::Sm);
        let prefix = self
            .sessions
            .get(self.active)
            .map(|s| s.terminal().read(cx).herdr_prefix_label().to_string())
            .unwrap_or_else(|| "Ctrl+X".to_string());
        let hints: [(&str, &str); 7] = [
            ("c", "新建"),
            ("X", "关闭"),
            ("v", "竖分"),
            ("-", "横分"),
            ("e", "编辑"),
            ("E", "目录"),
            ("n/p", "切页"),
        ];
        div()
            .id("herdr-prefix-hints")
            .flex_shrink_0()
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .bg(colors.sunken)
            .border_t_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().size(px(6.0)).rounded_full().bg(colors.accent))
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(theme.text_size(TextSize::Xs))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(colors.fg)
                                    .child(prefix),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(colors.fg_muted)
                            .child("Esc 取消"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(8.0))
                    .gap_y(px(5.0))
                    .children(hints.into_iter().map(|(key, label)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .min_w(px(18.0))
                                    .px(px(4.0))
                                    .py(px(0.5))
                                    .flex()
                                    .justify_center()
                                    .rounded(cap_radius)
                                    .bg(colors.surface)
                                    .border_1()
                                    .border_b_2()
                                    .border_color(colors.border_strong)
                                    .font_family(mono.clone())
                                    .text_size(px(10.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(colors.fg)
                                    .child(key),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(colors.fg_muted)
                                    .child(label),
                            )
                    })),
            )
            .into_any_element()
    }

    pub(super) fn set_files_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.files_open == open {
            return;
        }
        self.files_open = open;
        self.files
            .update(cx, |files, cx| files.set_visible(open, cx));
        let task = drive_anim(cx, |this, now| this.files_anim.tick(now));
        self.files_anim.set_target(open, |_| task);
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
        let next = !self.git_shown(cx);
        self.git_manual = Some(next);
        let task = drive_anim(cx, |this, now| this.git_anim.tick(now));
        self.git_anim.set_target(next, |_| task);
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
    let since = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
    let lines: Vec<SharedString> = tab
        .agents_hover
        .iter()
        .map(|line| plain(line).into())
        .collect();
    let mut box_el = div()
        .id(("herdr-tab-status", ix))
        .size(theme.icon_size(IconSize::Xl))
        .flex()
        .items_center()
        .justify_center()
        .child(orb::lattice(agent.look, color, now, since));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_anim_uses_nonlinear_cubic_ease_out() {
        let mut anim = PanelAnim::new(false, Duration::from_millis(200));
        let t0 = Instant::now();
        anim.target = true;
        anim.from = 0.0;
        anim.started = Some(t0);

        // At halfway (t = 0.5), cubic ease-out is 1 - 0.5^3 = 0.875 (faster start, softer end).
        assert!(anim.tick(t0 + Duration::from_millis(100)));
        assert!((anim.value() - 0.875).abs() < 0.02, "got {}", anim.value());

        assert!(!anim.tick(t0 + Duration::from_millis(220)));
        assert_eq!(anim.value(), 1.0);
    }
}
