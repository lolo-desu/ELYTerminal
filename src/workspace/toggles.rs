use ely_gpui_component::{
    buttons::{ButtonVariant, IconButton},
    i18n::text,
    primitives::IconName,
    theme::ControlSize,
};
use gpui::{App, Context, Div, Entity, ParentElement as _, Styled as _, div};

use super::Workspace;
use crate::settings::{Settings, SettingsStore, window::OpenSettings};

impl Workspace {
    /// Shows or hides a side column, as the settings keep it.
    pub(super) fn toggle(&mut self, flip: fn(&mut Settings), cx: &mut Context<Self>) {
        match SettingsStore::update(cx, flip) {
            Ok(()) => {
                let settings = SettingsStore::get(cx);
                let shown = |on: bool| if on { "shown" } else { "hidden" };
                log::info!(
                    "app: sessions {}, right column {}",
                    shown(settings.show_sessions),
                    shown(settings.show_panel)
                );
            }
            Err(error) => log::error!("app: the columns stay: {error:#}"),
        }
    }
}

/// No menu bar off macOS: a gear opens Settings. A narrow header clips its end, so the gear goes first.
pub(super) fn gear(cx: &App) -> Option<IconButton> {
    (!cfg!(target_os = "macos")).then(|| {
        IconButton::new("open-settings", IconName::Settings)
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm)
            .tooltip(text(cx, "et.settings.title", &[]))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx))
    })
}

/// A header button that hides or shows a column, saved.
pub(super) fn column_toggle(
    workspace: &Entity<Workspace>,
    (id, icon): (&'static str, IconName),
    (shown, [hide, show]): (bool, [&str; 2]),
    flip: fn(&mut Settings),
    cx: &App,
) -> IconButton {
    let workspace = workspace.clone();
    IconButton::new(id, icon)
        .variant(ButtonVariant::Ghost)
        .size(ControlSize::Sm)
        .tooltip(text(cx, if shown { hide } else { show }, &[]))
        .on_click(move |_, _, cx| workspace.update(cx, |this, cx| this.toggle(flip, cx)))
}

/// A header button that calls a custom toggle handler on the workspace.
pub(super) fn column_toggle_custom(
    workspace: &Entity<Workspace>,
    (id, icon): (&'static str, IconName),
    tip_key: &str,
    action: fn(&mut Workspace, &mut Context<Workspace>),
    cx: &App,
) -> IconButton {
    let workspace = workspace.clone();
    IconButton::new(id, icon)
        .variant(ButtonVariant::Ghost)
        .size(ControlSize::Sm)
        .tooltip(text(cx, tip_key, &[]))
        .on_click(move |_, _, cx| workspace.update(cx, action))
}

/// Top-right header controls: optional Git panel toggle alongside the settings gear.
pub(super) fn end_controls(
    workspace: &Entity<Workspace>,
    show_toggle: bool,
    git_shown: bool,
    cx: &App,
) -> Div {
    let right = show_toggle.then(|| {
        column_toggle_custom(
            workspace,
            ("toggle-panel", IconName::PanelRight),
            if git_shown {
                "et.tip.hide_panel"
            } else {
                "et.tip.show_panel"
            },
            Workspace::toggle_git_panel,
            cx,
        )
    });
    div()
        .flex()
        .items_center()
        .gap_2()
        .children(right)
        .children(gear(cx))
}
