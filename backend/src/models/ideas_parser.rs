//! Parse Generate Ideas response: start mode (list of 3 lines) or loop mode (structured blocks).

/// Canonical block headers: (exact header text, slot_id). Order matters: more specific first.
const BLOCK_HEADERS: &[(&str, &str)] = &[
    ("**Гипотеза**", "hypothesis"),
    ("Гипотеза", "hypothesis"),
    ("**Что вижу в данных**", "what_i_see"),
    ("Что вижу в данных", "what_i_see"),
    ("**Следующий запрос**", "next_query"),
    ("Следующий запрос", "next_query"),
    ("**След. запрос**", "next_query"),
    ("След. запрос", "next_query"),
    ("**Разведка**", "exploration"),
    ("Разведка", "exploration"),
    ("**Риски**", "risks"),
    ("Риски", "risks"),
    ("**Сигнал**", "signal"),
    ("Сигнал", "signal"),
    ("**Что дальше**", "what_next"),
    ("Что дальше", "what_next"),
];

/// Find all header lines in raw text. Returns (byte_start_of_line, byte_start_of_content_after_header, slot_id)
/// sorted by byte_start_of_line. Only lines whose trim() equals a canonical header (or header + optional colon) count.
fn find_header_lines(raw: &str) -> Vec<(usize, usize, &'static str)> {
    let mut result = Vec::new();
    let mut offset = 0usize;
    for line in raw.split_inclusive('\n') {
        let line_start = offset;
        let trimmed = line.trim();
        for (header, slot_id) in BLOCK_HEADERS {
            let rest = trimmed.get(header.len()..).map(|s| s.trim_start()).unwrap_or("");
            let is_header_line = trimmed == *header
                || (trimmed.starts_with(header) && (rest.is_empty() || rest.starts_with(':')));
            if is_header_line {
                let pos = line.find(header).unwrap_or(0);
                let content_start = line_start + pos + header.len();
                result.push((line_start, content_start, *slot_id));
                break;
            }
        }
        offset += line.len();
    }
    result.sort_by_key(|&(start, _, _)| start);
    result
}

#[derive(Debug, Default)]
pub struct ParsedIdeasBlocks {
    pub hypothesis: Option<String>,
    pub what_i_see: Option<String>,
    pub next_query: Option<String>,
    /// Sub-queries parsed from next_query block (e.g. "Запрос 1", "Запрос 2", or "1.", "2.").
    pub next_queries: Vec<String>,
    /// Quant exploration request: "что нужно выгрузить из данных" before final conclusion. From **Разведка:** or <exploration>.
    pub exploration_request: Option<String>,
    pub risks: Option<String>,
    pub signal: Option<String>,
    pub what_next: Option<String>,
}

/// Extract all structured blocks from loop-mode LLM response.
/// Block boundaries only by header lines (canonical titles on their own line), not by words in text.
pub fn parse_structured_blocks(raw: &str) -> ParsedIdeasBlocks {
    let mut out = ParsedIdeasBlocks::default();
    let headers = find_header_lines(raw);
    let slots = ["hypothesis", "what_i_see", "next_query", "exploration", "risks", "signal", "what_next"];
    for slot in slots {
        let (content_start, end) = match headers
            .iter()
            .position(|(_, _, s)| *s == slot)
        {
            Some(idx) => {
                let (_line_start, content_start, _) = headers[idx];
                let end = headers
                    .get(idx + 1)
                    .map(|(next_line_start, _, _)| *next_line_start)
                    .unwrap_or(raw.len());
                (content_start, end)
            }
            None => continue,
        };
        let text = raw[content_start..end].trim();
        let text = text.strip_prefix(':').map(|s| s.trim()).unwrap_or(text);
        let trimmed = text.trim().to_string();
        if !trimmed.is_empty() {
            match slot {
                "hypothesis" => out.hypothesis = Some(trimmed),
                "what_i_see" => out.what_i_see = Some(trimmed),
                "next_query" => {
                    out.next_query = Some(trimmed.clone());
                    out.next_queries = split_next_query_block(&trimmed);
                    if out.next_queries.is_empty() {
                        out.next_queries = vec![trimmed];
                    }
                }
                "exploration" => out.exploration_request = Some(trimmed),
                "risks" => out.risks = Some(trimmed),
                "signal" => out.signal = Some(trimmed),
                "what_next" => out.what_next = Some(trimmed),
                _ => {}
            }
        }
    }
    // Fallback: extract from <exploration>...</exploration> if not found by header
    if out.exploration_request.is_none() {
        if let Some(start) = raw.find("<exploration>") {
            let content_start = start + "<exploration>".len();
            if let Some(end_tag) = raw[content_start..].find("</exploration>") {
                let content = raw[content_start..content_start + end_tag].trim();
                if !content.is_empty() {
                    out.exploration_request = Some(content.to_string());
                }
            }
        }
    }
    out
}

