use super::PromptVersion;
use crate::storage::minutes_markdown::validate_text;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeSet, ops::Range};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::generation) struct Warnings {
    missing_blocks: usize,
    invalid_references: bool,
}

impl Warnings {
    pub(in crate::generation) fn needs_review(self) -> bool {
        self.missing_blocks != 0 || self.invalid_references
    }
}

fn parser(text: &str) -> Parser<'_> {
    Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS)
}

fn events(text: &str, square: bool) -> impl Iterator<Item = (Event<'_>, Range<usize>)> {
    let mut text_ranges = parser(text).into_offset_iter().peekable();
    std::iter::from_fn(move || {
        let (event, mut range) = text_ranges.next()?;
        if square && matches!(event, Event::Text(_)) {
            // 角かっこが複数のテキストイベントに分かれても、連続する原文を調べる。
            while let Some((Event::Text(_), next)) = text_ranges.peek() {
                if next.start != range.end {
                    break;
                }
                range.end = next.end;
                text_ranges.next();
            }
        }
        Some((event, range))
    })
}

fn citation_source(text: &str, square: bool) -> Cow<'_, str> {
    if !square || !text.contains("[[A") {
        return Cow::Borrowed(text);
    }
    let parsed = parser(text);
    if parsed.reference_definitions().iter().next().is_none() {
        return Cow::Borrowed(text);
    }
    // 参照定義が [[A1]] の内側をリンクにすると、外側のリンクの認識も妨げる。
    // 内側のかっこだけを解析用に置換し、位置を保って元の本文を編集する。
    let mut source = None;
    for (event, range) in parsed.into_offset_iter() {
        if matches!(
            event,
            Event::Start(Tag::Link {
                link_type: LinkType::Shortcut,
                ..
            })
        ) && square_shortcut(text, &range)
        {
            let source = source.get_or_insert_with(|| text.as_bytes().to_vec());
            source[range.start] = 0;
            source[range.end - 1] = 0;
        }
    }
    source.map_or(Cow::Borrowed(text), |source| {
        Cow::Owned(String::from_utf8(source).expect("ASCII brackets replaced in place"))
    })
}

fn square_shortcut(text: &str, range: &Range<usize>) -> bool {
    let Some(start) = range.start.checked_sub(1) else {
        return false;
    };
    if !text.as_bytes()[start..range.end].starts_with(b"[[A") {
        return false;
    }
    let end = range.end + usize::from(text.as_bytes().get(range.end) == Some(&b']'));
    markers(&text[start..end], true)
        .next()
        .is_some_and(|(marker, _)| marker == (0..end - start))
}

// 閉じかっこが欠けていても識別子だけを取り除き、周囲の本文を残す。
fn markers(text: &str, square: bool) -> impl Iterator<Item = (Range<usize>, Option<usize>)> + '_ {
    let mut offset = 0;
    std::iter::from_fn(move || {
        let start = offset
            + text.as_bytes()[offset..]
                .windows(3)
                .position(|prefix| prefix == b"{{A" || (square && prefix == b"[[A"))?;
        let close = if text.as_bytes()[start] == b'[' {
            b']'
        } else {
            b'}'
        };
        let value = &text[start + 3..];
        let len = value
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            .count();
        let tail = &value[len..];
        let closes = tail.bytes().take(2).take_while(|&b| b == close).count();
        offset = start + 3 + len + closes;
        let id = if closes == 2 && !value.starts_with('0') {
            value[..len].parse::<usize>().ok().filter(|&id| id > 0)
        } else {
            None
        };
        Some((start..offset, id))
    })
}

