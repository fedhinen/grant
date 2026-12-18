//! Single-line GPUI field with native text input, selection and clipboard support.
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, Render,
    ShapedLine, SharedString, TextRun, UTF16Selection, Window, canvas, div, fill, point,
    prelude::*, px, rgb, size,
};
use unicode_segmentation::UnicodeSegmentation;

pub struct Input {
    pub text: String,
    pub focus: FocusHandle,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
    placeholder: SharedString,
    context: Option<&'static str>,
    layout: Option<(Bounds<Pixels>, Point<Pixels>, ShapedLine)>,
}

impl Input {
    pub fn new(text: &str, placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            text: text.into(),
            focus: cx.focus_handle().tab_stop(true),
            anchor: text.len(),
            cursor: text.len(),
            marked: None,
            placeholder: placeholder.into(),
            context: None,
            layout: None,
        }
    }

    /// Names the key context of this field, so bindings can target it.
    pub fn with_context(mut self, context: &'static str) -> Self {
        self.context = Some(context);
        self
    }

    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.anchor = text.len();
        self.cursor = text.len();
        self.text = text;
        self.marked = None;
        self.layout = None;
        cx.notify();
    }

    fn selected(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    fn utf16(&self, index: usize) -> usize {
        self.text[..index].encode_utf16().count()
    }

    fn utf8(&self, index: usize) -> usize {
        let mut units = 0;
        for (byte, ch) in self.text.char_indices() {
            if units >= index {
                return byte;
            }
            units += ch.len_utf16();
        }
        self.text.len()
    }

    fn bytes(&self, range: Range<usize>) -> Range<usize> {
        self.utf8(range.start)..self.utf8(range.end)
    }

    fn units(&self, range: Range<usize>) -> Range<usize> {
        self.utf16(range.start)..self.utf16(range.end)
    }

    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range
            .map(|range| self.bytes(range))
            .or_else(|| self.marked.take())
            .unwrap_or(self.selected());
        let text: String = text
            .chars()
            .filter(|ch| !ch.is_control())
            .take(4096)
            .collect();
        self.text.replace_range(range.clone(), &text);
        let inserted = range.start..range.start + text.len();
        self.anchor = inserted.end;
        self.cursor = inserted.end;
        self.marked = None;
        inserted
    }

    fn boundary(&self, backwards: bool) -> usize {
        let mut offsets = self.text.grapheme_indices(true).map(|(at, _)| at);
        if backwards {
            offsets.rev().find(|at| *at < self.cursor).unwrap_or(0)
        } else {
            offsets
                .find(|at| *at > self.cursor)
                .unwrap_or(self.text.len())
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let selected = self.selected();
        if key.modifiers.platform {
            match key.key.as_str() {
                "a" => {
                    self.anchor = 0;
                    self.cursor = self.text.len();
                }
                "c" | "x" if !selected.is_empty() => {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text[selected].into()));
                    if key.key == "x" {
                        self.replace(None, "");
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.replace(None, &text);
                    }
                }
                "left" | "right" => {
                    self.cursor = if key.key == "left" {
                        0
                    } else {
                        self.text.len()
                    };
                    if !key.modifiers.shift {
                        self.anchor = self.cursor;
                    }
                }
                _ => return,
            }
        } else {
            match key.key.as_str() {
                "left" | "right" | "home" | "end" => {
                    let left = key.key == "left";
                    self.cursor = match key.key.as_str() {
                        "home" => 0,
                        "end" => self.text.len(),
                        _ if !key.modifiers.shift && !selected.is_empty() => {
                            if left {
                                selected.start
                            } else {
                                selected.end
                            }
                        }
                        _ => self.boundary(left),
                    };
                    if !key.modifiers.shift {
                        self.anchor = self.cursor;
                    }
                }
                "backspace" | "delete" => {
                    if selected.is_empty() {
                        self.anchor = self.boundary(key.key == "backspace");
                    }
                    self.replace(None, "");
                }
                _ => return,
            }
        }
        cx.stop_propagation();
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let index = self
            .layout
            .as_ref()
            .map_or(self.text.len(), |(_, origin, line)| {
                if line.text.as_ref() == self.text {
                    line.closest_index_for_x(event.position.x - origin.x)
                } else {
                    self.text.len()
                }
            });
        self.cursor = index;
        if event.click_count >= 2 {
            self.anchor = 0;
            self.cursor = self.text.len();
        } else if !event.modifiers.shift {
            self.anchor = index;
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
}

