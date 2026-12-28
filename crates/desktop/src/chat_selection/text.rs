//! Selectable plain and rich text widget backed by iced's cosmic-text paragraph buffer.
use super::{ApplyTarget, BlockReply, BlockReq, DRAG_THRESHOLD, JoinKind};
use crate::appearance;
use iced::{
    Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme, Vector,
    advanced::{
        Clipboard, Layout, Renderer as _, Shell, Widget,
        graphics::text::{Paragraph as GraphicsParagraph, cosmic_text},
        layout, mouse, renderer,
        text::{self as core_text, Paragraph as _, Renderer as _},
        widget::{Operation, Tree, tree},
    },
    alignment,
    widget::{markdown, text as widget_text},
};
use unicode_segmentation::UnicodeSegmentation;

pub(crate) struct SelectableText<'a, Message> {
    spans: Vec<widget_text::Span<'a, markdown::Uri, Font>>,
    size: Option<Pixels>,
    line_height: core_text::LineHeight,
    font: Option<Font>,
    color: Option<Color>,
    highlight: Color,
    join: JoinKind,
    emit_a11y_text: bool,
    on_link_click: Option<Box<dyn Fn(markdown::Uri) -> Message + 'a>>,
}

pub(crate) fn plain<'a, Message>(
    value: impl widget_text::IntoFragment<'a>,
    highlight: Color,
) -> SelectableText<'a, Message> {
    let value = value.into_fragment();
    let font = appearance::text_font(&value);
    SelectableText {
        spans: vec![widget_text::Span::new(value)],
        size: None,
        line_height: core_text::LineHeight::default(),
        font: Some(font),
        color: None,
        highlight,
        join: JoinKind::Block,
        emit_a11y_text: true,
        on_link_click: None,
    }
}

pub(super) fn rich<'a, Message>(
    spans: Vec<widget_text::Span<'a, markdown::Uri, Font>>,
    highlight: Color,
    join: JoinKind,
) -> SelectableText<'a, Message> {
    SelectableText {
        spans,
        size: None,
        line_height: core_text::LineHeight::default(),
        font: None,
        color: None,
        highlight,
        join,
        emit_a11y_text: false,
        on_link_click: None,
    }
}

impl<'a, Message> SelectableText<'a, Message> {
    pub(crate) fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.size = Some(size.into());
        self
    }

    pub(crate) fn line_height(mut self, line_height: impl Into<core_text::LineHeight>) -> Self {
        self.line_height = line_height.into();
        self
    }

    pub(crate) fn font(mut self, font: impl Into<Font>) -> Self {
        self.font = Some(font.into());
        self
    }

    pub(crate) fn color(mut self, color: impl Into<Color>) -> Self {
        self.color = Some(color.into());
        self
    }

    pub(super) fn on_link_click(
        mut self,
        on_link_click: impl Fn(markdown::Uri) -> Message + 'a,
    ) -> Self {
        self.on_link_click = Some(Box::new(on_link_click));
        self
    }
}

pub(super) struct TextState {
    spans: Vec<widget_text::Span<'static, markdown::Uri, Font>>,
    paragraph: GraphicsParagraph,
    plain: String,
    selected: Option<(usize, usize)>,
    hovered_link: Option<usize>,
    pressed_link: Option<(usize, Point)>,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            spans: Vec::new(),
            paragraph: GraphicsParagraph::default(),
            plain: String::new(),
            selected: None,
            hovered_link: None,
            pressed_link: None,
        }
    }
}

pub(super) fn clear_tree_selection(tree: &mut Tree) -> bool {
    let mut cleared = false;
    if tree.tag == tree::Tag::of::<TextState>() {
        let state = tree.state.downcast_mut::<TextState>();
        if state.selected.take().is_some() {
            cleared = true;
        }
    }
    for child in &mut tree.children {
        if clear_tree_selection(child) {
            cleared = true;
        }
    }
    cleared
}