pub(in crate::generation) fn inline_markers(
    text: &str,
    version: PromptVersion,
) -> Vec<(Range<usize>, usize)> {
    let square = version.accepts_square_citations();
    let mut excluded = 0;
    let mut result = Vec::new();
    let source = citation_source(text, square);
    for (event, range) in events(&source, square) {
        match event {
            Event::Start(
                Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::Link { .. }
                | Tag::Image { .. }
                | Tag::Heading { .. },
            ) => excluded += 1,
            Event::End(
                TagEnd::CodeBlock
                | TagEnd::HtmlBlock
                | TagEnd::Link
                | TagEnd::Image
                | TagEnd::Heading(_),
            ) => excluded -= 1,
            Event::Text(_) if excluded == 0 => {
                result.extend(
                    markers(&text[range.clone()], square).filter_map(|(marker, id)| {
                        id.map(|id| ((range.start + marker.start)..(range.start + marker.end), id))
                    }),
                );
            }
            _ => {}
        }
    }
    result
}

fn apply_edits(text: String, mut edits: Vec<(Range<usize>, String)>) -> String {
    if edits.is_empty() {
        return text;
    }
    edits.sort_unstable_by_key(|(range, _)| range.start);
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (range, replacement) in edits {
        if range.start >= cursor {
            output.push_str(&text[cursor..range.start]);
            output.push_str(&replacement);
            cursor = range.end;
        }
    }
    output.push_str(&text[cursor..]);
    output
}

fn masked_brackets(source: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    source
        .match_indices('\0')
        .map(|(start, _)| start..start + 1)
}

pub(in crate::generation) fn normalize(
    text: String,
    allowed: &BTreeSet<usize>,
    version: PromptVersion,
) -> (String, bool) {
    let square = version.accepts_square_citations();
    let mut edits = Vec::new();
    let mut excluded = 0;
    let mut literal = 0;
    let mut audio_link: Option<(Range<usize>, Option<Range<usize>>)> = None;
    let source = citation_source(&text, square);
    for (event, range) in events(&source, square) {
        if let Some((link, label)) = &mut audio_link {
            if event == Event::End(TagEnd::Link) {
                let label = label.take().unwrap_or_default();
                let original_label = &text[label.clone()];
                let label = apply_edits(
                    original_label.to_owned(),
                    markers(original_label, square)
                        .map(|(marker, _)| marker)
                        .chain(masked_brackets(&source[label]))
                        .map(|range| (range, String::new()))
                        .collect(),
                );
                edits.push((link.clone(), label));
                audio_link = None;
            } else {
                let label = label.get_or_insert(range.clone());
                label.start = label.start.min(range.start);
                label.end = label.end.max(range.end);
            }
            continue;
        }
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) => literal += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::HtmlBlock) => literal -= 1,
            Event::Start(Tag::Link { dest_url, .. })
                if dest_url
                    .get(..6)
                    .is_some_and(|s| s.eq_ignore_ascii_case("audio:")) =>
            {
                audio_link = Some((range, None));
            }
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::Heading { .. }) => {
                excluded += 1
            }
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::Heading(_)) => excluded -= 1,
            Event::Code(code)
                if literal == 0
                    && markers(&code, square)
                        .next()
                        .is_some_and(|(marker, _)| marker == (0..code.len())) =>
            {
                edits.push((range, String::new()));
            }
            Event::Text(_) if literal == 0 => {
                for (marker, id) in markers(&text[range.clone()], square) {
                    if excluded > 0 || !id.is_some_and(|id| allowed.contains(&id)) {
                        let start = range.start + marker.start;
                        let end = range.start + marker.end;
                        // Removing an invalid marker must not join a label
                        // to an untrusted Markdown link destination.
                        let separator =
                            if text[..start].ends_with(']') && text[end..].starts_with('(') {
                                " "
                            } else {
                                ""
                            };
                        edits.push((start..end, separator.into()));
                    }
                }
                if excluded > 0 && matches!(source, Cow::Owned(_)) {
                    // 外側のリンクを残す場合も、内側が再び参照リンクになるのを防ぐ。
                    edits.extend(masked_brackets(&source[range.clone()]).map(|bracket| {
                        (
                            range.start + bracket.start..range.start + bracket.end,
                            String::new(),
                        )
                    }));
                }
            }
            _ => {}
        }
    }
    let invalid = !edits.is_empty();
    (apply_edits(text, edits), invalid)
}