/// Parse raw LLM response into ideas list and optional next_query block.
/// Start mode (no previous_summary): take first 3 non-empty lines as ideas.
/// Loop mode (has previous_summary): extract "Следующий запрос" block; ideas may be empty or single line.
pub fn parse_ideas_response(
    raw: &str,
    is_loop_mode: bool,
) -> (Vec<String>, Option<String>) {
    if is_loop_mode {
        let blocks = parse_structured_blocks(raw);
        let next_query = blocks.next_query;
        let ideas = if next_query.is_none() {
            first_non_empty_lines(raw, 1)
        } else {
            vec![]
        };
        (ideas, next_query)
    } else {
        let ideas = first_non_empty_lines(raw, 3);
        (ideas, None)
    }
}

/// Take up to `max` non-empty lines, skipping markdown headers and code fences.
fn first_non_empty_lines(raw: &str, max: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(max);
    for line in raw.lines() {
        if out.len() >= max {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') || trimmed.starts_with("```") || trimmed == "---" {
            continue;
        }
        let content = rest_after_num(trimmed).unwrap_or(trimmed);
        if !content.is_empty() {
            out.push(content.to_string());
        }
    }
    out
}

fn rest_after_num(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let num_end = t.find(|c: char| !c.is_ascii_digit())?;
    let after = t[num_end..].trim_start();
    if after.starts_with('.') || after.starts_with(')') {
        Some(after[1..].trim_start())
    } else {
        None
    }
}

/// Extract block "Следующий запрос" (or **Следующий запрос**, След. запрос) until next block (Риски, **Риски**) or end.
/// End markers are matched only at line start (so "учёт рисков" inside the query text does not cut the block).
pub fn extract_next_query_block(raw: &str) -> Option<String> {
    let markers = [
        "**Следующий запрос**",
        "Следующий запрос",
        "**След. запрос**",
        "След. запрос",
    ];
    let end_markers = ["Риски", "**Риски**", "Сигнал", "**Сигнал**", "Гипотеза", "**Гипотеза**"];
    let mut start = None;
    for m in &markers {
        if let Some(pos) = raw.find(m) {
            let after_marker = pos + m.len();
            start = Some(after_marker);
            break;
        }
    }
    let after = start?;
    let rest = raw[after..].trim_start();
    let rest = rest.strip_prefix(':').map(|s| s.trim_start()).unwrap_or(rest);
    // Find end: first line that (trimmed) equals or starts with an end-marker, so text like "учёт рисков" does not cut
    let mut end = rest.len();
    let mut line_start = 0usize;
    for line in rest.split('\n') {
        let trimmed = line.trim_start();
        let is_end_line = end_markers.iter().any(|m| {
            trimmed == *m || (trimmed.starts_with(m) && (trimmed.len() == m.len() || trimmed[m.len()..].trim_start().is_empty()))
        });
        if is_end_line {
            end = line_start;
            break;
        }
        line_start += line.len() + 1; // +1 for \n
    }
    let block = rest[..end.min(rest.len())].trim();
    if block.is_empty() {
        None
    } else {
        Some(block.to_string())
    }
}

