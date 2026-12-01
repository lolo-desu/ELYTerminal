//! What the pty reports, as the view hears it.

use super::*;

/// How long output and scrolling rest before history packs.
const IDLE: Duration = Duration::from_secs(2);

impl TerminalView {
    /// Packs idle history every two seconds output and scrolling rest.
    pub(super) fn compactor(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(IDLE).await;
                let alive = view.update(cx, |view, _| {
                    if view.stirred.elapsed() < IDLE {
                        return;
                    }
                    let changed = view.pty.term.lock().compact();
                    if changed > 0 {
                        log::debug!(
                            "terminal {}: {changed} idle history rows packed",
                            view.pty.pid
                        );
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
    }

    pub(super) fn handle(&mut self, events: Vec<PtyEvent>, cx: &mut Context<Self>) {
        let drawn = events
            .iter()
            .any(|event| matches!(event, PtyEvent::Term(Event::Wakeup)));
        for event in events {
            if let PtyEvent::Mark(mark, holder) = &event {
                self.records.mark(mark, *holder);
            }
            match event {
                PtyEvent::Folder(folder, host) => {
                    self.reports += 1;
                    cx.emit(TerminalEvent::Folder(folder, host));
                }
                PtyEvent::Term(event) => self.term_event(event, cx),
                PtyEvent::Mouse(mode) => self.mouse = mode,
                PtyEvent::ModesReset => self.modes_reset(),
                #[cfg(windows)]
                PtyEvent::Win32(on) => self.win32 = on,
                PtyEvent::Mark(Mark::Done(status), _) => self.finished(status, cx),
                PtyEvent::Mark(Mark::Prompt(click), _) => {
                    self.shell = Shell::Prompting(click);
                    self.restate(cx);
                }
                PtyEvent::Mark(Mark::Output, _) => {
                    self.ran = Some(Instant::now());
                    self.shell = Shell::Busy;
                    // A command running has not failed, whatever the last did.
                    if let Some(code) = self.ended.take() {
                        log::info!(
                            "terminal {}: a command starts; the last one's {code} clears",
                            self.pty.pid
                        );
                        cx.emit(TerminalEvent::Ended(None));
                    }
                }
                PtyEvent::Mark(Mark::Input, _) => self.shell = self.shell.reads(),
                PtyEvent::Status(status, owner) => {
                    self.status(status, owner);
                    self.restate(cx);
                }
                PtyEvent::Ask(ask, owner) => {
                    self.ask(ask, owner, cx);
                    self.restate(cx);
                }
                PtyEvent::Title(title) => {
                    self.title.clone_from(&title);
                    cx.emit(TerminalEvent::Title(title));
                }
                PtyEvent::Clipboard(packet) => self.clipboard(packet, cx),
                PtyEvent::Reset => {
                    self.records.reset();
                    self.title.clear();
                    cx.emit(TerminalEvent::Title(String::new()));
                    self.restate(cx);
                }
            }
        }
        if drawn {
            self.stirred = Instant::now();
            let kitty = *self.pty.term.lock().mode() & TermMode::KITTY_KEYBOARD_PROTOCOL;
            if kitty != self.kitty {
                log::debug!("terminal {}: kitty keyboard flags {kitty:?}", self.pty.pid);
                self.kitty = kitty;
            }
        }
        // ponytail: a full search per output batch while find is open; search only new lines if it lags.
        if drawn && self.finder.is_some() {
            self.search(false, cx);
        }
        cx.notify();
    }

    fn term_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Wakeup => self.shown = true,
            // The tap reads the title in the output's order; alacritty's title events come after it.
            Event::MouseCursorDirty
            | Event::CursorBlinkingChange
            | Event::Title(_)
            | Event::ResetTitle => {}
            Event::Bell => {
                log::debug!("terminal {}: a bell, kept silent", self.pty.pid);
                cx.emit(TerminalEvent::Bell);
            }
            Event::ClipboardStore(kind, text) => {
                log::info!("terminal {}: OSC 52 writes the {kind:?}", self.pty.pid);
                self.copy_text(text, kind == ClipboardType::Selection, cx);
            }
            Event::ClipboardLoad(..) => log::error!(
                "terminal {}: a clipboard read arrived though OSC 52 reads are off",
                self.pty.pid
            ),
            Event::ColorRequest(index, reply) => {
                let theme = themes::active(SettingsStore::get(cx), cx.window_appearance(), cx);
                let term = self.pty.term.lock();
                let rgb = Ink::new(&theme, term.colors()).query(index, term.colors());
                drop(term);
                self.pty.write(reply(rgb).into_bytes());
            }
            Event::TextAreaSizeRequest(reply) => {
                let size = fit(self.size.0, self.size.1, self.cell);
                self.pty.write(reply(size).into_bytes());
            }
            Event::PtyWrite(text) => self.pty.write(text.into_bytes()),
            Event::ChildExit(status) => cx.emit(TerminalEvent::Exited(status)),
            Event::Exit => log::debug!("terminal {}: the grid closed", self.pty.pid),
        }
    }

    /// Resizes the PTY, adding one hidden bottom row when herdr's own tab bar is cropped.
    pub(in super::super) fn sync_pty_size(&mut self) {
        let extra = usize::from(self.herdr_tab_hidden && self.size.1 > 1);
        self.pty
            .resize((self.size.0, self.size.1 + extra), self.cell);
    }

    /// Fits the grid to `columns` by `lines`; true when the size changed.
    pub(in super::super) fn fit(
        &mut self,
        columns: usize,
        lines: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let fitted = fit(columns, lines, self.cell);
        let size = (usize::from(fitted.num_cols), usize::from(fitted.num_lines));
        if size == self.size {
            return false;
        }
        self.size = size;
        self.sync_pty_size();
        log::debug!("terminal {}: {} by {}", self.pty.pid, size.0, size.1);
        self.search(false, cx);
        true
    }

    /// Tells a program that asked, by mode 1004, when the terminal gains or loses focus.
    pub(super) fn refocus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = window.is_window_active();
        if !self.active {
            self.end_selection(cx);
        }
        let focused = self.focus.is_focused(window) && window.is_window_active();
        if focused != self.focused {
            self.focused = focused;
            let asked = self.pty.term.lock().mode().contains(TermMode::FOCUS_IN_OUT);
            log::debug!(
                "terminal {}: focus {}{}",
                self.pty.pid,
                if focused { "in" } else { "out" },
                if asked { ", reported" } else { "" }
            );
            if asked {
                self.pty.write(if focused {
                    &b"\x1b[I"[..]
                } else {
                    &b"\x1b[O"[..]
                });
            }
        }
        cx.notify();
    }
}
