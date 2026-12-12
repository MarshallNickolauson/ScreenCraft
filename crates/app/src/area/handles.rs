use std::time::Duration;

use eframe::egui::{self, Align2, Color32, CursorIcon, Pos2, Rect, Sense, Vec2, ViewportBuilder, ViewportId};
use screencraft_capture::DisplayInfo;
use screencraft_core::project::Rect as CaptureRect;

use crate::{kit, theme::ACCENT_2};

const HIT_HALF: f32 = 6.0;
const BADGE_HEIGHT: f32 = 24.0;
const BADGE_GRIP_WIDTH: f32 = 24.0;
const BADGE_GAP: f32 = 9.0;
const DRAG_THRESHOLD: f64 = 3.0;
const DRAG_ID: &str = "capture-area-drag";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Handle {
    Resize(i8, i8),
    Move,
}

impl Handle {
    fn cursor(self) -> CursorIcon {
        match self {
            Self::Move => CursorIcon::Move,
            Self::Resize(_, 0) => CursorIcon::ResizeHorizontal,
            Self::Resize(0, _) => CursorIcon::ResizeVertical,
            Self::Resize(x, y) if x == y => CursorIcon::ResizeNwSe,
            Self::Resize(..) => CursorIcon::ResizeNeSw,
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    area: CaptureRect,
    origin: (f64, f64),
    display: u32,
    viewport: ViewportId,
    handle: Handle,
    started: bool,
}

#[derive(Clone, Copy)]
struct Edge {
    name: &'static str,
    hit: Rect,
    side: i8,
    horizontal: bool,
}

impl Edge {
    fn handle(self, point: Pos2, rect: Rect) -> Handle {
        let span = if self.horizontal { rect.width() } else { rect.height() };
        let axis = if self.horizontal { point.x - rect.left() } else { point.y - rect.top() };
        let corner_length = 15.0_f32.min(span / 3.0);
        let corner = if axis < corner_length {
            -1
        } else if axis > span - corner_length {
            1
        } else {
            0
        };
        if self.horizontal {
            Handle::Resize(corner, self.side)
        } else {
            Handle::Resize(self.side, corner)
        }
    }
}

/// Apply a drag using integer physical pixels relative to the selected display.
fn dragged(area: CaptureRect, display: &DisplayInfo, scale: f64, dx: f64, dy: f64, handle: Handle, ratio: Option<(u32, u32)>) -> CaptureRect {
    let dw = (display.width * scale).round();
    let dh = (display.height * scale).round();
    let x = ((area.x - display.x) * scale).round();
    let y = ((area.y - display.y) * scale).round();
    let w = (area.width * scale).round();
    let h = (area.height * scale).round();
    let (x, y, w, h) = match handle {
        Handle::Move => ((x + dx).round().clamp(0.0, (dw - w).max(0.0)), (y + dy).round().clamp(0.0, (dh - h).max(0.0)), w, h),
        Handle::Resize(sx, sy) => {
            let (limit_x, limit_y) = (dimension_limit(x, w, dw, sx), dimension_limit(y, h, dh, sy));
            let (wanted_w, wanted_h) = (w + f64::from(sx) * dx, h + f64::from(sy) * dy);
            let min_pixels = (24.0 * scale).ceil();
            let min_w = w.min(min_pixels).min(limit_x).max(1.0);
            let min_h = h.min(min_pixels).min(limit_y).max(1.0);
            let (new_w, new_h) = match ratio.filter(|&(rw, rh)| rw > 0 && rh > 0) {
                Some((rw, rh)) => {
                    let mut a = rw;
                    let mut b = rh;
                    while b != 0 {
                        (a, b) = (b, a % b);
                    }
                    let (rw, rh) = (f64::from(rw / a), f64::from(rh / a));
                    let max_steps = (limit_x / rw).min(limit_y / rh).floor();
                    if max_steps < 1.0 {
                        return area;
                    }
                    let min_steps = (min_w / rw).max(min_h / rh).ceil().clamp(1.0, max_steps);
                    let steps = match (sx, sy) {
                        (0, _) => wanted_h / rh,
                        (_, 0) => wanted_w / rw,
                        _ => (wanted_w * rw + wanted_h * rh) / (rw * rw + rh * rh),
                    }
                    .round()
                    .clamp(min_steps, max_steps);
                    (steps * rw, steps * rh)
                }
                None => (wanted_w.round().clamp(min_w, limit_x.max(1.0)), wanted_h.round().clamp(min_h, limit_y.max(1.0))),
            };
            (resized_origin(x, w, new_w, dw, sx), resized_origin(y, h, new_h, dh, sy), new_w, new_h)
        }
    };
    CaptureRect { x: display.x + x / scale, y: display.y + y / scale, width: w / scale, height: h / scale }
}

fn dimension_limit(origin: f64, length: f64, display_length: f64, side: i8) -> f64 {
    match side {
        -1 => origin + length,
        1 => display_length - origin,
        _ => {
            let center = origin + length / 2.0;
            (2.0 * center.min(display_length - center)).floor()
        }
    }
}

fn resized_origin(origin: f64, old: f64, new: f64, display_length: f64, side: i8) -> f64 {
    let start = match side {
        -1 => origin + old - new,
        1 => origin,
        _ => (origin + (old - new) / 2.0).round(),
    };
    start.clamp(0.0, (display_length - new).max(0.0))
}

fn edge_rects(area: Rect, display: Rect) -> [Edge; 4] {
    let half_y = HIT_HALF.min(area.height() / 4.0);
    let half_x = HIT_HALF.min(area.width() / 4.0);
    let left = area.left() - half_x;
    let right = area.right() + half_x;
    let top_inner = area.top() + half_y;
    let bottom_inner = area.bottom() - half_y;

    [
        Edge {
            name: "ScreenCraft Area Top",
            hit: Rect::from_min_max(Pos2::new(left, area.top() - half_y), Pos2::new(right, top_inner)),
            side: -1,
            horizontal: true,
        },
        Edge {
            name: "ScreenCraft Area Bottom",
            hit: Rect::from_min_max(Pos2::new(left, bottom_inner), Pos2::new(right, area.bottom() + half_y)),
            side: 1,
            horizontal: true,
        },
        Edge {
            name: "ScreenCraft Area Left",
            hit: Rect::from_min_max(Pos2::new(left, top_inner), Pos2::new(area.left() + half_x, bottom_inner)),
            side: -1,
            horizontal: false,
        },
        Edge {
            name: "ScreenCraft Area Right",
            hit: Rect::from_min_max(Pos2::new(area.right() - half_x, top_inner), Pos2::new(right, bottom_inner)),
            side: 1,
            horizontal: false,
        },
    ]
    .map(|edge| Edge { hit: edge.hit.intersect(display), ..edge })
}

fn badge_rect(area: Rect, display: Rect, width: f32) -> Option<Rect> {
    let size = Vec2::new(width.min(display.width()), BADGE_HEIGHT);
    let left = area.left().clamp(display.left(), display.right() - size.x);
    let top = (area.center().y - size.y / 2.0).clamp(display.top(), (display.bottom() - size.y).max(display.top()));
    let candidates = [
        Pos2::new(left, area.top() - BADGE_GAP - size.y),
        Pos2::new(left, area.bottom() + BADGE_GAP),
        Pos2::new(area.right() + BADGE_GAP, top),
        Pos2::new(area.left() - BADGE_GAP - size.x, top),
    ];
    candidates.into_iter().map(|pos| Rect::from_min_size(pos, size)).find(|candidate| display.contains_rect(*candidate)).or_else(|| {
        let can_move = area.width() < display.width() - 0.1 || area.height() < display.height() - 0.1;
        let left = (area.center().x - size.x / 2.0).clamp(display.left(), display.right() - size.x);
        let grip = Rect::from_min_size(Pos2::new(left, area.top() + BADGE_GAP), size);
        (can_move && display.contains_rect(grip)).then_some(grip)
    })
}

fn viewport(ctx: &egui::Context, name: &'static str, rect: Rect, draw: impl FnMut(&mut egui::Ui, egui::ViewportClass)) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let builder = ViewportBuilder::default()
        .with_title(name)
        .with_position(rect.min)
        .with_inner_size(rect.size())
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_has_shadow(false)
        .with_taskbar(false)
        .with_active(false)
        .with_always_on_top();
    ctx.show_viewport_immediate(ViewportId::from_hash_of(name), builder, draw);
}

#[derive(Default)]
struct PointerInput {
    press: Option<(Handle, (f64, f64), ViewportId)>,
    sample: Option<((f64, f64), bool)>,
    active_viewport: Option<ViewportId>,
    capture_lost: bool,
}

impl PointerInput {
    fn update(&mut self, ui: &egui::Ui, hit: Rect, bounds: Rect, handle: impl Fn(Pos2) -> Handle) {
        let local_origin = ui.max_rect().min;
        let viewport = ui.ctx().viewport_id();
        let active = self.active_viewport == Some(viewport);
        if active {
            self.capture_lost = ui.input(|input| {
                input.viewport().close_requested() || input.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false)))
            });
        }
        let response = ui.interact(hit, ui.id().with("area-drag"), Sense::click_and_drag());
        let origin = ui.input(|input| input.viewport().inner_rect.map_or(bounds.min, |rect| rect.min));
        // A native press can arrive before egui updates its hover response
        // after the preceding window move.
        let pressed = ui.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. }
                    if hit.contains(*pos) && pos.x < hit.right() => {
                    Some(*pos)
                }
                _ => None,
            })
        });
        if let Some(pressed) = pressed {
            let point = origin + (pressed - local_origin);
            self.press = Some((handle(point), (f64::from(point.x), f64::from(point.y)), viewport));
        }
        let Some(local) = ui.input(|input| input.pointer.latest_pos()) else { return };
        let cursor = origin + (local - local_origin);
        let position = (f64::from(cursor.x), f64::from(cursor.y));
        if response.hovered() || response.is_pointer_button_down_on() {
            ui.ctx().set_cursor_icon(handle(cursor).cursor());
        }
        if active || self.press.is_some_and(|(_, _, id)| id == viewport) {
            let (down, released) =
                ui.input(|input| (input.pointer.primary_down(), input.pointer.button_released(egui::PointerButton::Primary)));
            if response.is_pointer_button_down_on() || released {
                self.sample = Some((position, down));
            }
        }
    }
}

