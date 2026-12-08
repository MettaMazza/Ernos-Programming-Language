/// Multilingual ErnosPlain — language detection, Unicode punctuation normalization,
/// and locale keyword/phrase normalization for all 10 major world languages.
///
/// Both `ernos` (this module) and self-hosted `epc` (`ep_i18n.ep`) share the exact
/// same rules generated from `i18n/languages.json`.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::i18n_tables::{EmitProfile, I18nRule, LangSpec, RuleMode, LANGUAGES};
use crate::lexer::{is_unicode_ident_continue, is_unicode_ident_start};

pub fn all_languages() -> &'static [LangSpec] {
    LANGUAGES
}

pub fn find_language(code_or_alias: &str) -> Option<&'static LangSpec> {
    let key = code_or_alias.trim().to_lowercase();
    for lang in LANGUAGES {
        if lang.code == key {
            return Some(lang);
        }
        for &alias in lang.aliases {
            if alias.to_lowercase() == key {
                return Some(lang);
            }
        }
    }
    None
}

pub fn emit_profile(code: &str) -> &'static EmitProfile {
    find_language(code)
        .map(|l| &l.emit)
        .unwrap_or(&LANGUAGES[0].emit)
}

pub fn lang_spec(code: &str) -> &'static LangSpec {
    find_language(code).unwrap_or(&LANGUAGES[0])
}

fn is_header_prefix(word: &str) -> bool {
    let low = word.to_lowercase();
    for lang in LANGUAGES {
        for &hp in lang.header_prefixes {
            if hp == low {
                return true;
            }
        }
    }
    false
}

/// Inspect the first non-empty line for either:
///   - `# lang: <code>` / `# language: <code>` (comment header, kept as-is)
///   - `<Prefix>: <lang>.` (natural prose header, e.g. `Idioma: español.` or `语言: 中文。`)
/// Returns `(lang_code, strip_header_line_index)` where `strip_header_line_index` is
/// `Some(line_idx)` if a natural prose header line should be commented out to keep line numbers.
pub fn detect_header_language(source: &str) -> Option<(&'static str, Option<usize>)> {
    for (idx, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Comment form: `# lang: es` or `# language: spanish`
        if let Some(rest) = trimmed.strip_prefix('#') {
            let r = rest.trim();
            if let Some((lhs, rhs)) = split_colon_pair(r) {
                let l = lhs.trim().to_lowercase();
                if l == "lang" || l == "language" || is_header_prefix(&l) {
                    let val = strip_trailing_sentence_punct(rhs.trim());
                    if let Some(spec) = find_language(val) {
                        return Some((spec.code, None));
                    }
                }
            }
            // Keep scanning past leading comments (e.g. copyright/shebang) up to first 5 lines
            if idx >= 4 {
                return None;
            }
            continue;
        }
        // Natural Fluid Prose header: `Idioma: español.` / `语言：中文。` / `भाषा: हिंदी।`
        if let Some((lhs, rhs)) = split_colon_pair(trimmed) {
            if is_header_prefix(lhs.trim()) {
                let val = strip_trailing_sentence_punct(rhs.trim());
                if let Some(spec) = find_language(val) {
                    return Some((spec.code, Some(idx)));
                }
            }
        }
        return None;
    }
    None
}

fn split_colon_pair(s: &str) -> Option<(&str, &str)> {
    for (i, ch) in s.char_indices() {
        if ch == ':' || ch == '：' {
            return Some((&s[..i], &s[i + ch.len_utf8()..]));
        }
    }
    None
}

fn strip_trailing_sentence_punct(s: &str) -> &str {
    s.trim_end_matches(|c| matches!(c, '.' | '。' | '।' | ';' | '；'))
        .trim()
}

