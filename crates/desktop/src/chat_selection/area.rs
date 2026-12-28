//! Transcript-wide mouse drag selection and clipboard copy coordinator.
use super::text::clear_tree_selection;
use super::{ApplyTarget, BlockReply, BlockReq, DRAG_THRESHOLD, DocPos, JoinKind};
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector,
    advanced::{
        Clipboard, Shell, Widget, clipboard,
        layout::{self, Layout},
        mouse, overlay, renderer,
        widget::{Id, Operation, Tree, operation::Scrollable, tree},
    },
    keyboard, window,
};
use std::any::Any;

pub(crate) fn area<'a, Message: 'a>(
    content: Element<'a, Message>,
    scope: u64,
    copy_enabled: bool,
) -> Element<'a, Message> {
    Element::new(SelectionArea {
        content,
        scope,
        copy_enabled,
    })
}

struct SelectionArea<'a, Message> {
    content: Element<'a, Message>,
    scope: u64,
    copy_enabled: bool,
}

#[derive(Debug, Clone, Copy)]
enum DragMode {
    Char,
    Word { anchor: (DocPos, DocPos) },
    Block { anchor_block: usize },
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    origin: Point,
    anchor: DocPos,
    mode: DragMode,
    moved: bool,
}

#[derive(Default)]
struct AreaState {
    scope: u64,
    initialized: bool,
    drag: Option<DragState>,
    anchor: Option<DocPos>,
    focus: Option<DocPos>,
    last_click: Option<mouse::Click>,
    modifiers: keyboard::Modifiers,
}

impl AreaState {
    fn sync_scope(&mut self, scope: u64, child_tree: &mut Tree) -> bool {
        if !self.initialized {
            self.scope = scope;
            self.initialized = true;
            return false;
        }
        if self.scope != scope {
            self.scope = scope;
            self.drag = None;
            self.anchor = None;
            self.focus = None;
            self.last_click = None;
            return clear_tree_selection(child_tree);
        }
        false
    }
}

#[derive(Clone, Copy)]
struct SurveyBlock {
    index: usize,
    visual_bounds: Rectangle,
    visible_rect: Rectangle,
}

struct SurveyOp {
    pending_scroll: Option<(Rectangle, Vector)>,
    scroll_stack: Vec<(Option<Rectangle>, Vector)>,
    next_index: usize,
    blocks: Vec<SurveyBlock>,
}

impl SurveyOp {
    fn new(viewport: Rectangle) -> Self {
        Self {
            pending_scroll: None,
            scroll_stack: vec![(Some(viewport), Vector::ZERO)],
            next_index: 0,
            blocks: Vec::new(),
        }
    }
}

impl Operation for SurveyOp {
    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        self.pending_scroll = Some((bounds, translation));
    }

    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if let Some((bounds, translation)) = self.pending_scroll.take() {
            let (cur_clip, cur_trans) = self
                .scroll_stack
                .last()
                .copied()
                .unwrap_or((None, Vector::ZERO));
            let visible_bounds = bounds - cur_trans;
            let next_clip = match cur_clip {
                Some(clip) => clip
                    .intersection(&visible_bounds)
                    .or(Some(Rectangle::new(Point::ORIGIN, Size::ZERO))),
                None => Some(visible_bounds),
            };
            self.scroll_stack.push((next_clip, cur_trans + translation));
            operate(self);
            self.scroll_stack.pop();
        } else {
            operate(self);
        }
    }

    fn custom(&mut self, _id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        if state.downcast_ref::<BlockReq>().is_some() {
            let index = self.next_index;
            self.next_index += 1;
            let (cur_clip, cur_trans) = self
                .scroll_stack
                .last()
                .copied()
                .unwrap_or((None, Vector::ZERO));
            let visual_bounds = bounds - cur_trans;
            let visible_rect = match cur_clip {
                Some(clip) => visual_bounds.intersection(&clip),
                None => Some(visual_bounds),
            };
            if let Some(visible_rect) = visible_rect
                && visible_rect.width > 0.0
                && visible_rect.height > 0.0
            {
                self.blocks.push(SurveyBlock {
                    index,
                    visual_bounds,
                    visible_rect,
                });
            }
        }
    }
}

struct HitOp {
    target_index: usize,
    local: Point,
    next_index: usize,
    result: Option<(usize, (usize, usize), usize)>,
}

