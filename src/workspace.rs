use std::time::Instant;

use ely_gpui_component::{
    forms::TextInput,
    i18n::text,
    primitives::{FocusScope, IconName},
    shell::{ColumnShell, ShellColumn},
    theme::ActiveTheme,
};
use gpui::{
    Action, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, StyleRefinement, Styled, Subscription, Task, Window, actions, div,
    prelude::FluentBuilder,
};

use crate::{
    blur::Blur,
    files::{Files, Here},
    git::panel::{Acted, GitPanel},
    menus,
    sessions::{self, Layout, Program, Session, orb},
    settings::SettingsStore,
    term::{Events, Launch, Pty},
};

mod commands;
mod control;
mod events;
mod folder;
mod groups;
mod herdr_tabs;
mod leave;
mod panel;
mod panes;
mod portrait;
mod rename;
mod reorder;
mod restore;
mod session;
pub(crate) mod switch;
mod toggles;
pub(crate) mod wallpaper;
mod widths;

pub use leave::Leave;
pub use restore::Keeps;
use toggles::column_toggle;
use widths::{Dragged, Side};

actions!(
    elyterminal,
    [
        ToggleSessions,
        TogglePanel,
        NewSession,
        CloseSession,
        NextSession,
        PreviousSession,
        LastSession,
        SplitRight,
        SplitDown,
        NextPane,
        PreviousPane
    ]
);

/// Swaps the shown pane with its neighbor toward a side, as Windows Terminal's `swapPane`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = elyterminal, no_json)]
pub struct MovePane(pub crate::sessions::Toward);

/// Shows the session at this place, from 0; past the last one, the key goes on to the program.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = elyterminal, no_json)]
pub struct SelectSession(pub usize);

/// The key context of the main window's content.
pub const CONTEXT: &str = "Workspace";

/// The window's title while the program names none.
pub const TITLE: &str = "ELYTerminal";

/// The main window's content: sessions, the terminal, and Git or Files, in Ely's columns.
pub struct Workspace {
    focus: FocusHandle,
    sessions: Vec<Session>,
    /// The session shown.
    active: usize,
    files: Entity<Files>,
    git: Entity<GitPanel>,
    /// What the window shows of the desktop, and the blur behind it.
    background: Blur,
    /// Column widths a drag shows before the settings hold them.
    dragged: Dragged,
    /// Draws the window at each step of the status marks while one shown moves.
    ticking: Option<Task<()>>,
    /// The shells this system holds, found as the window opened.
    found: Vec<crate::profiles::Found>,
    choosing_folder: bool,
    files_open: bool,
    files_anim: panel::PanelAnim,
    files_drawer_height: f32,
    files_resizing: Option<(f32, f32)>,
    sessions_anim: panel::PanelAnim,
    git_anim: panel::PanelAnim,
    bottom_open: bool,
    bottom_tab: portrait::BottomTab,
    git_was_repo: bool,
    git_manual: Option<bool>,
    palette: switch::Palettes,
    /// The foot's scroll, so keys run only snippets in view.
    foot_scroll: gpui::ScrollHandle,
    /// The foot's scroll as the last frame drew it.
    foot_drawn: std::rc::Rc<std::cell::Cell<Option<gpui::Point<gpui::Pixels>>>>,
    /// A close that waits for the user's word, and the programs it would end.
    leaving: Option<(Leave, Vec<String>)>,
    /// The sessions' groups, in the order their rows show.
    groups: Vec<groups::Group>,
    herdr_renaming: Option<(String, Entity<TextInput>, Subscription)>,
    kept: restore::Kept,
    _settings: Subscription,
    _acted: Subscription,
    _git: Subscription,
    _here: Subscription,
}

