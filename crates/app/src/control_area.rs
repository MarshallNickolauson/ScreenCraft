use crate::recorder::{Mode, Phase, Recorder};
use screencraft_capture::DisplayInfo;
use screencraft_control::{CaptureArea, ControlDisplay, DisplayList};
use screencraft_core::project::Rect;

fn pixel_size(display: &DisplayInfo) -> Option<(u32, u32)> {
    let dimension = |points: f64| {
        let px = (points * display.scale).round();
        (2.0..=f64::from(u32::MAX)).contains(&px).then_some(px as u32)
    };
    Some((dimension(display.width)?, dimension(display.height)?))
}

fn selection(area: &CaptureArea, display: &DisplayInfo) -> Result<Rect, String> {
    let (width, height) = pixel_size(display).ok_or("The display has no known capture size")?;
    // Subtract from the limit so even a client sending u32::MAX cannot overflow.
    if area.width < 2
        || area.height < 2
        || area.width > width
        || area.height > height
        || area.x > width - area.width
        || area.y > height - area.height
    {
        return Err(format!(
            "The capture area must be at least 2 × 2 pixels and fit within display {} ({width} × {height} pixels)",
            display.id
        ));
    }
    // Capture backends and the picker share global logical coordinates. Each monitor
    // has its own origin and scale, even when two logical monitor rectangles overlap.
    Ok(Rect {
        x: display.x + f64::from(area.x) / display.scale,
        y: display.y + f64::from(area.y) / display.scale,
        width: f64::from(area.width) / display.scale,
        height: f64::from(area.height) / display.scale,
    })
}

impl Recorder {
    fn control_area_displays(&self) -> Result<&[DisplayInfo], String> {
        if cfg!(target_os = "linux") {
            return Err(
                "The Linux screen-sharing portal chooses the source at recording time. It does not expose displays for capture-area selection."
                    .into(),
            );
        }
        match &self.sources {
            Some(Ok(sources)) => Ok(&sources.displays),
            Some(Err(e)) => Err(format!("Cannot list displays: {e}")),
            None => Err("ScreenCraft is loading displays. Retry list_displays in a moment.".into()),
        }
    }

    pub(crate) fn control_displays(&self) -> Result<DisplayList, String> {
        let displays = self
            .control_area_displays()?
            .iter()
            .filter_map(|d| {
                let (width, height) = pixel_size(d)?;
                Some(ControlDisplay { display_id: d.id, name: d.name.clone(), width, height, is_primary: d.is_main })
            })
            .collect();
        Ok(DisplayList { displays })
    }

    pub(crate) fn set_control_area(&mut self, area: &CaptureArea) -> Result<(), String> {
        if self.phase != Phase::Idle {
            return Err("Wait until ScreenCraft is idle before changing the capture area.".into());
        }
        let display = self
            .control_area_displays()?
            .iter()
            .find(|d| d.id == area.display_id)
            .ok_or("Unknown display_id. Call list_displays to choose a current display.")?;
        let rect = selection(area, display)?;
        self.display = Some(area.display_id);
        self.area = Some(rect);
        self.mode = Mode::Area;
        self.close_menu();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display() -> DisplayInfo {
        DisplayInfo { id: 8, name: String::new(), x: -1536.0, y: 80.0, width: 1536.0, height: 864.0, scale: 1.25, is_main: false }
    }

    #[test]
    fn monitor_local_pixels_include_the_bottom_right_pixel_at_fractional_scale() {
        let d = display();
        let area = CaptureArea { display_id: d.id, x: 1279, y: 679, width: 641, height: 401 };
        assert_eq!(pixel_size(&d), Some((1920, 1080)));
        let r = selection(&area, &d).unwrap();
        assert_eq!(((r.x - d.x) * d.scale).round(), 1279.0);
        assert_eq!(((r.y - d.y) * d.scale).round(), 679.0);
        assert_eq!((r.width * d.scale).round(), 641.0);
        assert_eq!((r.height * d.scale).round(), 401.0);
    }

    #[test]
    fn rejects_empty_out_of_bounds_and_overflowing_rectangles() {
        let d = display();
        for (x, y, width, height) in [(0, 0, 1, 200), (0, 0, 20, 0), (1, 0, 1920, 2), (0, 1, 2, 1080), (1, 0, u32::MAX, 2), (0, u32::MAX, 2, 2)]
        {
            assert!(selection(&CaptureArea { display_id: d.id, x, y, width, height }, &d).is_err());
        }
    }
}