/// Returns true if line (after trim) starts a sub-query marker.
/// Recognizes: "**Запрос N**", "*   **Запрос N**", or "Запрос N:" (without bold).
pub fn is_sub_query_marker(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("**Запрос ") && t.contains("**") {
        return true;
    }
    if t.starts_with('*') {
        let rest = t.trim_start_matches('*').trim_start();
        if rest.starts_with("**Запрос ") && rest.contains("**") {
            return true;
        }
    }
    // "Запрос 1:", "Запрос 2:" without bold
    if t.starts_with("Запрос ") {
        let rest = t["Запрос ".len()..].trim_start();
        if rest.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            if rest.chars().skip(1).take(1).any(|c| c == ':' || c == ')') {
                return true;
            }
            let digits_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            if digits_end < rest.len() && rest[digits_end..].trim_start().starts_with(':') {
                return true;
            }
        }
    }
    false
}

/// Content after the marker on a line (e.g. "*   **Запрос 1:** text" -> "text", "Запрос 1: text" -> "text").
fn content_after_marker(line: &str) -> &str {
    let t = line.trim();
    // "Запрос 1:" or "Запрос 2):" — content after colon
    if t.starts_with("Запрос ") {
        let rest = t["Запрос ".len()..].trim_start();
        if rest.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            let digits_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            let after_num = rest[digits_end..].trim_start();
            if after_num.starts_with(':') {
                return after_num[1..].trim_start();
            }
            if after_num.starts_with("):") {
                return after_num[2..].trim_start();
            }
        }
    }
    if t.starts_with('*') {
        let rest = t.trim_start_matches('*').trim_start();
        if let Some(idx) = rest.find("**") {
            let after_bold = rest[idx + 2..].trim_start();
            if let Some(colon) = after_bold.find(":**") {
                return after_bold[colon + 3..].trim_start();
            }
            if let Some(colon) = after_bold.find(':') {
                return after_bold[colon + 1..].trim_start();
            }
            return after_bold;
        }
    }
    if t.starts_with("**Запрос ") {
        if let Some(idx) = t.find("**") {
            let after_first = t[idx + 2..].trim_start();
            if let Some(idx2) = after_first.find("**") {
                let after_second = after_first[idx2 + 2..].trim_start();
                if let Some(colon) = after_second.find(":**") {
                    return after_second[colon + 3..].trim_start();
                }
                return after_second.trim_start_matches(':').trim_start();
            }
            if let Some(colon) = after_first.find(":**") {
                return after_first[colon + 3..].trim_start();
            }
            return after_first.trim_start_matches(':').trim_start();
        }
    }
    if t.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
        for (byte_off, c) in t.char_indices() {
            if c == '.' {
                let after = byte_off + c.len_utf8();
                return if after <= t.len() {
                    t[after..].trim_start()
                } else {
                    t
                };
            }
            if !c.is_ascii_digit() {
                break;
            }
        }
    }
    t
}

/// Split "Следующий запрос" block into sub-queries by markers like "*   **Запрос 1**", "**Запрос 2**", or "1.", "2.".
/// If no markers found, returns a single element (trimmed content) or empty vec if content is empty.
/// Also splits by "Запрос N:" / "**Запрос N**:" when they appear in the middle of a line (LLM often puts intro and Запрос 1 on one line).
pub fn split_next_query_block(content: &str) -> Vec<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return vec![];
    }

    // First try: find "Запрос 1:", "Запрос 2:", "**Запрос 1**:" etc. anywhere in text (mid-line too)
    let inline = split_by_inline_query_markers(trimmed);
    if inline.len() >= 2 {
        return inline;
    }

    let mut result = Vec::new();
    let mut current = String::new();
    let mut seen_any_marker = false;

    for line in trimmed.lines() {
        let trimmed_line = line.trim();
        if is_sub_query_marker(trimmed_line) {
            if seen_any_marker && !current.is_empty() {
                result.push(current.trim().to_string());
            }
            current.clear();
            seen_any_marker = true;
            let rest = content_after_marker(line);
            if !rest.is_empty() {
                current = rest.to_string();
            }
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
        }
    }
    if seen_any_marker && !current.is_empty() {
        result.push(current.trim().to_string());
    }
    if result.is_empty() && !trimmed.is_empty() {
        result.push(trimmed.to_string());
    }
    result
}