impl Workspace {
    /// The window's content with its first session, `pty` started from `launch` to run `program`.
    pub fn new(
        (pty, events, launch): (Pty, Events, Launch),
        program: Program,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let git = cx.new(|cx| GitPanel::new(launch.cwd.clone(), window, cx));
        // A change the Git panel made shows in Files' marks too.
        let acted = cx.subscribe(&git, |this, _, _: &Acted, cx| {
            let folder = this.sessions[this.active].pane().folder.clone();
            this.files.update(cx, |files, cx| {
                // Git marks this host's folder alone.
                if files.remote().is_none() {
                    files.show(&folder, None, cx)
                }
            });
        });
        let files = cx.new(|cx| {
            let mut files = Files::new(launch.cwd.clone());
            files.poll(cx);
            files
        });
        let here = cx.subscribe_in(&files, window, |this, _, Here(folder), window, cx| {
            if let Err(error) = this.here(folder.clone(), window, cx) {
                folder::failed(error, window, cx);
            }
        });
        let observe_git = cx.observe(&git, |this, git, cx| {
            let in_repo = git.read(cx).in_repo();
            if in_repo != this.git_was_repo {
                this.git_was_repo = in_repo;
                this.git_manual = None;
            }
            cx.notify();
        });
        let mut workspace = Self {
            focus: cx.focus_handle(),
            sessions: Vec::new(),
            active: 0,
            files,
            git,
            background: Blur::new(window, SettingsStore::get(cx)),
            dragged: Dragged::default(),
            ticking: None,
            found: crate::profiles::detected(),
            choosing_folder: false,
            files_open: false,
            files_anim: panel::PanelAnim::new(false, std::time::Duration::from_millis(200)),
            files_drawer_height: panel::DRAWER_DEFAULT_HEIGHT,
            files_resizing: None,
            sessions_anim: panel::PanelAnim::new(
                SettingsStore::get(cx).show_sessions,
                std::time::Duration::from_millis(220),
            ),
            git_anim: panel::PanelAnim::new(false, std::time::Duration::from_millis(220)),
            bottom_open: true,
            bottom_tab: portrait::BottomTab::Tabs,
            git_was_repo: false,
            git_manual: None,
            palette: switch::Palettes::new(window, cx),
            foot_scroll: gpui::ScrollHandle::new(),
            foot_drawn: Default::default(),
            leaving: None,
            groups: Vec::new(),
            herdr_renaming: None,
            kept: restore::Kept::at_quit(cx),
            _settings: cx.observe_global_in::<SettingsStore>(window, |this, window, cx| {
                let settings = SettingsStore::get(cx);
                this.background.follow(window, settings);
                let show = settings.show_sessions;
                let task = panel::drive_anim(cx, |this, now| this.sessions_anim.tick(now));
                this.sessions_anim.set_target(show, |_| task);
                cx.notify();
            }),
            _acted: acted,
            _git: observe_git,
            _here: here,
        };
        workspace.add((pty, events, launch), program, window, cx);
        workspace.select(0, window, cx);
        workspace
    }

    fn add(
        &mut self,
        started: (Pty, Events, Launch),
        program: Program,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane(started, program, window, cx);
        let id = pane.id();
        log::info!("app: session {} opens", self.sessions.len() + 1);
        // A new session joins the shown one's group.
        let group = self.sessions.get(self.active).and_then(|shown| shown.group);
        self.sessions.push(Session {
            id,
            panes: vec![pane],
            layout: Layout::Pane(id),
            focused: 0,
            name: String::new(),
            editing: None,
            bell: false,
            waiting: false,
            look: None,
            group,
        });
    }

