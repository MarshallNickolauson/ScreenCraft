use super::{pixels, text::strings};
use eframe::egui::{self, ViewportBuilder, ViewportId};
use screencraft_capture::DisplayInfo;
use screencraft_core::project::Rect;

mod popup;

use popup::{Field, Item, Keys, Menu};

type Dimensions = (u32, u32);
type Ratio = Option<Dimensions>;

const RATIOS: &[Dimensions] = &[(16, 9), (9, 16), (4, 3), (1, 1)];
const PRESETS: &[Dimensions] = &[(1280, 720), (1920, 1080), (1080, 1920)];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Width,
    Height,
}

pub(crate) struct SizeEditor {
    width: String,
    height: String,
    dimensions: Dimensions,
    ratio: Ratio,
    focused: Option<Axis>,
    invalid: bool,
    menu: Option<Menu>,
}

#[derive(Default)]
pub(crate) struct Edit {
    pub updated: Option<(Rect, Ratio)>,
    pub close: bool,
}

impl SizeEditor {
    pub(crate) fn viewport_id() -> ViewportId {
        ViewportId::from_hash_of("capture-area-size")
    }

    pub(crate) fn new(area: Rect, scale: f64, ratio: Ratio) -> Self {
        let dimensions = pixels(area, scale);
        Self { width: dimensions.0.to_string(), height: dimensions.1.to_string(), dimensions, ratio, focused: None, invalid: false, menu: None }
    }

    fn set(&mut self, dimensions: Dimensions, ratio: Ratio) {
        self.dimensions = dimensions;
        self.ratio = ratio;
        self.width = dimensions.0.to_string();
        self.height = dimensions.1.to_string();
        self.invalid = false;
    }

    fn commit(&mut self, axis: Axis, max: Dimensions) {
        let (w, h) = self.dimensions;
        let (draft, previous, limit) = match axis {
            Axis::Width => (&self.width, w, max.0),
            Axis::Height => (&self.height, h, max.1),
        };
        if *draft == previous.to_string() {
            if self.width == w.to_string() && self.height == h.to_string() {
                self.invalid = false;
            }
            return;
        }

        let Some(value) = draft.parse::<u32>().ok().filter(|v| (2..=limit).contains(v)) else {
            self.invalid = true;
            return;
        };
        let (width, height) = match (axis, self.ratio) {
            (Axis::Width, Some((rw, rh))) => (u64::from(value), linked(value, rh, rw)),
            (Axis::Height, Some((rw, rh))) => (linked(value, rw, rh), u64::from(value)),
            (Axis::Width, None) => (u64::from(value), u64::from(h)),
            (Axis::Height, None) => (u64::from(w), u64::from(value)),
        };
        if (2..=u64::from(max.0)).contains(&width) && (2..=u64::from(max.1)).contains(&height) {
            self.set((width as u32, height as u32), self.ratio);
        } else {
            self.invalid = true;
        }
    }