/// Find "Запрос N:" or "**Запрос N**:" anywhere in content; return (marker_start_byte, content_start_byte) for each.
fn find_inline_query_markers(content: &str) -> Vec<(usize, usize)> {
    const PREFIX_PLAIN: &str = "Запрос ";
    const PREFIX_BOLD: &str = "**Запрос ";
    let mut result = Vec::new();
    let mut search_start = 0;
    while search_start < content.len() {
        let found_bold = content[search_start..].find(PREFIX_BOLD);
        let found_plain = content[search_start..].find(PREFIX_PLAIN);
        let (pos, use_bold) = match (found_bold, found_plain) {
            (Some(b), Some(p)) => {
                if b <= p {
                    (search_start + b, true)
                } else {
                    (search_start + p, false)
                }
            }
            (Some(b), None) => (search_start + b, true),
            (None, Some(p)) => (search_start + p, false),
            (None, None) => break,
        };
        let prefix_len = if use_bold {
            PREFIX_BOLD.len()
        } else {
            PREFIX_PLAIN.len()
        };
        let after_prefix = &content[pos + prefix_len..];
        let digits_end = after_prefix
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_digit())
            .last()
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        if digits_end == 0 {
            search_start = pos + 1;
            continue;
        }
        let rest = after_prefix[digits_end..].trim_start();
        let (suffix_byte_len, ok) = if use_bold {
            if let Some(i) = rest.find(":**") {
                let after = &rest[i + 3..];
                let skip_spaces = after.len() - after.trim_start().len();
                (i + 3 + skip_spaces, true)
            } else if let Some(i) = rest.find(':') {
                let after = &rest[i + 1..];
                let skip_spaces = after.len() - after.trim_start().len();
                (i + 1 + skip_spaces, true)
            } else if rest.starts_with("**") {
                (2, true)
            } else {
                (0, false)
            }
        } else {
            if rest.starts_with("):") {
                let i = rest.find("):").unwrap_or(0);
                let after = &rest[i + 2..];
                let skip_spaces = after.len() - after.trim_start().len();
                (i + 2 + skip_spaces, true)
            } else if rest.starts_with(':') {
                let after = &rest[1..];
                let skip_spaces = after.len() - after.trim_start().len();
                (1 + skip_spaces, true)
            } else {
                (0, false)
            }
        };
        if !ok {
            search_start = pos + 1;
            continue;
        }
        let marker_content_start = pos + prefix_len + digits_end + suffix_byte_len;
        let content_start = content[marker_content_start..]
            .find(|c: char| !c.is_whitespace())
            .map(|i| marker_content_start + i)
            .unwrap_or(content.len());
        result.push((pos, content_start));
        search_start = content_start;
    }
    result
}

