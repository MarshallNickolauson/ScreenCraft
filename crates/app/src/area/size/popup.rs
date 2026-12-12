use super::{strings, Dimensions, Ratio, SizeEditor};
use eframe::egui::{self, Key, Modifiers, Pos2, Rect, Response, Vec2, ViewportBuilder, ViewportId};
use screencraft_capture::DisplayInfo;

type Selection = (Dimensions, Ratio);

const FIELD_WIDTH: f32 = 136.0;
const ROW_HEIGHT: f32 = 24.0;
const PADDING: i8 = 4;
const GAP: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Field {
    Ratio,
    Preset,
}

pub(super) fn field(ui: &mut egui::Ui, field: Field, label: &str, value: &str, expanded: bool) -> Response {
    ui.push_id(field, |ui| {
        ui.vertical(|ui| {
            let label = ui.label(label);
            let height = ui.spacing().interact_size.y;
            let (rect, response) = ui.allocate_exact_size(egui::vec2(FIELD_WIDTH, height), egui::Sense::click());
            let visuals = if expanded { &ui.visuals().widgets.open } else { ui.style().interact(&response) };
            ui.painter().rect(
                rect.expand(visuals.expansion),
                visuals.corner_radius,
                visuals.weak_bg_fill,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );

            let content = rect.shrink2(ui.spacing().button_padding);
            let icon = egui::pos2(content.right() - 6.0, content.center().y);
            let direction = if expanded { -1.0 } else { 1.0 };
            let color = visuals.text_color();
            ui.painter().add(egui::Shape::line(
                vec![
                    icon + egui::vec2(-4.0, -2.0 * direction),
                    icon + egui::vec2(0.0, 2.0 * direction),
                    icon + egui::vec2(4.0, -2.0 * direction),
                ],
                egui::Stroke::new(1.0, color),
            ));
            let font = egui::TextStyle::Button.resolve(ui.style());
            let clip = Rect::from_min_max(content.min, egui::pos2(icon.x - 6.0, content.max.y));
            ui.painter().with_clip_rect(clip).text(content.left_center(), egui::Align2::LEFT_CENTER, value, font, color);
            response.widget_info(|| {
                let mut info = egui::WidgetInfo::new(egui::WidgetType::ComboBox);
                info.enabled = ui.is_enabled();
                info.current_text_value = Some(value.to_owned());
                info
            });
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(expanded));
            response.labelled_by(label.id)
        })
        .inner
    })
    .inner
}

pub(super) fn pressed_once(input: &egui::InputState, key: Key) -> bool {
    input.events.iter().any(|event| matches!(event, egui::Event::Key { key: pressed, pressed: true, repeat: false, .. } if *pressed == key))
}

pub(super) fn opens(response: &Response) -> bool {
    if response.has_focus() && response.ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown)) {
        response.ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        return true;
    }
    response.clicked()
}

pub(super) struct Item {
    pub label: String,
    pub selected: bool,
    pub value: Option<Selection>,
}

#[derive(Default)]
pub(super) struct Keys {
    pub escape: bool,
    pub tab: bool,
    accept: bool,
    direction: i32,
}

impl Keys {
    pub fn read(ctx: &egui::Context) -> Self {
        let keys = ctx.input_mut(|input| {
            let down = input.consume_key(Modifiers::NONE, Key::ArrowDown);
            let up = input.consume_key(Modifiers::NONE, Key::ArrowUp);
            let accept = pressed_once(input, Key::Enter) || pressed_once(input, Key::Space);
            let escape = pressed_once(input, Key::Escape);
            input.consume_key(Modifiers::NONE, Key::Escape);
            input.consume_key(Modifiers::NONE, Key::Enter);
            input.consume_key(Modifiers::NONE, Key::Space);
            Self { escape, tab: input.key_pressed(Key::Tab), accept, direction: i32::from(down) - i32::from(up) }
        });
        if keys.direction != 0 {
            ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        }
        keys
    }
}

pub(super) struct Menu {
    pub field: Field,
    cursor: Option<usize>,
    started: bool,
    had_focus: bool,
    returned_focus_at: Option<f64>,
}