    fn preset(&self) -> Option<Dimensions> {
        PRESETS.iter().copied().find(|&size| self.dimensions == size)
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context, area: Rect, display: &DisplayInfo) -> Edit {
        let text = strings();
        let max = ((display.width * display.scale).round() as u32, (display.height * display.scale).round() as u32);
        let before = (self.dimensions, self.ratio);
        let mut close = false;
        let size = egui::vec2(296.0, 134.0);
        let position =
            egui::pos2((display.x + display.width / 2.0) as f32 - size.x / 2.0, (display.y + display.height / 2.0) as f32 - size.y / 2.0);
        let builder = ViewportBuilder::default()
            .with_title(text.title)
            .with_inner_size(size)
            .with_resizable(false)
            .with_minimize_button(false)
            .with_maximize_button(false)
            .with_always_on_top()
            .with_position(position);
        ctx.show_viewport_immediate(Self::viewport_id(), builder, |ui, _| {
            let (escape, close_requested) = ui.input(|i| (popup::pressed_once(i, egui::Key::Escape), i.viewport().close_requested()));
            let menu_was_open = self.menu.is_some();
            let keys = if menu_was_open { Keys::read(ui.ctx()) } else { Keys::default() };
            egui::CentralPanel::default().show(ui, |ui| {
                let mut selected = None;
                let ratio_label = |ratio| match ratio {
                    Some((w, h)) => format!("{w}:{h}"),
                    None => text.free.to_owned(),
                };
                let preset = self.preset();
                let preset_label = preset.map_or_else(|| text.custom.to_owned(), |(w, h)| text.dimensions(w, h));
                let open_field = self.menu.as_ref().map(|menu| menu.field);
                let (ratio, preset_response) = ui
                    .horizontal_top(|ui| {
                        let ratio =
                            popup::field(ui, Field::Ratio, text.aspect_ratio, &ratio_label(self.ratio), open_field == Some(Field::Ratio));
                        let preset = popup::field(ui, Field::Preset, text.preset, &preset_label, open_field == Some(Field::Preset));
                        (ratio, preset)
                    })
                    .inner;
                let opener = |field| match field {
                    Field::Ratio => &ratio,
                    Field::Preset => &preset_response,
                };

                if close_requested || escape || keys.tab {
                    if let Some(field) = open_field.filter(|_| escape) {
                        opener(field).request_focus();
                    }
                    self.menu = None;
                } else {
                    let activated = [Field::Ratio, Field::Preset].into_iter().find(|&field| popup::opens(opener(field)));
                    let over_opener = ratio.contains_pointer() || preset_response.contains_pointer();
                    let outside_press = ui.input(|i| i.pointer.any_pressed() && !(over_opener && i.pointer.primary_down()));
                    if let Some(field) = activated {
                        opener(field).request_focus();
                        self.menu = (open_field != Some(field)).then(|| Menu::new(field));
                    } else if outside_press {
                        self.menu = None;
                    }
                    if let Some(menu) = &mut self.menu {
                        let items = match menu.field {
                            Field::Ratio => std::iter::once(None)
                                .chain(RATIOS.iter().copied().map(Some))
                                .map(|ratio| {
                                    let dimensions = match ratio {
                                        Some(value) if ratio != self.ratio => fit_ratio(self.dimensions, value, max),
                                        _ => Some(self.dimensions),
                                    };
                                    Item {
                                        label: ratio_label(ratio),
                                        selected: self.ratio == ratio,
                                        value: dimensions.map(|size| (size, ratio)),
                                    }
                                })
                                .collect::<Vec<_>>(),
                            Field::Preset => PRESETS
                                .iter()
                                .copied()
                                .map(|(w, h)| Item {
                                    label: text.dimensions(w, h),
                                    selected: preset == Some((w, h)),
                                    value: (w <= max.0 && h <= max.1).then(|| ((w, h), Some(reduced_ratio(w, h)))),
                                })
                                .collect(),
                        };
                        let response = opener(menu.field);
                        let opener_pressed = over_opener && ui.input(|i| i.pointer.primary_down());
                        let (value, dismiss) = menu.show(response, &items, position, display, keys, opener_pressed);
                        selected = value;
                        if dismiss {
                            self.menu = None;
                            ui.ctx().request_repaint();
                        }
                    }
                }

                ui.add_space(8.0);
                let (width, height) = ui
                    .horizontal(|ui| {
                        let width_label = ui.label(text.width);
                        let width = ui.add(egui::TextEdit::singleline(&mut self.width).desired_width(57.0)).labelled_by(width_label.id);
                        let height_label = ui.label(text.height);
                        let height = ui.add(egui::TextEdit::singleline(&mut self.height).desired_width(57.0)).labelled_by(height_label.id);
                        ui.label(text.pixels);
                        (width, height)
                    })
                    .inner;

                if let Some((size, ratio)) = selected {
                    self.set(size, ratio);
                } else if !escape || close_requested {
                    for (axis, response) in [(Axis::Width, &width), (Axis::Height, &height)] {
                        if response.lost_focus()
                            || (self.focused == Some(axis) && !response.has_focus())
                            || (close_requested && response.has_focus())
                        {
                            self.commit(axis, max);
                        }
                    }
                }
                self.focused = if width.has_focus() {
                    Some(Axis::Width)
                } else if height.has_focus() {
                    Some(Axis::Height)
                } else {
                    None
                };

                close = close_requested || (escape && !menu_was_open);
                if self.invalid {
                    ui.colored_label(crate::theme::DANGER, text.invalid_size(max));
                }
                if selected.is_some() || before != (self.dimensions, self.ratio) {
                    ui.ctx().request_repaint();
                }
            });
        });

        let (w, h) = self.dimensions;
        let update = (before != (self.dimensions, self.ratio)).then(|| {
            let rect = if before.0 == self.dimensions { area } else { resized(area, display, w, h) };
            (rect, self.ratio)
        });
        Edit { updated: update, close }
    }
}

fn linked(value: u32, numerator: u32, denominator: u32) -> u64 {
    let denominator = u64::from(denominator);
    (u64::from(value) * u64::from(numerator) + denominator / 2) / denominator
}