    /// Notes each session's mark `now`, and draws the window at each step while one shown moves.
    fn tick(&mut self, now: Instant, cx: &mut Context<Self>) {
        let mut moving = false;
        for session in &mut self.sessions {
            moving |= session.note(now, cx);
        }
        if let Some(state) = self.herdr_state(cx) {
            moving |= state.tabs.iter().any(|tab| {
                matches!(
                    tab.agent.as_ref().map(|a| a.look),
                    Some(orb::Look::Working(_) | orb::Look::Waiting)
                )
            });
        }
        let moving = moving && SettingsStore::get(cx).show_sessions;
        if moving == self.ticking.is_some() {
            return;
        }
        log::debug!("app: status marks {}", if moving { "move" } else { "rest" });
        self.ticking = moving.then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(orb::wait(Instant::now()))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
        });
    }

    /// Shows session `index` and gives its terminal the keys.
    pub fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.sessions.len() {
            self.show(index, window, cx);
            self.hand_keys(window, cx);
        }
    }

    /// Shows session `index` and clears its marks; keys stay.
    fn show(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.active
            && let Some(hidden) = self.sessions.get(self.active)
        {
            for pane in &hidden.panes {
                pane.terminal.update(cx, |view, cx| {
                    view.let_go(cx);
                    view.set_front(false, window);
                });
            }
        }
        let session = &mut self.sessions[index];
        session.bell = false;
        session.waiting = false;
        for pane in &session.panes {
            pane.terminal
                .update(cx, |view, _| view.set_front(true, window));
        }
        self.active = index;
        self.show_folder(cx);
        log::debug!("app: session {} shown", index + 1);
        self.retitle(window);
        cx.notify();
    }

    /// Closes session `index`; its program hangs up. The last one closes the window.
    pub fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.sessions.len() {
            return;
        }
        let session = self.sessions.remove(index);
        log::info!("app: session {} closes", index + 1);
        // Its textures leave the window's atlas with it.
        for pane in &session.panes {
            pane.terminal
                .update(cx, |view, _| view.set_front(false, window));
        }
        if self.sessions.is_empty() {
            log::info!("app: no session left; the window closes");
            self.flush(cx);
            window.remove_window();
            return;
        }
        let shown = index == self.active;
        self.active = sessions::after_close(self.active, index, self.sessions.len());
        self.prune_groups(window, cx);
        if shown {
            // Its keys go on once the frame drops its focus.
            self.show(self.active, window, cx);
        } else {
            cx.notify();
        }
    }

    /// Its sessions, in their rows' order.
    pub fn sessions(&self) -> &[Session] {
        &self.sessions
    }

    /// The session shown, at its place in the sessions' rows.
    pub fn shown(&self) -> usize {
        self.active
    }

    /// What the shown session is called.
    fn title(&self) -> &str {
        self.sessions.get(self.active).map_or(TITLE, Session::named)
    }

    /// Full title shown in the terminal header and window titlebar:
    /// `<session/AGY name or current folder> | <本机 or SSH IP/host>`.
    pub(super) fn display_title(&self, cx: &gpui::App) -> String {
        let Some(session) = self.sessions.get(self.active) else {
            return TITLE.to_string();
        };
        let pane = session.pane();
        let focused_tab = self
            .herdr_state(cx)
            .and_then(|state| state.tabs.into_iter().find(|t| t.focused));

        let host: String = focused_tab
            .as_ref()
            .and_then(|tab| tab.ssh_host.clone())
            .or_else(|| pane.there.as_ref().map(|(h, _)| h.clone()))
            .unwrap_or_else(|| text(cx, "et.herdr.local", &[]).to_string());

        let folder = match &pane.there {
            Some((_, path)) => path.display().to_string(),
            None => crate::sessions::shown(&pane.folder, dirs::home_dir().as_deref()),
        };

        let primary: String = focused_tab
            .and_then(|tab| {
                tab.agent_title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        tab.custom_label
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
            })
            .or_else(|| (!session.name.is_empty()).then(|| session.name.clone()))
            .unwrap_or(folder);

        format!("{primary} | {host}")
    }

    fn retitle(&self, window: &mut Window) {
        let title = self.title();
        if window.window_title() != title {
            log::debug!("app: the title is {title:?}");
            window.set_window_title(title);
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.watch_keys(false, window, cx);
        self.background.fit(window);
        let now = Instant::now();
        self.tick(now, cx);
        self.keep(cx);
        let display_title = self.display_title(cx);
        if window.window_title() != display_title {
            window.set_window_title(&display_title);
        }
        let settings = SettingsStore::get(cx).clone();
        let base = cx.theme().colors.bg;
        let workspace = cx.entity();
        // It leads the first column or ends the last.
        let left = column_toggle(
            &workspace,
            ("toggle-sessions", IconName::PanelLeft),
            (
                settings.show_sessions,
                ["et.tip.hide_sessions", "et.tip.show_sessions"],
            ),
            |settings| settings.show_sessions = !settings.show_sessions,
            cx,
        );
        let vp = window.viewport_size();
        let portrait = vp.height > vp.width;
        let want_files = if portrait {
            self.bottom_open && self.bottom_tab == portrait::BottomTab::Files
        } else {
            settings.show_sessions && self.files_open
        };
        self.files
            .update(cx, |files, _| files.set_visible_quiet(want_files));
        let git_available = self.git_available(cx);
        let git_shown = !portrait && self.git_shown(cx);
        {
            let task = panel::drive_anim(cx, |this, now| this.git_anim.tick(now));
            self.git_anim.set_target(git_shown, |_| task);
        }
        let end = toggles::end_controls(&workspace, !portrait && git_available, git_shown, cx);
        let this = cx.entity();
        let mut shell = ColumnShell::new("workspace")
            .glass()
            .headers(!window.is_fullscreen())
            .on_close(move |window, cx| {
                if !this.update(cx, |this, cx| this.asks(Leave::Window, cx)) {
                    this.update(cx, |this, cx| this.flush(cx));
                    window.remove_window();
                }
            });
        let weak = cx.entity().downgrade();
        let shown = (self.sessions.get(self.active)).map(|session| {
            let many = session.panes.len() > 1;
            div()
                .size_full()
                .when(many, |panes| panes.p(cx.theme().handle_hit()))
                .child(panes::draw(&session.layout, session, &weak, window, cx))
        });
        if portrait {
            shell = shell.column(self.portrait_column(shown, end, git_available, now, window, cx));
        } else {
            let mut terminal = ShellColumn::new("terminal")
                .title(display_title)
                .title_menu(rename::header(&cx.entity(), cx))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .children(shown)
                        .child(wallpaper::ruler()),
                );
            let sessions_frac = self.sessions_anim.value();
            if sessions_frac > 0.001 {
                shell = shell.column(self.sessions_column(left, sessions_frac, now, cx));
            } else {
                terminal = terminal.leading(left);
            }
            let git_frac = self.git_anim.value();
            if git_frac > 0.001 {
                // Git's list draws every row, so terminal output must not redraw it.
                let fill = || StyleRefinement::default().size_full();
                shell = shell.column(terminal).column(
                    self.side_column_animated(Side::Panel, git_frac, cx)
                        .title(text(cx, "et.panel.git", &[]))
                        .action(end)
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .overflow_hidden()
                                .p_2()
                                .child(self.git.clone().cached(fill())),
                        ),
                );
            } else {
                shell = shell.column(terminal.action(end));
            }
        }
        // The context sits above the focus root, so its keys work wherever focus is; the palette sits outside it.
        let root = div()
            .size_full()
            .key_context(CONTEXT)
            .map(menus::window_actions)
            .on_action(cx.listener(|this, _: &ToggleSessions, _, cx| {
                this.toggle(
                    |settings| settings.show_sessions = !settings.show_sessions,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &TogglePanel, _, cx| this.toggle_git_panel(cx)))
            .on_action(
                cx.listener(|this, _: &NewSession, window, cx| this.on_new_session(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CloseSession, window, cx| this.on_close_session(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NextSession, window, cx| {
                this.on_step_session(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &PreviousSession, window, cx| {
                this.on_step_session(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                this.split(gpui::Axis::Horizontal, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                this.split(gpui::Axis::Vertical, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NextPane, window, cx| this.step_pane(true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousPane, window, cx| this.step_pane(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, MovePane(toward): &MovePane, _, cx| this.move_pane(*toward, cx)),
            )
            .on_action(
                cx.listener(|this, _: &LastSession, window, cx| this.on_last_session(window, cx)),
            )
            .on_action(cx.listener(|this, select: &SelectSession, window, cx| {
                this.on_select_session(select.0, window, cx)
            }))
            .child(
                crate::client_frame::ClientFrame::new()
                    .ground(if settings.background_image.is_empty() {
                        base.alpha(settings.background_opacity)
                    } else {
                        gpui::transparent_black()
                    })
                    .child(
                        FocusScope::new(&self.focus).root().size_full().child(
                            div()
                                .relative()
                                .size_full()
                                .children(wallpaper::paint(&settings, base, window, cx))
                                .child(shell)
                                .child(gpui::canvas(
                                    |_, _, _| {},
                                    move |_, _, window, cx| {
                                        panel::follow_files_resize(&workspace, window, cx)
                                    },
                                ))
                                .children(self.leave_prompt(cx)),
                        ),
                    ),
            );
        self.with_commands(root, cx)
    }
}
