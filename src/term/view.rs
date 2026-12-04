use std::{
    collections::HashMap,
    path::PathBuf,
    process::ExitStatus,
    rc::Rc,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    event::Event,
    grid::Dimensions,
    term::{ClipboardType, TermMode},
    vte::ansi::CursorShape,
};
use ely_gpui_component::{
    forms::{Copy, Paste, SelectAll},
    lists::TreeDrag,
    theme::ActiveTheme,
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    Bounds, Context, EventEmitter, ExternalPaths, FocusHandle, Focusable, IntoElement, MouseButton,
    ParentElement, Pixels, Render, SharedString, Styled, Subscription, Task, Window, canvas, div,
    prelude::*, px,
};

use super::{
    click::Shell,
    clipboard,
    find::Finder,
    fonts::look,
    frame::frame,
    graphics::{Pictures, runs},
    ink::Ink,
    input::{self, Clear, Find, Held, NextPrompt, PreviousPrompt, ResetModes, Went},
    marks::Mark,
    mouse::MouseMode,
    paint,
    pointer::Pointer,
    pty::{Events, Pty, PtyEvent, config, fit},
    reports::Notices,
    scrollbar::{self, Span},
    status::{Records, State},
    zoom,
};
use crate::{settings::SettingsStore, themes};

/// How long the cursor shows, then hides, while it blinks.
pub const BLINK: Duration = Duration::from_millis(600);

/// What a terminal tells its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    Title(String),
    Folder(PathBuf, Option<String>),
    Bell,
    /// The state its row shows changed, to this one.
    Shows(Option<State>),
    /// Its last command's status changed, to this one.
    Ended(Option<i32>),
    Exited(ExitStatus),
    /// A Files node's drag landed on it: the node's tree key.
    Dragged(SharedString),
    Focused,
    Herdr,
}

