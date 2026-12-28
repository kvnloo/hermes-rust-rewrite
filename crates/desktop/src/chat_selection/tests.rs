//! Headless UI and unit tests for chat transcript text selection.
use super::JoinKind;
use super::area::join_parts;
use super::text::{buffer_plain_text, hit_offset, selection_rects, slice_plain, word_range_at};
use crate::{
    COMPOSER_ID, Mercury, Message, Screen, commands, interaction_tests::isolated_ui_test,
    onboarding,
};
use iced::{
    Event, Point, Rectangle, Size, Theme,
    advanced::{
        Clipboard,
        clipboard::Kind,
        graphics::text::{Paragraph as GraphicsParagraph, cosmic_text},
        renderer::Headless,
        text::{self as core_text, Paragraph as _},
        widget::{Id, Operation, operation::focusable},
    },
    alignment,
    futures::executor::block_on,
    keyboard, mouse,
    widget::{text as widget_text, text_editor},
};
use iced_runtime::{UserInterface, user_interface::Cache};
use std::any::Any;
use std::collections::BTreeMap;

#[derive(Default)]
struct MemoryClipboard {
    standard: Option<String>,
    writes: usize,
}

impl Clipboard for MemoryClipboard {
    fn read(&self, kind: Kind) -> Option<String> {
        match kind {
            Kind::Standard => self.standard.clone(),
            Kind::Primary => None,
        }
    }

    fn write(&mut self, kind: Kind, contents: String) {
        if kind == Kind::Standard {
            self.standard = Some(contents);
            self.writes += 1;
        }
    }
}

struct FindTextBounds {
    needle: String,
    found: Option<Rectangle>,
}

impl Operation for FindTextBounds {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, content: &str) {
        if self.found.is_none() && content.contains(&self.needle) {
            self.found = Some(bounds);
        }
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, _state: &mut dyn Any) {}
}

struct BlockSurvey {
    pending_scroll: Option<(Rectangle, iced::Vector)>,
    stack: Vec<(Option<Rectangle>, iced::Vector)>,
    rects: Vec<Rectangle>,
}

impl BlockSurvey {
    fn new() -> Self {
        Self {
            pending_scroll: None,
            stack: vec![(None, iced::Vector::ZERO)],
            rects: Vec::new(),
        }
    }
}

impl Operation for BlockSurvey {
    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: iced::Vector,
        _state: &mut dyn iced::advanced::widget::operation::Scrollable,
    ) {
        self.pending_scroll = Some((bounds, translation));
    }

    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if let Some((bounds, translation)) = self.pending_scroll.take() {
            let (clip, trans) = self
                .stack
                .last()
                .copied()
                .unwrap_or((None, iced::Vector::ZERO));
            let vis = bounds - trans;
            let next_clip = match clip {
                Some(c) => c
                    .intersection(&vis)
                    .or(Some(Rectangle::new(Point::ORIGIN, Size::ZERO))),
                None => Some(vis),
            };
            self.stack.push((next_clip, trans + translation));
            operate(self);
            self.stack.pop();
        } else {
            operate(self);
        }
    }

    fn custom(&mut self, _id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        if state.downcast_ref::<super::BlockReq>().is_some() {
            let (clip, trans) = self
                .stack
                .last()
                .copied()
                .unwrap_or((None, iced::Vector::ZERO));
            let visual = bounds - trans;
            let visible = match clip {
                Some(c) => visual.intersection(&c),
                None => Some(visual),
            };
            if let Some(rect) = visible
                && rect.width > 0.0
                && rect.height > 0.0
            {
                self.rects.push(rect);
            }
        }
    }
}

fn chat_app() -> Mercury {
    crate::accessibility::close();
    let (mut app, _) = Mercury::new();
    let _ = app.update(Message::Onboarding(onboarding::Action::Close));
    app.screen = Screen::Chat;
    app.current = Some(
        app.library
            .as_ref()
            .unwrap()
            .create_session(None, Some("Selection fixture"))
            .unwrap(),
    );
    app.composer = text_editor::Content::with_text("composer draft");
    app
}

fn push_turn(app: &mut Mercury, prompt: &str, reply: &str) {
    app.history.turns.push(mercury_engine::Turn {
        message_times: vec![],
        attachments: vec![],
        prompt: prompt.into(),
        context: String::new(),
        model: "stub".into(),
        entries: vec![mercury_engine::Entry::Assistant {
            continuation: None,
            text: reply.into(),
            calls: vec![],
        }],
        status: mercury_engine::Status::Complete,
    });
    app.rebuild_markdown();
}