/// Automatically detect non-Latin script languages from code outside comments and string literals.
/// English/Latin scripts default to `"en"` unless an explicit header or `--lang` flag is given.
pub fn detect_script_language(source: &str) -> &'static str {
    let chars: Vec<char> = source.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut has_han = false;
    let mut has_deva = false;
    let mut has_arabic = false;
    let mut has_cyrillic = false;

    while i < n {
        let c = chars[i];
        // Skip comments
        if c == '#' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Skip string literals (including triple-quoted)
        if c == '"' {
            let is_triple = i + 2 < n && chars[i + 1] == '"' && chars[i + 2] == '"';
            if is_triple {
                i += 3;
                while i + 2 < n {
                    if chars[i] == '"' && chars[i + 1] == '"' && chars[i + 2] == '"' {
                        i += 3;
                        break;
                    }
                    i += 1;
                }
            } else {
                i += 1;
                while i < n {
                    if chars[i] == '\\' {
                        i += 2;
                        continue;
                    }
                    if chars[i] == '"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            continue;
        }
        match c {
            '\u{3040}'..='\u{30FF}' => return "ja",
            '\u{0900}'..='\u{097F}' => has_deva = true,
            '\u{0600}'..='\u{06FF}' => has_arabic = true,
            '\u{0400}'..='\u{04FF}' => has_cyrillic = true,
            '\u{4E00}'..='\u{9FFF}' => has_han = true,
            _ => {}
        }
        i += 1;
    }

    if has_deva {
        "hi"
    } else if has_arabic {
        "ar"
    } else if has_cyrillic {
        "ru"
    } else if has_han {
        "zh"
    } else {
        "en"
    }
}

/// Detect the effective language for `source`, honoring an optional explicit `--lang` override.
pub fn detect_language(source: &str, lang_override: Option<&str>) -> (&'static str, Option<usize>) {
    let header = detect_header_language(source);
    if let Some(ov) = lang_override {
        if let Some(spec) = find_language(ov) {
            return (spec.code, header.and_then(|(_, line)| line));
        }
    }
    if let Some((code, strip_line)) = header {
        return (code, strip_line);
    }
    (detect_script_language(source), None)
}

fn rule_index_for(code: &'static str) -> &'static HashMap<String, Vec<&'static I18nRule>> {
    static CACHE: OnceLock<HashMap<&'static str, HashMap<String, Vec<&'static I18nRule>>>> = OnceLock::new();
    let all = CACHE.get_or_init(|| {
        let mut outer = HashMap::new();
        for lang in LANGUAGES {
            let mut m: HashMap<String, Vec<&'static I18nRule>> = HashMap::new();
            for rule in lang.rules {
                if let Some(&first) = rule.words.first() {
                    let key = if lang.cased && rule.mode != RuleMode::Type {
                        first.to_lowercase()
                    } else {
                        first.to_string()
                    };
                    m.entry(key).or_default().push(rule);
                }
            }
            outer.insert(lang.code, m);
        }
        outer
    });
    all.get(code).unwrap_or_else(|| all.get("en").unwrap())
}

#[derive(Debug, Clone)]
enum Chunk {
    Space(String),
    Word(String),
    Number(String),
    StringLit(String),
    Punct(char),
    Comment(String),
}

fn normalize_digit(c: char) -> Option<char> {
    let cp = c as u32;
    if (0xFF10..=0xFF19).contains(&cp) {
        return char::from_u32('0' as u32 + (cp - 0xFF10));
    }
    if (0x0660..=0x0669).contains(&cp) {
        return char::from_u32('0' as u32 + (cp - 0x0660));
    }
    if (0x0966..=0x096F).contains(&cp) {
        return char::from_u32('0' as u32 + (cp - 0x0966));
    }
    None
}

fn map_localized_punct(c: char) -> Option<char> {
    match c {
        '。' | '।' => Some('.'),
        '，' | '、' | '،' => Some(','),
        '：' => Some(':'),
        '；' | '؛' => Some(';'),
        '（' => Some('('),
        '）' => Some(')'),
        '【' | '［' => Some('['),
        '】' | '］' => Some(']'),
        _ => None,
    }
}

fn is_localized_space(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\u{3000}' || c == '\u{00A0}'
}

/// Normalize an ErnosPlain source file from any supported language into canonical
/// English ErnosPlain while preserving indentation, line numbers, comments, strings,
/// f-string literals, and Unicode identifiers.
pub fn normalize_source(source: &str, lang_override: Option<&str>) -> (String, &'static str) {
    let (lang_code, strip_header_line) = detect_language(source, lang_override);
    if lang_code == "en" && strip_header_line.is_none() {
        return (source.to_string(), "en");
    }

    let spec = lang_spec(lang_code);
    let mut out = String::with_capacity(source.len() + 64);

    // Handle triple-quoted strings across lines safely by scanning the full text
    // line-by-line while tracking triple-quote state.
    let mut in_triple = false;
    let lines: Vec<&str> = source.split('\n').collect();
    for (line_idx, raw_line) in lines.iter().enumerate() {
        if line_idx > 0 {
            out.push('\n');
        }
        let has_cr = raw_line.ends_with('\r');
        let line = if has_cr { &raw_line[..raw_line.len() - 1] } else { raw_line };

        if strip_header_line == Some(line_idx) {
            out.push_str(&format!("# lang: {}", lang_code));
            if has_cr {
                out.push('\r');
            }
            continue;
        }

        if lang_code == "en" {
            out.push_str(line);
            if has_cr {
                out.push('\r');
            }
            continue;
        }

        if in_triple {
            out.push_str(line);
            if count_unescaped_triple_quotes(line) % 2 == 1 {
                in_triple = false;
            }
            if has_cr {
                out.push('\r');
            }
            continue;
        }

        let (norm_line, ended_in_triple) = normalize_code_line(line, spec);
        in_triple = ended_in_triple;
        out.push_str(&norm_line);
        if has_cr {
            out.push('\r');
        }
    }

    (out, lang_code)
}

fn count_unescaped_triple_quotes(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut count = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
            count += 1;
            i += 3;
            continue;
        }
        i += 1;
    }
    count
}