/// Interactive window strips, with the click-through frame supplied by the caller.
pub(crate) fn show(ctx: &egui::Context, area: &mut CaptureRect, display: &DisplayInfo, scale: f64, ratio: Option<(u32, u32)>) -> bool {
    let key = egui::Id::new(DRAG_ID);
    let mut drag = ctx.data(|data| data.get_temp::<Drag>(key)).filter(|drag| drag.display == display.id);
    let screen = egui_rect(display.x, display.y, display.width, display.height);
    let selection = egui_rect(area.x, area.y, area.width, area.height);
    let mut input = PointerInput { active_viewport: drag.map(|drag| drag.viewport), ..PointerInput::default() };
    for edge in edge_rects(selection, screen) {
        viewport(ctx, edge.name, edge.hit, |ui, _| {
            let rect = ui.max_rect();
            let painter = ui.painter();
            // The native transparent window must have hit-testable pixels throughout the strip.
            painter.rect_filled(rect, 0.0, Color32::from_white_alpha(12));
            let size = if edge.horizontal {
                Vec2::new(18.0_f32.min(rect.width()), 3.0_f32.min(rect.height()))
            } else {
                Vec2::new(3.0_f32.min(rect.width()), 18.0_f32.min(rect.height()))
            };
            painter.rect_filled(Rect::from_center_size(rect.center(), size), 1.0, ACCENT_2);
            if edge.horizontal {
                let grip = Vec2::splat(6.0_f32.min(rect.width() / 3.0).min(rect.height()));
                for x in [selection.left(), selection.right()] {
                    let local_x = rect.left() + x - edge.hit.left();
                    let local_x = local_x.clamp(rect.left() + grip.x / 2.0, rect.right() - grip.x / 2.0);
                    painter.rect_filled(Rect::from_center_size(Pos2::new(local_x, rect.center().y), grip), 1.0, ACCENT_2);
                }
            }
            input.update(ui, rect, edge.hit, |point| edge.handle(point, selection));
        });
    }

    let (width_px, height_px) = super::pixels(*area, scale);
    let text = super::text::strings();
    let label = text.pixel_dimensions(width_px, height_px);
    let width = ctx.fonts_mut(|fonts| fonts.layout_no_wrap(label.clone(), kit::font(12.0), Color32::WHITE).size().x + BADGE_GRIP_WIDTH + 12.0);
    let mut edit = false;
    if let Some(badge) = badge_rect(selection, screen, width) {
        viewport(ctx, "ScreenCraft Area Size", badge, |ui, _| {
            let rect = ui.max_rect();
            let split = (rect.left() + BADGE_GRIP_WIDTH).min(rect.right());
            let grip = Rect::from_min_max(rect.min, Pos2::new(split, rect.bottom()));
            let dimensions = Rect::from_min_max(Pos2::new(split, rect.top()), rect.max);
            let painter = ui.painter();
            painter.rect_filled(rect, 5.0, crate::theme::ACCENT);
            for dx in [-1.5, 1.5] {
                for dy in [-4.0, 0.0, 4.0] {
                    painter.circle_filled(grip.center() + Vec2::new(dx, dy), 0.9, Color32::WHITE);
                }
            }
            painter.with_clip_rect(dimensions).text(dimensions.center(), Align2::CENTER_CENTER, &label, kit::font(12.0), Color32::WHITE);
            input.update(ui, grip, badge, |_| Handle::Move);
            let response = ui
                .interact(dimensions, ui.id().with("edit-area-size"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), text.edit_size));
            edit = response.clicked();
        });
    }

    if let Some((handle, origin, viewport)) = input.press {
        drag = Some(Drag { area: *area, origin, display: display.id, viewport, handle, started: false });
    }

    if let Some(current) = &mut drag {
        let desktop = desktop_pointer(scale);
        if desktop.is_none() && input.capture_lost {
            drag = None;
        } else if let Some((point, down)) = desktop.or(input.sample) {
            let (dx, dy) = (point.0 - current.origin.0, point.1 - current.origin.1);
            current.started |= dx.hypot(dy) >= DRAG_THRESHOLD;
            if current.started {
                *area = dragged(current.area, display, scale, dx * scale, dy * scale, current.handle, ratio);
            }
            if !down {
                drag = None;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(12));
    }
    ctx.data_mut(|data| {
        if let Some(drag) = drag {
            data.insert_temp(key, drag);
        } else {
            data.remove::<Drag>(key);
        }
    });
    edit
}