/// A program on a pseudo-terminal, drawn cell by cell in the theme and font the settings choose.
pub struct TerminalView {
    pub(super) pty: Pty,
    pub(super) focus: FocusHandle,
    /// Text an input method is composing, drawn at the cursor.
    pub(super) marked: Option<String>,
    /// The cursor's cell in the window, from the last layout.
    pub(super) caret: Bounds<Pixels>,
    /// Smooth cursor glide and lagging Kitty-style trail state.
    pub(super) trail: paint::trail::CursorTrail,
    /// Frame-delta sub-pixel smooth scrolling for herdr, TUIs, and plain terminals.
    pub(super) scroll: paint::scroll::SmoothScroll,
    pub(super) pointer: Pointer,
    /// The mouse mode, as the tap follows it.
    pub(super) mouse: MouseMode,
    /// Kitty graphics' textures.
    pictures: Pictures,
    /// Keys go as Windows' records, as ConPTY asks.
    #[cfg(windows)]
    pub(super) win32: bool,
    /// herdr's client leads the session, so herdr opens its panes' links.
    pub(super) herdr: bool,
    pub(super) herdr_state: Option<super::HerdrState>,
    pub(super) herdr_ssh: Option<Vec<String>>,
    pub(super) herdr_tab_hidden: bool,
    pub(super) herdr_prefix_key: super::herdr::PrefixKey,
    pub(super) herdr_prefix_active: bool,
    pub(super) herdr_prefix_timer: Option<Task<()>>,
    pub(super) herdr_wake: mpsc::UnboundedSender<()>,
    /// Keys whose press this terminal saw, so their releases may go out, each with how its press went.
    pub(super) held: HashMap<Held, Went>,
    pub(super) finder: Option<Finder>,
    pub(super) size: (usize, usize),
    /// How many folders the program has reported.
    pub(super) reports: u64,
    /// What programs say they are doing, OSC 7501.
    pub(super) records: Records,
    /// The status its shell's last command ended with; none before one, or when it gave none.
    pub(super) ended: Option<i32>,
    /// A command started, as OSC 133 C says, since the last one ended, at the moment C came.
    pub(super) ran: Option<Instant>,
    /// Where the shell stands, as its OSC 133 marks say.
    pub(super) shell: Shell,
    /// The system notifications it posted.
    pub(super) notices: Notices,
    /// kitty's clipboard protocol: its write, grants and read asking.
    pub(super) clips: clipboard::Session,
    /// A paste that waits for the user's word.
    pub(super) pasting: Option<String>,
    /// The program's title; empty while it names none.
    pub(super) title: String,
    /// It is the session shown.
    pub(super) front: bool,
    /// Its window is active.
    pub(super) active: bool,
    cell: (u16, u16),
    /// The columns and rows its layouts size the window to, while it settles.
    pub(super) opening: Option<super::cells::Opening>,
    /// Focused in an active window, as the program last heard.
    focused: bool,
    blinking: bool,
    shown: bool,
    /// The kitty keyboard flags, as the parser last left them.
    kitty: TermMode,
    _events: Task<()>,
    _blink: Task<()>,
    /// Wakes the view at its animations' next frame.
    animate: Option<Task<()>>,
    /// Packs idle history once output and scrolling rest.
    _compactor: Task<()>,
    /// When output last came or the view last moved.
    stirred: Instant,
    /// The view's place in the history as last drawn.
    offset: usize,
    _herdr: Task<()>,
    _focus: [Subscription; 3],
    _settings: Subscription,
    _zoom: Subscription,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    /// Draws `pty`; the first layout fits its grid to the box.
    pub fn new(pty: Pty, events: Events, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let size = {
            let term = pty.term.lock();
            (term.columns(), term.screen_lines())
        };
        let focus = cx.focus_handle().tab_stop(true);
        let (herdr_wake, herdr_rx) = mpsc::unbounded();
        let refocus =
            |view: &mut Self, window: &mut Window, cx: &mut Context<Self>| view.refocus(window, cx);
        Self {
            pty,
            _focus: [
                cx.observe_window_activation(window, refocus),
                cx.on_focus(&focus, window, refocus),
                cx.on_blur(&focus, window, refocus),
            ],
            focus,
            marked: None,
            caret: Bounds::default(),
            trail: paint::trail::CursorTrail::default(),
            scroll: paint::scroll::SmoothScroll::default(),
            pointer: Pointer::default(),
            mouse: MouseMode::default(),
            pictures: Pictures::default(),
            #[cfg(windows)]
            win32: false,
            herdr: false,
            herdr_state: None,
            herdr_ssh: None,
            herdr_tab_hidden: false,
            herdr_prefix_key: super::herdr::prefix_key(None),
            herdr_prefix_active: false,
            herdr_prefix_timer: None,
            herdr_wake,
            held: HashMap::new(),
            finder: None,
            size,
            reports: 0,
            records: Records::default(),
            ended: None,
            ran: None,
            shell: Shell::Busy,
            notices: Notices::default(),
            clips: clipboard::Session::default(),
            pasting: None,
            title: String::new(),
            front: true,
            active: false,
            cell: (8, 16),
            opening: None,
            focused: false,
            blinking: false,
            shown: true,
            kitty: TermMode::empty(),
            _events: Self::pump(events, cx),
            _blink: Self::blink(cx),
            animate: None,
            _compactor: Self::compactor(cx),
            stirred: Instant::now(),
            offset: 0,
            _herdr: super::herdr::follow(herdr_rx, cx),
            _settings: cx.observe_global::<SettingsStore>(|view, cx| {
                view.pty
                    .term
                    .lock()
                    .set_options(config(SettingsStore::get(cx)));
                view.search(false, cx);
                cx.notify();
            }),
            _zoom: cx.observe_global::<zoom::Enlarged>(|_, cx| cx.notify()),
        }
    }

    pub fn pid(&self) -> u32 {
        self.pty.pid
    }

    /// Starts a glide and cursor trail from where the cursor is drawn when its cell changes.
    fn follow(&mut self, target: Option<(usize, usize)>, smooth: bool) {
        self.trail.follow(target, smooth);
    }

    /// Its layouts grow or shrink the window until it holds `cells`.
    pub fn open_at(&mut self, cells: (u16, u16), cx: &mut Context<Self>) {
        self.opening = Some(super::cells::Opening::arm(cells, cx));
    }