impl Operation for HitOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(req) = state.downcast_mut::<BlockReq>() {
            let index = self.next_index;
            self.next_index += 1;
            if index == self.target_index {
                *req = BlockReq::HitTest { local: self.local };
            }
        } else if let Some(BlockReply::Hit { offset, word, len }) =
            state.downcast_ref::<BlockReply>()
        {
            self.result = Some((*offset, *word, *len));
        }
    }
}

struct LenOp {
    target_index: usize,
    next_index: usize,
    len: usize,
}

impl Operation for LenOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(req) = state.downcast_mut::<BlockReq>() {
            let index = self.next_index;
            self.next_index += 1;
            if index == self.target_index {
                *req = BlockReq::Len;
            }
        } else if let Some(BlockReply::Len(len)) = state.downcast_ref::<BlockReply>() {
            self.len = *len;
        }
    }
}

struct ApplyOp {
    lo: DocPos,
    hi: DocPos,
    next_index: usize,
    changed: bool,
}

impl Operation for ApplyOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(req) = state.downcast_mut::<BlockReq>() {
            let index = self.next_index;
            self.next_index += 1;
            let target = if self.lo == self.hi {
                ApplyTarget::Clear
            } else if self.lo.block == self.hi.block {
                if index == self.lo.block {
                    ApplyTarget::Range(self.lo.offset, self.hi.offset)
                } else {
                    ApplyTarget::Clear
                }
            } else if index < self.lo.block || index > self.hi.block {
                ApplyTarget::Clear
            } else if index == self.lo.block {
                ApplyTarget::From(self.lo.offset)
            } else if index == self.hi.block {
                ApplyTarget::To(self.hi.offset)
            } else {
                ApplyTarget::EmptyInterior
            };
            *req = BlockReq::Apply(target);
        } else if matches!(
            state.downcast_ref::<BlockReply>(),
            Some(BlockReply::Changed)
        ) {
            self.changed = true;
        }
    }
}

struct ClearOp {
    cleared: bool,
}

impl Operation for ClearOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(req) = state.downcast_mut::<BlockReq>() {
            *req = BlockReq::Clear;
        } else if matches!(
            state.downcast_ref::<BlockReply>(),
            Some(BlockReply::Cleared)
        ) {
            self.cleared = true;
        }
    }
}

struct ExtractOp {
    parts: Vec<(JoinKind, String)>,
}

impl ExtractOp {
    fn finish(self) -> String {
        join_parts(&self.parts)
    }
}

pub(super) fn join_parts(parts: &[(JoinKind, String)]) -> String {
    let mut out = String::new();
    let mut prev_join: Option<JoinKind> = None;
    for (join, text) in parts {
        if let Some(prev) = prev_join {
            match (prev, *join) {
                (JoinKind::Line(a), JoinKind::Line(b)) if a == b => out.push('\n'),
                _ => out.push_str("\n\n"),
            }
        }
        out.push_str(text);
        prev_join = Some(*join);
    }
    out
}

impl Operation for ExtractOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(req) = state.downcast_mut::<BlockReq>() {
            *req = BlockReq::Extract;
        } else if let Some(BlockReply::Text { join, text }) = state.downcast_ref::<BlockReply>() {
            self.parts.push((*join, text.clone()));
        }
    }
}

struct HitResult {
    pos: DocPos,
    word: (usize, usize),
    len: usize,
    direct: bool,
}

fn horizontal_distance(rect: Rectangle, x: f32) -> f32 {
    if x < rect.x {
        rect.x - x
    } else if x > rect.x + rect.width {
        x - (rect.x + rect.width)
    } else {
        0.0
    }
}