impl Menu {
    pub fn new(field: Field) -> Self {
        Self { field, cursor: None, started: false, had_focus: false, returned_focus_at: None }
    }

    pub fn show(
        &mut self,
        opener: &Response,
        items: &[Item],
        editor_position: Pos2,
        display: &DisplayInfo,
        keys: Keys,
        opener_pressed: bool,
    ) -> (Option<Selection>, bool) {
        let ctx = &opener.ctx;
        let scale = ctx.pixels_per_point();
        let (origin, editor_focused, time) =
            ctx.input(|i| (i.viewport().inner_rect.map(|r| r.min), i.viewport().focused.unwrap_or(i.focused), i.time));
        let anchor = opener.rect.translate(origin.unwrap_or(editor_position).to_vec2());
        let work = super::super::popup_work_area(ctx, anchor, display);
        let height = 2.0 * f32::from(PADDING) + ROW_HEIGHT * items.len() as f32;
        let bounds = placement(anchor, work, height);
        let id = ViewportId::from_hash_of(("capture-area-menu", self.field));
        let title = match self.field {
            Field::Ratio => strings().aspect_ratio,
            Field::Preset => strings().preset,
        };
        let builder = ViewportBuilder::default()
            .with_title(title)
            .with_position(bounds.min)
            .with_inner_size(bounds.size())
            .with_decorations(false)
            .with_resizable(false)
            .with_has_shadow(false)
            .with_taskbar(false)
            .with_active(false)
            .with_always_on_top();

        let mut keys = Some(keys);
        ctx.show_viewport_immediate(id, builder, |ui, class| {
            let ctx = ui.ctx().clone();
            let (focused, close_requested, inner) = ui.input(|input| {
                let viewport = input.viewport();
                (viewport.focused.unwrap_or(input.focused), viewport.close_requested(), viewport.inner_rect)
            });
            let parent_keys = keys.take().unwrap_or_default();
            let keys = if class == egui::ViewportClass::EmbeddedWindow || !focused { parent_keys } else { Keys::read(&ctx) };
            let mut lost_focus = class != egui::ViewportClass::EmbeddedWindow && !focused && !editor_focused;
            if focused {
                self.had_focus = true;
                self.returned_focus_at = None;
            } else if editor_focused && self.had_focus {
                // The editor can receive native focus before the click on an opener reaches egui.
                let since = *self.returned_focus_at.get_or_insert(time);
                lost_focus = !opener_pressed && time - since >= 0.08;
                if !lost_focus && !opener_pressed {
                    ctx.request_repaint_after_for(std::time::Duration::from_millis(80), ViewportId::ROOT);
                }
            }
            if close_requested || keys.escape || keys.tab || (self.started && lost_focus) {
                if class != egui::ViewportClass::EmbeddedWindow {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
                if (keys.escape || close_requested) && focused && !editor_focused {
                    ctx.send_viewport_cmd_to(SizeEditor::viewport_id(), egui::ViewportCommand::Focus);
                }
                return (None, true);
            }
            if !self.started && lost_focus {
                ctx.request_repaint();
            }
            if let Some(inner) = inner.filter(|_| class != egui::ViewportClass::EmbeddedWindow && origin.is_some()) {
                align_viewport(&ctx, inner, bounds, scale);
            }

            let first_frame = !self.started;
            self.started = true;
            let initial = self.cursor.or_else(|| items.iter().position(|item| item.selected && item.value.is_some()));
            self.cursor = next_item(items, initial, keys.direction);
            let mut selected = if keys.accept { self.cursor.and_then(|index| items[index].value) } else { None };
            let frame = egui::Frame::NONE.inner_margin(PADDING).fill(ui.visuals().panel_fill);
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (index, item) in items.iter().enumerate() {
                        let highlighted = self.cursor == Some(index);
                        let button = egui::Button::selectable(highlighted, item.label.as_str())
                            .small()
                            .min_size(egui::vec2(ui.available_width(), ROW_HEIGHT))
                            .truncate();
                        let response = ui.add_enabled(item.value.is_some(), button);
                        if highlighted && (first_frame || keys.direction != 0) {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            selected = item.value;
                        }
                    }
                });
            });
            if selected.is_some() && class != egui::ViewportClass::EmbeddedWindow {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                if focused && !editor_focused {
                    ctx.send_viewport_cmd_to(SizeEditor::viewport_id(), egui::ViewportCommand::Focus);
                }
            }
            (selected, selected.is_some())
        })
    }
}

