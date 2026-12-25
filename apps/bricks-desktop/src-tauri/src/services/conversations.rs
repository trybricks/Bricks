//! Conversation views built from the engine's stored sessions: history
//! blocks, search snippets and session items. Pure functions: the engine
//! (`crate::engine`) does the reading.

use crate::contract::{HistoryBlock, HistoryMessage, HistoryRole, SessionItem};
use bricks_agent::control::SessionSummary;
use bricks_types::{ContentBlock, Message, MessageContent, Role, ToolResultContent};
use std::path::Path;

/// How many characters of context a snippet keeps on each side of a match.
const SNIPPET_CONTEXT: usize = 60;

/// Stored model history projected to display-oriented UI messages.
pub fn history_ui_messages(history: &[bricks_types::ModelMessage]) -> Vec<bricks_types::UIMessage> {
    bricks_types::UIMessage::from_model_messages(history)
}

/// One stored message as the interface shows it.
pub fn history_message(m: &Message) -> HistoryMessage {
    let role = match m.role {
        Role::User => HistoryRole::User,
        Role::Assistant => HistoryRole::Assistant,
        Role::System => HistoryRole::System,
    };
    let blocks = match &m.content {
        MessageContent::Text(text) => vec![HistoryBlock::Text { text: text.clone() }],
        MessageContent::Blocks(blocks) => blocks.iter().filter_map(history_block).collect(),
    };
    HistoryMessage {
        role,
        blocks,
        attachments: Vec::new(),
        opened_run: m.id.clone().filter(|_| m.role == Role::System),
    }
}

fn history_block(b: &ContentBlock) -> Option<HistoryBlock> {
    Some(match b {
        ContentBlock::Text { text } => HistoryBlock::Text { text: text.clone() },
        ContentBlock::Thinking { thinking, .. } => HistoryBlock::Thinking {
            text: thinking.clone(),
        },
        ContentBlock::ToolUse { id, name, input } => HistoryBlock::ToolUse {
            id: id.clone(),
            name: name.clone(),
            input: input.clone(),
        },
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => HistoryBlock::ToolResult {
            tool_use_id: tool_use_id.clone(),
            content: tool_result_text(content),
            is_error: is_error.unwrap_or(false),
        },
        ContentBlock::Image { source } => HistoryBlock::Image {
            path: None,
            media_type: source.media_type.clone(),
        },
        _ => return None,
    })
}