fn hit_block<Message>(
    content: &mut Element<'_, Message>,
    child_tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    pos: Point,
    viewport: Rectangle,
) -> Option<HitResult> {
    let mut survey = SurveyOp::new(viewport);
    content
        .as_widget_mut()
        .operate(child_tree, layout, renderer, &mut survey);
    if survey.blocks.is_empty() {
        return None;
    }

    // 1. Direct hit inside a visible selectable block.
    if let Some(block) = survey
        .blocks
        .iter()
        .filter(|b| b.visible_rect.contains(pos))
        .min_by(|a, b| {
            let area_a = a.visible_rect.width * a.visible_rect.height;
            let area_b = b.visible_rect.width * b.visible_rect.height;
            area_a.total_cmp(&area_b)
        })
    {
        let local = Point::new(pos.x - block.visual_bounds.x, pos.y - block.visual_bounds.y);
        let (offset, word, len) =
            query_hit(content, child_tree, layout, renderer, block.index, local);
        return Some(HitResult {
            pos: DocPos {
                block: block.index,
                offset,
            },
            word,
            len,
            direct: true,
        });
    }

    // 2. Point in the horizontal margin of one or more blocks on the same vertical band.
    if let Some(block) = survey
        .blocks
        .iter()
        .filter(|b| pos.y >= b.visible_rect.y && pos.y <= b.visible_rect.y + b.visible_rect.height)
        .min_by(|a, b| {
            horizontal_distance(a.visible_rect, pos.x)
                .total_cmp(&horizontal_distance(b.visible_rect, pos.x))
        })
    {
        let clamped_x = pos.x.clamp(
            block.visible_rect.x,
            block.visible_rect.x + block.visible_rect.width,
        );
        let local = Point::new(
            clamped_x - block.visual_bounds.x,
            pos.y - block.visual_bounds.y,
        );
        let (offset, word, len) =
            query_hit(content, child_tree, layout, renderer, block.index, local);
        return Some(HitResult {
            pos: DocPos {
                block: block.index,
                offset,
            },
            word,
            len,
            direct: false,
        });
    }

    // 3. Above all visible blocks.
    let first = survey.blocks.first()?;
    if pos.y < first.visible_rect.y {
        let len = query_len(content, child_tree, layout, renderer, first.index);
        return Some(HitResult {
            pos: DocPos {
                block: first.index,
                offset: 0,
            },
            word: (0, 0),
            len,
            direct: false,
        });
    }

    // 4. Below all visible blocks.
    let last = survey.blocks.last()?;
    if pos.y > last.visible_rect.y + last.visible_rect.height {
        let len = query_len(content, child_tree, layout, renderer, last.index);
        return Some(HitResult {
            pos: DocPos {
                block: last.index,
                offset: len,
            },
            word: (len, len),
            len,
            direct: false,
        });
    }

    // 5. In a vertical gap between blocks: pick the first block starting below pos.y.
    if let Some(below) = survey.blocks.iter().find(|b| b.visible_rect.y >= pos.y) {
        let len = query_len(content, child_tree, layout, renderer, below.index);
        return Some(HitResult {
            pos: DocPos {
                block: below.index,
                offset: 0,
            },
            word: (0, 0),
            len,
            direct: false,
        });
    }

    let len = query_len(content, child_tree, layout, renderer, last.index);
    Some(HitResult {
        pos: DocPos {
            block: last.index,
            offset: len,
        },
        word: (len, len),
        len,
        direct: false,
    })
}

fn query_hit<Message>(
    content: &mut Element<'_, Message>,
    child_tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    target_index: usize,
    local: Point,
) -> (usize, (usize, usize), usize) {
    let mut op = HitOp {
        target_index,
        local,
        next_index: 0,
        result: None,
    };
    content
        .as_widget_mut()
        .operate(child_tree, layout, renderer, &mut op);
    op.result.unwrap_or((0, (0, 0), 0))
}

fn query_len<Message>(
    content: &mut Element<'_, Message>,
    child_tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    target_index: usize,
) -> usize {
    let mut op = LenOp {
        target_index,
        next_index: 0,
        len: 0,
    };
    content
        .as_widget_mut()
        .operate(child_tree, layout, renderer, &mut op);
    op.len
}

fn apply_range<Message>(
    content: &mut Element<'_, Message>,
    child_tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    a: DocPos,
    b: DocPos,
) -> bool {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let mut op = ApplyOp {
        lo,
        hi,
        next_index: 0,
        changed: false,
    };
    content
        .as_widget_mut()
        .operate(child_tree, layout, renderer, &mut op);
    op.changed
}

fn clear_selection<Message>(
    content: &mut Element<'_, Message>,
    child_tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
) -> bool {
    let mut op = ClearOp { cleared: false };
    content
        .as_widget_mut()
        .operate(child_tree, layout, renderer, &mut op);
    op.cleared
}