#[derive(Default)]
struct Block {
    has_text: bool,
    has_citation: bool,
}

fn missing_blocks(text: &str, version: PromptVersion) -> usize {
    let square = version.accepts_square_citations();
    let mut blocks = Vec::new();
    let mut excluded = 0;
    let mut link_or_image = 0;
    let mut paragraphs = Vec::new();
    let mut missing = 0;
    let source = citation_source(text, square);
    for (event, range) in events(&source, square) {
        match event {
            Event::Start(
                Tag::Heading { .. } | Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::TableHead,
            ) => excluded += 1,
            Event::End(
                TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock | TagEnd::TableHead,
            ) => excluded -= 1,
            _ if excluded != 0 => {}
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => link_or_image += 1,
            Event::End(TagEnd::Link | TagEnd::Image) => link_or_image -= 1,
            Event::Start(Tag::Item | Tag::TableRow) => blocks.push(Block::default()),
            Event::Start(Tag::Paragraph) => {
                paragraphs.push(blocks.is_empty());
                if blocks.is_empty() {
                    blocks.push(Block::default());
                }
            }
            Event::End(TagEnd::Item | TagEnd::TableRow) => {
                let block = blocks.pop().expect("balanced Markdown blocks");
                missing += usize::from(block.has_text && !block.has_citation);
            }
            Event::End(TagEnd::Paragraph) => {
                if paragraphs.pop() == Some(true) {
                    let block = blocks.pop().expect("balanced Markdown paragraphs");
                    missing += usize::from(block.has_text && !block.has_citation);
                }
            }
            Event::Text(_) => {
                if let Some(block) = blocks.last_mut() {
                    let text = &text[range];
                    let mut cursor = 0;
                    for (range, id) in markers(text, square) {
                        block.has_text |= !text[cursor..range.start].trim().is_empty();
                        block.has_citation |= id.is_some() && (!square || link_or_image == 0);
                        cursor = range.end;
                    }
                    block.has_text |= !text[cursor..].trim().is_empty();
                }
            }
            Event::Code(code) => {
                if let Some(block) = blocks.last_mut() {
                    block.has_text |= !code.trim().is_empty();
                }
            }
            _ => {}
        }
    }
    missing
}