/// Split content by "Запрос N:" markers found anywhere in text; return list of query texts (trimmed).
fn split_by_inline_query_markers(content: &str) -> Vec<String> {
    let markers = find_inline_query_markers(content);
    if markers.is_empty() {
        return vec![];
    }
    let mut out = Vec::with_capacity(markers.len());
    for (i, &(_, start)) in markers.iter().enumerate() {
        let end = markers
            .get(i + 1)
            .map(|(next_start, _)| *next_start)
            .unwrap_or(content.len());
        let mut text = content[start..end].trim();
        // Убрать хвост вида "\n*   " перед следующим маркером (остаток списка)
        if let Some(last_nl) = text.rfind('\n') {
            let after_nl = text[last_nl + 1..].trim();
            if after_nl.chars().all(|c| c == '*' || c.is_whitespace()) {
                text = text[..last_nl].trim_end();
            }
        }
        if !text.is_empty() {
            out.push(text.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_start_three_lines() {
        let raw = "line1\nline2\nline3";
        let (ideas, next) = parse_ideas_response(raw, false);
        assert_eq!(ideas.len(), 3);
        assert_eq!(ideas[0], "line1");
        assert_eq!(ideas[1], "line2");
        assert_eq!(ideas[2], "line3");
        assert!(next.is_none());
    }

    #[test]
    fn test_parse_start_skips_empty_and_headers() {
        let raw = "\n\n# Header\n\n  idea one  \n\n  idea two  \n  idea three  ";
        let (ideas, _) = parse_ideas_response(raw, false);
        assert_eq!(ideas.len(), 3);
        assert_eq!(ideas[0], "idea one");
        assert_eq!(ideas[1], "idea two");
        assert_eq!(ideas[2], "idea three");
    }

    #[test]
    fn test_extract_next_query() {
        let raw = "**Следующий запрос**\nВыгрузи корреляцию\n\n**Риски**\nНет данных";
        let (_, next) = parse_ideas_response(raw, true);
        assert_eq!(next.as_deref(), Some("Выгрузи корреляцию"));
    }

    #[test]
    fn test_extract_next_query_bold() {
        let raw = "Следующий запрос\nВыгрузи по тикерам за день\n\nРиски";
        let next = extract_next_query_block(raw);
        assert_eq!(next.as_deref(), Some("Выгрузи по тикерам за день"));
    }

    #[test]
    fn test_extract_next_query_risks_in_text_not_cut() {
        let raw = "**Следующий запрос**\nВыгрузи по тикерам топ-10. Учёт рисков не требуется.\n\n**Риски**\nНет.";
        let next = extract_next_query_block(raw);
        assert_eq!(
            next.as_deref(),
            Some("Выгрузи по тикерам топ-10. Учёт рисков не требуется.")
        );
    }

    #[test]
    fn test_parse_structured_blocks_all_five() {
        let raw = "**Гипотеза**\nПроверяем спред.\n\n**Что вижу в данных**\nНорма.\n\n**Следующий запрос**\nВыгрузи за неделю.\n\n**Риски**\nНет.\n\n**Сигнал**\nПокупать при X.";
        let b = parse_structured_blocks(raw);
        assert_eq!(b.hypothesis.as_deref(), Some("Проверяем спред."));
        assert_eq!(b.what_i_see.as_deref(), Some("Норма."));
        assert_eq!(b.next_query.as_deref(), Some("Выгрузи за неделю."));
        assert_eq!(b.risks.as_deref(), Some("Нет."));
        assert_eq!(b.signal.as_deref(), Some("Покупать при X."));
    }

    #[test]
    fn test_parse_structured_blocks_without_signal() {
        let raw = "Гипотеза\nИдея.\n\nЧто вижу в данных\nДанные.\n\nСледующий запрос\nЗапрос.\n\nРиски\nРиск.";
        let b = parse_structured_blocks(raw);
        assert!(b.hypothesis.is_some());
        assert!(b.next_query.as_deref() == Some("Запрос."));
        assert!(b.signal.is_none());
    }

    #[test]
    fn test_parse_structured_blocks_empty_blocks() {
        let raw = "**Гипотеза**\n\n**Следующий запрос**\nВыгрузи\n\n**Риски**";
        let b = parse_structured_blocks(raw);
        assert!(b.hypothesis.as_deref().map(|s| s.is_empty()).unwrap_or(true) || b.hypothesis.is_none());
        assert_eq!(b.next_query.as_deref(), Some("Выгрузи"));
    }

    #[test]
    fn test_structural_risks_and_signal_in_text() {
        let raw = "**Следующий запрос**\nВыгрузи по тикерам топ-10. Учёт рисков не требуется. Сигнал на вход при imbalance > 0.4.\n\n**Риски**\nНет.";
        let b = parse_structured_blocks(raw);
        assert!(b.next_query.as_ref().map(|q| q.contains("Учёт рисков")).unwrap_or(false));
        assert!(b.next_query.as_ref().map(|q| q.contains("Сигнал на вход")).unwrap_or(false));
    }

    #[test]
    fn test_split_next_query_block_single_no_marker() {
        let content = "Выгрузи корреляцию за неделю";
        let got = split_next_query_block(content);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0], "Выгрузи корреляцию за неделю");
    }

    #[test]
    fn test_split_next_query_block_two_markers() {
        let content = r#"*   **Запрос 1 (Фильтрация):** Выгрузи по тикерам за неделю
*   **Запрос 2 (По тикеру):** Дай один тикер SBER"#;
        let got = split_next_query_block(content);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], "Выгрузи по тикерам за неделю");
        assert_eq!(got[1], "Дай один тикер SBER");
    }

    #[test]
    fn test_split_next_query_block_numbered_list() {
        let content = "1. First query here\n2. Second query here";
        let got = split_next_query_block(content);
        assert_eq!(got.len(), 1, "bare 1./2. are not sub-query markers, one block");
        assert_eq!(got[0], content);
    }

    #[test]
    fn test_split_next_query_block_запрос_1_2_without_bold() {
        let content = "Запрос 1: Агрегированная статистика по всем тикерам за 3 дня.\nЗапрос 2: Детальный срез по топ-10 тикеров за вчера.";
        let got = split_next_query_block(content);
        assert_eq!(got.len(), 2);
        assert!(got[0].starts_with("Агрегированная"));
        assert!(got[1].starts_with("Детальный"));
    }

    #[test]
    fn test_split_next_query_block_запрос_1_mid_line() {
        let content = "Нужно выгрузить данные для построения кластеров. Запрос 1: Выгрузи сырые метрики market_data_metrics за 3 дня.\nЗапрос 2: Выгрузи данные по тикерам топ-5 секторов.";
        let got = split_next_query_block(content);
        assert_eq!(got.len(), 2, "должны распознаться оба запроса при Запрос 1 в середине строки");
        assert!(got[0].starts_with("Выгрузи сырые метрики"));
        assert!(got[1].starts_with("Выгрузи данные по тикерам"));
    }

    #[test]
    fn test_parse_structured_blocks_next_queries() {
        let raw = "**Следующий запрос**\n*   **Запрос 1:** A\n*   **Запрос 2:** B\n\n**Риски**\nНет.";
        let b = parse_structured_blocks(raw);
        assert_eq!(b.next_query.as_deref(), Some("*   **Запрос 1:** A\n*   **Запрос 2:** B"));
        assert_eq!(b.next_queries.len(), 2);
        assert_eq!(b.next_queries[0], "A");
        assert_eq!(b.next_queries[1], "B");
    }

    #[test]
    fn test_parse_structured_blocks_what_next() {
        let raw = "**Гипотеза**\nИдея.\n\n**Что вижу в данных**\nДанные.\n\n**Следующий запрос**\nВыгрузи.\n\n**Риски**\nНет.\n\n**Что дальше**\n\nСценарий: нефть остынет — возврат в проданные секторы. Действовать по ситуации.";
        let b = parse_structured_blocks(raw);
        assert_eq!(b.what_next.as_deref(), Some("Сценарий: нефть остынет — возврат в проданные секторы. Действовать по ситуации."));
    }

    #[test]
    fn test_parse_structured_blocks_exploration_request() {
        // Via <exploration> tag (fallback)
        let raw_tag = "x <exploration>hello</exploration> y";
        let b_tag = parse_structured_blocks(raw_tag);
        assert_eq!(b_tag.exploration_request.as_deref(), Some("hello"));
        let raw_cyr = "Prefix <exploration>по всем тикерам мин/макс spread_bps</exploration> suffix";
        let b_cyr = parse_structured_blocks(raw_cyr);
        assert_eq!(b_cyr.exploration_request.as_deref(), Some("по всем тикерам мин/макс spread_bps"));
        // Via header **Разведка** on its own line
        let raw = "**Разведка**\nпо всем тикерам мин/макс spread_bps\n\n**Риски**\nНет.";
        let b = parse_structured_blocks(raw);
        assert_eq!(b.exploration_request.as_deref(), Some("по всем тикерам мин/макс spread_bps"));
    }
}