impl<Message> Widget<Message, Theme, Renderer> for SelectableText<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TextState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TextState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<TextState>();
        layout::sized(limits, Length::Shrink, Length::Shrink, |limits| {
            let bounds = limits.max();
            let size = self.size.unwrap_or_else(|| renderer.default_size());
            let font = self.font.unwrap_or_else(|| renderer.default_font());
            let make_text = || core_text::Text {
                content: self.spans.as_slice(),
                bounds,
                size,
                line_height: self.line_height,
                font,
                align_x: core_text::Alignment::Default,
                align_y: alignment::Vertical::Top,
                shaping: core_text::Shaping::Advanced,
                wrapping: core_text::Wrapping::Word,
            };
            if state.spans != self.spans {
                state.paragraph = GraphicsParagraph::with_spans(make_text());
                state.spans = self
                    .spans
                    .iter()
                    .cloned()
                    .map(widget_text::Span::to_static)
                    .collect();
                state.plain = buffer_plain_text(state.paragraph.buffer());
                state.selected = None;
                state.pressed_link = None;
            } else {
                match state.paragraph.compare(core_text::Text {
                    content: (),
                    bounds,
                    size,
                    line_height: self.line_height,
                    font,
                    align_x: core_text::Alignment::Default,
                    align_y: alignment::Vertical::Top,
                    shaping: core_text::Shaping::Advanced,
                    wrapping: core_text::Wrapping::Word,
                }) {
                    core_text::Difference::None => {}
                    core_text::Difference::Bounds => state.paragraph.resize(bounds),
                    core_text::Difference::Shape => {
                        state.paragraph = GraphicsParagraph::with_spans(make_text());
                    }
                }
            }
            state.paragraph.min_bounds()
        })
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<TextState>();
        let bounds = layout.bounds();
        if self.emit_a11y_text {
            operation.text(None, bounds, &state.plain);
        }
        let mut req = BlockReq::Ask;
        operation.custom(None, bounds, &mut req);
        match req {
            BlockReq::Ask => {}
            BlockReq::Clear => {
                if state.selected.take().is_some() {
                    let mut reply = BlockReply::Cleared;
                    operation.custom(None, bounds, &mut reply);
                }
            }
            BlockReq::Extract => {
                if let Some((start, end)) = state.selected {
                    let text = slice_plain(&state.plain, start, end);
                    let mut reply = BlockReply::Text {
                        join: self.join,
                        text,
                    };
                    operation.custom(None, bounds, &mut reply);
                }
            }
            BlockReq::Apply(target) => {
                let len = state.plain.len();
                let next = apply_target(target, len, self.join);
                if state.selected != next {
                    state.selected = next;
                    let mut reply = BlockReply::Changed;
                    operation.custom(None, bounds, &mut reply);
                }
            }
            BlockReq::HitTest { local } => {
                let buffer = state.paragraph.buffer();
                let len = state.plain.len();
                let offset = hit_offset(buffer, local).min(len);
                let word = word_range_at(&state.plain, offset);
                let mut reply = BlockReply::Hit { offset, word, len };
                operation.custom(None, bounds, &mut reply);
            }
            BlockReq::Len => {
                let mut reply = BlockReply::Len(state.plain.len());
                operation.custom(None, bounds, &mut reply);
            }
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        defaults: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if !bounds.intersects(viewport) {
            return;
        }
        let state = tree.state.downcast_ref::<TextState>();
        let style = widget_text::Style { color: self.color };
        let translation = bounds.position() - Point::ORIGIN;

        // 1. Span background highlights (inline code pills).
        for (index, span) in self.spans.iter().enumerate() {
            if let Some(highlight) = span.highlight {
                for region in state.paragraph.span_bounds(index) {
                    let rect = Rectangle::new(
                        region.position() - Vector::new(span.padding.left, span.padding.top),
                        region.size() + Size::new(span.padding.x(), span.padding.y()),
                    ) + translation;
                    if let Some(clipped) = rect.intersection(viewport) {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: clipped,
                                border: highlight.border,
                                ..Default::default()
                            },
                            highlight.background,
                        );
                    }
                }
            }
        }

        // 2. Selection highlight quads behind text glyphs.
        if let Some((start, end)) = state.selected {
            for rect in selection_rects(state.paragraph.buffer(), start, end) {
                if let Some(clipped) = (rect + translation).intersection(viewport) {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: clipped,
                            ..Default::default()
                        },
                        self.highlight,
                    );
                }
            }
        }

        // 3. Underlines (including hovered links) and strikethroughs.
        for (index, span) in self.spans.iter().enumerate() {
            let is_hovered_link = self.on_link_click.is_some() && state.hovered_link == Some(index);
            if !(span.underline || span.strikethrough || is_hovered_link) {
                continue;
            }
            let size = span
                .size
                .or(self.size)
                .unwrap_or_else(|| renderer.default_size());
            let line_height = span
                .line_height
                .unwrap_or(self.line_height)
                .to_absolute(size);
            let color = span.color.or(style.color).unwrap_or(defaults.text_color);
            let baseline = translation + Vector::new(0.0, size.0 + (line_height.0 - size.0) / 2.0);
            let regions = state.paragraph.span_bounds(index);
            if span.underline || is_hovered_link {
                for region in &regions {
                    let rect = Rectangle::new(
                        region.position() + baseline - Vector::new(0.0, size.0 * 0.08),
                        Size::new(region.width, 1.0),
                    );
                    if let Some(clipped) = rect.intersection(viewport) {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: clipped,
                                ..Default::default()
                            },
                            color,
                        );
                    }
                }
            }
            if span.strikethrough {
                for region in &regions {
                    let rect = Rectangle::new(
                        region.position() + baseline - Vector::new(0.0, size.0 / 2.0),
                        Size::new(region.width, 1.0),
                    );
                    if let Some(clipped) = rect.intersection(viewport) {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: clipped,
                                ..Default::default()
                            },
                            color,
                        );
                    }
                }
            }
        }

        // 4. Paragraph glyphs.
        widget_text::draw(
            renderer,
            defaults,
            bounds,
            &state.paragraph,
            style,
            viewport,
        );
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let Some(on_link_click) = &self.on_link_click else {
            return;
        };
        let state = tree.state.downcast_mut::<TextState>();
        let prev_hover = state.hovered_link;
        state.hovered_link = cursor.position_in(layout.bounds()).and_then(|pos| {
            state
                .paragraph
                .hit_span(pos)
                .filter(|&i| self.spans.get(i).is_some_and(|span| span.link.is_some()))
        });
        if prev_hover != state.hovered_link {
            shell.request_redraw();
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if !shell.is_event_captured() =>
            {
                if let (Some(span), Some(pos)) = (state.hovered_link, cursor.position()) {
                    // Leave uncaptured so dragging across a link selects text instead of opening.
                    state.pressed_link = Some((span, pos));
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let (Some((_, origin)), Some(pos)) =
                    (state.pressed_link, cursor.land().position())
                    && pos.distance(origin) >= DRAG_THRESHOLD
                {
                    state.pressed_link = None;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some((span, origin)) = state.pressed_link.take()
                    && state.hovered_link == Some(span)
                    && cursor
                        .position()
                        .is_some_and(|pos| pos.distance(origin) < DRAG_THRESHOLD)
                    && let Some(link) = self.spans.get(span).and_then(|s| s.link.clone())
                {
                    shell.publish(on_link_click(link));
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<TextState>();
        if self.on_link_click.is_some() && state.hovered_link.is_some() {
            mouse::Interaction::Pointer
        } else if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }
}

impl<'a, Message: 'a> From<SelectableText<'a, Message>> for Element<'a, Message> {
    fn from(text: SelectableText<'a, Message>) -> Self {
        Element::new(text)
    }
}

fn apply_target(target: ApplyTarget, len: usize, join: JoinKind) -> Option<(usize, usize)> {
    match target {
        ApplyTarget::Clear => None,
        ApplyTarget::EmptyInterior => {
            if len > 0 {
                Some((0, len))
            } else if matches!(join, JoinKind::Line(_)) {
                Some((0, 0))
            } else {
                None
            }
        }
        ApplyTarget::Range(start, end) => {
            let s = start.min(len);
            let e = end.min(len);
            (s < e).then_some((s, e))
        }
        ApplyTarget::From(start) => {
            let s = start.min(len);
            (s < len).then_some((s, len))
        }
        ApplyTarget::To(end) => {
            let e = end.min(len);
            (e > 0).then_some((0, e))
        }
    }
}

pub(super) fn buffer_plain_text(buffer: &cosmic_text::Buffer) -> String {
    let mut out = String::with_capacity(flat_len(buffer));
    for (idx, line) in buffer.lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(line.text());
    }
    out
}

pub(super) fn flat_len(buffer: &cosmic_text::Buffer) -> usize {
    let bytes: usize = buffer.lines.iter().map(|line| line.text().len()).sum();
    bytes + buffer.lines.len().saturating_sub(1)
}

fn line_start_offset(buffer: &cosmic_text::Buffer, target_line: usize) -> usize {
    buffer
        .lines
        .iter()
        .take(target_line)
        .map(|line| line.text().len() + 1)
        .sum()
}

fn clamp_char_boundary(s: &str, mut byte: usize, forward: bool) -> usize {
    byte = byte.min(s.len());
    if forward {
        while byte < s.len() && !s.is_char_boundary(byte) {
            byte += 1;
        }
    } else {
        while byte > 0 && !s.is_char_boundary(byte) {
            byte -= 1;
        }
    }
    byte
}

pub(super) fn slice_plain(plain: &str, start: usize, end: usize) -> String {
    if start >= end || plain.is_empty() {
        return String::new();
    }
    let s = clamp_char_boundary(plain, start, false);
    let e = clamp_char_boundary(plain, end, true);
    if s >= e {
        String::new()
    } else {
        plain[s..e].to_owned()
    }
}

pub(super) fn word_range_at(plain: &str, offset: usize) -> (usize, usize) {
    if plain.is_empty() {
        return (0, 0);
    }
    let clamped = clamp_char_boundary(plain, offset, false);
    let mut last = (0, 0);
    for (start, segment) in plain.split_word_bound_indices() {
        let end = start + segment.len();
        last = (start, end);
        if clamped >= start && clamped < end {
            return (start, end);
        }
    }
    last
}

pub(super) fn hit_offset(buffer: &cosmic_text::Buffer, local: Point) -> usize {
    if let Some(cursor) = buffer.hit(local.x, local.y) {
        let line_start = line_start_offset(buffer, cursor.line);
        let line_text = buffer.lines.get(cursor.line).map_or("", |l| l.text());
        let byte = clamp_char_boundary(line_text, cursor.index, false);
        return line_start + byte;
    }

    let mut first_top: Option<f32> = None;
    let mut best_run: Option<(usize, usize, usize, f32)> = None;
    for run in buffer.layout_runs() {
        if first_top.is_none() {
            first_top = Some(run.line_top);
        }
        let top = run.line_top;
        let bottom = run.line_top + run.line_height;
        let dist = if local.y < top {
            top - local.y
        } else if local.y > bottom {
            local.y - bottom
        } else {
            0.0
        };
        let run_start = run.glyphs.iter().map(|g| g.start).min().unwrap_or(0);
        let run_end = run.glyphs.iter().map(|g| g.end).max().unwrap_or(run_start);
        if best_run.is_none_or(|best| dist < best.3) {
            best_run = Some((run.line_i, run_start, run_end, dist));
        }
    }

    if first_top.is_some_and(|top| local.y < top) {
        return 0;
    }
    if let Some((line_i, run_start, run_end, dist)) = best_run {
        if dist == 0.0 {
            let line_start = line_start_offset(buffer, line_i);
            return line_start + if local.x <= 0.0 { run_start } else { run_end };
        }
        return flat_len(buffer);
    }
    if local.y <= 0.0 { 0 } else { flat_len(buffer) }
}

pub(super) fn selection_rects(
    buffer: &cosmic_text::Buffer,
    start: usize,
    end: usize,
) -> Vec<Rectangle> {
    if start >= end {
        return Vec::new();
    }
    let mut rects = Vec::new();
    for run in buffer.layout_runs() {
        let line_start = line_start_offset(buffer, run.line_i);
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        for glyph in run.glyphs {
            let g_start = line_start + glyph.start;
            let g_end = line_start + glyph.end;
            if g_start < end && g_end > start {
                min_x = min_x.min(glyph.x);
                max_x = max_x.max(glyph.x + glyph.w);
            }
        }
        if min_x.is_finite() && max_x.is_finite() {
            rects.push(Rectangle::new(
                Point::new(min_x, run.line_top),
                Size::new((max_x - min_x).max(1.0), run.line_height),
            ));
        } else if run.glyphs.is_empty() && start <= line_start && end > line_start {
            rects.push(Rectangle::new(
                Point::new(0.0, run.line_top),
                Size::new((run.line_height * 0.35).max(4.0), run.line_height),
            ));
        }
    }
    rects
}