pub(in crate::generation) fn resolve(
    text: String,
    invalid_references: bool,
    version: PromptVersion,
    mut link: impl FnMut(usize) -> Result<String, String>,
) -> Result<(String, Warnings), String> {
    let warnings = Warnings {
        missing_blocks: missing_blocks(&text, version),
        invalid_references,
    };
    let edits = inline_markers(&text, version)
        .into_iter()
        .map(|(range, id)| Ok((range, link(id)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let markdown = apply_edits(text, edits);
    validate_text(&markdown)?;
    if markdown.trim().is_empty() {
        return Err("議事録の生成結果が空です".into());
    }
    Ok((markdown, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_preserve_format_and_warn_per_body_block() {
        let version = PromptVersion::CitationIdsV6;
        let text = "# 会議\n\n確認した。{{A1}}{{A2}}\n\n- 実施する。{{A1}}\n- [00:01:14–00:01:25]\n\n| 項目 | 結果 |\n| --- | --- |\n| 点検 | 済み{{A2}} |\n| 工事 | 未定 |\n\n```text\n{{A3}}\n```\n";
        let (text, invalid) = normalize(text.into(), &BTreeSet::from([1, 2]), version);
        assert!(!invalid);
        let (markdown, warnings) = resolve(text, invalid, version, |id| {
            Ok(format!("[引用{id}](audio:00:01:14-00:01:25)"))
        })
        .unwrap();
        assert_eq!(
            warnings,
            Warnings {
                missing_blocks: 2,
                invalid_references: false
            }
        );
        assert!(markdown.contains(
            "確認した。[引用1](audio:00:01:14-00:01:25)[引用2](audio:00:01:14-00:01:25)"
        ));
        assert!(markdown.contains("| 点検 | 済み[引用2](audio:00:01:14-00:01:25) |"));
        assert!(markdown.contains("```text\n{{A3}}\n```"));
    }

    #[test]
    fn citations_remove_untrusted_links_and_markers_without_dropping_prose() {
        let version = PromptVersion::CitationIdsV6;
        let input = "前。{{A0}}{{A02}}{{A3}}{{A9 後。{{A1}} [**点検**](audio:00:00:01-00:00:02) [確認][ref]`{{A2}}`\n\n[ref]: audio:00:01:14-00:01:25\n";
        let (text, invalid) = normalize(input.into(), &BTreeSet::from([1, 2]), version);
        assert!(invalid);
        assert!(
            text.starts_with("前。 後。{{A1}} **点検** 確認\n"),
            "{text:?}"
        );
        let (markdown, warnings) = resolve(text, invalid, version, |_| {
            Ok("[引用](audio:00:01:14-00:01:25)".into())
        })
        .unwrap();
        assert!(!markdown.contains("{{A"));
        assert!(warnings.needs_review());
        assert_eq!(warnings.missing_blocks, 0);
    }

    #[test]
    fn square_citations_follow_curly_citation_rules_in_v7() {
        let version = PromptVersion::CitationIdsV7;
        let source = "# 会議[[A1]]\n\n確認した。[[A1]]{{A2}}[[A1]][[A0]][[A02]][[A3]][[A8][[A9 本文。`[[A1]]`\n\n[点検[[A1]]](https://example.com) ![図[[A2]]](image.png) [**記録[[A1]]**](audio:00:00:01-00:00:02)\n\n```text\n[[A3]]\n```\n";
        let (normalized, invalid) = normalize(source.into(), &BTreeSet::from([1, 2]), version);
        assert!(invalid);
        assert_eq!(
            normalized,
            "# 会議\n\n確認した。[[A1]]{{A2}}[[A1]] 本文。\n\n[点検](https://example.com) ![図](image.png) **記録**\n\n```text\n[[A3]]\n```\n"
        );
        let (markdown, warnings) = resolve(normalized, invalid, version, |id| {
            Ok(format!("[引用{id}](audio:00:01:14-00:01:25)"))
        })
        .unwrap();
        assert!(markdown.contains(concat!(
            "確認した。[引用1](audio:00:01:14-00:01:25)",
            "[引用2](audio:00:01:14-00:01:25)[引用1](audio:00:01:14-00:01:25) 本文。"
        )));
        assert!(markdown.contains("```text\n[[A3]]\n```"));
        assert_eq!(warnings.missing_blocks, 1);
        assert!(warnings.invalid_references);
    }

    #[test]
    fn square_citations_take_precedence_over_inner_shortcut_references() {
        let version = PromptVersion::CitationIdsV7;
        let source = "確認。[[A1]][[A2]] [資料][A2] [不正な再生][A1] [[A1]](https://example.com) [点検[[A1]]](https://example.com) [[A1]](audio:00:00:00-00:00:08)\n\n[A1]: audio:00:00:00-00:00:08\n[A2]: https://example.com\n";
        let (normalized, invalid) = normalize(source.into(), &BTreeSet::from([1]), version);
        assert!(invalid);
        let (markdown, warnings) = resolve(normalized, invalid, version, |id| {
            assert_eq!(id, 1);
            Ok("[引用](audio:00:01:14-00:01:25)".into())
        })
        .unwrap();
        assert!(markdown.starts_with("確認。[引用](audio:00:01:14-00:01:25) [資料][A2] 不正な再生 [A1](https://example.com) [点検](https://example.com) A1\n"), "{markdown:?}");
        assert_eq!(warnings.missing_blocks, 0);
        assert!(warnings.invalid_references);
    }
}
