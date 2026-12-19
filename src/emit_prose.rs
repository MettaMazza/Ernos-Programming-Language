use std::collections::{HashMap, HashSet};
use crate::ast::{
    CompOp, EnumDef, Expr, ExprNode, ExternalFunction, Function, LogicalOp, MethodDef, Op,
    Program, Stmt, StmtNode, StructDef, TraitDef, TraitImpl, TypeAnnotation,
};
use crate::i18n_tables::{EmitProfile, LangSpec};

/// Convert an Ernos AST (and optional original source text for `#` comment preservation)
/// into clean, idiomatic Fluid Prose English v1.1 source code.
pub fn emit_prose_from_ep(program: &Program, original_source: Option<&str>) -> String {
    emit_prose_from_ep_lang(program, original_source, "en")
}

/// Convert an Ernos AST into clean, idiomatic Fluid Prose in any supported language
/// (`en`, `es`, `zh`, `hi`, `pt`, `fr`, `ar`, `de`, `ja`, `ru`).
pub fn emit_prose_from_ep_lang(
    program: &Program,
    original_source: Option<&str>,
    lang_code: &str,
) -> String {
    let lang = crate::i18n::lang_spec(lang_code);
    let mut emitter = ProseEmitter::new(program, original_source, lang);
    emitter.emit_program(program);
    emitter.finish()
}

/// Precedence levels matching `src/parser.rs` & `ep_parser.ep`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Prec {
    Lowest = 0,
    Or = 1,
    And = 2,
    Comparison = 3,
    Sum = 4,
    Product = 5,
    Unary = 6,
    Call = 7,
    Atom = 8,
}

/// Comments extracted from the original source file so conversion preserves
/// file headers and section banners above top-level declarations.
struct CommentIndex {
    file_header: Vec<String>,
    attached: HashMap<String, Vec<String>>,
}

impl CommentIndex {
    fn extract(source: Option<&str>) -> Self {
        let mut index = Self {
            file_header: Vec::new(),
            attached: HashMap::new(),
        };
        let Some(src) = source else {
            return index;
        };

        let mut pending: Vec<String> = Vec::new();
        let mut seen_code = false;

        for raw_line in src.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                if !seen_code && !pending.is_empty() {
                    // Blank line separates file header from first declaration comment.
                    index.file_header.extend(pending.drain(..));
                    seen_code = true;
                } else if !pending.is_empty() {
                    // Keep comments separated by blank lines attached only if they are
                    // immediately before a declaration; preserve blank line inside banner
                    // or drop if followed by nothing.
                }
                continue;
            }
            if trimmed.starts_with("###") {
                // Doc comments are carried directly by the AST (`doc_comment`).
                seen_code = true;
                continue;
            }
            if trimmed.starts_with('#') {
                // Only collect top-level (unindented) `#` comments.
                if !raw_line.starts_with(' ') && !raw_line.starts_with('\t') {
                    pending.push(trimmed.to_string());
                }
                continue;
            }

            // First non-comment code line.
            if !seen_code {
                seen_code = true;
                if let Some(key) = Self::classify_decl_line(trimmed) {
                    if !pending.is_empty() {
                        // Treat leading comments right above the first declaration as file header
                        // if there are multiple lines or it's an import/main; otherwise attach.
                        if pending.len() > 1 || key.starts_with("import:") {
                            index.file_header.extend(pending.drain(..));
                        } else {
                            index.attached.entry(key).or_default().extend(pending.drain(..));
                        }
                    }
                } else if !pending.is_empty() {
                    index.file_header.extend(pending.drain(..));
                }
                continue;
            }

            if !raw_line.starts_with(' ') && !raw_line.starts_with('\t') {
                if let Some(key) = Self::classify_decl_line(trimmed) {
                    if !pending.is_empty() {
                        index.attached.entry(key).or_default().extend(pending.drain(..));
                    }
                } else {
                    pending.clear();
                }
            }
        }

        index
    }

    fn take(&mut self, key: &str) -> Vec<String> {
        self.attached.remove(key).unwrap_or_default()
    }

    fn classify_decl_line(trimmed: &str) -> Option<String> {
        let lower = trimmed.to_ascii_lowercase();
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let ltokens: Vec<String> = tokens.iter().map(|t| t.to_ascii_lowercase()).collect();
        if tokens.is_empty() {
            return None;
        }

        // import "..." / use "..." / include "..."
        if matches!(ltokens[0].as_str(), "import" | "use" | "include") {
            if let Some(start) = trimmed.find('"') {
                let rest = &trimmed[start + 1..];
                if let Some(end) = rest.find('"') {
                    return Some(format!("import:{}", &rest[..end]));
                }
            }
        }

        // external define <name>
        if ltokens.len() >= 3 && ltokens[0] == "external" && ltokens[1] == "define" {
            return Some(format!("ext:{}", clean_ident(tokens[2])));
        }

        // define structure <Name> / define choice <Name> / define trait <Name> / define method <m> on <S> / define <fn>
        if ltokens[0] == "define" && tokens.len() >= 2 {
            if ltokens[1] == "structure" && tokens.len() >= 3 {
                return Some(format!("struct:{}", clean_ident(tokens[2])));
            }
            if ltokens[1] == "choice" && tokens.len() >= 3 {
                return Some(format!("enum:{}", clean_ident(tokens[2])));
            }
            if ltokens[1] == "trait" && tokens.len() >= 3 {
                return Some(format!("trait:{}", clean_ident(tokens[2])));
            }
            if ltokens[1] == "method" && tokens.len() >= 5 && ltokens[3] == "on" {
                return Some(format!(
                    "method:{}:{}",
                    clean_ident(tokens[4]),
                    clean_ident(tokens[2])
                ));
            }
            if tokens.len() >= 4 && ltokens[2] == "on" {
                return Some(format!(
                    "method:{}:{}",
                    clean_ident(tokens[3]),
                    clean_ident(tokens[1])
                ));
            }
            return Some(format!("func:{}", clean_ident(tokens[1])));
        }

        // async define <fn> / async to <fn>
        if ltokens[0] == "async" && tokens.len() >= 3 && (ltokens[1] == "define" || ltokens[1] == "to") {
            let mut fname = clean_ident(tokens[2]).to_string();
            if ltokens[1] == "to" && fname.eq_ignore_ascii_case("start") {
                fname = "main".to_string();
            }
            return Some(format!("func:{}", fname));
        }

        // implement <Trait> for <Type>
        if ltokens[0] == "implement" && tokens.len() >= 4 && ltokens[2] == "for" {
            return Some(format!(
                "impl:{}:{}",
                clean_ident(tokens[1]),
                clean_ident(tokens[3])
            ));
        }

        // A/An <Name> has ... / A/An <Name> can be ...
        if (ltokens[0] == "a" || ltokens[0] == "an") && tokens.len() >= 3 {
            if ltokens[2] == "has" {
                return Some(format!("struct:{}", clean_ident(tokens[1])));
            }
            if ltokens[2] == "can" && tokens.len() >= 4 && ltokens[3] == "be" {
                return Some(format!("enum:{}", clean_ident(tokens[1])));
            }
        }

        // To <m> on [a|an|the] <Struct> / To <fn>
        if ltokens[0] == "to" && tokens.len() >= 2 {
            let raw = clean_ident(tokens[1]);
            if tokens.len() >= 4 && ltokens[2] == "on" {
                let sname = if matches!(ltokens[3].as_str(), "a" | "an" | "the") && tokens.len() >= 5 {
                    clean_ident(tokens[4])
                } else {
                    clean_ident(tokens[3])
                };
                return Some(format!("method:{}:{}", sname, raw));
            }
            let fname = if raw.eq_ignore_ascii_case("start") {
                "main"
            } else {
                raw
            };
            return Some(format!("func:{}", fname));
        }

        // Top-level set / let / remember <name>
        if matches!(ltokens[0].as_str(), "set" | "let" | "remember") && tokens.len() >= 2 {
            let target = if ltokens[1] == "the" && tokens.len() >= 3 {
                clean_ident(tokens[2])
            } else {
                clean_ident(tokens[1])
            };
            if !lower.contains("'s ") && !target.contains('.') {
                return Some(format!("const:{}", target));
            }
        }

        None
    }
}

fn clean_ident(tok: &str) -> &str {
    tok.trim_end_matches(|c: char| matches!(c, ':' | '.' | ',' | '(' | ')'))
}

#[derive(Debug, Clone, Copy)]
struct ExprCtx {
    in_condition: bool,
    in_call_args: bool,
    in_inline_list: bool,
    in_inline_struct: bool,
    inside_plus_zero: bool,
    in_fstring: bool,
    in_method_recv: bool,
    indent: usize,
}

impl ExprCtx {
    fn normal() -> Self {
        Self::normal_at(0)
    }

    fn normal_at(indent: usize) -> Self {
        Self {
            in_condition: false,
            in_call_args: false,
            in_inline_list: false,
            in_inline_struct: false,
            inside_plus_zero: false,
            in_fstring: false,
            in_method_recv: false,
            indent,
        }
    }

    fn condition() -> Self {
        Self {
            in_condition: true,
            in_call_args: false,
            in_inline_list: false,
            in_inline_struct: false,
            inside_plus_zero: false,
            in_fstring: false,
            in_method_recv: false,
            indent: 0,
        }
    }

    fn fstring() -> Self {
        Self {
            in_condition: false,
            in_call_args: false,
            in_inline_list: false,
            in_inline_struct: false,
            inside_plus_zero: false,
            in_fstring: true,
            in_method_recv: false,
            indent: 0,
        }
    }

    fn call_arg(self) -> Self {
        Self {
            in_condition: false,
            in_call_args: true,
            in_inline_list: self.in_inline_list,
            in_inline_struct: self.in_inline_struct,
            inside_plus_zero: false,
            in_fstring: self.in_fstring,
            in_method_recv: false,
            indent: self.indent,
        }
    }

    fn method_recv(self) -> Self {
        Self {
            in_condition: false,
            inside_plus_zero: false,
            in_method_recv: true,
            ..self
        }
    }

    fn list_elem(self) -> Self {
        Self {
            in_condition: false,
            in_call_args: self.in_call_args,
            in_inline_list: true,
            in_inline_struct: self.in_inline_struct,
            inside_plus_zero: false,
            in_fstring: self.in_fstring,
            in_method_recv: false,
            indent: self.indent,
        }
    }

    fn struct_val(self) -> Self {
        Self {
            in_condition: false,
            in_call_args: self.in_call_args,
            in_inline_list: self.in_inline_list,
            in_inline_struct: true,
            inside_plus_zero: false,
            in_fstring: self.in_fstring,
            in_method_recv: false,
            indent: self.indent,
        }
    }
}

struct ProseEmitter<'a> {
    out: String,
    comments: CommentIndex,
    original_source: Option<&'a str>,
    lang: &'static LangSpec,
    enum_variants: HashSet<String>,
    in_method: bool,
    inside_call_closure: bool,
    /// Untyped parameter names of the current function/method.
    /// We keep builtins like `string_length(p)` / `concat(a, p)` intact when `p`
    /// is an untyped parameter so `ep_codegen.ep`'s usage-based type promotion
    /// continues to infer `Str`/`List` identically.
    untyped_params: HashSet<String>,
}

impl<'a> ProseEmitter<'a> {
    fn new(program: &Program, original_source: Option<&'a str>, lang: &'static LangSpec) -> Self {
        let mut enum_variants = HashSet::new();
        for ed in &program.enum_defs {
            for (vname, _) in &ed.variants {
                enum_variants.insert(vname.clone());
            }
        }
        Self {
            out: String::new(),
            comments: CommentIndex::extract(original_source),
            original_source,
            lang,
            enum_variants,
            in_method: false,
            inside_call_closure: false,
            untyped_params: HashSet::new(),
        }
    }