/// The first image the tool call `tool_call_id` showed, as a data URL: inside
/// its result, or next to it after its label in the same user turn.
pub fn tool_image(history: &[Message], tool_call_id: &str) -> Option<String> {
    let label = format!("{}{tool_call_id}]", bricks_tools::TOOL_IMAGE_MARK);
    let data_url = |b: &ContentBlock| match b {
        ContentBlock::Image { source } => source.as_data().map(|data| {
            let media = source.media_type.as_deref().unwrap_or("image/png");
            format!("data:{media};base64,{data}")
        }),
        _ => None,
    };
    for message in history.iter().rev() {
        let MessageContent::Blocks(blocks) = &message.content else {
            continue;
        };
        // Only the engine's turns of tool results carry a call's image: a
        // person's message that looks like a label is not one.
        let engine_turn = message.role == Role::User
            && blocks
                .iter()
                .any(|b| matches!(b, ContentBlock::ToolResult { .. }));
        if !engine_turn {
            continue;
        }
        for (i, block) in blocks.iter().enumerate() {
            match block {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content: ToolResultContent::Blocks(inner),
                    ..
                } if tool_use_id == tool_call_id => {
                    if let Some(url) = inner.iter().find_map(data_url) {
                        return Some(url);
                    }
                }
                ContentBlock::Text { text } if text.starts_with(&label) => {
                    if let Some(url) = blocks.get(i + 1).and_then(data_url) {
                        return Some(url);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn tool_result_text(content: &ToolResultContent) -> String {
    match content {
        ToolResultContent::Text(t) => t.clone(),
        ToolResultContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// The text a person wrote or the model answered, for search. Tool inputs
/// and outputs are left out: they are not what someone remembers saying.
pub fn message_text(m: &Message) -> String {
    match &m.content {
        MessageContent::Text(t) => t.clone(),
        MessageContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Case-insensitive, character-wise folding. Both sides map each character
/// to its first lowercase character, keeping UTF-8 boundaries exact.
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Reusable case-insensitive literal substring matcher compiled once per query.
#[derive(Debug, Clone)]
pub struct TextMatcher {
    first: char,
    folded: String,
    is_ascii: bool,
}

impl TextMatcher {
    /// Compiles `needle` for case-insensitive literal matching.
    /// Returns `None` when `needle` is empty or contains only whitespace.
    pub fn new(needle: &str) -> Option<Self> {
        if needle.trim().is_empty() {
            return None;
        }
        let mut folded = String::with_capacity(needle.len());
        for ch in needle.chars() {
            folded.push(fold(ch));
        }
        let first = folded.chars().next()?;
        let is_ascii = folded.is_ascii();
        Some(Self {
            first,
            folded,
            is_ascii,
        })
    }

    /// Returns whether `haystack` contains a case-insensitive literal match.
    pub fn is_match(&self, haystack: &str) -> bool {
        self.find_match(haystack).is_some()
    }

    /// Returns an excerpt of `text` around the first match, with whitespace
    /// collapsed and `…` markers when truncated. `None` when unmatched.
    pub fn snippet(&self, text: &str) -> Option<String> {
        let (match_start, match_end) = self.find_match(text)?;
        let snippet_start = text[..match_start]
            .char_indices()
            .rev()
            .nth(SNIPPET_CONTEXT.saturating_sub(1))
            .map_or(0, |(idx, _)| idx);
        let truncated_start = snippet_start > 0;
        let (snippet_end, truncated_end) =
            match text[match_end..].char_indices().nth(SNIPPET_CONTEXT) {
                Some((rel_idx, _)) => (match_end + rel_idx, true),
                None => (text.len(), false),
            };
        let window = &text[snippet_start..snippet_end];
        let mut out = String::with_capacity(
            window.len() + usize::from(truncated_start) * 3 + usize::from(truncated_end) * 3,
        );
        if truncated_start {
            out.push('…');
        }
        let mut words = window.split_whitespace();
        if let Some(first) = words.next() {
            out.push_str(first);
            for word in words {
                out.push(' ');
                out.push_str(word);
            }
        }
        if truncated_end {
            out.push('…');
        }
        Some(out)
    }

    fn find_match(&self, haystack: &str) -> Option<(usize, usize)> {
        if self.is_ascii && haystack.is_ascii() {
            self.find_ascii(haystack)
        } else {
            self.find_utf8(haystack)
        }
    }

    fn find_ascii(&self, haystack: &str) -> Option<(usize, usize)> {
        let needle = self.folded.as_bytes();
        let hay = haystack.as_bytes();
        if needle.len() > hay.len() {
            return None;
        }
        let first = needle[0];
        let limit = hay.len() - needle.len();
        let mut i = 0;
        while i <= limit {
            if hay[i].to_ascii_lowercase() == first
                && hay[i + 1..i + needle.len()].eq_ignore_ascii_case(&needle[1..])
            {
                return Some((i, i + needle.len()));
            }
            i += 1;
        }
        None
    }

    fn find_utf8(&self, haystack: &str) -> Option<(usize, usize)> {
        let rest = &self.folded[self.first.len_utf8()..];
        let mut hay_chars = haystack.char_indices();
        while let Some((start_byte, first_ch)) = hay_chars.next() {
            if fold(first_ch) != self.first {
                continue;
            }
            let mut end_byte = start_byte + first_ch.len_utf8();
            let mut rest_hay = hay_chars.clone();
            let mut matched = true;
            for need_ch in rest.chars() {
                match rest_hay.next() {
                    Some((idx, hay_ch)) if fold(hay_ch) == need_ch => {
                        end_byte = idx + hay_ch.len_utf8();
                    }
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                return Some((start_byte, end_byte));
            }
        }
        None
    }
}

/// Whether `haystack` contains `needle` (case-insensitive).
pub fn contains_folded(haystack: &str, needle: &str) -> bool {
    TextMatcher::new(needle).is_some_and(|m| m.is_match(haystack))
}

/// An excerpt of `text` around the first match of `needle`, with
/// whitespace collapsed. `None` when there is no match.
pub fn snippet(text: &str, needle: &str) -> Option<String> {
    TextMatcher::new(needle)?.snippet(text)
}

/// A stored session as an item of the interface.
pub fn item_from_summary(
    s: &SessionSummary,
    project_id: Option<String>,
    open: bool,
    running: bool,
) -> SessionItem {
    SessionItem {
        id: s.id.clone(),
        project_id,
        title: s.title.clone(),
        created_at: s.created_at,
        updated_at: s.updated_at,
        message_count: u32::try_from(s.message_count).unwrap_or(u32::MAX),
        model: s.model.clone(),
        reasoning: s.reasoning.clone(),
        working_dir: s.working_dir.as_deref().map(path_text),
        open,
        running,
        parent_id: s.parent.clone(),
        side_question: s.side_question,
    }
}

pub fn path_text(p: &Path) -> String {
    p.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_types::FilePart;

    #[test]
    fn snippets_keep_the_match_and_its_context_on_character_boundaries() {
        let text = format!("{}ÉTÉ dernier{}", "é".repeat(80), "x".repeat(80));
        let s = snippet(&text, "été").expect("match, case-insensitive");
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert!(s.contains("ÉTÉ dernier"));
        assert!(snippet("rien ici", "absent").is_none());
        assert_eq!(snippet("a\n\n  b  cible", "cible").unwrap(), "a b cible");
        assert!(snippet("x", "").is_none());
    }

    #[test]
    fn folded_containment_is_case_insensitive() {
        assert!(contains_folded("Atlas Plan", "atlas"));
        assert!(!contains_folded("Atlas", "plan"));
        assert!(!contains_folded("abc", ""));
        assert!(!contains_folded("abc", "   \t\n"));
    }

    #[test]
    fn text_matcher_rejects_empty_and_whitespace_queries() {
        assert!(TextMatcher::new("").is_none());
        assert!(TextMatcher::new("   ").is_none());
        assert!(TextMatcher::new("\t\n ").is_none());
        assert!(snippet("hello world", "   ").is_none());
    }

    #[test]
    fn text_matcher_handles_ascii_and_unicode_case_folding() {
        let ascii = TextMatcher::new("AtLaS").unwrap();
        assert!(ascii.is_match("atlas plan"));
        assert!(ascii.is_match("THE ATLAS"));
        assert!(!ascii.is_match("atla"));

        let accented = TextMatcher::new("été").unwrap();
        assert!(accented.is_match("ÉTÉ dernier"));
        assert!(accented.is_match("Un été doux"));
        assert!(!accented.is_match("ete dernier"));

        let ligature = TextMatcher::new("œ").unwrap();
        assert!(ligature.is_match("Œuvre"));
        assert!(ligature.is_match("cœur"));

        let sharp_s = TextMatcher::new("ß").unwrap();
        assert!(sharp_s.is_match("Straße"));
        assert!(sharp_s.is_match("STRAẞE"));

        let emoji = TextMatcher::new("café").unwrap();
        assert!(emoji.is_match("🚀🔥 CAFÉ 🎯"));
        let emoji_q = TextMatcher::new("🔥").unwrap();
        assert!(emoji_q.is_match("cold 🔥 hot"));
        assert_eq!(emoji_q.snippet("cold 🔥 hot").unwrap(), "cold 🔥 hot");

        // Kelvin sign (non-ASCII) folding to ASCII 'k' stays on the UTF-8 path.
        let k = TextMatcher::new("k").unwrap();
        assert!(k.is_match("\u{212A}elvin"));
        assert!(k.is_match("kelvin"));
    }

    #[test]
    fn text_matcher_treats_regex_metacharacters_literally() {
        let brackets = TextMatcher::new("[a+b]").unwrap();
        assert!(brackets.is_match("sum is [A+B] here"));
        assert!(!brackets.is_match("sum is aab here"));
        assert!(!brackets.is_match("sum is a here"));

        let parens = TextMatcher::new("(foo)").unwrap();
        assert!(parens.is_match("call (FOO) now"));
        assert!(!parens.is_match("call foo now"));

        let wild = TextMatcher::new("a.*b?$").unwrap();
        assert!(wild.is_match("match A.*B?$ end"));
        assert!(!wild.is_match("match axxxb end"));
    }

    #[test]
    fn text_matcher_snippet_collapses_whitespace_and_respects_truncation_boundaries() {
        let target = TextMatcher::new("hit").unwrap();
        assert_eq!(
            target.snippet("  one\n\n  two\t  HIT   three  ").unwrap(),
            "one two HIT three"
        );

        let exact_prefix = "a".repeat(SNIPPET_CONTEXT);
        let exact_suffix = "b".repeat(SNIPPET_CONTEXT);
        let exact_text = format!("{exact_prefix}HIT{exact_suffix}");
        let exact_snippet = target.snippet(&exact_text).unwrap();
        assert_eq!(exact_snippet, exact_text);
        assert!(!exact_snippet.starts_with('…'));
        assert!(!exact_snippet.ends_with('…'));

        let over_prefix = "a".repeat(SNIPPET_CONTEXT + 1);
        let over_suffix = "b".repeat(SNIPPET_CONTEXT + 1);
        let left_only = format!("{over_prefix}HIT{exact_suffix}");
        let s_left = target.snippet(&left_only).unwrap();
        assert!(s_left.starts_with('…') && !s_left.ends_with('…'));
        assert_eq!(
            s_left.chars().count(),
            1 + SNIPPET_CONTEXT + 3 + SNIPPET_CONTEXT
        );

        let right_only = format!("{exact_prefix}HIT{over_suffix}");
        let s_right = target.snippet(&right_only).unwrap();
        assert!(!s_right.starts_with('…') && s_right.ends_with('…'));
        assert_eq!(
            s_right.chars().count(),
            SNIPPET_CONTEXT + 3 + SNIPPET_CONTEXT + 1
        );

        let both = format!("{over_prefix}HIT{over_suffix}");
        let s_both = target.snippet(&both).unwrap();
        assert!(s_both.starts_with('…') && s_both.ends_with('…'));
        assert_eq!(
            s_both.chars().count(),
            1 + SNIPPET_CONTEXT + 3 + SNIPPET_CONTEXT + 1
        );

        // Multi-byte characters (emojis and accented letters) crossing the window boundary.
        let emoji_text = format!(
            "{}HIT{}",
            "😀".repeat(SNIPPET_CONTEXT + 5),
            "é".repeat(SNIPPET_CONTEXT + 5)
        );
        let s_emoji = target.snippet(&emoji_text).unwrap();
        assert!(s_emoji.starts_with('…') && s_emoji.ends_with('…'));
        assert_eq!(
            s_emoji.chars().count(),
            1 + SNIPPET_CONTEXT + 3 + SNIPPET_CONTEXT + 1
        );
        assert!(s_emoji.contains("HIT"));

        // Match right at start or end of text.
        assert_eq!(target.snippet("HIT").unwrap(), "HIT");
        assert!(
            target
                .snippet(&format!("HIT{over_suffix}"))
                .unwrap()
                .ends_with('…')
        );
        assert!(
            target
                .snippet(&format!("{over_prefix}HIT"))
                .unwrap()
                .starts_with('…')
        );
    }

    #[test]
    fn tool_results_and_images_become_history_blocks() {
        let msg = Message {
            role: Role::User,
            content: MessageContent::Blocks(vec![
                ContentBlock::Text {
                    text: "voici".into(),
                },
                ContentBlock::ToolResult {
                    tool_use_id: "t1".into(),
                    content: ToolResultContent::Text("ok".into()),
                    is_error: None,
                },
                ContentBlock::Image {
                    source: FilePart::from_data(Some("image/png".into()), "AAAA"),
                },
            ]),
            id: None,
            metadata: None,
        };
        let h = history_message(&msg);
        assert!(matches!(h.role, HistoryRole::User));
        assert_eq!(h.blocks.len(), 3);
        assert!(
            matches!(&h.blocks[1], HistoryBlock::ToolResult { content, is_error: false, .. } if content == "ok")
        );
        assert_eq!(message_text(&msg), "voici");
    }

    fn call_result(id: &str, content: ToolResultContent) -> ContentBlock {
        ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content,
            is_error: None,
        }
    }

    fn label(id: &str) -> ContentBlock {
        ContentBlock::Text {
            text: format!(
                "{}{id}] a.png, image/png, 3 bytes",
                bricks_tools::TOOL_IMAGE_MARK
            ),
        }
    }

    /// A turn of tool results, as the engine writes it: its results first.
    fn turn(blocks: Vec<ContentBlock>) -> Message {
        let mut all = vec![ContentBlock::ToolResult {
            tool_use_id: "earlier".into(),
            content: ToolResultContent::Text("ok".into()),
            is_error: None,
        }];
        all.extend(blocks);
        Message::user_blocks(all)
    }

    #[test]
    fn an_image_inside_the_result_of_its_call_is_read_as_a_data_url() {
        let history = vec![turn(vec![call_result(
            "v1",
            ToolResultContent::Blocks(vec![
                ContentBlock::Text {
                    text: "Image a.png".into(),
                },
                ContentBlock::image_base64("image/png", "QUJD"),
            ]),
        )])];
        assert_eq!(
            tool_image(&history, "v1").as_deref(),
            Some("data:image/png;base64,QUJD")
        );
    }

    #[test]
    fn an_image_after_its_label_in_the_same_turn_is_read_as_a_data_url() {
        let history = vec![turn(vec![
            call_result("v1", ToolResultContent::Text("Image a.png".into())),
            label("v1"),
            ContentBlock::image_base64("image/jpeg", "WFla"),
        ])];
        assert_eq!(
            tool_image(&history, "v1").as_deref(),
            Some("data:image/jpeg;base64,WFla")
        );
    }

    #[test]
    fn a_persons_message_that_looks_like_a_label_shows_no_call_image() {
        let typed = Message::user_blocks(vec![
            label("v1"),
            ContentBlock::image_base64("image/png", "AAAA"),
        ]);
        assert_eq!(tool_image(&[typed], "v1"), None);
    }

    #[test]
    fn a_missing_media_type_is_read_as_png() {
        let history = vec![turn(vec![
            label("v1"),
            ContentBlock::Image {
                source: FilePart::from_data(None, "QUJD"),
            },
        ])];
        assert_eq!(
            tool_image(&history, "v1").as_deref(),
            Some("data:image/png;base64,QUJD")
        );
    }

    #[test]
    fn a_label_only_matches_its_own_call_id_exactly() {
        let history = vec![turn(vec![
            label("v10"),
            ContentBlock::image_base64("image/png", "AAAA"),
        ])];
        assert_eq!(tool_image(&history, "v1"), None, "v10 is not v1");
        assert_eq!(
            tool_image(&history, "v10").as_deref(),
            Some("data:image/png;base64,AAAA")
        );
    }

    #[test]
    fn an_image_that_is_not_right_after_its_label_is_not_taken() {
        let history = vec![turn(vec![
            label("v1"),
            ContentBlock::Text {
                text: "autre chose".into(),
            },
            ContentBlock::image_base64("image/png", "AAAA"),
        ])];
        assert_eq!(tool_image(&history, "v1"), None);
    }

    #[test]
    fn none_when_the_call_showed_no_image_or_the_image_has_no_data() {
        let url_only = ContentBlock::image_url("https://example.com/x.png");
        let history = vec![
            turn(vec![call_result(
                "v1",
                ToolResultContent::Text("Image".into()),
            )]),
            turn(vec![call_result(
                "v2",
                ToolResultContent::Blocks(vec![url_only.clone()]),
            )]),
            turn(vec![label("v3"), url_only]),
        ];
        assert_eq!(
            tool_image(&history, "v1"),
            None,
            "a text result shows nothing"
        );
        assert_eq!(
            tool_image(&history, "v2"),
            None,
            "an image without data is not read"
        );
        assert_eq!(
            tool_image(&history, "v3"),
            None,
            "a label next to a URL is not read"
        );
        assert_eq!(tool_image(&history, "unknown"), None);
        assert_eq!(tool_image(&[], "v1"), None);
    }

    #[test]
    fn history_ui_messages_excludes_internal_system_notes() {
        let sys = |text: &str| bricks_types::ModelMessage {
            role: Role::System,
            content: MessageContent::Text(text.into()),
            id: None,
            metadata: None,
        };
        let history = vec![
            bricks_types::ModelMessage {
                role: Role::User,
                content: MessageContent::Text("Hello".into()),
                id: Some("u1".into()),
                metadata: None,
            },
            sys("<plan>internal plan</plan>"),
            sys("<memory_update>saved note</memory_update>"),
            sys("<background_job_update>job done</background_job_update>"),
            bricks_types::ModelMessage {
                role: Role::Assistant,
                content: MessageContent::Text("Hi!".into()),
                id: Some("a1".into()),
                metadata: None,
            },
        ];
        let ui = history_ui_messages(&history);
        assert_eq!(ui.len(), 2);
        assert_eq!(ui[0].id, "u1");
        assert_eq!(ui[1].id, "a1");
    }
}
