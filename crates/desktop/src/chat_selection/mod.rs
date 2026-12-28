//! Chat transcript text selection across plain bubbles, markdown replies, code blocks, and
//! nested scrollables. Selections render directly into each text widget's layer so software
//! damage tracking and screen-reader tree layout stay unchanged.
mod area;
#[cfg(test)]
mod tests;
mod text;

use crate::{Message, accessibility};
use iced::{
    Color, Element, Length, Point, Theme,
    widget::{column, container, markdown, scrollable, text as widget_text},
};
use std::cell::Cell;

pub(crate) use area::area;
pub(crate) use text::plain;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct DocPos {
    pub block: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JoinKind {
    Block,
    Line(u64),
}

pub(super) enum ApplyTarget {
    Clear,
    EmptyInterior,
    Range(usize, usize),
    From(usize),
    To(usize),
}

pub(super) enum BlockReq {
    Ask,
    Clear,
    Extract,
    Apply(ApplyTarget),
    HitTest { local: Point },
    Len,
}

pub(super) enum BlockReply {
    Cleared,
    Changed,
    Text {
        join: JoinKind,
        text: String,
    },
    Hit {
        offset: usize,
        word: (usize, usize),
        len: usize,
    },
    Len(usize),
}

pub(super) const DRAG_THRESHOLD: f32 = 4.0;

fn rendered_text(text: &markdown::Text, settings: markdown::Settings) -> String {
    text.spans(settings.style)
        .iter()
        .map(|span| span.text.as_ref())
        .collect()
}

/// Replies in the bundled faces. iced draws **strong** at `Weight::Bold`, which Mona Sans does not
/// ship (Regular, Medium, SemiBold), and cosmic-text's fallback then takes another family's bold:
/// a monospace face mid-sentence. Strong spans take SemiBold, the heaviest face Mercury bundles.
fn soften_bold(
    spans: &[widget_text::Span<'static, markdown::Uri>],
) -> Vec<widget_text::Span<'static, markdown::Uri>> {
    spans
        .iter()
        .cloned()
        .map(|mut span| {
            if let Some(font) = span.font.as_mut()
                && font.weight == iced::font::Weight::Bold
            {
                font.weight = iced::font::Weight::Semibold;
            }
            span
        })
        .collect()
}

fn heading_size(settings: markdown::Settings, level: &markdown::HeadingLevel) -> iced::Pixels {
    match level {
        markdown::HeadingLevel::H1 => settings.h1_size,
        markdown::HeadingLevel::H2 => settings.h2_size,
        markdown::HeadingLevel::H3 => settings.h3_size,
        markdown::HeadingLevel::H4 => settings.h4_size,
        markdown::HeadingLevel::H5 => settings.h5_size,
        markdown::HeadingLevel::H6 => settings.h6_size,
    }
}

/// Selectable markdown viewer for assistant replies. Preserves the bundled Mona Sans SemiBold
/// fallback fix and screen-reader paragraph captions from `accessibility::Reply`.
pub(crate) struct ChatReply {
    reply: accessibility::Reply,
    highlight: Color,
    code_group_base: u64,
    next_code_group: Cell<u64>,
}

impl ChatReply {
    pub(crate) fn new(chat: Option<&str>, turn: usize, entry: usize, highlight: Color) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        (chat, turn, entry).hash(&mut hasher);
        Self {
            reply: accessibility::Reply::new(chat, turn, entry),
            highlight,
            code_group_base: hasher.finish(),
            next_code_group: Cell::new(0),
        }
    }

    fn next_group(&self) -> u64 {
        let index = self.next_code_group.get();
        self.next_code_group.set(index.wrapping_add(1));
        self.code_group_base.wrapping_add(index)
    }
}

impl<'a> markdown::Viewer<'a, Message> for ChatReply {
    fn on_link_click(url: markdown::Uri) -> Message {
        Message::Link(url)
    }

    fn paragraph(
        &self,
        settings: markdown::Settings,
        content: &markdown::Text,
    ) -> Element<'a, Message> {
        let widget = text::rich(
            soften_bold(&content.spans(settings.style)),
            self.highlight,
            JoinKind::Block,
        )
        .size(settings.text_size)
        .on_link_click(Message::Link);
        self.reply
            .caption(widget.into(), None, || rendered_text(content, settings))
    }

    fn heading(
        &self,
        settings: markdown::Settings,
        level: &'a markdown::HeadingLevel,
        content: &'a markdown::Text,
        index: usize,
    ) -> Element<'a, Message> {
        let heading = container(
            text::rich(
                soften_bold(&content.spans(settings.style)),
                self.highlight,
                JoinKind::Block,
            )
            .on_link_click(Message::Link)
            .size(heading_size(settings, level)),
        )
        .padding(iced::padding::top(if index > 0 {
            settings.text_size / 2.0
        } else {
            iced::Pixels::ZERO
        }));
        self.reply
            .caption(heading.into(), Some(accessibility::HEADING), || {
                rendered_text(content, settings)
            })
    }

    fn code_block(
        &self,
        settings: markdown::Settings,
        _: Option<&'a str>,
        _: &'a str,
        lines: &'a [markdown::Text],
    ) -> Element<'a, Message> {
        let group = self.next_group();
        let block = container(
            scrollable(
                container(column(lines.iter().map(|line| {
                    text::rich(
                        line.spans(settings.style).to_vec(),
                        self.highlight,
                        JoinKind::Line(group),
                    )
                    .on_link_click(Message::Link)
                    .font(settings.style.code_block_font)
                    .size(settings.code_size)
                    .into()
                })))
                .padding(settings.code_size),
            )
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::default()
                    .width(settings.code_size / 2)
                    .scroller_width(settings.code_size / 2),
            )),
        )
        .width(Length::Fill)
        .padding(settings.code_size / 4)
        .class(<Theme as markdown::Catalog>::code_block());
        self.reply.caption(block.into(), None, || {
            lines
                .iter()
                .map(|line| rendered_text(line, settings))
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    fn image(
        &self,
        settings: markdown::Settings,
        _: &'a markdown::Uri,
        _: &'a str,
        alt: &markdown::Text,
    ) -> Element<'a, Message> {
        let image = container(
            text::rich(
                soften_bold(&alt.spans(settings.style)),
                self.highlight,
                JoinKind::Block,
            )
            .on_link_click(Message::Link),
        )
        .padding(settings.spacing.0)
        .class(<Theme as markdown::Catalog>::code_block());
        self.reply
            .caption(image.into(), Some(accessibility::IMAGE), || {
                rendered_text(alt, settings)
            })
    }
}