fn extract_selection<Message>(
    content: &mut Element<'_, Message>,
    child_tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
) -> String {
    let mut op = ExtractOp { parts: Vec::new() };
    content
        .as_widget_mut()
        .operate(child_tree, layout, renderer, &mut op);
    op.finish()
}

fn is_copy_shortcut(key: &keyboard::Key, modifiers: keyboard::Modifiers) -> bool {
    (modifiers.command()
        && !modifiers.alt()
        && !modifiers.shift()
        && matches!(key.as_ref(), keyboard::Key::Character("c" | "C")))
        || (modifiers == keyboard::Modifiers::CTRL
            && matches!(key, keyboard::Key::Named(keyboard::key::Named::Insert)))
}

impl<Message> Widget<Message, Theme, Renderer> for SelectionArea<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<AreaState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(AreaState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<AreaState>();
        let _ = state.sync_scope(self.scope, &mut tree.children[0]);
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<AreaState>();
        if state.drag.is_some_and(|drag| drag.moved) {
            mouse::Interaction::Text
        } else {
            self.content.as_widget().mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            )
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<AreaState>();
        if state.sync_scope(self.scope, &mut tree.children[0]) {
            shell.request_redraw();
        }

        // Let inner buttons, links, menus, and nested scrollbars handle events first.
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );

        let state = tree.state.downcast_mut::<AreaState>();
        let child_tree = &mut tree.children[0];
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers))
            | Event::Keyboard(keyboard::Event::KeyReleased { modifiers, .. }) => {
                state.modifiers = *modifiers;
            }
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                self.handle_key_pressed(
                    state, child_tree, layout, renderer, clipboard, shell, key, *modifiers,
                );
            }
            Event::Window(window::Event::Unfocused) => {
                state.drag = None;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                self.handle_left_press(
                    state, child_tree, layout, cursor, renderer, shell, viewport,
                );
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                self.handle_cursor_moved(
                    state, child_tree, layout, cursor, renderer, shell, viewport,
                );
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(drag) = state.drag.take()
                    && drag.moved
                {
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }
}

