use eframe::egui::{self, Pos2, Rect};
use screencraft_capture::DisplayInfo;

/// Coordinates match the editor viewport's inner_rect, in global egui points.
pub(super) fn popup_work_area(ctx: &egui::Context, anchor: Rect, display: &DisplayInfo) -> Rect {
    native_work_area(ctx, anchor.center()).unwrap_or_else(|| {
        let zoom = ctx.zoom_factor();
        Rect::from_min_size(
            Pos2::new(display.x as f32 / zoom, display.y as f32 / zoom),
            egui::vec2(display.width as f32 / zoom, display.height as f32 / zoom),
        )
    })
}

#[cfg(windows)]
fn native_work_area(ctx: &egui::Context, point: Pos2) -> Option<Rect> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};

    let scale = ctx.pixels_per_point();
    let point = POINT { x: (point.x * scale).round() as i32, y: (point.y * scale).round() as i32 };
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let work = info.rcWork;
    Some(Rect::from_min_max(
        Pos2::new(work.left as f32 / scale, work.top as f32 / scale),
        Pos2::new(work.right as f32 / scale, work.bottom as f32 / scale),
    ))
}

#[cfg(target_os = "macos")]
fn native_work_area(ctx: &egui::Context, point: Pos2) -> Option<Rect> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;

    let screens = NSScreen::screens(MainThreadMarker::new()?);
    let primary = screens.firstObject()?.frame();
    // AppKit measures upward from the primary display's bottom-left corner.
    let top = primary.origin.y + primary.size.height;
    let zoom = ctx.zoom_factor();
    let x = f64::from(point.x * zoom);
    let y = top - f64::from(point.y * zoom);
    for index in 0..screens.count() {
        let screen = screens.objectAtIndex(index);
        let frame = screen.frame();
        if x >= frame.origin.x && x < frame.origin.x + frame.size.width && y >= frame.origin.y && y < frame.origin.y + frame.size.height {
            let work = screen.visibleFrame();
            return Some(Rect::from_min_size(
                Pos2::new(work.origin.x as f32 / zoom, (top - work.origin.y - work.size.height) as f32 / zoom),
                egui::vec2(work.size.width as f32 / zoom, work.size.height as f32 / zoom),
            ));
        }
    }
    None
}

#[cfg(not(any(windows, target_os = "macos")))]
fn native_work_area(_: &egui::Context, _: Pos2) -> Option<Rect> {
    None
}
