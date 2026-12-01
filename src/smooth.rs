use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use ely_gpui_component::layout::Scrollbar;
use gpui::{
    AnyElement, App, Axis, DispatchPhase, ElementId, HitboxBehavior, IntoElement, ParentElement,
    ScrollDelta, ScrollHandle, Styled, Window, canvas, div, point, px,
};

const FRAME: Duration = Duration::from_millis(8);
const WHEEL_SPEED: f32 = 16.0;
const PIXEL_SPEED: f32 = 26.0;
const WHEEL_BOOST: f32 = 1.45;
const STOP_EPSILON: f32 = 0.35;

#[derive(Default)]
struct State {
    target_y: Option<f32>,
    last_written_y: Option<f32>,
    speed: f32,
    running: bool,
    generation: u64,
    last_tick: Option<Instant>,
}

/// Smoothly animates vertical wheel scrolling (MS Edge style) and overlays an auto-hiding scrollbar.
pub fn wrap(
    id: impl Into<ElementId>,
    handle: &ScrollHandle,
    body: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = id.into();
    let state = window.use_keyed_state((id.clone(), "smooth"), cx, |_, _| {
        Rc::new(RefCell::new(State::default()))
    });
    let state = state.read(cx).clone();
    let capture = capture_wheel(handle.clone(), state);
    let bar = Scrollbar::new((id, "bar"), handle, Axis::Vertical).auto();
    div()
        .relative()
        .size_full()
        .child(body)
        .child(capture)
        .child(bar)
        .into_any_element()
}

fn capture_wheel(handle: ScrollHandle, state: Rc<RefCell<State>>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let state = state.clone();
            let handle = handle.clone();
            window.on_mouse_event(move |event: &ScrollEventCompat, phase, window, cx| {
                on_wheel(event, phase, &hitbox, &handle, &state, window, cx);
            });
        },
    )
    .absolute()
    .inset_0()
}

type ScrollEventCompat = gpui::ScrollEvent;

fn on_wheel(
    event: &gpui::ScrollEvent,
    phase: DispatchPhase,
    hitbox: &gpui::Hitbox,
    handle: &ScrollHandle,
    state: &Rc<RefCell<State>>,
    window: &mut Window,
    cx: &mut App,
) {
    if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
        return;
    }
    if event.modifiers.control || event.modifiers.platform || cx.has_active_drag() {
        return;
    }
    let max_y = f32::from(handle.max_offset().y);
    if max_y <= 0.0 {
        return;
    }
    let line_height = window.line_height();
    let raw_y = f32::from(event.delta.pixel_delta(line_height).y);
    if raw_y == 0.0 || raw_y.is_nan() {
        return;
    }
    let (delta_y, speed) = match event.delta {
        ScrollDelta::Lines(_) => (raw_y * WHEEL_BOOST, WHEEL_SPEED),
        ScrollDelta::Pixels(_) => (raw_y, PIXEL_SPEED),
    };
    let current_y = f32::from(handle.offset().y);
    let mut inner = state.borrow_mut();
    let external_jump = inner
        .last_written_y
        .is_some_and(|written| (written - current_y).abs() > 2.0);
    let base = if external_jump {
        current_y
    } else {
        inner.target_y.unwrap_or(current_y)
    };
    let next_target = (base + delta_y).clamp(-max_y, 0.0);
    inner.target_y = Some(next_target);
    inner.speed = speed;
    inner.last_written_y = Some(current_y);
    let should_spawn = !inner.running;
    if should_spawn {
        inner.running = true;
        inner.last_tick = Some(Instant::now());
        inner.generation = inner.generation.wrapping_add(1);
        let generation = inner.generation;
        drop(inner);
        animate(handle.clone(), state.clone(), generation, window, cx);
    }
    cx.stop_propagation();
}

fn animate(
    handle: ScrollHandle,
    state: Rc<RefCell<State>>,
    generation: u64,
    window: &mut Window,
    cx: &mut App,
) {
    let active_drag = Rc::new(Cell::new(false));
    window
        .spawn(cx, async move |cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let keep = cx.update(|window, cx| {
                    if cx.has_active_drag() {
                        active_drag.set(true);
                    }
                    let mut inner = state.borrow_mut();
                    if inner.generation != generation || active_drag.get() {
                        inner.running = false;
                        inner.target_y = None;
                        inner.last_written_y = None;
                        return false;
                    }
                    let Some(target_y) = inner.target_y else {
                        inner.running = false;
                        inner.last_written_y = None;
                        return false;
                    };
                    let offset = handle.offset();
                    let current_y = f32::from(offset.y);
                    if inner
                        .last_written_y
                        .is_some_and(|written| (written - current_y).abs() > 2.0)
                    {
                        inner.running = false;
                        inner.target_y = None;
                        inner.last_written_y = None;
                        return false;
                    }
                    let max_y = f32::from(handle.max_offset().y).max(0.0);
                    let target_y = target_y.clamp(-max_y, 0.0);
                    inner.target_y = Some(target_y);
                    let now = Instant::now();
                    let dt = inner
                        .last_tick
                        .replace(now)
                        .map_or(0.008, |prev| now.duration_since(prev).as_secs_f32())
                        .clamp(0.001, 0.05);
                    let diff = target_y - current_y;
                    let finished = diff.abs() < STOP_EPSILON;
                    let next_y = if finished {
                        target_y
                    } else {
                        let alpha = 1.0 - (-inner.speed * dt).exp();
                        (current_y + diff * alpha).clamp(-max_y, 0.0)
                    };
                    handle.set_offset(point(offset.x, px(next_y)));
                    window.refresh();
                    if finished {
                        inner.running = false;
                        inner.target_y = None;
                        inner.last_written_y = None;
                        false
                    } else {
                        inner.last_written_y = Some(next_y);
                        true
                    }
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
}