fn renderer() -> iced::Renderer {
    block_on(iced::Renderer::new(
        crate::appearance::UI_FONT,
        14.into(),
        Some("tiny-skia"),
    ))
    .unwrap()
}

fn copy_key_event() -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character("c".into()),
        modified_key: keyboard::Key::Character("c".into()),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyC),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::COMMAND,
        text: None,
        repeat: false,
    })
}

fn ctrl_insert_event() -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(keyboard::key::Named::Insert),
        modified_key: keyboard::Key::Named(keyboard::key::Named::Insert),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Insert),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::CTRL,
        text: None,
        repeat: false,
    })
}

fn escape_event() -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(keyboard::key::Named::Escape),
        modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    })
}

fn drag(
    ui: &mut UserInterface<'_, Message, Theme, iced::Renderer>,
    renderer: &mut iced::Renderer,
    clipboard: &mut MemoryClipboard,
    from: Point,
    to: Point,
    messages: &mut Vec<Message>,
) {
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))],
        mouse::Cursor::Available(from),
        renderer,
        clipboard,
        messages,
    );
    let mid = Point::new((from.x + to.x) * 0.5, (from.y + to.y) * 0.5);
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::CursorMoved { position: mid })],
        mouse::Cursor::Available(mid),
        renderer,
        clipboard,
        messages,
    );
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::CursorMoved { position: to })],
        mouse::Cursor::Available(to),
        renderer,
        clipboard,
        messages,
    );
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        ))],
        mouse::Cursor::Available(to),
        renderer,
        clipboard,
        messages,
    );
}

fn find_block_rects(
    ui: &mut UserInterface<'_, Message, Theme, iced::Renderer>,
    renderer: &iced::Renderer,
) -> Vec<Rectangle> {
    let mut survey = BlockSurvey::new();
    ui.operate(renderer, &mut survey);
    survey.rects
}

#[test]
fn unit_word_slice_and_join_semantics() {
    assert_eq!(word_range_at("alpha beta_gamma delta", 0), (0, 5));
    assert_eq!(word_range_at("alpha beta_gamma delta", 8), (6, 16));
    assert_eq!(word_range_at("你好 世界", 1), (0, 3));
    assert_eq!(slice_plain("你好 world", 1, 7), "你好 ");
    assert_eq!(slice_plain("abc", 3, 2), "");

    let joined = join_parts(&[
        (JoinKind::Block, "Intro paragraph".into()),
        (JoinKind::Line(7), "fn main() {".into()),
        (JoinKind::Line(7), String::new()),
        (JoinKind::Line(7), "    println!(\"ok\");".into()),
        (JoinKind::Block, "Outro".into()),
    ]);
    assert_eq!(
        joined,
        "Intro paragraph\n\nfn main() {\n\n    println!(\"ok\");\n\nOutro"
    );
}

#[test]
fn unit_paragraph_hit_and_selection_rects_handle_multiline_and_utf8() {
    let text = "Hello 世界\n\nThird line";
    let spans = [widget_text::Span::<()>::new(text)];
    let paragraph = GraphicsParagraph::with_spans(core_text::Text {
        content: spans.as_slice(),
        bounds: Size::new(400.0, 200.0),
        size: 14.0.into(),
        line_height: core_text::LineHeight::default(),
        font: crate::appearance::UI_FONT,
        align_x: core_text::Alignment::Default,
        align_y: alignment::Vertical::Top,
        shaping: core_text::Shaping::Advanced,
        wrapping: core_text::Wrapping::Word,
    });
    let buffer: &cosmic_text::Buffer = paragraph.buffer();
    assert_eq!(buffer_plain_text(buffer), text);
    assert_eq!(hit_offset(buffer, Point::new(0.0, -20.0)), 0);
    assert_eq!(hit_offset(buffer, Point::new(0.0, 500.0)), text.len());

    let rects = selection_rects(buffer, 0, text.len());
    assert!(
        rects.len() >= 3,
        "expected rects for top line, blank middle line, and third line; got {rects:?}"
    );
}

