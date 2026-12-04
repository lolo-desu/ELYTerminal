use std::{path::PathBuf, time::Instant};

use anyhow::Context as _;
use ely_gpui_component::{
    buttons::{ButtonVariant, IconButton},
    i18n::text,
    primitives::IconName,
    shell::ShellColumn,
    theme::{ActiveTheme, ControlSize},
};
use gpui::{
    Context, EntityId, InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, Window, div,
};

use super::{Side, Workspace};
use crate::{
    sessions::Program,
    settings::{self, SettingsStore, StartIn},
    term::{
        Events, Launch, Pty, config,
        shell::{ShellIntegration, Start, command, launch},
        spawn,
    },
};

impl Workspace {
    pub(super) fn on_new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.herdr_state(cx).is_some() {
            self.herdr_new_tab(window, cx);
        } else {
            self.new_session(window, cx);
        }
    }

    pub(super) fn on_close_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.herdr_state(cx).is_some() {
            self.herdr_close_focused_tab(window, cx);
        } else {
            let focused = self.sessions[self.active].focused;
            self.close_asked(self.active, Some(focused), window, cx);
        }
    }

    pub(super) fn on_step_session(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.herdr_state(cx).is_some() {
            self.herdr_step_tab(forward, window, cx);
        } else {
            self.step(forward, window, cx);
        }
    }

    pub(super) fn on_last_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.herdr_state(cx).is_some() {
            self.herdr_select_last_tab(window, cx);
        } else {
            self.select(self.sessions.len().saturating_sub(1), window, cx);
        }
    }

    pub(super) fn on_select_session(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.herdr_state(cx).is_some() {
            if !self.herdr_select_tab(index, window, cx) {
                cx.propagate();
            }
        } else if index < self.sessions.len() {
            self.select(index, window, cx);
        } else {
            cx.propagate();
        }
    }

    /// Shows the next session, or the one before, round the ends.
    pub(super) fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.sessions.len();
        let by = if forward { 1 } else { count - 1 };
        self.select((self.active + by) % count, window, cx);
    }

    /// A session of the set shell, where Start in says.
    pub(super) fn new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(start) = self.start_in(cx) else {
            return;
        };
        let program = Program {
            shell: SettingsStore::get(cx).shell.clone(),
            ..Program::default()
        };
        if let Err(error) = self.open(program, start, None, window, cx) {
            log::error!("app: no new session: {error:#}");
        }
    }

    /// A profile's session: `shell` with `args`, in `folder` or where Start in says.
    pub fn profile(
        &mut self,
        (shell, args): (String, Vec<String>),
        folder: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = match folder {
            Some(folder) => Start::In(folder),
            None => match self.start_in(cx) {
                Some(start) => start,
                None => return,
            },
        };
        log::info!("app: a profile opens {shell} with {} arguments", args.len());
        let program = Program {
            shell,
            args,
            written: false,
        };
        if let Err(error) = self.open(program, start, None, window, cx) {
            log::error!("app: no profile session: {error:#}");
        }
    }

    /// Where Start in puts a new session; none when its folder is gone.
    fn start_in(&self, cx: &Context<Self>) -> Option<Start> {
        let settings = SettingsStore::get(cx);
        match settings.start_in {
            StartIn::Home => Some(Start::Home),
            StartIn::Session => Some(
                self.sessions
                    .get(self.active)
                    .map_or(Start::Home, |session| {
                        Start::In(session.pane().folder.clone())
                    }),
            ),
            StartIn::Folder => match settings::start_folder(&settings.start_folder) {
                Ok(folder) => Some(Start::In(folder)),
                Err(error) => {
                    log::error!("app: no new session: {error:#}");
                    None
                }
            },
        }
    }

    /// Session `id` again: the shell it runs, in the folder it last reported.
    pub fn duplicate(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some((program, folder, index)) = self
            .sessions
            .iter()
            .enumerate()
            .find(|(_, session)| session.id == id)
            .map(|(index, session)| {
                let pane = session.pane();
                (pane.program.clone(), pane.folder.clone(), index)
            })
        else {
            log::error!("app: there is no session {id:?} to duplicate");
            return;
        };
        log::info!("app: session {id:?} duplicates into {}", folder.display());
        if let Err(error) = self.open(program, Start::In(folder), Some(index + 1), window, cx) {
            log::error!("app: no duplicate session: {error:#}");
        }
    }

    /// The shown shell in `folder`, right after the shown row.
    pub fn here(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let program = self
            .sessions
            .get(self.active)
            .map(|session| session.pane().program.clone())
            .context("app: no active session for the chosen folder")?;
        log::info!("app: session here {}", folder.display());
        let at = Some(self.active + 1);
        self.open(program, Start::In(folder), at, window, cx)
    }

    /// Shows a session Windows handed over, last.
    #[cfg(windows)]
    pub fn adopt(
        &mut self,
        started: (Pty, Events, Launch),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add(started, Program::default(), window, cx);
        let id = self.sessions[self.sessions.len() - 1].id;
        self.arrange();
        let index = (self.sessions.iter())
            .position(|session| session.id == id)
            .expect("the session handed over");
        self.select(index, window, cx);
    }

    /// Starts `program` from `start`, its pty sized as the first layout will fit it.
    pub(super) fn started(
        &self,
        program: &Program,
        start: Start,
        cx: &Context<Self>,
    ) -> anyhow::Result<(Pty, Events, Launch)> {
        let Program {
            shell,
            args,
            written,
        } = program;
        let launch = match (written, start) {
            (true, Start::In(folder)) => command(shell, args, folder)?,
            (true, Start::Home) => anyhow::bail!("app: a written program starts in a folder"),
            (false, start) => launch(shell, args, start, &cx.global::<ShellIntegration>().0)?,
        };
        let (pty, events) = spawn(&launch, (80, 24), (8, 16), config(SettingsStore::get(cx)))?;
        Ok((pty, events, launch))
    }

    /// Shows a session of `program` from `start`, at `at` or last.
    fn open(
        &mut self,
        program: Program,
        start: Start,
        at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let started = self.started(&program, start, cx)?;
        self.add(started, program, window, cx);
        let last = self.sessions.len() - 1;
        if let Some(at) = at.map(|at| at.min(last)) {
            // It joins the group of the row it lands after.
            let before = at
                .checked_sub(1)
                .and_then(|before| self.sessions[before].group);
            self.sessions[last].group = before;
            self.move_session(last, at);
        }
        let id = self.sessions[at.map_or(last, |at| at.min(last))].id;
        self.arrange();
        let index = (self.sessions.iter())
            .position(|session| session.id == id)
            .expect("the session opened");
        self.select(index, window, cx);
        Ok(())
    }

    /// Renders the left sessions (or herdr tab management) column.
    pub(super) fn sessions_column(
        &self,
        left: IconButton,
        frac: f32,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> ShellColumn {
        let workspace = cx.entity();
        let drag_sessions = SettingsStore::get(cx).drag_sessions;
        let herdr = self.herdr_state(cx);
        let (tip, list) = match herdr {
            Some(ref state) => (
                text(cx, "et.herdr.new_tab", &[]),
                self.herdr_tab_list(state, now, cx),
            ),
            None => (
                text(cx, "et.session.new", &[]),
                self.session_list(drag_sessions, now, cx),
            ),
        };
        let new = IconButton::new("new-session", IconName::Plus)
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm)
            .tooltip(tip)
            .on_click(move |_, window, cx| {
                workspace.update(cx, |this, cx| this.on_new_session(window, cx))
            });
        let column = self
            .side_column_animated(Side::Sessions, frac, cx)
            .leading(left)
            .action(new)
            .action(crate::profiles::button(&cx.entity(), &self.found, cx));
        let rows = div()
            .id("sessions")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .child(list);
        let prefix_active = self.herdr_prefix_active(cx);
        column.child(
            div()
                .flex()
                .flex_col()
                .size_full()
                .overflow_hidden()
                .child(rows)
                .child(self.left_files_drawer(cx))
                .children(prefix_active.then(|| self.herdr_prefix_hints(cx)))
                .child(
                    div()
                        .flex_shrink_0()
                        .h(gpui::px(1.))
                        .bg(cx.theme().colors.border),
                )
                .child(self.foot(cx)),
        )
    }
}
