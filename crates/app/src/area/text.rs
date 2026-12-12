//! Text shared by the capture area editor, selection badge, and recorder bar.

pub(crate) struct AreaText {
    pub title: &'static str,
    pub aspect_ratio: &'static str,
    pub free: &'static str,
    pub preset: &'static str,
    pub custom: &'static str,
    pub width: &'static str,
    pub height: &'static str,
    pub pixels: &'static str,
    pub edit_size: &'static str,
    pub edit_size_hint: &'static str,
    invalid_size_message: fn(u32, u32) -> String,
}

impl AreaText {
    pub fn dimensions(&self, width: u32, height: u32) -> String {
        format!("{width} × {height}")
    }

    pub fn pixel_dimensions(&self, width: u32, height: u32) -> String {
        format!("{} {}", self.dimensions(width, height), self.pixels)
    }

    pub fn invalid_size(&self, (width, height): (u32, u32)) -> String {
        (self.invalid_size_message)(width, height)
    }
}

pub(crate) fn strings() -> &'static AreaText {
    &ENGLISH
}

const ENGLISH: AreaText = AreaText {
    title: "Capture area size",
    aspect_ratio: "Aspect ratio",
    free: "Free",
    preset: "Preset",
    custom: "Custom",
    width: "Width",
    height: "Height",
    pixels: "px",
    edit_size: "Edit capture area size",
    edit_size_hint: "Edit capture size and aspect ratio",
    invalid_size_message: |width, height| format!("Enter whole pixels from 2 × 2 to {width} × {height}."),
};