fn fit_ratio((w, _): Dimensions, (rw, rh): Dimensions, max: Dimensions) -> Option<Dimensions> {
    let w = u64::from(w.min(max.0));
    let h = linked(w as u32, rh, rw);
    let (w, h) = if (2..=u64::from(max.1)).contains(&h) {
        (w, h)
    } else {
        let h = h.max(2).min(u64::from(max.1));
        (linked(h as u32, rw, rh), h)
    };
    ((2..=u64::from(max.0)).contains(&w) && (2..=u64::from(max.1)).contains(&h)).then_some((w as u32, h as u32))
}

fn reduced_ratio(w: u32, h: u32) -> Dimensions {
    let (mut a, mut b) = (w, h);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    (w / a, h / a)
}

fn resized(area: Rect, display: &DisplayInfo, width: u32, height: u32) -> Rect {
    let scale = display.scale;
    let limit_x = (display.width * scale).round() - width as f64;
    let limit_y = (display.height * scale).round() - height as f64;
    let x = ((area.x - display.x) * scale).round().clamp(0.0, limit_x.max(0.0));
    let y = ((area.y - display.y) * scale).round().clamp(0.0, limit_y.max(0.0));
    Rect { x: display.x + x / scale, y: display.y + y / scale, width: width as f64 / scale, height: height as f64 / scale }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: Dimensions = (1920, 1080);

    fn editor(w: f64, h: f64, ratio: Ratio) -> SizeEditor {
        SizeEditor::new(Rect { x: 0.0, y: 0.0, width: w, height: h }, 1.0, ratio)
    }

    #[test]
    fn exact_pixel_size_at_fractional_scale_stays_on_selected_display() {
        let d = DisplayInfo { id: 2, name: String::new(), x: -1536.0, y: -32.0, width: 1536.0, height: 864.0, scale: 1.25, is_main: false };
        let r = resized(Rect { x: -20.0, y: 800.0, width: 8.0, height: 8.0 }, &d, 801, 601);
        assert_eq!(pixels(r, d.scale), (801, 601));
        assert_eq!((r.x + r.width, r.y + r.height), (0.0, 832.0));
    }

    #[test]
    fn numeric_drafts_only_change_linked_dimensions_on_commit() {
        let mut edit = editor(801.0, 601.0, Some((4, 3)));
        edit.width = "800".into();
        assert_eq!(edit.dimensions, (801, 601));
        assert_eq!(edit.height, "601");
        edit.commit(Axis::Width, MAX);
        assert_eq!(edit.dimensions, (800, 600));
        edit.height = "450".into();
        edit.commit(Axis::Height, MAX);
        assert_eq!(edit.dimensions, (600, 450));
    }

    #[test]
    fn invalid_source_or_linked_size_preserves_committed_dimensions() {
        let mut edit = editor(800.0, 600.0, Some((4, 3)));
        for draft in ["", "-1", "3.5", "1921", "1920", "0", "1"] {
            edit.width = draft.into();
            edit.commit(Axis::Width, MAX);
            assert!(edit.invalid);
            assert_eq!(edit.dimensions, (800, 600));
            assert_eq!(edit.height, "600");
        }
        edit.width = "1000".into();
        edit.commit(Axis::Width, MAX);
        assert!(!edit.invalid);
        assert_eq!(edit.dimensions, (1000, 750));
    }

    #[test]
    fn free_edits_preserve_the_other_axis_and_report_exact_preset_matches() {
        let mut edit = editor(1280.0, 720.0, None);
        assert_eq!(edit.preset(), Some((1280, 720)));
        edit.height = "721".into();
        edit.commit(Axis::Height, MAX);
        assert_eq!(edit.dimensions, (1280, 721));
        assert_eq!(edit.preset(), None);
        edit.height = "720".into();
        edit.commit(Axis::Height, MAX);
        assert_eq!(edit.preset(), Some((1280, 720)));
        assert_eq!(edit.ratio, None);
    }

    #[test]
    fn ratio_can_fit_against_display_height_or_the_minimum_dimension() {
        assert_eq!(fit_ratio((1920, 1080), (9, 16), MAX), Some((608, 1080)));
        assert_eq!(fit_ratio((2, 2), (16, 9), MAX), Some((4, 2)));
        assert_eq!(fit_ratio((2, 2), (16, 9), (2, 2)), None);
        assert_eq!(reduced_ratio(1280, 720), (16, 9));
        assert_eq!(reduced_ratio(1080, 1920), (9, 16));
    }
}