#[test]
fn dragging_selects_and_copies_user_and_assistant_text_with_visible_highlight() {
    isolated_ui_test(|| {
        let mut app = chat_app();
        push_turn(
            &mut app,
            "Question about Rust memory",
            "First **strong** answer with `inline_code`.\n\n```rust\nlet x = 1;\n\nlet y = 2;\n```\n\nClosing sentence.",
        );
        let win = app.webview.window.unwrap();
        let viewport = Size::new(1100.0, 820.0);
        let mut render = renderer();
        let mut clipboard = MemoryClipboard::default();
        let mut messages = Vec::new();

        let mut ui =
            UserInterface::build(app.view_window(win), viewport, Cache::new(), &mut render);
        let rects = find_block_rects(&mut ui, &render);
        assert!(
            rects.len() >= 5,
            "expected user bubble + paragraph + 2 non-empty code lines + closing paragraph, got {}",
            rects.len()
        );

        // Baseline screenshot with no selection.
        let before = iced::Renderer::new(crate::appearance::UI_FONT, 14.into(), Some("tiny-skia"));
        let mut before_render = block_on(before).unwrap();
        let mut before_ui = UserInterface::build(
            app.view_window(win),
            viewport,
            Cache::new(),
            &mut before_render,
        );
        before_ui.draw(
            &mut before_render,
            &Theme::Dark,
            &iced::advanced::renderer::Style::default(),
            mouse::Cursor::Unavailable,
        );
        let pixels_before = before_render.screenshot(
            Size::new(viewport.width as u32, viewport.height as u32),
            1.0,
            iced::Color::BLACK,
        );

        // 1. Drag across user bubble substring.
        let user_rect = rects[0];
        drag(
            &mut ui,
            &mut render,
            &mut clipboard,
            Point::new(user_rect.x + 2.0, user_rect.y + user_rect.height * 0.5),
            Point::new(
                user_rect.x + user_rect.width - 2.0,
                user_rect.y + user_rect.height * 0.5,
            ),
            &mut messages,
        );

        // Verify visible selection highlight changed rendered pixels.
        ui.draw(
            &mut render,
            &Theme::Dark,
            &iced::advanced::renderer::Style::default(),
            mouse::Cursor::Unavailable,
        );
        let pixels_after = render.screenshot(
            Size::new(viewport.width as u32, viewport.height as u32),
            1.0,
            iced::Color::BLACK,
        );
        assert_ne!(
            pixels_before, pixels_after,
            "selecting chat text must draw visible highlight quads"
        );

        // Copy via Cmd/Ctrl+C.
        let (_, statuses) = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(statuses[0], iced::event::Status::Captured);
        assert_eq!(
            clipboard.standard.as_deref(),
            Some("Question about Rust memory")
        );

        // 2. Drag across assistant paragraph + multi-line code block (including blank line) + closing paragraph.
        let p_rect = rects[1];
        let closing_rect = *rects.last().unwrap();
        drag(
            &mut ui,
            &mut render,
            &mut clipboard,
            Point::new(p_rect.x + 1.0, p_rect.y + p_rect.height * 0.5),
            Point::new(
                closing_rect.x + closing_rect.width + 20.0,
                closing_rect.y + closing_rect.height * 0.5,
            ),
            &mut messages,
        );
        let _ = ui.update(
            &[ctrl_insert_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.standard.as_deref(),
            Some(
                "First strong answer with inline_code.\n\nlet x = 1;\n\nlet y = 2;\n\nClosing sentence."
            )
        );

        // 3. Reverse drag (bottom-to-top) selects the exact same range.
        drag(
            &mut ui,
            &mut render,
            &mut clipboard,
            Point::new(
                closing_rect.x + closing_rect.width + 20.0,
                closing_rect.y + closing_rect.height * 0.5,
            ),
            Point::new(p_rect.x + 1.0, p_rect.y + p_rect.height * 0.5),
            &mut messages,
        );
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.standard.as_deref(),
            Some(
                "First strong answer with inline_code.\n\nlet x = 1;\n\nlet y = 2;\n\nClosing sentence."
            )
        );

        // 4. Bare Escape clears selection and captures the event; a second Escape is NOT captured.
        let (_, esc1) = ui.update(
            &[escape_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(esc1[0], iced::event::Status::Captured);
        let writes_before = clipboard.writes;
        let (_, copy_after_clear) = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(copy_after_clear[0], iced::event::Status::Ignored);
        assert_eq!(clipboard.writes, writes_before);
        let (_, esc2) = ui.update(
            &[escape_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(esc2[0], iced::event::Status::Ignored);
    });
}

#[test]
fn double_click_triple_click_and_shift_click_select_expected_units() {
    isolated_ui_test(|| {
        let mut app = chat_app();
        push_turn(
            &mut app,
            "alpha beta_gamma delta",
            "Second block words here.",
        );
        let win = app.webview.window.unwrap();
        let viewport = Size::new(1100.0, 820.0);
        let mut render = renderer();
        let mut clipboard = MemoryClipboard::default();
        let mut messages = Vec::new();
        let mut ui =
            UserInterface::build(app.view_window(win), viewport, Cache::new(), &mut render);
        let rects = find_block_rects(&mut ui, &render);
        let r0 = rects[0];
        let r1 = rects[1];
        let mid_word = Point::new(r0.x + r0.width * 0.45, r0.y + r0.height * 0.5);

        // Double-click selects the word under cursor.
        for _ in 0..2 {
            let _ = ui.update(
                &[Event::Mouse(mouse::Event::ButtonPressed(
                    mouse::Button::Left,
                ))],
                mouse::Cursor::Available(mid_word),
                &mut render,
                &mut clipboard,
                &mut messages,
            );
            let _ = ui.update(
                &[Event::Mouse(mouse::Event::ButtonReleased(
                    mouse::Button::Left,
                ))],
                mouse::Cursor::Available(mid_word),
                &mut render,
                &mut clipboard,
                &mut messages,
            );
        }
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(clipboard.standard.as_deref(), Some("beta_gamma"));

        // Third rapid click selects the entire block.
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(mid_word),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(mid_word),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.standard.as_deref(),
            Some("alpha beta_gamma delta")
        );

        // Shift+click extends selection into the second block.
        let end_r1 = Point::new(r1.x + r1.width + 10.0, r1.y + r1.height * 0.5);
        let _ = ui.update(
            &[Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::SHIFT,
            ))],
            mouse::Cursor::Available(end_r1),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(end_r1),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(end_r1),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.standard.as_deref(),
            Some("alpha beta_gamma delta\n\nSecond block words here.")
        );
    });
}

#[test]
fn link_click_opens_url_while_dragging_across_link_selects_without_opening() {
    isolated_ui_test(|| {
        let mut app = chat_app();
        push_turn(
            &mut app,
            "ask",
            "Read [Mercury documentation](https://example.org/mercury) now.",
        );
        let win = app.webview.window.unwrap();
        let viewport = Size::new(1100.0, 820.0);
        let mut render = renderer();
        let mut clipboard = MemoryClipboard::default();
        let mut messages = Vec::new();
        let mut ui =
            UserInterface::build(app.view_window(win), viewport, Cache::new(), &mut render);
        let rects = find_block_rects(&mut ui, &render);
        let reply_rect = rects[1];

        // 1. Drag across the link: copies text and emits NO Message::Link.
        drag(
            &mut ui,
            &mut render,
            &mut clipboard,
            Point::new(reply_rect.x + 2.0, reply_rect.y + reply_rect.height * 0.5),
            Point::new(
                reply_rect.x + reply_rect.width - 2.0,
                reply_rect.y + reply_rect.height * 0.5,
            ),
            &mut messages,
        );
        assert!(
            !messages.iter().any(|m| matches!(m, Message::Link(_))),
            "dragging across a link must not open it: {messages:?}"
        );
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert!(
            clipboard
                .standard
                .as_deref()
                .is_some_and(|s| s.contains("Mercury documentation")),
            "expected link text in clipboard, got {:?}",
            clipboard.standard
        );

        // 2. Stationary click on the link still emits Message::Link.
        let link_point = Point::new(
            reply_rect.x + reply_rect.width * 0.5,
            reply_rect.y + reply_rect.height * 0.5,
        );
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(link_point),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(link_point),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert!(
            messages.iter().any(
                |m| matches!(m, Message::Link(u) if u.as_str() == "https://example.org/mercury")
            ),
            "stationary click must still open link: {messages:?}"
        );
    });
}

#[test]
fn streaming_turn_preserves_selection_in_earlier_turn_and_modal_or_composer_do_not_conflict() {
    isolated_ui_test(|| {
        let mut app = chat_app();
        push_turn(&mut app, "Earlier prompt", "Stable earlier reply.");
        push_turn(&mut app, "Second prompt", "Streaming part 1");
        let win = app.webview.window.unwrap();
        let viewport = Size::new(1100.0, 820.0);
        let mut render = renderer();
        let mut clipboard = MemoryClipboard::default();
        let mut messages = Vec::new();
        let mut ui =
            UserInterface::build(app.view_window(win), viewport, Cache::new(), &mut render);

        // Select the earlier turn's assistant reply.
        let rects = find_block_rects(&mut ui, &render);
        let earlier = rects[1];
        drag(
            &mut ui,
            &mut render,
            &mut clipboard,
            Point::new(earlier.x + 1.0, earlier.y + earlier.height * 0.5),
            Point::new(
                earlier.x + earlier.width + 10.0,
                earlier.y + earlier.height * 0.5,
            ),
            &mut messages,
        );

        // Simulate streaming update on Turn 1 and rebuild UI with cache preserved.
        let cache = ui.into_cache();
        if let mercury_engine::Entry::Assistant { text, .. } = &mut app.history.turns[1].entries[0]
        {
            text.push_str(" plus more streamed tokens");
        }
        app.rebuild_markdown();
        ui = UserInterface::build(app.view_window(win), viewport, cache, &mut render);
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.standard.as_deref(),
            Some("Stable earlier reply."),
            "streaming tokens in Turn 1 must not clear selection in Turn 0"
        );

        // Opening command palette disables chat copy capture so modal owns Ctrl+C / Escape.
        let cache = ui.into_cache();
        let _ = app.update(Message::OpenCommands);
        let _ = app.update(Message::Commands(commands::Message::Query("help".into())));
        ui = UserInterface::build(app.view_window(win), viewport, cache, &mut render);
        let writes_before = clipboard.writes;
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(clipboard.writes, writes_before);

        // Close palette, click composer (outside transcript): chat selection clears and composer Ctrl+C works.
        let cache = ui.into_cache();
        app.commands.close();
        ui = UserInterface::build(app.view_window(win), viewport, cache, &mut render);
        let mut find_composer = FindTextBounds {
            needle: "composer draft".into(),
            found: None,
        };
        ui.operate(&render, &mut find_composer);
        let composer_pt = find_composer
            .found
            .map(|r| Point::new(r.x + 10.0, r.y + r.height * 0.5))
            .unwrap_or(Point::new(500.0, viewport.height - 40.0));
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(composer_pt),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left,
            ))],
            mouse::Cursor::Available(composer_pt),
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        clipboard.standard = None;
        let writes_before = clipboard.writes;
        ui.operate(&render, &mut focusable::focus(Id::new(COMPOSER_ID)));
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.writes, writes_before,
            "chat selection cleared on composer click"
        );
        assert_eq!(
            clipboard.standard, None,
            "cleared transcript selection must not copy"
        );

        // Selecting all text in the composer and copying copies the composer draft, not chat text.
        messages.clear();
        let select_all = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("a".into()),
            modified_key: keyboard::Key::Character("a".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyA),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::COMMAND,
            text: None,
            repeat: false,
        });
        let _ = ui.update(
            &[select_all],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        let cache = ui.into_cache();
        for msg in messages.drain(..) {
            let _ = app.update(msg);
        }
        ui = UserInterface::build(app.view_window(win), viewport, cache, &mut render);
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.standard.as_deref(),
            Some("composer draft"),
            "composer Cmd/Ctrl+C must still copy composer text"
        );
    });
}

