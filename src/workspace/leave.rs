//! A close that would end running programs asks first: the window's, Quit's and the last session's.

use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    i18n::text,
    theme::{ActiveTheme, Radius, TextSize},
};
use gpui::{
    AnyElement, App, BoxShadow, Context, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, point, px,
};

use super::Workspace;
use crate::{sessions::plain, settings::SettingsStore};

/// What a confirmed close does.
#[derive(Clone, Copy, Debug)]
pub enum Leave {
    /// The window closes.
    Window,
    /// The app quits.
    Quit,
    /// The app quits and starts again, into an update.
    Restart,
    /// Session `0` closes, or only its pane `1`; the window goes with its last.
    Close(usize, Option<usize>),
}

impl Workspace {
    /// Each pane running a program: its session's number and the program.
    fn running(&self, cx: &App) -> Vec<String> {
        self.sessions
            .iter()
            .enumerate()
            .flat_map(|(index, session)| {
                session.panes.iter().filter_map(move |pane| {
                    let program = pane.terminal.read(cx).busy()?;
                    Some(format!("{} {program}", index + 1))
                })
            })
            .collect()
    }

    /// Asks before `leave` while a program runs and the settings ask; false when nothing asks.
    pub fn asks(&mut self, leave: Leave, cx: &mut Context<Self>) -> bool {
        if !SettingsStore::get(cx).confirm_quit {
            return false;
        }
        let running = self.running(cx);
        if running.is_empty() {
            return false;
        }
        log::info!(
            "app: {leave:?} asks first, {} running: {running:?}",
            running.len()
        );
        self.leaving = Some((leave, running));
        cx.notify();
        true
    }

    /// A close the user asked for: one that ends the window asks first.
    pub fn close_asked(
        &mut self,
        index: usize,
        pane: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last =
            self.sessions.len() == 1 && pane.is_none_or(|_| self.sessions[index].panes.len() == 1);
        if !(last && self.asks(Leave::Close(index, pane), cx)) {
            self.go(Leave::Close(index, pane), window, cx);
        }
    }

    fn go(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        match leave {
            Leave::Window => {
                log::info!("app: the window closes");
                self.flush(cx);
                window.remove_window();
            }
            Leave::Quit => {
                log::info!("app: quitting");
                cx.quit();
            }
            Leave::Restart => {
                log::info!("app: restarting");
                cx.restart();
            }
            Leave::Close(index, Some(pane)) => self.close_pane(index, pane, window, cx),
            Leave::Close(index, None) => self.close(index, window, cx),
        }
    }

    /// The leave prompt, clipped strictly inside `ClientFrame`'s rounded window bounds
    /// so its backdrop never bleeds into the transparent shadow inset.
    pub(super) fn leave_prompt(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (leave, running) = self.leaving.clone()?;
        let this = cx.entity();
        let settle = move |go: bool| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    if this.leaving.take().is_none() {
                        return;
                    }
                    log::info!(
                        "app: {leave:?} {}",
                        if go { "goes on" } else { "cancelled" }
                    );
                    if go {
                        this.go(leave, window, cx);
                    }
                    cx.notify();
                })
            }
        };
        let theme = cx.theme();
        let colors = &theme.colors;
        let list = div()
            .id("leave-running-list")
            .flex()
            .flex_col()
            .gap_0p5()
            .max_h(px(240.0))
            .overflow_y_scroll()
            .text_size(theme.text_size(TextSize::Sm))
            .text_color(colors.fg)
            .children(running.iter().map(|line| div().child(plain(line))));
        let cancel_click = settle(false);
        let go_click = settle(true);
        let backdrop_click = settle(false);
        let count = running.len().to_string();
        let card = div()
            .id("leave-guard-card")
            .w(px(380.0))
            .max_w(gpui::relative(0.9))
            .p_5()
            .rounded(theme.radius(Radius::Lg))
            .bg(colors.surface)
            .border_1()
            .border_color(colors.border_strong)
            .shadow(vec![BoxShadow {
                color: colors.shadow.alpha(0.35),
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }])
            .flex()
            .flex_col()
            .gap_3()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Lg))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(colors.fg)
                            .child(text(cx, "et.leave.title", &[("count", &count)])),
                    )
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Sm))
                            .text_color(colors.fg_muted)
                            .child(text(cx, "et.leave.detail", &[])),
                    ),
            )
            .child(list)
            .child(
                div()
                    .pt_2()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("leave-cancel", text(cx, "et.leave.cancel", &[]))
                            .variant(ButtonVariant::Secondary)
                            .on_click(move |_, window, cx| cancel_click(window, cx)),
                    )
                    .child(
                        Button::new("leave-go", text(cx, "et.leave.go", &[]))
                            .variant(ButtonVariant::Primary)
                            .on_click(move |_, window, cx| go_click(window, cx)),
                    ),
            );
        let overlay = div()
            .id("leave-guard")
            .absolute()
            .inset_0()
            .occlude()
            .bg(colors.shadow.alpha(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                backdrop_click(window, cx);
            })
            .child(card);
        Some(overlay.into_any_element())
    }
}