pub(crate) fn reset(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<Drag>(egui::Id::new(DRAG_ID)));
}

fn egui_rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect::from_min_size(Pos2::new(x as f32, y as f32), Vec2::new(width as f32, height as f32))
}

#[cfg(windows)]
fn desktop_pointer(scale: f64) -> Option<((f64, f64), bool)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON};

    let mut point = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    // Win32 reports physical mouse buttons. Use the user's primary-button mapping.
    let button = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } == 0 { VK_LBUTTON } else { VK_RBUTTON };
    let down = unsafe { GetAsyncKeyState(i32::from(button)) } < 0;
    Some(((f64::from(point.x) / scale, f64::from(point.y) / scale), down))
}

#[cfg(target_os = "macos")]
fn desktop_pointer(_scale: f64) -> Option<((f64, f64), bool)> {
    use std::ffi::c_void;

    #[repr(C)]
    struct Point {
        x: f64,
        y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> Point;
        fn CGEventSourceButtonState(state: u32, button: u32) -> bool;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: *const c_void);
    }

    unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return None;
        }
        let location = CGEventGetLocation(event);
        CFRelease(event);
        Some(((location.x, location.y), CGEventSourceButtonState(0, 0)))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn desktop_pointer(_scale: f64) -> Option<((f64, f64), bool)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display() -> DisplayInfo {
        DisplayInfo { id: 2, name: String::new(), x: -640.0, y: 80.0, width: 640.0, height: 480.0, scale: 1.25, is_main: false }
    }

    #[test]
    fn moves_in_physical_pixels_and_clamps_to_selected_display() {
        let area = CaptureRect { x: -520.0, y: 160.0, width: 320.0, height: 240.0 };
        let moved = dragged(area, &display(), 1.25, -1000.0, 7.7, Handle::Move, None);
        assert_eq!(moved, CaptureRect { x: -640.0, y: 166.4, ..area });
    }

    #[test]
    fn corner_locks_opposite_corner_and_ratio_at_screen_edge() {
        let area = CaptureRect { x: -560.0, y: 160.0, width: 128.0, height: 72.0 };
        let resized = dragged(area, &display(), 1.25, -1000.0, -1000.0, Handle::Resize(-1, -1), Some((32, 18)));
        assert_eq!(resized, CaptureRect { x: -636.8, y: 116.8, width: 204.8, height: 115.2 });
        assert!((resized.x + resized.width - (area.x + area.width)).abs() < 1e-10);
        assert!((resized.y + resized.height - (area.y + area.height)).abs() < 1e-10);
    }

    #[test]
    fn edge_resize_keeps_ratio_centered_on_perpendicular_axis() {
        let area = CaptureRect { x: -560.0, y: 160.0, width: 128.0, height: 72.0 };
        let resized = dragged(area, &display(), 1.25, 32.0, 0.0, Handle::Resize(1, 0), Some((16, 9)));
        assert_eq!(resized, CaptureRect { x: -560.0, y: 152.8, width: 153.6, height: 86.4 });
    }

    #[test]
    fn edge_windows_leave_center_free_and_offer_corners_on_display_boundary() {
        let bounds = egui_rect(-640.0, 80.0, 640.0, 480.0);
        let edges = edge_rects(bounds, bounds);
        for edge in edges {
            assert!(bounds.contains_rect(edge.hit));
            assert!(!edge.hit.contains(bounds.center()));
        }
        assert!(matches!(edges[0].handle(bounds.left_top(), bounds), Handle::Resize(-1, -1)));
        assert!(matches!(edges[3].handle(Pos2::new(bounds.right(), bounds.center().y), bounds), Handle::Resize(1, 0)));
        assert!(badge_rect(bounds, bounds, 100.0).is_none());
    }

    #[test]
    fn badge_uses_alternate_side_then_leaves_an_inside_grip() {
        let bounds = egui_rect(0.0, 0.0, 640.0, 480.0);
        let touches_top = egui_rect(100.0, 0.0, 200.0, 200.0);
        assert!(badge_rect(touches_top, bounds, 100.0).unwrap().top() > touches_top.bottom());
        let near_full = egui_rect(0.0, 0.0, 630.0, 476.0);
        let grip = badge_rect(near_full, bounds, 100.0).unwrap();
        assert!(near_full.contains_rect(grip));
        assert!(grip.top() > near_full.top() + HIT_HALF);
    }
}