fn next_item(items: &[Item], current: Option<usize>, direction: i32) -> Option<usize> {
    if direction == 0 {
        return current.filter(|&index| items[index].value.is_some()).or_else(|| items.iter().position(|item| item.value.is_some()));
    }
    let len = items.len() as i32;
    let start = current.map_or(if direction > 0 { -1 } else { 0 }, |index| index as i32);
    (1..=len).map(|step| (start + direction * step).rem_euclid(len) as usize).find(|&index| items[index].value.is_some())
}

fn placement(anchor: Rect, work: Rect, height: f32) -> Rect {
    let width = anchor.width().min(work.width());
    let x = anchor.min.x.clamp(work.min.x, work.max.x - width);
    let below = (anchor.max.y + GAP).clamp(work.min.y, work.max.y);
    let above = (anchor.min.y - GAP).clamp(work.min.y, work.max.y);
    let below_room = work.max.y - below;
    let above_room = above - work.min.y;
    let (y, height) = if below_room >= height || below_room >= above_room {
        (below, height.min(below_room))
    } else {
        let height = height.min(above_room);
        (above - height, height)
    };
    if height < 1.0 {
        return Rect::from_min_size(egui::pos2(x, work.min.y), egui::vec2(width, work.height().min(ROW_HEIGHT)));
    }
    Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height))
}

fn align_viewport(ctx: &egui::Context, actual: Rect, wanted: Rect, editor_scale: f32) {
    // egui-winit expresses each viewport's desktop coordinates using that viewport's DPI.
    let popup_scale = ctx.pixels_per_point();
    let position = (wanted.min.to_vec2() * (editor_scale / popup_scale)).to_pos2();
    let size = wanted.size() * (editor_scale / popup_scale);
    let differs = |delta: Vec2| delta.abs().max_elem() * popup_scale > 0.75;
    if differs(actual.min - position) {
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
    }
    if differs(actual.size() - size) {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h))
    }

    #[test]
    fn menu_starts_at_the_field_left_edge_below_it_on_a_negative_origin_display() {
        let work = rect(-1600.0, -900.0, 1600.0, 900.0);
        assert_eq!(placement(rect(-1500.0, -700.0, 136.0, 24.0), work, 128.0), rect(-1500.0, -674.0, 136.0, 128.0));
    }

    #[test]
    fn menu_flips_above_and_clamps_to_the_right_work_area_edge() {
        let work = rect(-400.0, 20.0, 500.0, 400.0);
        assert_eq!(placement(rect(50.0, 370.0, 136.0, 24.0), work, 128.0), rect(-36.0, 240.0, 136.0, 128.0));
    }

    #[test]
    fn oversized_menu_uses_the_side_with_more_room() {
        let work = rect(0.0, 0.0, 120.0, 140.0);
        assert_eq!(placement(rect(50.0, 66.0, 136.0, 24.0), work, 128.0), rect(0.0, 0.0, 120.0, 64.0));
    }

    #[test]
    fn arrows_wrap_and_skip_unavailable_items() {
        let item = |enabled: bool| Item { label: String::new(), selected: false, value: enabled.then_some(((16, 9), None)) };
        let items = [item(true), item(false), item(true)];
        assert_eq!(next_item(&items, Some(0), 1), Some(2));
        assert_eq!(next_item(&items, Some(2), 1), Some(0));
        assert_eq!(next_item(&items, Some(0), -1), Some(2));
        assert_eq!(next_item(&[item(false)], None, 1), None);
    }
}