#[test]
fn nested_scrollable_thinking_clips_hit_testing_from_reply_below() {
    isolated_ui_test(|| {
        let mut app = chat_app();
        push_turn(&mut app, "Ask", "Visible assistant answer below thinking.");
        let long_thinking = (0..60)
            .map(|i| format!("Thinking line number {i} with extra reasoning text"))
            .collect::<Vec<_>>()
            .join("\n");
        app.chat.thinking = BTreeMap::from([((0, 0), long_thinking)]);
        app.thinking_open.insert((0, 0));

        let win = app.webview.window.unwrap();
        let viewport = Size::new(1100.0, 900.0);
        let mut render = renderer();
        let mut clipboard = MemoryClipboard::default();
        let mut messages = Vec::new();
        let mut ui =
            UserInterface::build(app.view_window(win), viewport, Cache::new(), &mut render);
        let rects = find_block_rects(&mut ui, &render);
        assert!(
            rects.len() >= 3,
            "expected user, thinking, and assistant reply blocks"
        );
        let reply_rect = *rects.last().unwrap();

        // Drag on the assistant reply BELOW the 220px scrollable thinking box.
        drag(
            &mut ui,
            &mut render,
            &mut clipboard,
            Point::new(reply_rect.x + 1.0, reply_rect.y + reply_rect.height * 0.5),
            Point::new(
                reply_rect.x + reply_rect.width + 10.0,
                reply_rect.y + reply_rect.height * 0.5,
            ),
            &mut messages,
        );
        let _ = ui.update(
            &[copy_key_event()],
            mouse::Cursor::Unavailable,
            &mut render,
            &mut clipboard,
            &mut messages,
        );
        assert_eq!(
            clipboard.standard.as_deref(),
            Some("Visible assistant answer below thinking."),
            "overflowing scrolled thinking text must not intercept drags on the reply below"
        );
    });
}