impl<Message> SelectionArea<'_, Message> {
    fn clear_all(
        &mut self,
        state: &mut AreaState,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        state.drag = None;
        state.anchor = None;
        state.focus = None;
        let cleared = clear_selection(&mut self.content, child_tree, layout, renderer);
        if cleared {
            shell.request_redraw();
        }
        cleared
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_key_pressed(
        &mut self,
        state: &mut AreaState,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        key: &keyboard::Key,
        modifiers: keyboard::Modifiers,
    ) {
        state.modifiers = modifiers;
        if !self.copy_enabled || shell.is_event_captured() {
            return;
        }
        if is_copy_shortcut(key, modifiers) {
            let selected = extract_selection(&mut self.content, child_tree, layout, renderer);
            if !selected.is_empty() {
                clipboard.write(clipboard::Kind::Standard, selected);
                shell.capture_event();
            }
        } else if modifiers.is_empty()
            && matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape))
            && self.clear_all(state, child_tree, layout, renderer, shell)
        {
            shell.capture_event();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_left_press(
        &mut self,
        state: &mut AreaState,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if !self.copy_enabled {
            state.drag = None;
            return;
        }
        let Some(pos) = cursor.position() else {
            self.clear_all(state, child_tree, layout, renderer, shell);
            return;
        };
        if !viewport.contains(pos) {
            self.clear_all(state, child_tree, layout, renderer, shell);
            return;
        }
        if shell.is_event_captured() {
            state.drag = None;
            return;
        }

        let click = mouse::Click::new(pos, mouse::Button::Left, state.last_click);
        state.last_click = Some(click);

        let Some(hit) = hit_block(
            &mut self.content,
            child_tree,
            layout,
            renderer,
            pos,
            *viewport,
        ) else {
            self.clear_all(state, child_tree, layout, renderer, shell);
            return;
        };

        if state.modifiers.shift()
            && let Some(anchor) = state.anchor
        {
            self.start_range(
                state,
                child_tree,
                layout,
                renderer,
                shell,
                anchor,
                hit.pos,
                DragState {
                    origin: pos,
                    anchor,
                    mode: DragMode::Char,
                    moved: true,
                },
            );
            return;
        }

        self.apply_click(
            state,
            child_tree,
            layout,
            renderer,
            shell,
            pos,
            click.kind(),
            hit,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_click(
        &mut self,
        state: &mut AreaState,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        pos: Point,
        kind: mouse::click::Kind,
        hit: HitResult,
    ) {
        match kind {
            mouse::click::Kind::Double if hit.direct && hit.word.0 < hit.word.1 => {
                let start = DocPos {
                    block: hit.pos.block,
                    offset: hit.word.0,
                };
                let end = DocPos {
                    block: hit.pos.block,
                    offset: hit.word.1,
                };
                self.start_range(
                    state,
                    child_tree,
                    layout,
                    renderer,
                    shell,
                    start,
                    end,
                    DragState {
                        origin: pos,
                        anchor: start,
                        mode: DragMode::Word {
                            anchor: (start, end),
                        },
                        moved: true,
                    },
                );
            }
            mouse::click::Kind::Triple if hit.direct && hit.len > 0 => {
                let start = DocPos {
                    block: hit.pos.block,
                    offset: 0,
                };
                let end = DocPos {
                    block: hit.pos.block,
                    offset: hit.len,
                };
                self.start_range(
                    state,
                    child_tree,
                    layout,
                    renderer,
                    shell,
                    start,
                    end,
                    DragState {
                        origin: pos,
                        anchor: start,
                        mode: DragMode::Block {
                            anchor_block: hit.pos.block,
                        },
                        moved: true,
                    },
                );
            }
            _ => {
                let cleared = clear_selection(&mut self.content, child_tree, layout, renderer);
                state.anchor = Some(hit.pos);
                state.focus = Some(hit.pos);
                state.drag = Some(DragState {
                    origin: pos,
                    anchor: hit.pos,
                    mode: DragMode::Char,
                    moved: false,
                });
                if cleared {
                    shell.request_redraw();
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_range(
        &mut self,
        state: &mut AreaState,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        anchor: DocPos,
        focus: DocPos,
        drag: DragState,
    ) {
        state.anchor = Some(anchor);
        state.focus = Some(focus);
        state.drag = Some(drag);
        if apply_range(
            &mut self.content,
            child_tree,
            layout,
            renderer,
            anchor,
            focus,
        ) {
            shell.request_redraw();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_cursor_moved(
        &mut self,
        state: &mut AreaState,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if !self.copy_enabled {
            state.drag = None;
            return;
        }
        let Some(mut drag) = state.drag else {
            return;
        };
        let Some(pos) = cursor.land().position() else {
            return;
        };
        if !drag.moved && pos.distance(drag.origin) < DRAG_THRESHOLD {
            return;
        }
        drag.moved = true;
        state.drag = Some(drag);
        shell.capture_event();

        let Some(hit) = hit_block(
            &mut self.content,
            child_tree,
            layout,
            renderer,
            pos,
            *viewport,
        ) else {
            return;
        };

        let (lo, hi, focus) = self.drag_range(child_tree, layout, renderer, drag, hit);
        state.focus = Some(focus);
        if apply_range(&mut self.content, child_tree, layout, renderer, lo, hi) {
            shell.request_redraw();
        }
    }

    fn drag_range(
        &mut self,
        child_tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        drag: DragState,
        hit: HitResult,
    ) -> (DocPos, DocPos, DocPos) {
        match drag.mode {
            DragMode::Char => (drag.anchor, hit.pos, hit.pos),
            DragMode::Word {
                anchor: (w_lo, w_hi),
            } => {
                let h_lo = DocPos {
                    block: hit.pos.block,
                    offset: hit.word.0,
                };
                let h_hi = DocPos {
                    block: hit.pos.block,
                    offset: hit.word.1,
                };
                let focus = if hit.pos < w_lo { h_lo } else { h_hi };
                (w_lo.min(h_lo), w_hi.max(h_hi), focus)
            }
            DragMode::Block { anchor_block } => {
                let lo_block = anchor_block.min(hit.pos.block);
                let hi_block = anchor_block.max(hit.pos.block);
                let hi_len = if hi_block == hit.pos.block {
                    hit.len
                } else {
                    query_len(&mut self.content, child_tree, layout, renderer, hi_block)
                };
                let lo = DocPos {
                    block: lo_block,
                    offset: 0,
                };
                let hi = DocPos {
                    block: hi_block,
                    offset: hi_len,
                };
                let focus = if hit.pos.block < anchor_block { lo } else { hi };
                (lo, hi, focus)
            }
        }
    }
}