    fn e(&self) -> &'static EmitProfile {
        &self.lang.emit
    }

    fn period(&self) -> &'static str {
        self.lang.period
    }

    fn comma(&self) -> &'static str {
        self.lang.comma
    }

    fn fmt_type(&self, ty: &TypeAnnotation) -> String {
        fmt_prose_type_lang(ty, self.e())
    }

    fn join_and(&self, items: &[String]) -> String {
        join_lang_conj(items, self.comma(), self.e().and)
    }

    fn join_or(&self, items: &[String]) -> String {
        join_lang_conj(items, self.comma(), self.e().or)
    }

    fn finish(mut self) -> String {
        while self.out.ends_with("\n\n") {
            self.out.pop();
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        self.out
    }

    fn push_blank_line(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            if !self.out.ends_with('\n') {
                self.out.push('\n');
            }
            self.out.push('\n');
        }
    }

    fn emit_indent(&mut self, indent: usize) {
        for _ in 0..indent {
            self.out.push_str("    ");
        }
    }

    fn emit_attached_comments(&mut self, key: &str, indent: usize) {
        let lines = self.comments.take(key);
        for line in lines {
            self.emit_indent(indent);
            self.out.push_str(&line);
            self.out.push('\n');
        }
    }

    fn emit_doc_comment(&mut self, doc: &Option<String>, indent: usize) {
        if let Some(text) = doc {
            for line in text.lines() {
                self.emit_indent(indent);
                if line.is_empty() {
                    self.out.push_str("###\n");
                } else {
                    self.out.push_str("### ");
                    self.out.push_str(line);
                    self.out.push('\n');
                }
            }
        }
    }

    fn emit_program(&mut self, program: &Program) {
        // 0. Language header for non-English targets (e.g. `Idioma: español.`, `语言: 中文。`)
        if !self.lang.default_header.is_empty() {
            self.out.push_str(self.lang.default_header);
            self.out.push('\n');
            self.push_blank_line();
        }

        // 1. File header comments
        let header = std::mem::take(&mut self.comments.file_header);
        if !header.is_empty() {
            for line in header {
                self.out.push_str(&line);
                self.out.push('\n');
            }
            self.push_blank_line();
        }

        // 2. Imports
        if !program.imports.is_empty() {
            let e = self.e();
            let per = self.period();
            for (path, alias) in &program.imports {
                self.emit_attached_comments(&format!("import:{}", path), 0);
                self.out.push_str(e.r#use);
                self.out.push_str(" \"");
                self.out.push_str(&escape_string(path));
                self.out.push('"');
                if let Some(a) = alias {
                    self.out.push(' ');
                    self.out.push_str(e.r#as);
                    self.out.push(' ');
                    self.out.push_str(a);
                }
                self.out.push_str(per);
                self.out.push('\n');
            }
            self.push_blank_line();
        }

        // 3. External declarations
        if !program.externals.is_empty() {
            for ext in &program.externals {
                self.emit_attached_comments(&format!("ext:{}", ext.name), 0);
                self.emit_external(ext);
            }
            self.push_blank_line();
        }

        // 4. Structures
        for sd in &program.struct_defs {
            self.emit_attached_comments(&format!("struct:{}", sd.name), 0);
            self.emit_doc_comment(&sd.doc_comment, 0);
            self.emit_struct_def(sd);
            self.push_blank_line();
        }

        // 5. Choices (Enums)
        for ed in &program.enum_defs {
            self.emit_attached_comments(&format!("enum:{}", ed.name), 0);
            self.emit_doc_comment(&ed.doc_comment, 0);
            self.emit_enum_def(ed);
            self.push_blank_line();
        }

        // 6. Traits
        for td in &program.trait_defs {
            self.emit_attached_comments(&format!("trait:{}", td.name), 0);
            self.emit_doc_comment(&td.doc_comment, 0);
            self.emit_trait_def(td);
            self.push_blank_line();
        }

        // 7. Trait implementations
        for ti in &program.trait_impls {
            self.emit_attached_comments(&format!("impl:{}:{}", ti.trait_name, ti.for_type), 0);
            self.emit_trait_impl(ti);
            self.push_blank_line();
        }

        // 8. Top-level constants (in exact original order)
        if !program.top_level_constants.is_empty() {
            let mut known = HashSet::new();
            for stmt in &program.top_level_constants {
                if let StmtNode::Set(name, _, _) = &stmt.node {
                    self.emit_attached_comments(&format!("const:{}", name), 0);
                }
                self.emit_stmt(stmt, 0, &mut known);
            }
            self.push_blank_line();
        }

        // 9. Methods
        for md in &program.method_defs {
            self.emit_attached_comments(&format!("method:{}:{}", md.struct_name, md.name), 0);
            self.emit_doc_comment(&md.doc_comment, 0);
            self.emit_method_def(md);
            self.push_blank_line();
        }

        // 10. Helper functions (everything except `main`)
        let mut main_fn: Option<&Function> = None;
        for f in &program.functions {
            if f.name == "main" {
                main_fn = Some(f);
                continue;
            }
            self.emit_attached_comments(&format!("func:{}", f.name), 0);
            self.emit_doc_comment(&f.doc_comment, 0);
            self.emit_function(f);
            self.push_blank_line();
        }

        // 11. Entry point `main` → `To start.`
        if let Some(mf) = main_fn {
            self.emit_attached_comments("func:main", 0);
            self.emit_doc_comment(&mf.doc_comment, 0);
            self.emit_function(mf);
            self.push_blank_line();
        }
    }

    fn emit_external(&mut self, ext: &ExternalFunction) {
        let e = self.e();
        if ext.is_trusted {
            self.out.push_str(e.trusted);
            self.out.push(' ');
        }
        self.out.push_str(e.external_define);
        self.out.push(' ');
        self.out.push_str(&ext.name);
        if !ext.params.is_empty() {
            self.out.push(' ');
            self.out.push_str(e.with);
            self.out.push(' ');
            let parts: Vec<String> = ext
                .params
                .iter()
                .map(|(pname, is_borrow, ptype)| {
                    let mut s = String::new();
                    if *is_borrow {
                        s.push_str(e.borrow);
                        s.push(' ');
                    }
                    s.push_str(pname);
                    if let Some(ty) = ptype {
                        s.push(' ');
                        s.push_str(e.r#as);
                        s.push(' ');
                        if self.lang.code == "en" {
                            s.push_str(&fmt_classic_type(ty));
                        } else {
                            s.push_str(&self.fmt_type(ty));
                        }
                    }
                    s
                })
                .collect();
            self.out.push_str(&parts.join(&format!(" {} ", e.and)));
        }
        if let Some(rt) = &ext.return_type {
            self.out.push(' ');
            self.out.push_str(e.returning);
            self.out.push(' ');
            if self.lang.code == "en" {
                self.out.push_str(&fmt_classic_type(rt));
            } else {
                self.out.push_str(&self.fmt_type(rt));
            }
        }
        if !ext.contracts.is_empty() {
            self.out.push_str(":\n");
            let mut known = HashSet::new();
            for (pname, _, _) in &ext.params {
                known.insert(pname.clone());
            }
            self.emit_stmts(&ext.contracts, 1, &mut known);
        } else {
            self.out.push('\n');
        }
    }

    fn emit_struct_def(&mut self, sd: &StructDef) {
        let e = self.e();
        let per = self.period();
        if sd.is_private {
            self.out.push_str(e.private);
            self.out.push(' ');
        }
        // Empty structs use classic `define structure` for lossless round-trip.
        if sd.fields.is_empty() {
            self.out.push_str("define structure ");
            self.out.push_str(&sd.name);
            if !sd.type_params.is_empty() {
                self.out.push('<');
                self.out.push_str(&sd.type_params.join(", "));
                self.out.push('>');
            }
            self.out.push_str(":\n");
            self.out.push_str("    field _dummy as Int\n");
            return;
        }

        // Prose form: `A Pastry has a name (Text)...` / `A Box<T> has value (T).`
        if e.use_english_articles {
            self.out.push_str(cap_article(&sd.name));
        } else {
            self.out.push_str(e.struct_a);
        }
        self.out.push(' ');
        self.out.push_str(&sd.name);
        if !sd.type_params.is_empty() {
            self.out.push('<');
            self.out.push_str(&sd.type_params.join(", "));
            self.out.push('>');
        }
        self.out.push(' ');
        self.out.push_str(e.struct_has);
        self.out.push(' ');
        let rendered: Vec<String> = sd
            .fields
            .iter()
            .map(|(fname, ftype, default_val)| {
                let mut s = String::new();
                if e.use_english_articles && !is_article_word(fname) {
                    s.push_str(low_article(fname));
                    s.push(' ');
                }
                s.push_str(fname);
                s.push_str(" (");
                s.push_str(&self.fmt_type(ftype));
                s.push(')');
                if let Some(def) = default_val {
                    if self.lang.code == "en" {
                        s.push_str(" default ");
                    } else {
                        s.push(' ');
                        s.push_str(e.is);
                        s.push(' ');
                    }
                    let def_str = self.fmt_expr(def, Prec::Lowest, ExprCtx::normal());
                    if expr_contains_and_or_comma(def) {
                        s.push('(');
                        s.push_str(&def_str);
                        s.push(')');
                    } else {
                        s.push_str(&def_str);
                    }
                }
                s
            })
            .collect();
        self.out.push_str(&self.join_and(&rendered));
        self.out.push_str(per);
        self.out.push('\n');
    }

    fn emit_enum_def(&mut self, ed: &EnumDef) {
        let e = self.e();
        let per = self.period();
        if ed.is_private {
            self.out.push_str(e.private);
            self.out.push(' ');
        }
        if ed.variants.is_empty() {
            self.out.push_str("define choice ");
            self.out.push_str(&ed.name);
            if !ed.type_params.is_empty() {
                self.out.push('<');
                self.out.push_str(&ed.type_params.join(", "));
                self.out.push('>');
            }
            self.out.push_str(":\n");
            return;
        }

        // Prose form: `A Payment can be Cash, or Card with digits (Number).`
        // Generic prose form: `A Option<T> can be Some with value (T) or None.`
        if e.use_english_articles {
            self.out.push_str(cap_article(&ed.name));
        } else {
            self.out.push_str(e.enum_a);
        }
        self.out.push(' ');
        self.out.push_str(&ed.name);
        if !ed.type_params.is_empty() {
            self.out.push('<');
            self.out.push_str(&ed.type_params.join(", "));
            self.out.push('>');
        }
        self.out.push(' ');
        self.out.push_str(e.enum_can_be);
        self.out.push(' ');
        let rendered: Vec<String> = ed
            .variants
            .iter()
            .map(|(vname, fields)| {
                let mut s = vname.clone();
                if !fields.is_empty() {
                    s.push(' ');
                    s.push_str(e.with);
                    s.push(' ');
                    let fparts: Vec<String> = fields
                        .iter()
                        .map(|(fnm, fty)| format!("{} ({})", fnm, self.fmt_type(fty)))
                        .collect();
                    s.push_str(&fparts.join(&format!(" {} ", e.and)));
                }
                s
            })
            .collect();
        self.out.push_str(&self.join_or(&rendered));
        self.out.push_str(per);
        self.out.push('\n');
    }

    fn emit_trait_def(&mut self, td: &TraitDef) {
        let e = self.e();
        self.out.push_str(e.define_trait);
        self.out.push(' ');
        self.out.push_str(&td.name);
        self.out.push_str(":\n");
        for at in &td.associated_types {
            self.out.push_str("    ");
            self.out.push_str(e.assoc_type);
            self.out.push(' ');
            self.out.push_str(at);
            self.out.push('\n');
        }
        for (mname, params, ret_type) in &td.method_signatures {
            self.out.push_str("    ");
            self.out.push_str(e.define);
            self.out.push(' ');
            self.out.push_str(mname);
            if !params.is_empty() {
                self.out.push(' ');
                self.out.push_str(e.with);
                self.out.push(' ');
                let pparts: Vec<String> = params
                    .iter()
                    .map(|(pname, _, pty)| match pty {
                        Some(ty) => format!("{} {} {}", pname, e.r#as, self.fmt_type(ty)),
                        None => pname.clone(),
                    })
                    .collect();
                self.out.push_str(&pparts.join(&format!(" {} ", e.and)));
            }
            if let Some(rt) = ret_type {
                self.out.push(' ');
                self.out.push_str(e.returning);
                self.out.push(' ');
                self.out.push_str(&self.fmt_type(rt));
            }
            self.out.push('\n');
        }
    }

    fn emit_trait_impl(&mut self, ti: &TraitImpl) {
        let e = self.e();
        self.out.push_str(e.implement);
        self.out.push(' ');
        self.out.push_str(&ti.trait_name);
        self.out.push(' ');
        self.out.push_str(e.for_trait);
        self.out.push(' ');
        self.out.push_str(&ti.for_type);
        self.out.push_str(":\n");
        for (at, ty) in &ti.associated_types {
            self.out.push_str("    ");
            self.out.push_str(e.assoc_type);
            self.out.push(' ');
            self.out.push_str(at);
            self.out.push(' ');
            self.out.push_str(e.is);
            self.out.push(' ');
            self.out.push_str(&self.fmt_type(ty));
            self.out.push('\n');
        }
        let prev_in_method = self.in_method;
        self.in_method = true;
        for m in &ti.methods {
            self.out.push_str("    ");
            self.out.push_str(e.define);
            self.out.push(' ');
            self.out.push_str(&m.name);
            if !m.params.is_empty() {
                self.out.push(' ');
                self.out.push_str(e.with);
                self.out.push(' ');
                let pparts: Vec<String> = m
                    .params
                    .iter()
                    .map(|(pname, is_borrow, pty)| {
                        let mut s = String::new();
                        if m.mut_borrow_params.contains(pname) {
                            s.push_str(e.mut_borrow);
                            s.push(' ');
                        } else if *is_borrow {
                            s.push_str(e.borrow);
                            s.push(' ');
                        }
                        s.push_str(pname);
                        if let Some(ty) = pty {
                            s.push(' ');
                            s.push_str(e.r#as);
                            s.push(' ');
                            s.push_str(&self.fmt_type(ty));
                        }
                        s
                    })
                    .collect();
                self.out.push_str(&pparts.join(&format!(" {} ", e.and)));
            }
            if let Some(rt) = &m.return_type {
                self.out.push(' ');
                self.out.push_str(e.returning);
                self.out.push(' ');
                self.out.push_str(&self.fmt_type(rt));
            }
            self.out.push_str(":\n");
            let prev_untyped = std::mem::take(&mut self.untyped_params);
            let mut known = HashSet::new();
            for (pname, _, pty) in &m.params {
                known.insert(pname.clone());
                if pty.is_none() {
                    self.untyped_params.insert(pname.clone());
                }
            }
            self.emit_stmts(&m.body, 2, &mut known);
            self.untyped_params = prev_untyped;
        }
        self.in_method = prev_in_method;
    }

    fn emit_method_def(&mut self, md: &MethodDef) {
        let e = self.e();
        let prev_in_method = self.in_method;
        let prev_untyped = std::mem::take(&mut self.untyped_params);
        self.in_method = true;

        self.out.push_str(e.to_fn);
        self.out.push(' ');
        self.out.push_str(&md.name);
        self.out.push(' ');
        self.out.push_str(e.on);
        self.out.push(' ');
        if e.use_english_articles {
            self.out.push_str(low_article(&md.struct_name));
            self.out.push(' ');
        }
        self.out.push_str(&md.struct_name);
        self.emit_prose_params_mut(&md.params, &md.mut_borrow_params);
        if let Some(rt) = &md.return_type {
            self.out.push(' ');
            self.out.push_str(e.returning);
            self.out.push(' ');
            self.out.push_str(&self.fmt_type(rt));
        }

        let mut known = HashSet::new();
        for (pname, _, pty) in &md.params {
            known.insert(pname.clone());
            if pty.is_none() {
                self.untyped_params.insert(pname.clone());
            }
        }

        self.emit_top_level_body(&md.body, md.is_total, false, &mut known);

        self.in_method = prev_in_method;
        self.untyped_params = prev_untyped;
    }

    fn emit_function(&mut self, f: &Function) {
        let e = self.e();
        let prev_in_method = self.in_method;
        let prev_untyped = std::mem::take(&mut self.untyped_params);
        self.in_method = false;

        let mut known = HashSet::new();
        for (pname, _, pty) in &f.params {
            known.insert(pname.clone());
            if pty.is_none() {
                self.untyped_params.insert(pname.clone());
            }
        }

        // Guard: a helper literally named `start` (not `main`) must NOT become `To start.`
        // because `To start.` maps to `main`. Emit classic `define start ...:` instead.
        if f.is_private {
            self.out.push_str(e.private);
            self.out.push(' ');
        }
        if f.is_ghost {
            self.out.push_str(e.ghost);
            self.out.push(' ');
        }
        if f.name.eq_ignore_ascii_case("start") {
            if f.is_async {
                self.out.push_str(e.async_low);
                self.out.push(' ');
            }
            self.out.push_str(e.define);
            self.out.push(' ');
            self.out.push_str(&f.name);
            if !f.params.is_empty() {
                self.out.push(' ');
                self.out.push_str(e.with);
                self.out.push(' ');
                let pparts: Vec<String> = f
                    .params
                    .iter()
                    .map(|(pname, is_borrow, pty)| {
                        let mut s = String::new();
                        if f.mut_borrow_params.contains(pname) {
                            s.push_str(e.mut_borrow);
                            s.push(' ');
                        } else if *is_borrow {
                            s.push_str(e.borrow);
                            s.push(' ');
                        }
                        s.push_str(pname);
                        if let Some(ty) = pty {
                            s.push(' ');
                            s.push_str(e.r#as);
                            s.push(' ');
                            s.push_str(&self.fmt_type(ty));
                        }
                        s
                    })
                    .collect();
                self.out.push_str(&pparts.join(&format!(" {} ", e.and)));
            }
            if let Some(rt) = &f.return_type {
                self.out.push(' ');
                self.out.push_str(e.returning);
                self.out.push(' ');
                self.out.push_str(&self.fmt_type(rt));
            }
            self.out.push_str(":\n");
            if f.is_total {
                self.emit_indent(1);
                self.out.push_str(e.it_always_finishes);
                self.out.push_str(self.period());
                self.out.push('\n');
            }
            if f.is_nogc {
                self.emit_indent(1);
                self.out.push_str(e.without_gc);
                self.out.push_str(self.period());
                self.out.push('\n');
            }
            self.emit_stmts(&f.body, 1, &mut known);
            self.in_method = prev_in_method;
            self.untyped_params = prev_untyped;
            return;
        }

        if f.name == "main" {
            if f.is_async {
                self.out.push_str(e.r#async);
                self.out.push(' ');
                if self.lang.code == "en" {
                    self.out.push_str("to start");
                } else {
                    self.out.push_str(e.to_start);
                }
            } else {
                self.out.push_str(e.to_start);
            }
        } else {
            if f.is_async {
                self.out.push_str(e.r#async);
                self.out.push(' ');
                if self.lang.code == "en" {
                    self.out.push_str("to ");
                } else {
                    self.out.push_str(e.to_fn);
                    self.out.push(' ');
                }
            } else {
                self.out.push_str(e.to_fn);
                self.out.push(' ');
            }
            self.out.push_str(&f.name);
            if !f.type_params.is_empty() {
                self.out.push('<');
                self.out.push_str(&f.type_params.join(", "));
                self.out.push('>');
            }
        }
        self.emit_prose_params_mut(&f.params, &f.mut_borrow_params);
        if let Some(rt) = &f.return_type {
            self.out.push(' ');
            self.out.push_str(e.returning);
            self.out.push(' ');
            self.out.push_str(&self.fmt_type(rt));
        }

        self.emit_top_level_body(&f.body, f.is_total, f.is_nogc, &mut known);

        self.in_method = prev_in_method;
        self.untyped_params = prev_untyped;
    }

    fn emit_prose_params_mut(&mut self, params: &[(String, bool, Option<TypeAnnotation>)], mut_borrows: &[String]) {
        if params.is_empty() {
            return;
        }
        let e = self.e();
        self.out.push(' ');
        self.out.push_str(e.with);
        self.out.push(' ');
        let rendered: Vec<String> = params
            .iter()
            .map(|(pname, is_borrow, ptype)| {
                let mut s = String::new();
                if mut_borrows.iter().any(|m| m == pname) {
                    s.push_str(e.mut_borrow);
                    s.push(' ');
                } else if *is_borrow {
                    s.push_str(e.borrow);
                    s.push(' ');
                }
                s.push_str(pname);
                if let Some(ty) = ptype {
                    s.push_str(" (");
                    s.push_str(&self.fmt_type(ty));
                    s.push(')');
                }
                s
            })
            .collect();

        if rendered.len() == 1 {
            self.out.push_str(&rendered[0]);
        } else if rendered.len() == 2 {
            self.out.push_str(&rendered[0]);
            self.out.push(' ');
            self.out.push_str(e.and);
            self.out.push(' ');
            self.out.push_str(&rendered[1]);
        } else {
            let all_tail_typed = params[1..]
                .iter()
                .all(|(_, is_borrow, pty)| !*is_borrow && pty.is_some());
            if all_tail_typed {
                let last = rendered.len() - 1;
                self.out.push_str(&rendered[..last].join(self.comma()));
                self.out.push_str(self.comma());
                self.out.push_str(e.and);
                self.out.push(' ');
                self.out.push_str(&rendered[last]);
            } else {
                self.out.push_str(&rendered.join(&format!(" {} ", e.and)));
            }
        }
    }

    fn emit_top_level_body(&mut self, body: &[Stmt], is_total: bool, is_nogc: bool, known: &mut HashSet<String>) {
        let e = self.e();
        let per = self.period();
        if !is_total && !is_nogc && body.len() == 1 && is_simple_inline_stmt(&body[0]) {
            if let Some(inline) = self.try_format_inline_stmt(&body[0], known) {
                if inline.len() <= 72 && !inline.contains('\n') {
                    self.out.push_str(self.comma());
                    self.out.push_str(&inline);
                    self.out.push_str(per);
                    self.out.push('\n');
                    return;
                }
            }
        }

        self.out.push_str(per);
        self.out.push('\n');
        if is_total {
            self.out.push_str(e.it_always_finishes);
            self.out.push_str(per);
            self.out.push('\n');
        }
        if is_nogc {
            self.out.push_str(e.without_gc);
            self.out.push_str(per);
            self.out.push('\n');
        }
        self.emit_stmts(body, 0, known);
        self.out.push_str(e.done);
        self.out.push_str(per);
        self.out.push('\n');
    }

    fn emit_stmts(&mut self, stmts: &[Stmt], indent: usize, known: &mut HashSet<String>) {
        for stmt in stmts {
            self.emit_stmt(stmt, indent, known);
        }
    }

    fn emit_stmt(&mut self, stmt: &Stmt, indent: usize, known: &mut HashSet<String>) {
        let e = self.e();
        let per = self.period();
        match &stmt.node {
            StmtNode::Set(name, expr, type_ann) => {
                // Compound update detection (`x = x + val` / `x = x - val`) when untyped
                // and NOT the `+ 0` pointer-cast idiom (`x = x + 0`).
                if type_ann.is_none() && known.contains(name) {
                    if let ExprNode::Binary(lhs, op, rhs) = &expr.node {
                        if matches!(&lhs.node, ExprNode::Identifier(id) if id == name) {
                            match op {
                                Op::Add if !matches!(rhs.node, ExprNode::Integer(0)) => {
                                    self.emit_indent(indent);
                                    self.out.push_str(e.increase);
                                    self.out.push(' ');
                                    self.out.push_str(name);
                                    self.out.push(' ');
                                    self.out.push_str(e.by);
                                    self.out.push(' ');
                                    self.out.push_str(&self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal()));
                                    self.out.push_str(per);
                                    self.out.push('\n');
                                    return;
                                }
                                Op::Sub => {
                                    self.emit_indent(indent);
                                    self.out.push_str(e.decrease);
                                    self.out.push(' ');
                                    self.out.push_str(name);
                                    self.out.push(' ');
                                    self.out.push_str(e.by);
                                    self.out.push(' ');
                                    self.out.push_str(&self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal()));
                                    self.out.push_str(per);
                                    self.out.push('\n');
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                let expr_str = self.fmt_expr_in_stmt(expr, indent);
                let is_multiline = expr_str.contains('\n');
                self.emit_indent(indent);
                if let Some(ty) = type_ann {
                    self.out.push_str(e.r#let);
                    self.out.push(' ');
                    self.out.push_str(name);
                    self.out.push(' ');
                    self.out.push_str(e.r#as);
                    self.out.push(' ');
                    self.out.push_str(&self.fmt_type(ty));
                    self.out.push(' ');
                    self.out.push_str(e.be);
                    self.out.push(' ');
                    self.out.push_str(&expr_str);
                } else if known.contains(name) {
                    self.out.push_str(e.change);
                    self.out.push(' ');
                    self.out.push_str(name);
                    self.out.push(' ');
                    self.out.push_str(e.to_assign);
                    self.out.push(' ');
                    self.out.push_str(&expr_str);
                } else {
                    self.out.push_str(e.r#let);
                    self.out.push(' ');
                    self.out.push_str(name);
                    self.out.push(' ');
                    self.out.push_str(e.be);
                    self.out.push(' ');
                    self.out.push_str(&expr_str);
                }
                if !is_multiline {
                    self.out.push_str(per);
                }
                self.out.push('\n');
                known.insert(name.clone());
            }

            StmtNode::FieldSet(obj, field, val) => {
                let lval = self.fmt_field_lvalue(obj, field);
                if let ExprNode::Binary(lhs, op, rhs) = &val.node {
                    if let ExprNode::FieldAccess(lobj, lfield) = &lhs.node {
                        if lfield == field && expr_structurally_equal(lobj, obj) {
                            match op {
                                Op::Add if !matches!(rhs.node, ExprNode::Integer(0)) => {
                                    self.emit_indent(indent);
                                    self.out.push_str(e.increase);
                                    self.out.push(' ');
                                    self.out.push_str(&lval);
                                    self.out.push(' ');
                                    self.out.push_str(e.by);
                                    self.out.push(' ');
                                    self.out.push_str(&self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal()));
                                    self.out.push_str(per);
                                    self.out.push('\n');
                                    return;
                                }
                                Op::Sub => {
                                    self.emit_indent(indent);
                                    self.out.push_str(e.decrease);
                                    self.out.push(' ');
                                    self.out.push_str(&lval);
                                    self.out.push(' ');
                                    self.out.push_str(e.by);
                                    self.out.push(' ');
                                    self.out.push_str(&self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal()));
                                    self.out.push_str(per);
                                    self.out.push('\n');
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let val_str = self.fmt_expr_in_stmt(val, indent);
                let is_multiline = val_str.contains('\n');
                self.emit_indent(indent);
                self.out.push_str(e.change);
                self.out.push(' ');
                self.out.push_str(&lval);
                self.out.push(' ');
                self.out.push_str(e.to_assign);
                self.out.push(' ');
                self.out.push_str(&val_str);
                if !is_multiline {
                    self.out.push_str(per);
                }
                self.out.push('\n');
            }

            StmtNode::Display(expr) => {
                let expr_str = self.fmt_expr_in_stmt(expr, indent);
                let is_multiline = expr_str.contains('\n');
                self.emit_indent(indent);
                self.out.push_str(e.say);
                self.out.push(' ');
                self.out.push_str(&expr_str);
                if !is_multiline {
                    self.out.push_str(per);
                }
                self.out.push('\n');
            }

            StmtNode::Return(expr) => {
                let expr_str = self.fmt_expr_in_stmt(expr, indent);
                let is_multiline = expr_str.contains('\n');
                self.emit_indent(indent);
                self.out.push_str(e.give_back);
                self.out.push(' ');
                self.out.push_str(&expr_str);
                if !is_multiline {
                    self.out.push_str(per);
                }
                self.out.push('\n');
            }

            StmtNode::Break => {
                self.emit_indent(indent);
                self.out.push_str(e.stop);
                self.out.push_str(per);
                self.out.push('\n');
            }

            StmtNode::Continue => {
                self.emit_indent(indent);
                self.out.push_str(e.skip);
                self.out.push_str(per);
                self.out.push('\n');
            }

            StmtNode::Spawn(func_name, args) => {
                self.emit_indent(indent);
                self.out.push_str(e.spawn);
                self.out.push(' ');
                self.out.push_str(func_name);
                self.out.push('(');
                let arg_strs: Vec<String> = args
                    .iter()
                    .map(|a| self.fmt_expr(a, Prec::Lowest, ExprCtx::normal().call_arg()))
                    .collect();
                self.out.push_str(&arg_strs.join(", "));
                self.out.push(')');
                self.out.push_str(per);
                self.out.push('\n');
            }

            StmtNode::Send(chan, val) => {
                self.emit_indent(indent);
                self.out.push_str(e.send);
                self.out.push(' ');
                self.out.push_str(&self.fmt_expr(val, Prec::Lowest, ExprCtx::normal()));
                self.out.push(' ');
                self.out.push_str(e.to_chan);
                self.out.push(' ');
                self.out.push_str(&self.fmt_expr(chan, Prec::Lowest, ExprCtx::normal()));
                self.out.push_str(per);
                self.out.push('\n');
            }

            StmtNode::If(cond, then_branch, else_branch) => {
                self.emit_if_stmt(cond, then_branch, else_branch.as_deref(), indent, known, false);
            }

            StmtNode::RepeatWhile(cond, body) => {
                let cond_str = self.fmt_expr(cond, Prec::Lowest, ExprCtx::condition());
                if body.len() == 1 && is_simple_inline_stmt(&body[0]) {
                    let mut inner_known = known.clone();
                    if let Some(inline) = self.try_format_inline_stmt(&body[0], &mut inner_known) {
                        if cond_str.len() + inline.len() <= 76 && !inline.contains('\n') {
                            self.emit_indent(indent);
                            self.out.push_str(e.repeat_while);
                            self.out.push(' ');
                            self.out.push_str(&cond_str);
                            self.out.push_str(self.comma());
                            self.out.push_str(&inline);
                            self.out.push_str(per);
                            self.out.push('\n');
                            return;
                        }
                    }
                }
                self.emit_indent(indent);
                self.out.push_str(e.repeat_while);
                self.out.push(' ');
                self.out.push_str(&cond_str);
                self.out.push_str(per);
                self.out.push('\n');
                let mut inner_known = known.clone();
                self.emit_stmts(body, indent, &mut inner_known);
                self.emit_indent(indent);
                self.out.push_str(e.done);
                self.out.push_str(per);
                self.out.push('\n');
            }

            StmtNode::ForEach(var, iterable, body) => {
                let iter_str = self.fmt_expr(iterable, Prec::Lowest, ExprCtx::normal());
                let mut inner_known = known.clone();
                inner_known.insert(var.clone());
                if body.len() == 1 && is_simple_inline_stmt(&body[0]) {
                    if let Some(inline) = self.try_format_inline_stmt(&body[0], &mut inner_known) {
                        if iter_str.len() + inline.len() <= 76 && !inline.contains('\n') {
                            self.emit_indent(indent);
                            self.out.push_str(e.for_each);
                            self.out.push(' ');
                            self.out.push_str(var);
                            self.out.push(' ');
                            self.out.push_str(e.r#in);
                            self.out.push(' ');
                            self.out.push_str(&iter_str);
                            self.out.push_str(self.comma());
                            self.out.push_str(&inline);
                            self.out.push_str(per);
                            self.out.push('\n');
                            return;
                        }
                    }
                }
                self.emit_indent(indent);
                self.out.push_str(e.for_each);
                self.out.push(' ');
                self.out.push_str(var);
                self.out.push(' ');
                self.out.push_str(e.r#in);
                self.out.push(' ');
                self.out.push_str(&iter_str);
                self.out.push_str(per);
                self.out.push('\n');
                self.emit_stmts(body, indent, &mut inner_known);
                self.emit_indent(indent);
                self.out.push_str(e.done);
                self.out.push_str(per);
                self.out.push('\n');
            }

            StmtNode::Match(match_expr, arms) => {
                self.emit_match_stmt(match_expr, arms, indent, known);
            }

            StmtNode::ExprStmt(expr) => {
                self.emit_expr_stmt(expr, indent);
            }
            StmtNode::MatchGuard(_) => {}
            StmtNode::Requires(cond) => {
                let cond_str = self.fmt_expr(cond, Prec::Lowest, ExprCtx::condition());
                self.emit_indent(indent);
                self.out.push_str(e.it_requires);
                self.out.push(' ');
                self.out.push_str(&cond_str);
                self.out.push_str(per);
                self.out.push('\n');
            }
            StmtNode::Ensures(cond) => {
                let cond_str = self.fmt_expr(cond, Prec::Lowest, ExprCtx::condition());
                self.emit_indent(indent);
                self.out.push_str(e.it_guarantees);
                self.out.push(' ');
                self.out.push_str(&cond_str);
                self.out.push_str(per);
                self.out.push('\n');
            }
            StmtNode::Invariant(cond) => {
                let cond_str = self.fmt_expr(cond, Prec::Lowest, ExprCtx::condition());
                self.emit_indent(indent);
                self.out.push_str(e.maintaining);
                self.out.push(' ');
                self.out.push_str(&cond_str);
                self.out.push_str(per);
                self.out.push('\n');
            }
            StmtNode::Decreases(expr) => {
                let expr_str = self.fmt_expr(expr, Prec::Lowest, ExprCtx::normal());
                self.emit_indent(indent);
                self.out.push_str(e.decreasing);
                self.out.push(' ');
                self.out.push_str(&expr_str);
                self.out.push_str(per);
                self.out.push('\n');
            }
            StmtNode::Assert(cond) => {
                let cond_str = self.fmt_expr(cond, Prec::Lowest, ExprCtx::condition());
                self.emit_indent(indent);
                self.out.push_str(e.assert_that);
                self.out.push(' ');
                self.out.push_str(&cond_str);
                self.out.push_str(per);
                self.out.push('\n');
            }
            StmtNode::GhostSet(name, expr, ta) => {
                let expr_str = self.fmt_expr(expr, Prec::Lowest, ExprCtx::normal());
                self.emit_indent(indent);
                self.out.push_str(e.ghost);
                self.out.push(' ');
                self.out.push_str(e.let_low);
                self.out.push(' ');
                self.out.push_str(name);
                if let Some(t) = ta {
                    self.out.push(' ');
                    self.out.push_str(e.r#as);
                    self.out.push(' ');
                    self.out.push_str(&self.fmt_type(t));
                }
                self.out.push(' ');
                self.out.push_str(e.be);
                self.out.push(' ');
                self.out.push_str(&expr_str);
                self.out.push_str(per);
                self.out.push('\n');
            }
            StmtNode::UseLemma(name, args) => {
                self.emit_indent(indent);
                self.out.push_str(e.by_lemma);
                self.out.push(' ');
                self.out.push_str(name);
                self.out.push('(');
                let rendered: Vec<String> = args
                    .iter()
                    .map(|a| self.fmt_expr(a, Prec::Lowest, ExprCtx::normal().call_arg()))
                    .collect();
                self.out.push_str(&rendered.join(&format!(" {} ", e.and)));
                self.out.push(')');
                self.out.push_str(per);
                self.out.push('\n');
            }
        }
    }

    fn emit_if_stmt(
        &mut self,
        cond: &Expr,
        then_branch: &[Stmt],
        else_branch: Option<&[Stmt]>,
        indent: usize,
        known: &mut HashSet<String>,
        is_else_if: bool,
    ) {
        let e = self.e();
        let per = self.period();
        let cond_str = self.fmt_expr(cond, Prec::Lowest, ExprCtx::condition());
        let prefix = if is_else_if { e.otherwise_if } else { e.r#if };

        if else_branch.is_some() && ends_with_open_if(then_branch) {
            self.emit_indent(indent);
            self.out.push_str(prefix);
            self.out.push(' ');
            self.out.push_str(&cond_str);
            self.out.push_str(":\n");
            let mut then_known = known.clone();
            self.emit_stmts(then_branch, indent + 1, &mut then_known);
            if let Some(eb) = else_branch {
                if eb.len() == 1 {
                    if let StmtNode::If(ec, et, ee) = &eb[0].node {
                        self.emit_if_stmt(ec, et, ee.as_deref(), indent, known, true);
                        return;
                    }
                }
                self.emit_indent(indent);
                self.out.push_str(e.otherwise);
                self.out.push_str(":\n");
                let mut else_known = known.clone();
                self.emit_stmts(eb, indent + 1, &mut else_known);
            }
            return;
        }

        // Inline single-statement `If`
        let mut then_known = known.clone();
        let inline_then = if then_branch.len() == 1 && is_simple_inline_stmt(&then_branch[0]) {
            self.try_format_inline_stmt(&then_branch[0], &mut then_known)
                .filter(|s| cond_str.len() + s.len() <= 76 && !s.contains('\n'))
        } else {
            None
        };

        if let Some(inline) = inline_then {
            self.emit_indent(indent);
            self.out.push_str(prefix);
            self.out.push(' ');
            self.out.push_str(&cond_str);
            self.out.push_str(self.comma());
            self.out.push_str(&inline);
            self.out.push_str(per);
            self.out.push('\n');

            if let Some(eb) = else_branch {
                self.emit_else_tail(eb, indent, known);
            }
            return;
        }

        // Multi-statement `If`
        self.emit_indent(indent);
        self.out.push_str(prefix);
        self.out.push(' ');
        self.out.push_str(&cond_str);
        self.out.push_str(per);
        self.out.push('\n');
        let mut then_known2 = known.clone();
        self.emit_stmts(then_branch, indent, &mut then_known2);

        if let Some(eb) = else_branch {
            self.emit_else_tail(eb, indent, known);
        } else {
            self.emit_indent(indent);
            self.out.push_str(e.done);
            self.out.push_str(per);
            self.out.push('\n');
        }
    }

    fn emit_else_tail(&mut self, eb: &[Stmt], indent: usize, known: &mut HashSet<String>) {
        let e = self.e();
        let per = self.period();
        if eb.len() == 1 {
            if let StmtNode::If(ec, et, ee) = &eb[0].node {
                self.emit_if_stmt(ec, et, ee.as_deref(), indent, known, true);
                return;
            }
        }
        let mut else_known = known.clone();
        if eb.len() == 1 && is_simple_inline_stmt(&eb[0]) {
            if let Some(inline) = self.try_format_inline_stmt(&eb[0], &mut else_known) {
                if inline.len() <= 76 && !inline.contains('\n') {
                    self.emit_indent(indent);
                    self.out.push_str(e.otherwise);
                    self.out.push_str(self.comma());
                    self.out.push_str(&inline);
                    self.out.push_str(per);
                    self.out.push('\n');
                    return;
                }
            }
        }
        self.emit_indent(indent);
        self.out.push_str(e.otherwise);
        self.out.push_str(per);
        self.out.push('\n');
        let mut else_known2 = known.clone();
        self.emit_stmts(eb, indent, &mut else_known2);
        self.emit_indent(indent);
        self.out.push_str(e.done);
        self.out.push_str(per);
        self.out.push('\n');
    }

    fn emit_match_stmt(
        &mut self,
        match_expr: &Expr,
        arms: &[(String, Vec<String>, Vec<Stmt>)],
        indent: usize,
        known: &mut HashSet<String>,
    ) {
        let e = self.e();
        let per = self.period();
        let is_enum_match = arms.iter().any(|(pat, bindings, _)| {
            !bindings.is_empty() || pat.split('\x1f').any(|p| self.enum_variants.contains(p))
        });

        self.emit_indent(indent);
        self.out.push_str(e.check);
        self.out.push(' ');
        self.out.push_str(&self.fmt_expr(match_expr, Prec::Lowest, ExprCtx::normal()));
        self.out.push_str(per);
        self.out.push('\n');

        for (pat, bindings, body) in arms {
            let mut arm_known = known.clone();
            for b in bindings {
                arm_known.insert(b.clone());
            }

            let (guard_opt, actual_body) = match body.first() {
                Some(s) => match &s.node {
                    StmtNode::MatchGuard(g) => (Some(g), &body[1..]),
                    _ => (None, body.as_slice()),
                },
                None => (None, body.as_slice()),
            };

            let is_wildcard = pat == "_" || pat == "default";
            let header = if is_wildcard {
                e.otherwise.to_string()
            } else {
                let mut h = format!("{} ", e.when);
                let or_sep = format!(" {} ", e.or);
                let formatted_pats: Vec<String> = pat
                    .split('\x1f')
                    .map(|p| self.fmt_match_pattern(p, bindings, is_enum_match))
                    .collect();
                h.push_str(&formatted_pats.join(&or_sep));
                if !bindings.is_empty() {
                    h.push(' ');
                    h.push_str(e.with);
                    h.push(' ');
                    h.push_str(&bindings.join(&format!(" {} ", e.and)));
                }
                if let Some(g) = guard_opt {
                    h.push_str(" if ");
                    h.push_str(&self.fmt_expr(g, Prec::Lowest, ExprCtx::condition()));
                }
                h
            };

            if actual_body.len() == 1 && is_simple_inline_stmt(&actual_body[0]) {
                if let Some(inline) = self.try_format_inline_stmt(&actual_body[0], &mut arm_known) {
                    if header.len() + inline.len() <= 76 && !inline.contains('\n') {
                        self.emit_indent(indent);
                        self.out.push_str(&header);
                        self.out.push_str(self.comma());
                        self.out.push_str(&inline);
                        self.out.push_str(per);
                        self.out.push('\n');
                        continue;
                    }
                }
            }

            self.emit_indent(indent);
            self.out.push_str(&header);
            self.out.push_str(per);
            self.out.push('\n');
            self.emit_stmts(actual_body, indent, &mut arm_known);
            self.emit_indent(indent);
            self.out.push_str(e.done);
            self.out.push_str(per);
            self.out.push('\n');
        }

        self.emit_indent(indent);
        self.out.push_str(e.done);
        self.out.push_str(per);
        self.out.push('\n');
    }

    fn fmt_match_pattern(&self, pat: &str, bindings: &[String], is_enum_match: bool) -> String {
        if !bindings.is_empty() || self.enum_variants.contains(pat) || is_enum_match {
            if is_valid_ident(pat) {
                return pat.to_string();
            }
        }
        // All ASCII digits → integer pattern
        if !pat.is_empty() && pat.chars().all(|c| c.is_ascii_digit()) {
            return pat.to_string();
        }
        // Check if original source explicitly quoted this pattern as a string literal
        if let Some(src) = self.original_source {
            let quoted = format!("\"{}\"", escape_string(pat));
            if src.contains(&quoted) {
                return quoted;
            }
        }
        // Imported PascalCase enum variant (e.g. `None`, `Some`, `Ok`, `Err`)
        if is_valid_ident(pat)
            && pat.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && pat.chars().any(|c| c.is_ascii_lowercase())
        {
            return pat.to_string();
        }
        format!("\"{}\"", escape_string(pat))
    }

    fn emit_expr_stmt(&mut self, expr: &Expr, indent: usize) {
        let per = self.period();
        if let Some(prose) = self.try_format_prose_expr_stmt(expr) {
            self.emit_indent(indent);
            self.out.push_str(&prose);
            self.out.push_str(per);
            self.out.push('\n');
            return;
        }
        let s = self.fmt_expr_in_stmt(expr, indent);
        let is_multiline = s.contains('\n');
        self.emit_indent(indent);
        self.out.push_str(&s);
        if !is_multiline {
            self.out.push_str(per);
        }
        self.out.push('\n');
    }

    fn try_format_prose_expr_stmt(&self, expr: &Expr) -> Option<String> {
        let e = self.e();
        match &expr.node {
            ExprNode::Call(name, args) => match (name.as_str(), args.as_slice()) {
                ("append_list", [lst, val]) => {
                    let v = self.fmt_expr(val, Prec::Lowest, ExprCtx::normal());
                    let l = self.fmt_expr(lst, Prec::Lowest, ExprCtx::normal());
                    if !v.contains('\n') && !l.contains('\n') {
                        return Some(format!("{} {} {} {}", e.append, v, e.to_list, l));
                    }
                    None
                }
                ("set_list", [lst, idx, val]) => {
                    let l = self.fmt_call_operand(lst);
                    let v = self.fmt_expr(val, Prec::Lowest, ExprCtx::normal());
                    if v.contains('\n') || l.contains('\n') {
                        return None;
                    }
                    if matches!(idx.node, ExprNode::Integer(0)) {
                        return Some(format!("{} {} {} {}", e.change_first_item_of, l, e.to_assign, v));
                    }
                    let i = self.fmt_index_operand(idx);
                    if i.contains('\n') {
                        return None;
                    }
                    Some(format!("{} {} {} {} {} {}", e.change_item, i, e.of, l, e.to_assign, v))
                }
                ("remove_list", [lst, idx]) => {
                    let i = self.fmt_expr(idx, Prec::Lowest, ExprCtx::normal());
                    let l = self.fmt_expr(lst, Prec::Lowest, ExprCtx::normal());
                    if !i.contains('\n') && !l.contains('\n') {
                        return Some(format!("{} {} {} {}", e.remove_item, i, e.from, l));
                    }
                    None
                }
                ("pop_list", [lst]) => {
                    let l = self.fmt_expr(lst, Prec::Lowest, ExprCtx::normal());
                    if !l.contains('\n') {
                        return Some(format!("{} {}", e.remove_last_item_from, l));
                    }
                    None
                }
                ("write_file_content", [path, content]) => {
                    let c = self.fmt_expr(content, Prec::Lowest, ExprCtx::normal());
                    let p = self.fmt_expr(path, Prec::Lowest, ExprCtx::normal());
                    if !c.contains('\n') && !p.contains('\n') {
                        return Some(format!("{} {} {} {}", e.write, c, e.to_the_file, p));
                    }
                    None
                }
                _ => None,
            },
            ExprNode::MethodCall(obj, method, args) => {
                if self.can_use_ask_method(obj, args, ExprCtx::normal()) {
                    return Some(self.fmt_ask_method(obj, method, args, true));
                }
                None
            }
            _ => None,
        }
    }

    fn try_format_inline_stmt(&self, stmt: &Stmt, known: &mut HashSet<String>) -> Option<String> {
        let e = self.e();
        match &stmt.node {
            StmtNode::Return(e_expr) => {
                let s = self.fmt_expr(e_expr, Prec::Lowest, ExprCtx::normal());
                if s.contains('\n') { return None; }
                Some(format!("{} {}", e.give_back_low, s))
            }
            StmtNode::Display(e_expr) => {
                let s = self.fmt_expr(e_expr, Prec::Lowest, ExprCtx::normal());
                if s.contains('\n') { return None; }
                Some(format!("{} {}", e.say_low, s))
            }
            StmtNode::Break => Some(e.stop_low.to_string()),
            StmtNode::Continue => Some(e.skip_low.to_string()),
            StmtNode::Set(name, expr, type_ann) => {
                if type_ann.is_none() && known.contains(name) {
                    if let ExprNode::Binary(lhs, op, rhs) = &expr.node {
                        if matches!(&lhs.node, ExprNode::Identifier(id) if id == name) {
                            match op {
                                Op::Add if !matches!(rhs.node, ExprNode::Integer(0)) => {
                                    let r = self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal());
                                    if r.contains('\n') { return None; }
                                    return Some(format!("{} {} {} {}", e.increase_low, name, e.by, r));
                                }
                                Op::Sub => {
                                    let r = self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal());
                                    if r.contains('\n') { return None; }
                                    return Some(format!("{} {} {} {}", e.decrease_low, name, e.by, r));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let s = self.fmt_expr(expr, Prec::Lowest, ExprCtx::normal());
                if s.contains('\n') { return None; }
                let out = if let Some(ty) = type_ann {
                    format!("{} {} {} {} {} {}", e.let_low, name, e.r#as, self.fmt_type(ty), e.be, s)
                } else if known.contains(name) {
                    format!("{} {} {} {}", e.change_low, name, e.to_assign, s)
                } else {
                    format!("{} {} {} {}", e.let_low, name, e.be, s)
                };
                known.insert(name.clone());
                Some(out)
            }
            StmtNode::FieldSet(obj, field, val) => {
                let lval = self.fmt_field_lvalue(obj, field);
                if let ExprNode::Binary(lhs, op, rhs) = &val.node {
                    if let ExprNode::FieldAccess(lobj, lfield) = &lhs.node {
                        if lfield == field && expr_structurally_equal(lobj, obj) {
                            match op {
                                Op::Add if !matches!(rhs.node, ExprNode::Integer(0)) => {
                                    let r = self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal());
                                    if r.contains('\n') { return None; }
                                    return Some(format!("{} {} {} {}", e.increase_low, lval, e.by, r));
                                }
                                Op::Sub => {
                                    let r = self.fmt_expr(rhs, Prec::Lowest, ExprCtx::normal());
                                    if r.contains('\n') { return None; }
                                    return Some(format!("{} {} {} {}", e.decrease_low, lval, e.by, r));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let s = self.fmt_expr(val, Prec::Lowest, ExprCtx::normal());
                if s.contains('\n') { return None; }
                Some(format!("{} {} {} {}", e.change_low, lval, e.to_assign, s))
            }
            StmtNode::Send(chan, val) => {
                let v = self.fmt_expr(val, Prec::Lowest, ExprCtx::normal());
                let c = self.fmt_expr(chan, Prec::Lowest, ExprCtx::normal());
                if v.contains('\n') || c.contains('\n') { return None; }
                Some(format!("{} {} {} {}", e.send_low, v, e.to_chan, c))
            }
            StmtNode::ExprStmt(expr) => {
                if let Some(prose) = self.try_format_prose_expr_stmt(expr) {
                    return Some(lowercase_first(&prose));
                }
                let s = self.fmt_expr(expr, Prec::Lowest, ExprCtx::normal());
                if s.contains('\n') { return None; }
                Some(s)
            }
            _ => None,
        }
    }

    fn fmt_field_lvalue(&self, obj: &Expr, field: &str) -> String {
        let e = self.e();
        if let Some(chain) = self.try_fmt_lvalue_chain(obj) {
            if chain == e.my {
                return format!("{} {}", e.my, field);
            }
            return match e.possessive_mode {
                "apostrophe_s" => format!("{}'s {}", chain, field),
                "word" => format!("{} {} {}", chain, e.possessive_word, field),
                _ => format!("{}.{}", chain, field),
            };
        }
        if self.lang.code == "en" {
            format!("the {} of {}", field, self.fmt_call_operand(obj))
        } else {
            format!("{}.{}", self.fmt_call_operand(obj), field)
        }
    }

    fn try_fmt_lvalue_chain(&self, expr: &Expr) -> Option<String> {
        let e = self.e();
        match &expr.node {
            ExprNode::Identifier(id) => {
                if self.in_method && id == "self" {
                    Some(e.my.to_string())
                } else {
                    Some(id.clone())
                }
            }
            ExprNode::FieldAccess(inner, field) => {
                let base = self.try_fmt_lvalue_chain(inner)?;
                if base == e.my {
                    Some(format!("{} {}", e.my, field))
                } else {
                    match e.possessive_mode {
                        "apostrophe_s" => Some(format!("{}'s {}", base, field)),
                        "word" => Some(format!("{} {} {}", base, e.possessive_word, field)),
                        _ => Some(format!("{}.{}", base, field)),
                    }
                }
            }
            _ => None,
        }
    }

    fn fmt_expr_in_stmt(&self, expr: &Expr, indent: usize) -> String {
        if let ExprNode::Closure(params, body) = &expr.node {
            return self.fmt_closure(params, body, indent, false);
        }
        self.fmt_expr(expr, Prec::Lowest, ExprCtx::normal_at(indent))
    }

    fn fmt_closure(&self, params: &[String], body: &[Stmt], indent: usize, in_call_arg: bool) -> String {
        let e = self.e();
        let param_str = params.join(&format!(" {} ", e.and));
        if body.len() == 1 {
            if let StmtNode::Return(ret) = &body[0].node {
                let ret_str = self.fmt_expr(ret, Prec::Lowest, ExprCtx::normal_at(indent));
                if !ret_str.contains('\n') {
                    return format!("{} {}: {} {}", e.given, param_str, e.give_back_low, ret_str);
                }
            }
        }
        let mut sub = ProseEmitter {
            out: String::new(),
            comments: CommentIndex {
                file_header: Vec::new(),
                attached: HashMap::new(),
            },
            original_source: self.original_source,
            lang: self.lang,
            enum_variants: self.enum_variants.clone(),
            in_method: self.in_method,
            inside_call_closure: self.inside_call_closure || in_call_arg,
            untyped_params: params.iter().cloned().collect(),
        };
        let mut known: HashSet<String> = params.iter().cloned().collect();
        sub.emit_stmts(body, indent + 1, &mut known);
        let body_text = sub.out.trim_end_matches('\n');
        format!("{} {}:\n{}", e.given, param_str, body_text)
    }

    fn fmt_expr(&self, expr: &Expr, parent_prec: Prec, ctx: ExprCtx) -> String {
        let (s, prec) = self.fmt_expr_inner(expr, ctx);
        if prec < parent_prec {
            format!("({})", s)
        } else {
            s
        }
    }

    fn fmt_call_operand(&self, expr: &Expr) -> String {
        self.fmt_expr(expr, Prec::Call, ExprCtx::normal())
    }

    fn fmt_index_operand(&self, idx: &Expr) -> String {
        match &idx.node {
            ExprNode::Integer(n) if *n >= 0 => n.to_string(),
            ExprNode::Identifier(id) if !is_prose_index_ambiguous(id) => id.clone(),
            _ => format!("({})", self.fmt_expr(idx, Prec::Lowest, ExprCtx::normal())),
        }
    }

    fn fmt_expr_inner(&self, expr: &Expr, ctx: ExprCtx) -> (String, Prec) {
        let e = self.e();
        match &expr.node {
            ExprNode::Integer(n) => {
                if *n < 0 {
                    (n.to_string(), Prec::Unary)
                } else {
                    (n.to_string(), Prec::Atom)
                }
            }
            ExprNode::FloatLiteral(f) => {
                let s = fmt_float(*f);
                let prec = if *f < 0.0 { Prec::Unary } else { Prec::Atom };
                (s, prec)
            }
            ExprNode::BoolLiteral(b) => {
                (if *b { e.yes } else { e.no }.to_string(), Prec::Atom)
            }
            ExprNode::StringLiteral(s) => {
                (format!("\"{}\"", escape_string(s)), Prec::Atom)
            }
            ExprNode::Identifier(id) => {
                if self.in_method && !ctx.in_fstring && id == "self" {
                    (e.me.to_string(), Prec::Atom)
                } else {
                    (id.clone(), Prec::Atom)
                }
            }
            ExprNode::Channel => (e.channel.to_string(), Prec::Atom),
            ExprNode::Receive(ch) => {
                let c = self.fmt_expr(ch, Prec::Call, ExprCtx::normal());
                (format!("{} {}", e.receive_from, c), Prec::Lowest)
            }
            ExprNode::Borrow(inner) => {
                let i = self.fmt_expr(inner, Prec::Call, ExprCtx::normal());
                (format!("{} {}", e.borrow, i), Prec::Lowest)
            }
            ExprNode::MutBorrow(inner) => {
                let i = self.fmt_expr(inner, Prec::Call, ExprCtx::normal());
                (format!("{} {}", e.mut_borrow, i), Prec::Lowest)
            }
            ExprNode::Await(inner) => {
                let i = self.fmt_expr(inner, Prec::Call, ExprCtx::normal());
                (format!("{} {}", e.r#await, i), Prec::Lowest)
            }
            ExprNode::TryExpr(inner) => {
                let i = self.fmt_expr(inner, Prec::Call, ExprCtx::normal());
                (format!("{} {}", e.r#try, i), Prec::Lowest)
            }
            ExprNode::UnaryNot(inner) => {
                let i = self.fmt_expr(inner, Prec::Unary, ExprCtx::normal());
                (format!("{} {}", e.not, i), Prec::Unary)
            }
            ExprNode::UnaryNeg(inner) => {
                let i = self.fmt_expr(inner, Prec::Call, ExprCtx::normal());
                (format!("-{}", i), Prec::Unary)
            }
            ExprNode::Binary(lhs, op, rhs) => {
                let is_plus_zero = matches!(op, Op::Add) && matches!(rhs.node, ExprNode::Integer(0));
                let prec = match op {
                    Op::Add | Op::Sub => Prec::Sum,
                    Op::Mul | Op::Div | Op::Mod => Prec::Product,
                };
                let lhs_ctx = ExprCtx {
                    in_condition: false,
                    inside_plus_zero: is_plus_zero,
                    ..ctx
                };
                let rhs_ctx = ExprCtx {
                    in_condition: false,
                    inside_plus_zero: false,
                    ..ctx
                };
                let l = self.fmt_expr(lhs, prec, lhs_ctx);
                let right_min = Prec::from_u8(prec as u8 + 1);
                let r = self.fmt_expr(rhs, right_min, rhs_ctx);
                let op_str = match op {
                    Op::Add => "+",
                    Op::Sub => "-",
                    Op::Mul => "*",
                    Op::Div => "/",
                    Op::Mod => "%",
                };
                (format!("{} {} {}", l, op_str, r), prec)
            }
            ExprNode::Comparison(lhs, op, rhs) => {
                let sub_ctx = ExprCtx {
                    in_condition: false,
                    inside_plus_zero: false,
                    ..ctx
                };
                let l = self.fmt_expr(lhs, Prec::Sum, sub_ctx);
                let r = self.fmt_expr(rhs, Prec::Sum, sub_ctx);
                let rhs_ambig = rhs_starts_with_is_predicate_or_not(rhs);
                let op_str = match op {
                    CompOp::Equals => {
                        if rhs_ambig { e.equals } else { e.is }
                    }
                    CompOp::NotEquals => {
                        if rhs_ambig { "!=" } else { e.is_not }
                    }
                    CompOp::LessThan => e.is_less_than,
                    CompOp::GreaterThan => e.is_greater_than,
                    CompOp::LessEqual => e.is_at_most,
                    CompOp::GreaterEqual => e.is_at_least,
                };
                (format!("{} {} {}", l, op_str, r), Prec::Comparison)
            }
            ExprNode::Logical(lhs, op, rhs) => {
                let (prec, op_str) = match op {
                    LogicalOp::And => {
                        let kw = if ctx.in_condition && !ctx.in_call_args && !self.inside_call_closure {
                            e.and
                        } else {
                            e.and_also
                        };
                        (Prec::And, kw)
                    }
                    LogicalOp::Or => {
                        let kw = if ctx.in_condition && !ctx.in_call_args && !self.inside_call_closure {
                            e.or
                        } else {
                            e.or_else
                        };
                        (Prec::Or, kw)
                    }
                };
                let l = self.fmt_expr(lhs, prec, ctx);
                let right_min = Prec::from_u8(prec as u8 + 1);
                let r = self.fmt_expr(rhs, right_min, ctx);
                (format!("{} {} {}", l, op_str, r), prec)
            }
            ExprNode::FieldAccess(obj, field) => {
                if self.in_method && !ctx.in_fstring && matches!(&obj.node, ExprNode::Identifier(id) if id == "self") {
                    if is_my_reserved_word(field) {
                        return match e.possessive_mode {
                            "apostrophe_s" => (format!("{}'s {}", e.me, field), Prec::Call),
                            "word" => (format!("{} {} {}", e.me, e.possessive_word, field), Prec::Call),
                            _ => (format!("{}.{}", e.me, field), Prec::Call),
                        };
                    }
                    return (format!("{} {}", e.my, field), Prec::Call);
                }
                let sub = ctx.method_recv();
                if is_possessive_receiver(obj) {
                    let o = self.fmt_expr(obj, Prec::Call, sub);
                    return match e.possessive_mode {
                        "apostrophe_s" => (format!("{}'s {}", o, field), Prec::Call),
                        "word" => (format!("{} {} {}", o, e.possessive_word, field), Prec::Call),
                        _ => (format!("{}.{}", o, field), Prec::Call),
                    };
                }
                let o = self.fmt_expr(obj, Prec::Call, sub);
                (format!("{}.{}", o, field), Prec::Call)
            }
            ExprNode::ListLiteral(items) => {
                if items.is_empty() {
                    return (e.empty_list.to_string(), Prec::Atom);
                }
                let parts: Vec<String> = items
                    .iter()
                    .map(|it| self.fmt_expr(it, Prec::Lowest, ctx.list_elem()))
                    .collect();
                (format!("[{}]", parts.join(", ")), Prec::Atom)
            }
            ExprNode::MapLiteral(entries) => {
                if entries.is_empty() {
                    return ("{}".to_string(), Prec::Atom);
                }
                let parts: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| {
                        let ks = self.fmt_expr(k, Prec::Lowest, ctx.list_elem());
                        let vs = self.fmt_expr(v, Prec::Lowest, ctx.list_elem());
                        format!("{}: {}", ks, vs)
                    })
                    .collect();
                (format!("{{{}}}", parts.join(", ")), Prec::Atom)
            }
            ExprNode::Old(inner) => {
                let s = self.fmt_expr(inner, Prec::Lowest, ExprCtx::normal());
                (format!("old({})", s), Prec::Atom)
            }
            ExprNode::Hole(Some(hint)) => (format!("todo(\"{}\")", escape_string(hint)), Prec::Atom),
            ExprNode::Hole(None) => ("?".to_string(), Prec::Atom),
            ExprNode::ForAll { var, domain, body } => {
                let b = self.fmt_expr(body, Prec::Lowest, ExprCtx::condition());
                let s = match domain {
                    crate::ast::QuantDomain::Range(lo, hi) => {
                        let l = self.fmt_expr(lo, Prec::Lowest, ExprCtx::normal());
                        let h = self.fmt_expr(hi, Prec::Lowest, ExprCtx::normal());
                        format!("{} {} {} {}..{} {} {}", e.for_every, var, e.r#in, l, h, e.satisfies, b)
                    }
                    crate::ast::QuantDomain::List(xs) => {
                        let x = self.fmt_expr(xs, Prec::Lowest, ExprCtx::normal());
                        format!("{} {} {} {} {} {}", e.for_every, var, e.r#in, x, e.satisfies, b)
                    }
                };
                (s, Prec::Lowest)
            }
            ExprNode::Exists { var, domain, body } => {
                let b = self.fmt_expr(body, Prec::Lowest, ExprCtx::condition());
                let s = match domain {
                    crate::ast::QuantDomain::Range(lo, hi) => {
                        let l = self.fmt_expr(lo, Prec::Lowest, ExprCtx::normal());
                        let h = self.fmt_expr(hi, Prec::Lowest, ExprCtx::normal());
                        format!("{} {} {} {}..{} {} {}", e.there_exists, var, e.r#in, l, h, e.satisfies, b)
                    }
                    crate::ast::QuantDomain::List(xs) => {
                        let x = self.fmt_expr(xs, Prec::Lowest, ExprCtx::normal());
                        format!("{} {} {} {} {} {}", e.there_exists, var, e.r#in, x, e.satisfies, b)
                    }
                };
                (s, Prec::Lowest)
            }
            ExprNode::StructCreate(name, fields) => {
                if fields.is_empty() {
                    return (format!("{} {}", e.a_new, name), Prec::Atom);
                }
                let mut rendered = Vec::with_capacity(fields.len());
                for (fname, fval) in fields {
                    let val_str = self.fmt_expr(fval, Prec::Lowest, ctx.struct_val());
                    let wrapped = if needs_struct_val_parens(fval) {
                        format!("({})", val_str)
                    } else {
                        val_str
                    };
                    rendered.push(format!("{} {} {}", fname, e.is, wrapped));
                }
                let joined = self.join_and(&rendered);
                (format!("{} {} {} {}", e.a_new, name, e.with, joined), Prec::Lowest)
            }
            ExprNode::EnumCreate(_enum_name, variant, args) => {
                if args.is_empty() {
                    return (variant.clone(), Prec::Atom);
                }
                let arg_strs: Vec<String> = args
                    .iter()
                    .map(|a| {
                        let s = self.fmt_expr(a, Prec::Lowest, ExprCtx::normal().call_arg());
                        if matches!(a.node, ExprNode::EnumCreate(_, _, _) | ExprNode::StructCreate(_, _)) {
                            format!("({})", s)
                        } else {
                            s
                        }
                    })
                    .collect();
                (format!("{} {} {}", variant, e.with, arg_strs.join(&format!(" {} ", e.and))), Prec::Lowest)
            }
            ExprNode::MethodCall(obj, method, args) => {
                if self.can_use_ask_method(obj, args, ctx) {
                    let prec = if args.is_empty() { Prec::Unary } else { Prec::Lowest };
                    return (self.fmt_ask_method(obj, method, args, false), prec);
                }
                let o = self.fmt_expr(obj, Prec::Call, ctx.method_recv());
                let arg_strs: Vec<String> = args
                    .iter()
                    .map(|a| self.fmt_expr(a, Prec::Lowest, ctx.call_arg()))
                    .collect();
                (format!("{}.{}({})", o, method, format_paren_args(&arg_strs, ctx.indent)), Prec::Call)
            }
            ExprNode::Closure(params, body) => {
                (self.fmt_closure(params, body, ctx.indent, ctx.in_call_args), Prec::Lowest)
            }
            ExprNode::Call(name, args) => self.fmt_call_expr(name, args, ctx),
        }
    }

    fn fmt_call_expr(&self, name: &str, args: &[Expr], ctx: ExprCtx) -> (String, Prec) {
        let e = self.e();
        if name == "concat" || name == "ep_auto_to_string" {
            if let Some(fstr) = self.try_reconstruct_fstring(name, args) {
                return (fstr, Prec::Atom);
            }
        }

        match (name, args) {
            ("create_list", []) if !ctx.inside_plus_zero => {
                return (e.empty_list.to_string(), Prec::Atom);
            }
            ("create_map", []) if !ctx.inside_plus_zero => {
                return (e.empty_map.to_string(), Prec::Atom);
            }
            ("get_list", [lst, idx]) if !ctx.inside_plus_zero && !ctx.in_method_recv => {
                let l = self.fmt_call_operand(lst);
                if matches!(idx.node, ExprNode::Integer(0)) {
                    return (format!("{} {}", e.first_item_of, l), Prec::Unary);
                }
                let i = self.fmt_index_operand(idx);
                return (format!("{} {} {} {}", e.item_prefix, i, e.of, l), Prec::Unary);
            }
            ("ep_list_last", [lst]) if !ctx.in_method_recv => {
                return (format!("{} {}", e.last_item_of, self.fmt_call_operand(lst)), Prec::Unary);
            }
            ("ep_len", [x]) if !ctx.in_method_recv => {
                return (format!("{} {}", e.length_of, self.fmt_call_operand(x)), Prec::Unary);
            }
            ("length_list", [x]) if !self.is_untyped_param_expr(x) && !ctx.inside_plus_zero && !ctx.in_method_recv => {
                return (format!("{} {}", e.length_of, self.fmt_call_operand(x)), Prec::Unary);
            }
            ("utf8_length", [x]) if !self.is_untyped_param_expr(x) && !ctx.inside_plus_zero && !ctx.in_method_recv => {
                return (format!("{} {}", e.length_of, self.fmt_call_operand(x)), Prec::Unary);
            }
            ("string_upper", [x]) if !ctx.in_method_recv => {
                return (format!("{} {}", e.uppercase_of, self.fmt_call_operand(x)), Prec::Unary);
            }
            ("string_lower", [x]) if !ctx.in_method_recv => {
                return (format!("{} {}", e.lowercase_of, self.fmt_call_operand(x)), Prec::Unary);
            }
            ("string_trim", [x]) if !ctx.in_method_recv => {
                return (format!("{} {}", e.trimmed_of, self.fmt_call_operand(x)), Prec::Unary);
            }
            ("read_file_content", [p]) if !ctx.in_method_recv => {
                return (format!("{} {}", e.read_file, self.fmt_call_operand(p)), Prec::Unary);
            }
            ("string_contains", [haystack, needle]) => {
                let h = self.fmt_expr(haystack, Prec::Sum, ExprCtx::normal());
                let n = self.fmt_expr(needle, Prec::Sum, ExprCtx::normal());
                return (format!("{} {} {}", h, e.contains, n), Prec::Comparison);
            }
            ("ep_join_text", [a, b]) => {
                let l = self.fmt_expr(a, Prec::Sum, ExprCtx::normal());
                let r = self.fmt_expr(b, Prec::Product, ExprCtx::normal());
                return (format!("{} {} {}", l, e.joined_with, r), Prec::Sum);
            }
            ("concat", [a, b])
                if !ctx.inside_plus_zero
                    && !self.is_untyped_param_expr(a)
                    && !self.is_untyped_param_expr(b)
                    && !expr_contains_call(a, "ep_auto_to_string")
                    && !expr_contains_call(b, "ep_auto_to_string") =>
            {
                let l = self.fmt_expr(a, Prec::Sum, ExprCtx::normal());
                let r = self.fmt_expr(b, Prec::Product, ExprCtx::normal());
                return (format!("{} {} {}", l, e.joined_with, r), Prec::Sum);
            }
            _ => {}
        }

        let arg_strs: Vec<String> = args
            .iter()
            .map(|a| self.fmt_expr(a, Prec::Lowest, ctx.call_arg()))
            .collect();
        (format!("{}({})", name, format_paren_args(&arg_strs, ctx.indent)), Prec::Call)
    }

    fn try_reconstruct_fstring(&self, name: &str, args: &[Expr]) -> Option<String> {
        let mut parts: Vec<FPart<'_>> = Vec::new();
        if name == "ep_auto_to_string" && args.len() == 1 {
            parts.push(FPart::Expr(&args[0]));
        } else if name == "concat" && args.len() == 2 {
            let mut has_auto = false;
            if !collect_fstring_parts(&args[0], &mut parts, &mut has_auto) {
                return None;
            }
            if !collect_fstring_parts(&args[1], &mut parts, &mut has_auto) {
                return None;
            }
            if !has_auto {
                return None;
            }
        } else {
            return None;
        }

        let mut out = String::from("f\"");
        for part in parts {
            match part {
                FPart::Lit(s) => {
                    // Escape literal braces as `{{` / `}}`? Ernos f-string lexer splits on `{`,
                    // so bail out if a literal contains `{` or `}` to avoid corrupting it.
                    if s.contains('{') || s.contains('}') {
                        return None;
                    }
                    out.push_str(&escape_string(s));
                }
                FPart::Expr(e) => {
                    let rendered = self.fmt_expr(e, Prec::Lowest, ExprCtx::fstring());
                    // Don't embed quotes, braces, or newlines inside `{...}` in f-strings.
                    if rendered.contains('"')
                        || rendered.contains('{')
                        || rendered.contains('}')
                        || rendered.contains('\n')
                    {
                        return None;
                    }
                    out.push('{');
                    out.push_str(&rendered);
                    out.push('}');
                }
            }
        }
        out.push('"');
        Some(out)
    }

    fn is_untyped_param_expr(&self, expr: &Expr) -> bool {
        matches!(&expr.node, ExprNode::Identifier(id) if self.untyped_params.contains(id))
    }

    fn can_use_ask_method(&self, obj: &Expr, args: &[Expr], ctx: ExprCtx) -> bool {
        if ctx.in_fstring || ctx.in_method_recv || ctx.in_call_args || ctx.in_inline_list || ctx.in_inline_struct {
            return false;
        }
        // `ask <obj> to <method>` only parses a single identifier receiver (`croissant`, `me`),
        // NOT possessive chains like `window's crypto` (`FieldAccess`).
        let simple_obj = matches!(&obj.node, ExprNode::Identifier(id) if !is_prose_index_ambiguous(id) || (self.in_method && id == "self"));
        if !simple_obj {
            return false;
        }
        if args.is_empty() {
            return true;
        }
        // Inside `If` conditions, 2+ args would stop at `and` (condition conjunction).
        if ctx.in_condition && args.len() > 1 {
            return false;
        }
        // Ensure arguments don't contain nested prose constructs with ambiguous `with`/`and`
        args.iter().all(|a| {
            !matches!(
                a.node,
                ExprNode::StructCreate(_, _)
                    | ExprNode::EnumCreate(_, _, _)
                    | ExprNode::Closure(_, _)
                    | ExprNode::Logical(_, _, _)
                    | ExprNode::MethodCall(_, _, _)
            )
        })
    }

    fn fmt_ask_method(&self, obj: &Expr, method: &str, args: &[Expr], capitalize: bool) -> String {
        let e = self.e();
        let obj_str = if self.in_method && matches!(&obj.node, ExprNode::Identifier(id) if id == "self") {
            e.me.to_string()
        } else {
            self.fmt_expr(obj, Prec::Call, ExprCtx::normal())
        };
        let ask_word = if capitalize { e.ask } else { e.ask_low };
        let mut s = format!("{} {} {} {}", ask_word, obj_str, e.to_method, method);
        if !args.is_empty() {
            s.push(' ');
            s.push_str(e.with);
            s.push(' ');
            let arg_strs: Vec<String> = args
                .iter()
                .map(|a| self.fmt_expr(a, Prec::Comparison, ExprCtx::normal()))
                .collect();
            s.push_str(&arg_strs.join(&format!(" {} ", e.and)));
        }
        s
    }
}

enum FPart<'a> {
    Lit(&'a str),
    Expr(&'a Expr),
}

fn collect_fstring_parts<'a>(expr: &'a Expr, out: &mut Vec<FPart<'a>>, has_auto: &mut bool) -> bool {
    match &expr.node {
        ExprNode::StringLiteral(s) => {
            out.push(FPart::Lit(s.as_str()));
            true
        }
        ExprNode::Call(name, args) if name == "ep_auto_to_string" && args.len() == 1 => {
            *has_auto = true;
            out.push(FPart::Expr(&args[0]));
            true
        }
        ExprNode::Call(name, args) if name == "concat" && args.len() == 2 => {
            collect_fstring_parts(&args[0], out, has_auto)
                && collect_fstring_parts(&args[1], out, has_auto)
        }
        _ => false,
    }
}

impl Prec {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Prec::Lowest,
            1 => Prec::Or,
            2 => Prec::And,
            3 => Prec::Comparison,
            4 => Prec::Sum,
            5 => Prec::Product,
            6 => Prec::Unary,
            7 => Prec::Call,
            _ => Prec::Atom,
        }
    }
}

fn fmt_prose_type_lang(ty: &TypeAnnotation, e: &EmitProfile) -> String {
    match ty {
        TypeAnnotation::Int => e.type_int.to_string(),
        TypeAnnotation::Float => e.type_float.to_string(),
        TypeAnnotation::Bool => e.type_bool.to_string(),
        TypeAnnotation::Str | TypeAnnotation::DynStr => e.type_str.to_string(),
        TypeAnnotation::List => e.type_list.to_string(),
        TypeAnnotation::UserDefined(name) => name.clone(),
        TypeAnnotation::Generic(name, args) => {
            let a: Vec<String> = args.iter().map(|t| fmt_prose_type_lang(t, e)).collect();
            format!("{} {} {}", name, e.of, a.join(&format!(" {} ", e.and)))
        }
        TypeAnnotation::TraitObj(name) => format!("{} {}", e.any_trait, name),
    }
}

fn join_lang_conj(items: &[String], comma: &str, conj: &str) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} {} {}", items[0], conj, items[1]),
        _ => {
            let last = items.len() - 1;
            format!("{}{}{} {}", items[..last].join(comma), comma, conj, items[last])
        }
    }
}

fn fmt_classic_type(ty: &TypeAnnotation) -> String {
    match ty {
        TypeAnnotation::Int => "Int".to_string(),
        TypeAnnotation::Float => "Float".to_string(),
        TypeAnnotation::Bool => "Bool".to_string(),
        TypeAnnotation::Str | TypeAnnotation::DynStr => "Str".to_string(),
        TypeAnnotation::List => "List".to_string(),
        TypeAnnotation::UserDefined(name) => name.clone(),
        TypeAnnotation::Generic(name, args) => {
            let a: Vec<String> = args.iter().map(fmt_classic_type).collect();
            format!("{} of {}", name, a.join(" and "))
        }
        TypeAnnotation::TraitObj(name) => format!("any {}", name),
    }
}

fn fmt_float(f: f64) -> String {
    let s = format!("{}", f);
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        format!("{}.0", s)
    } else {
        s
    }
}

fn escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn cap_article(word: &str) -> &'static str {
    if starts_with_vowel(word) { "An" } else { "A" }
}

fn low_article(word: &str) -> &'static str {
    if starts_with_vowel(word) { "an" } else { "a" }
}

fn starts_with_vowel(word: &str) -> bool {
    matches!(
        word.chars().next().map(|c| c.to_ascii_lowercase()),
        Some('a' | 'e' | 'i' | 'o' | 'u')
    )
}

fn is_article_word(word: &str) -> bool {
    matches!(word.to_ascii_lowercase().as_str(), "a" | "an" | "the")
}

fn is_my_reserved_word(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "or" | "contains" | "joined" | "then" | "times"
    )
}

fn is_prose_index_ambiguous(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "a" | "an"
            | "the"
            | "my"
            | "me"
            | "yes"
            | "no"
            | "first"
            | "last"
            | "item"
            | "element"
            | "count"
            | "size"
            | "length"
            | "number"
            | "contents"
            | "uppercase"
            | "lowercase"
            | "trimmed"
            | "value"
            | "items"
            | "read"
            // Keyword-variable tokens that `ep_parser.ep` does not lex as `TOK_IDENTIFIER` (27)
            | "field"
            | "choice"
            | "variant"
            | "range"
            | "structure"
            | "trait"
            | "check"
            | "implement"
            | "define"
            | "describe"
            | "repeat"
            | "loop"
            | "display"
            | "show"
            | "break"
            | "stop"
            | "continue"
            | "skip"
            | "each"
            | "every"
            | "returning"
            | "returns"
    )
}

fn already_closed_at_indent(s: &str, outer_indent: usize) -> bool {
    if !s.contains('\n') {
        return false;
    }
    let last_line = s.rsplit('\n').next().unwrap_or("");
    let trimmed = last_line.trim_start_matches(' ');
    let leading = last_line.len() - trimmed.len();
    leading == outer_indent * 4 && trimmed.starts_with(')') && trimmed.chars().all(|c| c == ')')
}

fn format_paren_args(arg_strs: &[String], outer_indent: usize) -> String {
    if !arg_strs.iter().any(|s| s.contains('\n')) {
        return arg_strs.join(", ");
    }
    let pad = "    ".repeat(outer_indent);
    let mut out = String::new();
    for (i, a) in arg_strs.iter().enumerate() {
        if i > 0 {
            if arg_strs[i - 1].contains('\n') && !already_closed_at_indent(&arg_strs[i - 1], outer_indent) {
                out.push('\n');
                out.push_str(&pad);
                out.push_str(", ");
            } else {
                out.push_str(", ");
            }
        }
        out.push_str(a);
    }
    if arg_strs
        .last()
        .is_some_and(|s| s.contains('\n') && !already_closed_at_indent(s, outer_indent))
    {
        out.push('\n');
        out.push_str(&pad);
    }
    out
}

fn rhs_starts_with_is_predicate_or_not(expr: &Expr) -> bool {
    match &expr.node {
        ExprNode::UnaryNot(_) => true,
        ExprNode::Identifier(w) => matches!(
            w.to_ascii_lowercase().as_str(),
            "even"
                | "odd"
                | "empty"
                | "positive"
                | "negative"
                | "zero"
                | "above"
                | "below"
                | "over"
                | "under"
                | "at"
                | "greater"
                | "less"
                | "more"
                | "equal"
                | "not"
        ),
        _ => false,
    }
}

fn is_possessive_receiver(expr: &Expr) -> bool {
    match &expr.node {
        ExprNode::Identifier(id) => !matches!(
            id.to_ascii_lowercase().as_str(),
            "yes" | "no" | "a" | "an" | "the" | "my"
        ),
        ExprNode::FieldAccess(inner, _) => is_possessive_receiver(inner),
        _ => false,
    }
}

fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    crate::lexer::is_unicode_ident_start(first)
        && chars.all(crate::lexer::is_unicode_ident_continue)
}

fn is_simple_inline_stmt(stmt: &Stmt) -> bool {
    matches!(
        stmt.node,
        StmtNode::Return(_)
            | StmtNode::Display(_)
            | StmtNode::Set(_, _, _)
            | StmtNode::FieldSet(_, _, _)
            | StmtNode::Break
            | StmtNode::Continue
            | StmtNode::Send(_, _)
            | StmtNode::ExprStmt(_)
    )
}

fn ends_with_open_if(stmts: &[Stmt]) -> bool {
    let Some(last) = stmts.last() else {
        return false;
    };
    match &last.node {
        StmtNode::If(_, _, None) => true,
        StmtNode::If(_, _, Some(eb)) => ends_with_open_if(eb),
        _ => false,
    }
}

fn expr_contains_and_or_comma(expr: &Expr) -> bool {
    match &expr.node {
        ExprNode::Logical(_, _, _)
        | ExprNode::StructCreate(_, _)
        | ExprNode::EnumCreate(_, _, _)
        | ExprNode::Closure(_, _) => true,
        ExprNode::Binary(l, _, r) => expr_contains_and_or_comma(l) || expr_contains_and_or_comma(r),
        ExprNode::Comparison(l, _, r) => expr_contains_and_or_comma(l) || expr_contains_and_or_comma(r),
        ExprNode::UnaryNot(e) | ExprNode::UnaryNeg(e) | ExprNode::Borrow(e) | ExprNode::MutBorrow(e) | ExprNode::Await(e) | ExprNode::TryExpr(e) | ExprNode::Receive(e) => {
            expr_contains_and_or_comma(e)
        }
        _ => false,
    }
}

fn needs_struct_val_parens(expr: &Expr) -> bool {
    matches!(
        expr.node,
        ExprNode::StructCreate(_, _)
            | ExprNode::EnumCreate(_, _, _)
            | ExprNode::Closure(_, _)
            | ExprNode::Logical(_, _, _)
            | ExprNode::MethodCall(_, _, _)
    )
}

fn expr_contains_call(expr: &Expr, target: &str) -> bool {
    match &expr.node {
        ExprNode::Call(name, args) => {
            name == target || args.iter().any(|a| expr_contains_call(a, target))
        }
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) => {
            expr_contains_call(l, target) || expr_contains_call(r, target)
        }
        ExprNode::Logical(l, _, r) => {
            expr_contains_call(l, target) || expr_contains_call(r, target)
        }
        ExprNode::UnaryNot(e)
        | ExprNode::UnaryNeg(e)
        | ExprNode::Receive(e)
        | ExprNode::Borrow(e)
        | ExprNode::MutBorrow(e)
        | ExprNode::Await(e)
        | ExprNode::TryExpr(e)
        | ExprNode::FieldAccess(e, _) => expr_contains_call(e, target),
        ExprNode::MethodCall(o, _, args) => {
            expr_contains_call(o, target) || args.iter().any(|a| expr_contains_call(a, target))
        }
        ExprNode::ListLiteral(xs) => xs.iter().any(|x| expr_contains_call(x, target)),
        ExprNode::MapLiteral(es) => es.iter().any(|(k, v)| expr_contains_call(k, target) || expr_contains_call(v, target)),
        ExprNode::StructCreate(_, fs) => fs.iter().any(|(_, v)| expr_contains_call(v, target)),
        ExprNode::EnumCreate(_, _, args) => args.iter().any(|a| expr_contains_call(a, target)),
        _ => false,
    }
}

fn expr_structurally_equal(a: &Expr, b: &Expr) -> bool {
    match (&a.node, &b.node) {
        (ExprNode::Identifier(x), ExprNode::Identifier(y)) => x == y,
        (ExprNode::FieldAccess(o1, f1), ExprNode::FieldAccess(o2, f2)) => {
            f1 == f2 && expr_structurally_equal(o1, o2)
        }
        _ => false,
    }
}

fn lowercase_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => format!("{}{}", c.to_ascii_lowercase(), chars.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::type_check::TypeChecker;

    fn round_trip_check(classic: &str) -> String {
        let mut lex = Lexer::new(classic);
        let toks = lex.tokenize().expect("classic lex failed");
        let mut par = Parser::new(toks);
        let prog = par.parse_program().expect("classic parse failed");

        let prose = emit_prose_from_ep(&prog, Some(classic));

        let mut lex2 = Lexer::new(&prose);
        let toks2 = lex2.tokenize().unwrap_or_else(|e| {
            panic!("prose lex failed: {}\n--- prose ---\n{}", e.message, prose)
        });
        let mut par2 = Parser::new(toks2);
        let prog2 = par2.parse_program().unwrap_or_else(|errs| {
            panic!("prose parse failed: {:?}\n--- prose ---\n{}", errs, prose)
        });

        let type_errs = TypeChecker::check(&prog2);
        if !type_errs.is_empty() {
            panic!("prose typecheck failed: {:?}\n--- prose ---\n{}", type_errs, prose);
        }

        // Idempotency: converting the prose output a second time must also parse & type-check.
        let prose2 = emit_prose_from_ep(&prog2, Some(&prose));
        let mut lex3 = Lexer::new(&prose2);
        let toks3 = lex3.tokenize().expect("second-pass lex failed");
        let mut par3 = Parser::new(toks3);
        let prog3 = par3.parse_program().expect("second-pass parse failed");
        let type_errs3 = TypeChecker::check(&prog3);
        assert!(type_errs3.is_empty(), "second-pass typecheck failed: {:?}", type_errs3);

        prose
    }

    #[test]
    fn test_structs_enums_methods_and_comments() {
        let classic = r#"# Bakery header comment
### Represents a baked good.
define structure Pastry:
    field name as Str
    field price as Int
    field stock as Int

define choice Payment:
    variant Cash
    variant Card with digits as Int

define restock on Pastry with qty as Int:
    set self.stock to self.stock + qty
    return self.stock

define describe_payment with p as Payment returning Str:
    check p:
        if Cash:
            return "cash"
        if Card with digits:
            return f"card {digits}"

define main:
    set p to create Pastry:
        name is "Croissant"
        price is 4
        stock is 5
    set n to p.restock(3)
    display f"{p.name}: {n}"
    set pay to Card with 4242
    display describe_payment(pay)
    return 0
"#;
        let prose = round_trip_check(classic);
        assert!(prose.contains("# Bakery header comment"), "{}", prose);
        assert!(prose.contains("### Represents a baked good."), "{}", prose);
        assert!(prose.contains("A Pastry has a name (Text), a price (Number), and a stock (Number)."), "{}", prose);
        assert!(prose.contains("A Payment can be Cash or Card with digits (Number)."), "{}", prose);
        assert!(prose.contains("Increase my stock by qty."), "{}", prose);
        assert!(prose.contains("To start."), "{}", prose);
    }

    #[test]
    fn test_float_fstring_and_list_ops() {
        let classic = r#"define main:
    set temps to create_list()
    append_list(temps and 10)
    append_list(temps and 20)
    set_list(temps and 0 and 15)
    set avg to 202.5
    display f"Average: {avg}"
    display get_list(temps and 0)
    display length_list(temps)
    return 0
"#;
        let prose = round_trip_check(classic);
        assert!(prose.contains("f\"Average: {avg}\""), "{}", prose);
        assert!(prose.contains("Append 10 to temps."), "{}", prose);
        assert!(prose.contains("Change the first item of temps to 15."), "{}", prose);
        assert!(prose.contains("the first item of temps"), "{}", prose);
        assert!(prose.contains("the length of temps"), "{}", prose);
    }

    #[test]
    fn test_dangling_otherwise_and_helper_named_start() {
        let classic = r#"define start with n as Int returning Int:
    if n > 0:
        if n > 5:
            display "big"
    else:
        display "non-positive"
    return n

define main:
    display start(10)
    return 0
"#;
        let prose = round_trip_check(classic);
        // Helper literally named `start` must stay `define start` so it doesn't collide with `main`.
        assert!(prose.contains("define start with n as Number returning Number:"), "{}", prose);
        assert!(prose.contains("To start."), "{}", prose);
    }

    #[test]
    fn test_parenthesized_condition_with_or_and_and() {
        let classic = r#"define check_vals with a as Int and b as Int and c as Int returning Int:
    if (a == 1 || b == 2) && (c == 3 || c == 4):
        return 1
    return 0

define main:
    display check_vals(1, 0, 4)
    return 0
"#;
        let prose = round_trip_check(classic);
        assert!(prose.contains("If (a is 1 or b is 2) and (c is 3 or c is 4), give back 1."), "{}", prose);
    }

    #[test]
    fn test_echo_real_world_edge_cases() {
        let classic = r#"define structure Box:
    field val as Int

define helper with x and fn:
    return fn(x)

define main:
    set range to create_list()
    append_list(range and 10)
    append_list(range and 20)
    set count to 1
    set item_val to get_list(range and count)
    display item_val
    set res to helper(5 and given a:
        if a == 5 || a == 6:
            return helper(a and given b:
                set c to b + 1
                return c
            )
        return a
    )
    set wrapped to helper(res and given x:
        set y to x + 2
        return y
    )
    display wrapped
    return 0
"#;
        let prose = round_trip_check(classic);
        assert!(prose.contains("the item (count) of range"), "{}", prose);
        assert!(prose.contains("or else"), "{}", prose);

        // Also test nested wrapper call around a call ending in a multi-statement closure: `wrap(inner(given x: ...))`
        let nested_wrap = r#"define wrap with v:
    return v

define run_fn with f:
    return f(3)

define main:
    set out to wrap(run_fn(given n:
        set k to n + 1
        return k
    ))
    display out
    return 0
"#;
        let prose_wrap = round_trip_check(nested_wrap);
        assert!(prose_wrap.contains("))"), "{}", prose_wrap);
    }
}