impl EntityInputHandler for Input {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.bytes(range);
        *actual = Some(self.units(bytes.clone()));
        Some(self.text[bytes].into())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.units(self.selected()),
            reversed: self.cursor < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.units(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range, text);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = self.replace(range, text);
        if let Some(selection) = selection {
            let units = self.units(inserted.clone());
            self.anchor = self.utf8((units.start + selection.start).min(units.end));
            self.cursor = self.utf8((units.start + selection.end).min(units.end));
        }
        self.marked = (!inserted.is_empty()).then_some(inserted);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (bounds, origin, line) = self.layout.as_ref()?;
        let bytes = self.bytes(range);
        Some(Bounds::new(
            point(origin.x + line.x_for_index(bytes.start), origin.y),
            size(
                line.x_for_index(bytes.end) - line.x_for_index(bytes.start),
                bounds.size.height,
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (_, origin, line) = self.layout.as_ref()?;
        (line.text.as_ref() == self.text)
            .then(|| self.utf16(line.closest_index_for_x(position.x - origin.x)))
    }
}

fn paint_field(entity: &Entity<Input>, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let input = entity.read(cx);
    let focused = input.focus.is_focused(window);
    let empty = input.text.is_empty();
    let display: SharedString = if empty {
        input.placeholder.clone()
    } else {
        input.text.clone().into()
    };
    let run = TextRun {
        len: display.len(),
        font: window.text_style().font(),
        color: rgb(if empty { 0x76767E } else { 0x1C1C1F }).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(display, px(14.), &[run], None);
    let cursor = line.x_for_index(input.cursor);
    let offset = if focused {
        (cursor - bounds.size.width + px(2.)).max(px(0.))
    } else {
        px(0.)
    };
    let origin = point(bounds.origin.x - offset, bounds.origin.y + px(1.));
    let selection = input.selected();
    let marked = input.marked.clone();
    let focus = input.focus.clone();
    window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
    if focused && !selection.is_empty() {
        let from = line.x_for_index(selection.start);
        let to = line.x_for_index(selection.end);
        window.paint_quad(fill(
            Bounds::new(point(origin.x + from, origin.y), size(to - from, px(19.))),
            rgb(0xCFE0FA),
        ));
    }
    let _ = line.paint(origin, px(20.), gpui::TextAlign::Left, None, window, cx);
    if focused && let Some(marked) = marked {
        let from = line.x_for_index(marked.start);
        let to = line.x_for_index(marked.end);
        window.paint_quad(fill(
            Bounds::new(
                point(origin.x + from, origin.y + px(19.)),
                size(to - from, px(1.)),
            ),
            rgb(0x0B63D6),
        ));
    }
    if focused && selection.is_empty() {
        window.paint_quad(fill(
            Bounds::new(point(origin.x + cursor, origin.y), size(px(1.5), px(19.))),
            rgb(0x0B63D6),
        ));
    }
    entity.update(cx, |input, _| input.layout = Some((bounds, origin, line)));
}

impl Render for Input {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        div()
            .id("field")
            .when_some(self.context, |this, context| this.key_context(context))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::click))
            .cursor(gpui::CursorStyle::IBeam)
            .border_1()
            .border_color(rgb(0xD4D4DA))
            .focus(|style| {
                style
                    .border_color(rgb(0x0B63D6))
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(214. / 360., 0.9, 0.44, 0.22),
                        offset: gpui::point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(3.),
                        inset: false,
                    }])
            })
            .rounded(px(7.))
            .bg(rgb(0xFFFFFF))
            .font_weight(FontWeight::NORMAL)
            .px(px(10.))
            .py(px(4.))
            .child(
                div().overflow_hidden().child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| paint_field(&entity, bounds, window, cx),
                    )
                    .w_full()
                    .h(px(22.)),
                ),
            )
    }
}