fn normalize_code_line(line: &str, spec: &'static LangSpec) -> (String, bool) {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut ended_in_triple = false;

    // Preserve exact leading indentation (converting fullwidth spaces to ASCII spaces)
    let mut lead = String::new();
    while i < n && is_localized_space(chars[i]) {
        if chars[i] == '\t' {
            lead.push('\t');
        } else {
            lead.push(' ');
        }
        i += 1;
    }
    if !lead.is_empty() {
        chunks.push(Chunk::Space(lead));
    }

    while i < n {
        let c = chars[i];
        if is_localized_space(c) {
            let mut sp = String::new();
            while i < n && is_localized_space(chars[i]) {
                sp.push(' ');
                i += 1;
            }
            chunks.push(Chunk::Space(sp));
            continue;
        }
        if c == '#' {
            let rest: String = chars[i..].iter().collect();
            chunks.push(Chunk::Comment(rest));
            break;
        }
        if c == '"' {
            // Check if preceded by f-string marker `f`
            let is_fstring = match chunks.last() {
                Some(Chunk::Word(w)) if w == "f" => true,
                _ => false,
            };
            // Triple-quoted string?
            if i + 2 < n && chars[i + 1] == '"' && chars[i + 2] == '"' {
                let mut s = String::from("\"\"\"");
                i += 3;
                let mut closed = false;
                while i < n {
                    if chars[i] == '\\' && i + 1 < n {
                        s.push(chars[i]);
                        s.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if i + 2 < n && chars[i] == '"' && chars[i + 1] == '"' && chars[i + 2] == '"' {
                        s.push_str("\"\"\"");
                        i += 3;
                        closed = true;
                        break;
                    }
                    s.push(chars[i]);
                    i += 1;
                }
                if !closed {
                    ended_in_triple = true;
                }
                chunks.push(Chunk::StringLit(s));
                continue;
            }
            // Regular or f-string literal
            let mut s = String::from("\"");
            i += 1;
            while i < n {
                if chars[i] == '\\' && i + 1 < n {
                    s.push(chars[i]);
                    s.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    s.push('"');
                    i += 1;
                    break;
                }
                if is_fstring && chars[i] == '{' {
                    s.push('{');
                    i += 1;
                    let mut depth = 1usize;
                    let mut expr_src = String::new();
                    while i < n && depth > 0 {
                        if chars[i] == '"' {
                            expr_src.push('"');
                            i += 1;
                            while i < n {
                                expr_src.push(chars[i]);
                                if chars[i] == '\\' && i + 1 < n {
                                    i += 1;
                                    expr_src.push(chars[i]);
                                    i += 1;
                                    continue;
                                }
                                let end = chars[i] == '"';
                                i += 1;
                                if end {
                                    break;
                                }
                            }
                            continue;
                        }
                        if chars[i] == '{' {
                            depth += 1;
                            expr_src.push('{');
                            i += 1;
                        } else if chars[i] == '}' {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                            expr_src.push('}');
                            i += 1;
                        } else {
                            expr_src.push(chars[i]);
                            i += 1;
                        }
                    }
                    let (norm_expr, _) = normalize_expr_fragment(&expr_src, spec);
                    s.push_str(&norm_expr);
                    s.push('}');
                    continue;
                }
                s.push(chars[i]);
                i += 1;
            }
            chunks.push(Chunk::StringLit(s));
            continue;
        }
        // Possessive `'s` kept intact
        if c == '\'' && i + 1 < n && chars[i + 1] == 's'
            && (i + 2 >= n || !is_unicode_ident_continue(chars[i + 2]))
        {
            chunks.push(Chunk::Punct('\''));
            i += 2;
            continue;
        }
        if let Some(p) = map_localized_punct(c) {
            chunks.push(Chunk::Punct(p));
            // Ensure sentence period `。`/`।` followed directly by next statement gets a separating space
            if p == '.' && i + 1 < n && !is_localized_space(chars[i + 1]) && chars[i + 1] != '#' {
                chunks.push(Chunk::Space(" ".to_string()));
            }
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || normalize_digit(c).is_some() {
            let mut num = String::new();
            while i < n {
                if chars[i].is_ascii_digit() {
                    num.push(chars[i]);
                    i += 1;
                } else if let Some(d) = normalize_digit(chars[i]) {
                    num.push(d);
                    i += 1;
                } else {
                    break;
                }
            }
            chunks.push(Chunk::Number(num));
            continue;
        }
        if is_unicode_ident_start(c) {
            let mut w = String::new();
            while i < n && is_unicode_ident_continue(chars[i]) {
                w.push(chars[i]);
                i += 1;
            }
            chunks.push(Chunk::Word(w));
            continue;
        }
        chunks.push(Chunk::Punct(c));
        i += 1;
    }

    let rendered = rewrite_chunks(&chunks, spec, false);
    (rendered, ended_in_triple)
}

fn normalize_expr_fragment(expr_src: &str, spec: &'static LangSpec) -> (String, bool) {
    let chars: Vec<char> = expr_src.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut chunks: Vec<Chunk> = Vec::new();
    while i < n {
        let c = chars[i];
        if is_localized_space(c) {
            chunks.push(Chunk::Space(" ".to_string()));
            while i < n && is_localized_space(chars[i]) {
                i += 1;
            }
            continue;
        }
        if c == '"' {
            let mut st = String::from("\"");
            i += 1;
            while i < n {
                st.push(chars[i]);
                if chars[i] == '\\' && i + 1 < n {
                    i += 1;
                    st.push(chars[i]);
                    i += 1;
                    continue;
                }
                let end = chars[i] == '"';
                i += 1;
                if end {
                    break;
                }
            }
            chunks.push(Chunk::StringLit(st));
            continue;
        }
        if let Some(p) = map_localized_punct(c) {
            chunks.push(Chunk::Punct(p));
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || normalize_digit(c).is_some() {
            let mut num = String::new();
            while i < n {
                if chars[i].is_ascii_digit() {
                    num.push(chars[i]);
                    i += 1;
                } else if let Some(d) = normalize_digit(chars[i]) {
                    num.push(d);
                    i += 1;
                } else {
                    break;
                }
            }
            chunks.push(Chunk::Number(num));
            continue;
        }
        if is_unicode_ident_start(c) {
            let mut w = String::new();
            while i < n && is_unicode_ident_continue(chars[i]) {
                w.push(chars[i]);
                i += 1;
            }
            chunks.push(Chunk::Word(w));
            continue;
        }
        chunks.push(Chunk::Punct(c));
        i += 1;
    }
    (rewrite_chunks(&chunks, spec, true), false)
}

fn next_non_space_idx(chunks: &[Chunk], mut idx: usize) -> Option<usize> {
    while idx < chunks.len() {
        if !matches!(chunks[idx], Chunk::Space(_)) {
            return Some(idx);
        }
        idx += 1;
    }
    None
}

fn is_value_producing_replacement(rep: &str) -> bool {
    matches!(
        rep,
        "yes"
            | "no"
            | "me"
            | "channel"
            | "an empty list"
            | "an empty map"
            | "To start"
            | "Number"
            | "Decimal"
            | "Text"
            | "Flag"
            | "List"
    )
}

fn is_decl_intro_replacement(rep: &str) -> bool {
    matches!(
        rep,
        "Let"
            | "Change"
            | "Increase"
            | "Decrease"
            | "For each"
            | "To"
            | "Async To"
            | "define"
            | "async define"
            | "external define"
            | "define trait"
            | "implement"
            | "A"
            | "When"
    )
}

fn is_sig_header_replacement(rep: &str) -> bool {
    matches!(
        rep,
        "To" | "To start" | "Async To" | "define" | "async define" | "external define" | "define trait" | "A"
    )
}

fn is_inline_comma_stmt_replacement(rep: &str) -> bool {
    matches!(
        rep,
        "If" | "Otherwise if" | "Otherwise" | "When" | "Repeat" | "Repeat while" | "For each" | "To" | "To start" | "Async To"
    )
}

fn rewrite_chunks(chunks: &[Chunk], spec: &'static LangSpec, expr_only: bool) -> String {
    let index = rule_index_for(spec.code);
    let mut out = String::new();
    let mut i = 0;

    let mut at_stmt_start = !expr_only;
    let mut after_inline_comma = false;
    let mut after_comma = false;
    let mut prev_was_value = false;
    let mut after_dot = false;
    let mut expect_decl_name = false;
    let mut in_let_var = false;
    let mut just_saw_let_var = false;
    let mut in_type_pos = false;
    let mut in_sig_header = false;
    let mut line_allows_inline_comma = false;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;

    while i < chunks.len() {
        match &chunks[i] {
            Chunk::Space(sp) => {
                out.push_str(sp);
                i += 1;
            }
            Chunk::Comment(cm) => {
                out.push_str(cm);
                i += 1;
            }
            Chunk::StringLit(st) => {
                out.push_str(st);
                at_stmt_start = false;
                after_inline_comma = false;
                after_comma = false;
                prev_was_value = true;
                after_dot = false;
                expect_decl_name = false;
                just_saw_let_var = false;
                in_type_pos = false;
                i += 1;
            }
            Chunk::Number(num) => {
                out.push_str(num);
                at_stmt_start = false;
                after_inline_comma = false;
                after_comma = false;
                prev_was_value = true;
                after_dot = false;
                expect_decl_name = false;
                just_saw_let_var = false;
                in_type_pos = false;
                i += 1;
            }
            Chunk::Punct(p) => {
                if *p == '\'' {
                    out.push_str("'s");
                    after_dot = true;
                    prev_was_value = false;
                    at_stmt_start = false;
                    after_comma = false;
                    in_type_pos = false;
                    i += 1;
                    continue;
                }
                out.push(*p);
                after_comma = false;
                match *p {
                    '.' => {
                        let is_period = match chunks.get(i + 1) {
                            None => true,
                            Some(Chunk::Space(_) | Chunk::Comment(_)) => true,
                            _ => false,
                        };
                        if is_period {
                            at_stmt_start = !expr_only;
                            after_inline_comma = false;
                            prev_was_value = false;
                            after_dot = false;
                            expect_decl_name = false;
                            in_let_var = false;
                            just_saw_let_var = false;
                            in_type_pos = false;
                            in_sig_header = false;
                            line_allows_inline_comma = false;
                        } else {
                            after_dot = true;
                            prev_was_value = false;
                            at_stmt_start = false;
                            after_inline_comma = false;
                            in_type_pos = false;
                        }
                    }
                    ':' | ';' => {
                        at_stmt_start = !expr_only;
                        after_inline_comma = false;
                        prev_was_value = false;
                        after_dot = false;
                        expect_decl_name = false;
                        in_let_var = false;
                        just_saw_let_var = false;
                        in_type_pos = false;
                        in_sig_header = false;
                        line_allows_inline_comma = false;
                    }
                    '(' => {
                        paren_depth += 1;
                        prev_was_value = false;
                        after_dot = false;
                        expect_decl_name = false;
                        // In `To f with x (Type)` or `A S has f (Type)`: `(<SingleWord>)` is type position
                        if in_sig_header {
                            if let Some(n1) = next_non_space_idx(chunks, i + 1) {
                                if matches!(chunks[n1], Chunk::Word(_)) {
                                    if let Some(n2) = next_non_space_idx(chunks, n1 + 1) {
                                        if matches!(chunks[n2], Chunk::Punct(')')) {
                                            in_type_pos = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    ')' => {
                        paren_depth = paren_depth.saturating_sub(1);
                        prev_was_value = true;
                        after_dot = false;
                        in_type_pos = false;
                    }
                    '[' => {
                        bracket_depth += 1;
                        prev_was_value = false;
                        after_dot = false;
                        in_type_pos = false;
                    }
                    ']' => {
                        bracket_depth = bracket_depth.saturating_sub(1);
                        prev_was_value = true;
                        after_dot = false;
                        in_type_pos = false;
                    }
                    ',' => {
                        prev_was_value = false;
                        after_comma = true;
                        after_dot = false;
                        expect_decl_name = false;
                        in_type_pos = false;
                        if !expr_only && paren_depth == 0 && bracket_depth == 0 && line_allows_inline_comma {
                            at_stmt_start = true;
                            after_inline_comma = true;
                        }
                    }
                    _ => {
                        at_stmt_start = false;
                        prev_was_value = false;
                        after_dot = false;
                        in_type_pos = false;
                    }
                }
                i += 1;
            }
            Chunk::Word(word) => {
                // Never translate field/method names right after `.` or `'s`
                if after_dot {
                    out.push_str(word);
                    after_dot = false;
                    after_comma = false;
                    prev_was_value = true;
                    at_stmt_start = false;
                    expect_decl_name = false;
                    just_saw_let_var = false;
                    in_type_pos = false;
                    i += 1;
                    continue;
                }

                // f-string marker `f` immediately before `"` stays `f`
                if word == "f" && matches!(chunks.get(i + 1), Some(Chunk::StringLit(_))) {
                    out.push('f');
                    i += 1;
                    continue;
                }

                let imm_lparen = matches!(chunks.get(i + 1), Some(Chunk::Punct('(')));
                let next_is_word = next_non_space_idx(chunks, i + 1)
                    .is_some_and(|ni| matches!(chunks[ni], Chunk::Word(_)));

                // Look up candidate rules (first exact key for Type rules, then lowercased for cased langs)
                let mut matched: Option<(&'static I18nRule, usize)> = None;
                let low_key = if spec.cased { word.to_lowercase() } else { word.clone() };
                let try_keys: [&str; 2] = if spec.cased && word.as_str() != low_key.as_str() {
                    [word.as_str(), low_key.as_str()]
                } else {
                    [low_key.as_str(), ""]
                };

                'outer: for &key in &try_keys {
                    if key.is_empty() {
                        continue;
                    }
                    if let Some(cands) = index.get(key) {
                        for &rule in cands {
                            // Check mode eligibility
                            let mode_ok = match rule.mode {
                                RuleMode::Stmt => at_stmt_start && !(imm_lparen && rule.words.len() == 1 && !matches!(rule.replacement, "If" | "Say" | "Give back" | "Repeat")),
                                RuleMode::Infix => {
                                    (prev_was_value
                                        || (after_comma
                                            && paren_depth == 0
                                            && bracket_depth == 0
                                            && next_is_word
                                            && matches!(rule.replacement, "and" | "or")))
                                        && !expect_decl_name
                                        && !imm_lparen
                                }
                                RuleMode::Prefix => !prev_was_value && !expect_decl_name && !(imm_lparen && rule.words.len() == 1 && rule.replacement != "not"),
                                RuleMode::MyPrefix => !prev_was_value && next_is_word && !imm_lparen,
                                RuleMode::Possessive => prev_was_value && !expect_decl_name && next_is_word,
                                RuleMode::Type => {
                                    if spec.cased {
                                        // Cased scripts: exact case match (e.g. `Texto`, not `texto`)
                                        word.as_str() == rule.words[0] && !imm_lparen
                                    } else {
                                        // Caseless scripts: only in explicit type positions
                                        in_type_pos && !imm_lparen
                                    }
                                }
                                RuleMode::Any => !expect_decl_name && !imm_lparen,
                            };
                            if !mode_ok {
                                continue;
                            }
                            // Match all words in rule.words
                            if let Some(end_idx) = match_word_seq(chunks, i, rule.words, spec.cased, rule.mode == RuleMode::Type) {
                                matched = Some((rule, end_idx));
                                break 'outer;
                            }
                        }
                    }
                }

                if let Some((rule, end_idx)) = matched {
                    if rule.mode == RuleMode::Possessive {
                        // Attach `'s` directly to the previous token (strip trailing space)
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        out.push_str("'s");
                        after_dot = true;
                        prev_was_value = false;
                        at_stmt_start = false;
                        after_comma = false;
                        expect_decl_name = false;
                        just_saw_let_var = false;
                        in_type_pos = false;
                        i = end_idx;
                        continue;
                    }

                    let mut rep = rule.replacement;
                    // Allow natural `Let x is/equals expr` in non-English (e.g. Hindi `मान लो कुल है 5।`, Russian `Пусть итог равно 5.`)
                    if just_saw_let_var && matches!(rep, "is" | "equals") {
                        rep = "be";
                    }

                    if after_inline_comma && rule.mode == RuleMode::Stmt {
                        let mut chs = rep.chars();
                        if let Some(first) = chs.next() {
                            out.push(first.to_ascii_lowercase());
                            out.push_str(chs.as_str());
                        }
                    } else {
                        out.push_str(rep);
                    }

                    let was_stmt_start = at_stmt_start;
                    at_stmt_start = false;
                    after_inline_comma = false;
                    after_comma = false;
                    if rule.mode == RuleMode::MyPrefix {
                        after_dot = true;
                        prev_was_value = false;
                        expect_decl_name = false;
                    } else {
                        after_dot = false;
                        prev_was_value = is_value_producing_replacement(rep);
                        expect_decl_name = is_decl_intro_replacement(rep);
                    }
                    if was_stmt_start && rep == "Let" {
                        in_let_var = true;
                        just_saw_let_var = false;
                    } else if rep == "be" || rep == "to" {
                        in_let_var = false;
                        just_saw_let_var = false;
                    } else {
                        just_saw_let_var = false;
                    }
                    in_type_pos = matches!(rep, "returning" | "as");
                    if was_stmt_start && is_sig_header_replacement(rep) {
                        in_sig_header = true;
                    }
                    if was_stmt_start && is_inline_comma_stmt_replacement(rep) {
                        line_allows_inline_comma = true;
                    }
                    i = end_idx;
                } else {
                    // Plain identifier — preserve original Unicode text verbatim
                    out.push_str(word);
                    at_stmt_start = false;
                    after_inline_comma = false;
                    after_comma = false;
                    prev_was_value = true;
                    after_dot = false;
                    expect_decl_name = false;
                    if in_let_var {
                        just_saw_let_var = true;
                        in_let_var = false;
                    } else {
                        just_saw_let_var = false;
                    }
                    in_type_pos = false;
                    i += 1;
                }
            }
        }
    }

    out
}

fn match_word_seq(
    chunks: &[Chunk],
    start: usize,
    expected: &[&str],
    cased: bool,
    exact_case: bool,
) -> Option<usize> {
    let mut idx = start;
    for (k, &exp) in expected.iter().enumerate() {
        if k > 0 {
            match chunks.get(idx) {
                Some(Chunk::Space(_)) => idx += 1,
                _ => return None,
            }
        }
        match chunks.get(idx) {
            Some(Chunk::Word(w)) => {
                let ok = if cased && !exact_case {
                    w.to_lowercase() == exp
                } else {
                    w.as_str() == exp
                };
                if !ok {
                    return None;
                }
                idx += 1;
            }
            _ => return None,
        }
    }
    Some(idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_english_fast_path_untouched() {
        let src = "Let x be 5.\nSay \"hello 世界\".\n";
        let (out, lang) = normalize_source(src, None);
        assert_eq!(lang, "en");
        assert_eq!(out, src);
    }

    #[test]
    fn test_spanish_header_and_infix_variables() {
        let src = "Idioma: español.\nPara sumar con a (Número) y y (Número) devolviendo Número.\n    Sea total igual a a + y.\n    Si a es 1 o y es 2, devolver total.\n    Devolver total.\nFin.\n";
        let (out, lang) = normalize_source(src, None);
        assert_eq!(lang, "es");
        assert!(out.contains("To sumar with a (Number) and y (Number) returning Number."));
        assert!(out.contains("Let total be a + y."));
        assert!(out.contains("If a is 1 or y is 2, give back total."));
        assert!(out.contains("Done."));
    }

    #[test]
    fn test_chinese_zero_header_auto_detect() {
        let src = "定义 加法 参数 甲 (整数) 和 乙 (整数) 返回 整数。\n    返回 甲 + 乙。\n结束。\n";
        let (out, lang) = normalize_source(src, None);
        assert_eq!(lang, "zh");
        assert!(out.contains("To 加法 with 甲 (Number) and 乙 (Number) returning Number."));
        assert!(out.contains("Give back 甲 + 乙."));
        assert!(out.contains("Done."));
    }

    #[test]
    fn test_hindi_zero_header_auto_detect_and_digits() {
        let src = "शुरू करो।\n    मान लो कीमत है १०।\n    कहो f\"कीमत: {कीमत}\"।\nसमाप्त।\n";
        let (out, lang) = normalize_source(src, None);
        assert_eq!(lang, "hi");
        assert!(out.contains("To start."));
        assert!(out.contains("Let कीमत be 10."));
        assert!(out.contains("Say f\"कीमत: {कीमत}\"."));
        assert!(out.contains("Done."));
    }

    #[test]
    fn test_arabic_japanese_russian_zero_header_auto_detect() {
        let ar = "ابدأ.\nليكن مجموع يصير ٢٥.\nاطبع مجموع.\nانتهى.\n";
        let (ar_out, ar_lang) = normalize_source(ar, None);
        assert_eq!(ar_lang, "ar");
        assert!(ar_out.contains("To start."));
        assert!(ar_out.contains("Let مجموع be 25."));
        assert!(ar_out.contains("Say مجموع."));
        assert!(ar_out.contains("Done."));

        let ja = "開始。\n変数 合計 は ３０。\n表示 合計。\n終わり。\n";
        let (ja_out, ja_lang) = normalize_source(ja, None);
        assert_eq!(ja_lang, "ja");
        assert!(ja_out.contains("To start."));
        assert!(ja_out.contains("Let 合計 be 30."));
        assert!(ja_out.contains("Say 合計."));
        assert!(ja_out.contains("Done."));

        let ru = "Начать.\nПусть итог станет 40.\nЕсли итог больше чем 10, сказать итог.\nИначе, сказать 0.\nКонец.\n";
        let (ru_out, ru_lang) = normalize_source(ru, None);
        assert_eq!(ru_lang, "ru");
        assert!(ru_out.contains("To start."));
        assert!(ru_out.contains("Let итог be 40."));
        assert!(ru_out.contains("If итог is greater than 10, say итог."));
        assert!(ru_out.contains("Otherwise, say 0."));
        assert!(ru_out.contains("Done."));
    }

    #[test]
    fn test_spanish_if_not_and_oxford_comma() {
        let src = "Idioma: español.\nEstructura Caja tiene a (Número), b (Número), y c (Número).\nPara empezar.\nSi no (1 es 2), decir \"ok\".\nSino, decir \"no\".\nFin.\n";
        let (out, lang) = normalize_source(src, None);
        assert_eq!(lang, "es");
        assert!(out.contains("A Caja has a (Number), b (Number), and c (Number)."));
        assert!(out.contains("If not (1 is 2), say \"ok\"."));
        assert!(out.contains("Otherwise, say \"no\"."));
    }

    #[test]
    fn test_all_ten_languages_roundtrip_ast() {
        let sample = "A Box has label (Text), width (Number), and height (Number).\n\
To area on Box returning Number.\n\
Give back my width * my height.\n\
Done.\n\
To start.\n\
Let b be a new Box with label is \"crate\", width is 3, and height is 4.\n\
If not (b.width is 0), say f\"{b.label}: {ask b to area}\".\n\
Give back 0.\n\
Done.\n";
        let mut lex0 = crate::lexer::Lexer::new(sample);
        let toks0 = lex0.tokenize().expect("tokenize en");
        let mut p0 = crate::parser::Parser::new(toks0);
        let ast0 = p0.parse_program().expect("parse en");

        for spec in LANGUAGES {
            let emitted = crate::emit_prose::emit_prose_from_ep_lang(&ast0, Some(sample), spec.code);
            let mut lex = crate::lexer::Lexer::new(&emitted);
            let toks = lex.tokenize().unwrap_or_else(|e| panic!("lex {} failed: {:?}\n{}", spec.code, e, emitted));
            let mut p = crate::parser::Parser::new(toks);
            let ast = p.parse_program().unwrap_or_else(|e| panic!("parse {} failed: {:?}\n{}", spec.code, e, emitted));
            assert_eq!(ast0.struct_defs.len(), ast.struct_defs.len(), "struct count mismatch for {}", spec.code);
            assert_eq!(ast0.method_defs.len(), ast.method_defs.len(), "method count mismatch for {}", spec.code);
            assert_eq!(ast0.functions.len(), ast.functions.len(), "function count mismatch for {}", spec.code);
        }
    }
}