    /// What programs in this terminal say they are doing.
    pub fn records(&self) -> &Records {
        &self.records
    }

    /// The last command's status; none while a command runs.
    pub fn ended(&self) -> Option<i32> {
        self.ended
    }

    /// Whether it is the session shown: one shown in an active window posts no notification.
    pub fn set_front(&mut self, front: bool, window: &mut Window) {
        if front && !self.front {
            // A hidden session's animations paused; their gaps start afresh.
            self.pty.graphics().resume();
        } else if !front {
            paint::drop_pictures(self.pictures.release(), window);
            // Shown again, the cursor starts where it stands.
            self.trail.reset();
            self.scroll.reset();
            if self.herdr_prefix_active {
                self.herdr_prefix_active = false;
                self.herdr_prefix_timer = None;
            }
        }
        self.front = front;
    }

    fn pump(mut events: Events, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |view, cx| {
            while let Some(first) = events.next().await {
                let mut batch = vec![first];
                while let Ok(more) = events.try_recv() {
                    batch.push(more);
                }
                if view.update(cx, |view, cx| view.handle(batch, cx)).is_err() {
                    break;
                }
            }
        })
    }

    fn blink(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let ticked = view.update(cx, |view, cx| {
                    if view.blinking {
                        view.shown = !view.shown;
                        cx.notify();
                    }
                });
                if ticked.is_err() {
                    break;
                }
            }
        })
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = SettingsStore::get(cx).clone();
        let theme = themes::active(&settings, window.appearance(), cx);
        let term = self.pty.term.lock();
        let ink = Ink::new(&theme, term.colors());
        let lit = self.finder.as_ref().map_or_else(Vec::new, |finder| {
            finder.lit(&term, cx.theme().colors.warning)
        });
        let link = self
            .pointer
            .hover
            .and_then(|_| self.pointer.hovered(window.mouse_position(), self.size))
            .and_then(|(column, row)| {
                super::links::hit_at(
                    &term,
                    alacritty_terminal::index::Point::new(
                        alacritty_terminal::index::Line(
                            row as i32 - term.grid().display_offset() as i32,
                        ),
                        alacritty_terminal::index::Column(column),
                    ),
                )
            });
        let mut shown = frame(&term, &ink, &lit, link.as_ref());
        if self.herdr_tab_hidden && shown.rows.len() > self.size.1 {
            shown.rows.truncate(self.size.1);
            if shown.caret.is_some_and(|(row, _)| row >= self.size.1) {
                shown.caret = None;
            }
            if shown
                .cursor
                .as_ref()
                .is_some_and(|cursor| cursor.row >= self.size.1)
            {
                shown.cursor = None;
            }
        }
        let (pane_rects, focused_tab) = match self.herdr_state.as_ref() {
            Some(state) => (state.pane_rects.as_slice(), state.focused_tab_id.as_deref()),
            None => (&[][..], None),
        };
        self.scroll
            .observe(&shown, self.size, pane_rects, focused_tab);
        let mut graphics = self.pty.graphics();
        // Only a drawn session ticks; a hidden one pauses.
        let next = graphics.tick(Instant::now());
        let (pictures, stale) = self.pictures.shown(
            &graphics,
            &runs(&term),
            term.grid().display_offset(),
            self.size,
        );
        drop(graphics);
        self.animate = next.map(|delay| {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(delay).await;
                view.update(cx, |_, cx| cx.notify()).ok();
            })
        });
        let blinks = term.cursor_style().blinking;
        let span = self
            .herdr_state
            .as_ref()
            .and_then(|s| s.focused_scroll.as_ref())
            .filter(|s| s.max_offset_from_bottom > 0)
            .map(|s| {
                Span::from_parts(
                    s.max_offset_from_bottom,
                    s.viewport_rows,
                    s.offset_from_bottom,
                )
            })
            .unwrap_or_else(|| Span::of(&term));
        let offset = term.grid().display_offset();
        drop(term);
        if offset != self.offset {
            self.offset = offset;
            self.stirred = Instant::now();
        }
        let focused = self.focus.is_focused(window) && window.is_window_active();
        self.blinking = focused && blinks;
        if !self.blinking {
            self.shown = true;
        }
        let cursor = shown
            .cursor
            .clone()
            .and_then(|cursor| match (focused, self.shown) {
                (false, _) => Some((cursor, CursorShape::HollowBlock)),
                (true, false) => None,
                (true, true) => {
                    let shape = cursor.shape;
                    Some((cursor, shape))
                }
            });
        let target = cursor.as_ref().map(|(c, _)| (c.row, c.column));
        self.follow(target, settings.cursor_smooth);
        let root = div()
            .id(("terminal", cx.entity_id()))
            .key_context(input::CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_action(cx.listener(|view, _: &Copy, _, cx| view.copy(cx)))
            .on_action(cx.listener(|view, _: &Paste, _, cx| view.paste(cx)))
            .on_action(cx.listener(|view, _: &SelectAll, _, cx| view.select_all(cx)))
            .on_action(cx.listener(|view, _: &Find, window, cx| view.find(window, cx)))
            .on_action(cx.listener(|view, _: &Clear, _, cx| view.clear(cx)))
            .on_action(cx.listener(|view, _: &ResetModes, _, cx| view.reset_modes(cx)))
            .on_action(cx.listener(|v, _: &PreviousPrompt, _, cx| v.scroll_to_prompt(true, cx)))
            .on_action(cx.listener(|view, _: &NextPrompt, _, cx| view.scroll_to_prompt(false, cx)))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                view.pointer.hover = hovered.then(|| window.mouse_position());
                cx.notify();
            }))
            .on_scroll(cx.listener(Self::wheel))
            .on_drop(cx.listener(|view, paths: &ExternalPaths, _, cx| view.drop_paths(paths, cx)))
            .on_drop(cx.listener(|view, drag: &TreeDrag, _, cx| view.dragged(drag, cx)))
            .on_drop(
                cx.listener(|view, drag: &crate::files::FileDrag, _, cx| {
                    view.dragged_file(drag, cx)
                }),
            )
            .size_full()
            .px(px(settings.padding_x))
            .py(px(settings.padding_y))
            // The window's glass grounds the theme's background; a program's own paints over it.
            .when(ink.bg != theme.background, |root| {
                root.bg(ink.bg.alpha(settings.background_opacity))
            });
        let root = [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
            .into_iter()
            .fold(root, |root, button| {
                root.on_mouse_up(button, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(button, cx.listener(Self::mouse_up))
            });
        let root = match look(&settings, zoom::size(cx), &ink, window) {
            Ok(look) => {
                // Device pixels, as kitty reports them, so images draw crisp.
                let scale = window.scale_factor();
                let cell = (
                    (f32::from(look.cell.width) * scale).round() as u16,
                    (f32::from(look.cell.height) * scale).round() as u16,
                );
                if cell != self.cell {
                    log::debug!("terminal {}: a cell is {cell:?} pixels", self.pty.pid);
                    self.cell = cell;
                    let mut graphics = self.pty.graphics();
                    graphics.cell = (cell.0.into(), cell.1.into());
                    drop(graphics);
                    self.sync_pty_size();
                }
                let preedit = self.marked.clone();
                root.child(paint::grid(
                    cx.entity(),
                    Rc::new(shown),
                    cursor,
                    preedit,
                    look,
                    (pictures, stale),
                ))
            }
            Err(error) => {
                log::error!("terminal {}: {error:#}", self.pty.pid);
                root.text_color(ink.fg).child(format!("{error:#}"))
            }
        };
        let this = cx.entity();
        div()
            .relative()
            .size_full()
            .child(root)
            .child(scrollbar::watch(cx.entity_id()))
            .children(scrollbar::bar(span, window, cx))
            .child(canvas(
                |_, _, _| {},
                move |_, _, window, cx| super::pointer::follow_drag(&this, window, cx),
            ))
            .children(
                self.find_box(cx)
                    .map(|found| div().absolute().top_2().right_4().child(found)),
            )
            .children(self.clipboard_prompt(cx))
            .children(self.paste_prompt(cx))
    }
}

mod events;
