// Native x86_64 code generator for Ernos
// Translates AST to x86_64 assembly (System V ABI, Intel syntax) for macOS and Linux.
// Supports: integers, IEEE-754 floats, strings, booleans, lists (with proven bounds-check
// elision), maps, structs & fields & methods, enums & `check` pattern matching, traits,
// loops (`repeat while`, `for each`, `break`, `continue`), contracts, and `--check-overflow`
// hardware traps (with proven no-overflow elision).

use std::collections::{HashMap, HashSet};
use crate::ast::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum X64ValType {
    Int,
    Float,
    Str,
    Struct(String),
    Enum(String),
}

pub struct X86_64Codegen {
    asm: String,
    string_literals: Vec<String>,
    label_counter: usize,
    func_labels: HashMap<String, String>,
    var_offsets: HashMap<String, i64>,
    var_types: HashMap<String, X64ValType>,
    fn_ret_types: HashMap<String, X64ValType>,
    struct_fields: HashMap<String, Vec<(String, TypeAnnotation)>>,
    enum_variants: HashMap<String, Vec<(String, Vec<(String, TypeAnnotation)>)>>,
    variant_to_enum: HashMap<String, (String, usize)>,
    stack_size: i64,
    is_macos: bool,
    loop_break_label: Option<String>,
    loop_continue_label: Option<String>,
    foreach_depth: usize,
    match_depth: usize,
    pub proven_div_spans: HashSet<(usize, usize)>,
    pub proven_contract_spans: HashSet<(usize, usize)>,
    pub proven_bounds_spans: HashSet<(usize, usize)>,
    pub proven_overflow_spans: HashSet<(usize, usize)>,
    pub check_overflow: bool,
}

/// Escape a string for use in GAS .asciz directive
fn escape_asm_string(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"'  => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\{:03o}", b)),
        }
    }
    out
}

impl X86_64Codegen {
    pub fn new(is_macos: bool) -> Self {
        X86_64Codegen {
            asm: String::new(),
            string_literals: Vec::new(),
            label_counter: 0,
            func_labels: HashMap::new(),
            var_offsets: HashMap::new(),
            var_types: HashMap::new(),
            fn_ret_types: HashMap::new(),
            struct_fields: HashMap::new(),
            enum_variants: HashMap::new(),
            variant_to_enum: HashMap::new(),
            stack_size: 0,
            is_macos,
            loop_break_label: None,
            loop_continue_label: None,
            foreach_depth: 0,
            match_depth: 0,
            proven_div_spans: HashSet::new(),
            proven_contract_spans: HashSet::new(),
            proven_bounds_spans: HashSet::new(),
            proven_overflow_spans: HashSet::new(),
            check_overflow: false,
        }
    }

    fn sym(&self, name: &str) -> String {
        if self.is_macos {
            format!("_{}", name)
        } else {
            name.to_string()
        }
    }

    fn new_label(&mut self, prefix: &str) -> String {
        self.label_counter += 1;
        if self.is_macos {
            format!("L_{}_{}", prefix, self.label_counter)
        } else {
            format!(".L_{}_{}", prefix, self.label_counter)
        }
    }

    fn emit(&mut self, line: &str) {
        self.asm.push_str(line);
        self.asm.push('\n');
    }

    fn add_string(&mut self, s: &str) -> usize {
        let idx = self.string_literals.len();
        self.string_literals.push(s.to_string());
        idx
    }

    fn get_var_offset(&mut self, name: &str) -> i64 {
        if let Some(&off) = self.var_offsets.get(name) {
            return off;
        }
        self.stack_size += 8;
        let off = -(self.stack_size);
        self.var_offsets.insert(name.to_string(), off);
        off
    }

    fn ann_to_val_type(&self, ann: &TypeAnnotation) -> X64ValType {
        match ann {
            TypeAnnotation::Float => X64ValType::Float,
            TypeAnnotation::Str | TypeAnnotation::DynStr => X64ValType::Str,
            TypeAnnotation::UserDefined(n) | TypeAnnotation::Generic(n, _) => {
                if self.struct_fields.contains_key(n) {
                    X64ValType::Struct(n.clone())
                } else if self.enum_variants.contains_key(n) {
                    X64ValType::Enum(n.clone())
                } else {
                    X64ValType::Int
                }
            }
            _ => X64ValType::Int,
        }
    }

    fn infer_val_type(&self, expr: &Expr) -> X64ValType {
        match &expr.node {
            ExprNode::FloatLiteral(_) => X64ValType::Float,
            ExprNode::StringLiteral(_) => X64ValType::Str,
            ExprNode::StructCreate(sn, _) => X64ValType::Struct(sn.clone()),
            ExprNode::EnumCreate(en, vn, _) => {
                if !en.is_empty() {
                    X64ValType::Enum(en.clone())
                } else if let Some((resolved, _)) = self.variant_to_enum.get(vn) {
                    X64ValType::Enum(resolved.clone())
                } else {
                    X64ValType::Int
                }
            }
            ExprNode::Identifier(n) => {
                if let Some(vt) = self.var_types.get(n) {
                    vt.clone()
                } else if let Some((en, _)) = self.variant_to_enum.get(n) {
                    X64ValType::Enum(en.clone())
                } else {
                    X64ValType::Int
                }
            }
            ExprNode::FieldAccess(obj, fname) => {
                if let X64ValType::Struct(sn) = self.infer_val_type(obj) {
                    if let Some(fields) = self.struct_fields.get(&sn) {
                        if let Some((_, ann)) = fields.iter().find(|(n, _)| n == fname) {
                            return self.ann_to_val_type(ann);
                        }
                    }
                }
                X64ValType::Int
            }
            ExprNode::Binary(l, _, r) => {
                if self.infer_val_type(l) == X64ValType::Float
                    || self.infer_val_type(r) == X64ValType::Float
                {
                    X64ValType::Float
                } else {
                    X64ValType::Int
                }
            }
            ExprNode::UnaryNeg(inner) => self.infer_val_type(inner),
            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Old(inner) => {
                self.infer_val_type(inner)
            }
            ExprNode::Call(name, _) => {
                if matches!(
                    name.as_str(),
                    "concat" | "ep_join_text" | "ep_auto_to_string" | "int_to_string"
                        | "ep_float_to_string" | "string_upper" | "string_lower" | "substring"
                        | "string_trim" | "string_repeat" | "string_replace" | "char_at"
                        | "read_input" | "read_file"
                ) {
                    X64ValType::Str
                } else if let Some(rt) = self.fn_ret_types.get(name) {
                    rt.clone()
                } else {
                    X64ValType::Int
                }
            }
            ExprNode::MethodCall(obj, mname, _) => {
                let owner = match self.infer_val_type(obj) {
                    X64ValType::Struct(s) => s,
                    X64ValType::Enum(e) => e,
                    _ => String::new(),
                };
                if !owner.is_empty() {
                    if let Some(rt) = self.fn_ret_types.get(&format!("{}__{}", owner, mname)) {
                        return rt.clone();
                    }
                }
                X64ValType::Int
            }
            _ => X64ValType::Int,
        }
    }

    /// Generate assembly for the entire program
    pub fn generate(&mut self, program: &Program) -> Result<String, String> {
        for sd in &program.struct_defs {
            let fields: Vec<(String, TypeAnnotation)> = sd
                .fields
                .iter()
                .map(|(n, ty, _)| (n.clone(), ty.clone()))
                .collect();
            self.struct_fields.insert(sd.name.clone(), fields);
        }
        for ed in &program.enum_defs {
            self.enum_variants.insert(ed.name.clone(), ed.variants.clone());
            for (tag, (vname, _)) in ed.variants.iter().enumerate() {
                self.variant_to_enum.insert(vname.clone(), (ed.name.clone(), tag));
            }
        }

        // Collect all non-ghost function names & return types
        for func in &program.functions {
            if func.is_ghost {
                continue;
            }
            let label = if func.name == "main" {
                self.sym("main")
            } else {
                format!("_ep_{}", func.name)
            };
            self.func_labels.insert(func.name.clone(), label);
            if let Some(ref rt) = func.return_type {
                let vt = self.ann_to_val_type(rt);
                self.fn_ret_types.insert(func.name.clone(), vt);
            }
        }

        let mut all_methods: Vec<MethodDef> = program.method_defs.clone();
        for ti in &program.trait_impls {
            for m in &ti.methods {
                all_methods.push(MethodDef {
                    name: m.name.clone(),
                    struct_name: ti.for_type.clone(),
                    params: m.params.clone(),
                    mut_borrow_params: m.mut_borrow_params.clone(),
                    return_type: m.return_type.clone(),
                    body: m.body.clone(),
                    is_total: m.is_total,
                    is_nogc: m.is_nogc,
                    doc_comment: m.doc_comment.clone(),
                });
            }
        }
        for md in &all_methods {
            let key = format!("{}__{}", md.struct_name, md.name);
            let label = format!("_ep_{}", key);
            self.func_labels.insert(key.clone(), label);
            if let Some(ref rt) = md.return_type {
                let vt = self.ann_to_val_type(rt);
                self.fn_ret_types.insert(key, vt);
            }
        }

        // Preamble
        if self.is_macos {
            self.emit(".section __TEXT,__text,regular,pure_instructions");
            self.emit(".build_version macos, 14, 0");
        } else {
            self.emit(".text");
        }
        self.emit(".intel_syntax noprefix");
        self.emit("");

        for func in &program.functions {
            if func.is_ghost {
                continue;
            }
            self.gen_function(func)?;
        }

        for md in &all_methods {
            let mut params = vec![(
                "self".to_string(),
                false,
                Some(TypeAnnotation::UserDefined(md.struct_name.clone())),
            )];
            params.extend(md.params.clone());
            let synth = Function {
                name: format!("{}__{}", md.struct_name, md.name),
                type_params: Vec::new(),
                params,
                mut_borrow_params: md.mut_borrow_params.clone(),
                return_type: md.return_type.clone(),
                body: md.body.clone(),
                is_async: false,
                is_private: false,
                is_total: md.is_total,
                is_ghost: false,
                is_nogc: md.is_nogc,
                doc_comment: None,
            };
            self.gen_function(&synth)?;
        }

        // Entry point wrapper
        let main_sym = self.sym("main");
        self.emit(&format!(".globl {}", main_sym));
        self.emit(&format!("{}:", main_sym));
        self.emit("    push rbp");
        self.emit("    mov rbp, rsp");
        self.emit("    call _ep_main");
        self.emit("    pop rbp");
        self.emit("    ret");
        self.emit("");

        // String literals
        if self.is_macos {
            if !self.string_literals.is_empty() {
                self.emit(".section __TEXT,__cstring,cstring_literals");
                let strings: Vec<_> = self.string_literals.iter().cloned().collect();
                for (i, s) in strings.iter().enumerate() {
                    self.emit(&format!("str_{}: .asciz \"{}\"", i, escape_asm_string(s)));
                }
                self.emit("");
            }
            self.emit(".section __TEXT,__cstring,cstring_literals");
            self.emit("fmt_int: .asciz \"%lld\\n\"");
            self.emit("fmt_str: .asciz \"%s\\n\"");
            self.emit("");
        } else {
            if !self.string_literals.is_empty() {
                self.emit(".section .rodata");
                let strings: Vec<_> = self.string_literals.iter().cloned().collect();
                for (i, s) in strings.iter().enumerate() {
                    self.emit(&format!(".Lstr_{}: .asciz \"{}\"", i, escape_asm_string(s)));
                }
                self.emit("");
            }
            self.emit(".section .rodata");
            self.emit(".Lfmt_int: .asciz \"%lld\\n\"");
            self.emit(".Lfmt_str: .asciz \"%s\\n\"");
            self.emit("");
        }

        if !self.is_macos {
            self.emit("");
            self.emit(".section .note.GNU-stack,\"\",@progbits");
        }

        Ok(self.asm.clone())
    }

    fn gen_function(&mut self, func: &Function) -> Result<(), String> {
        self.var_offsets.clear();
        self.var_types.clear();
        self.stack_size = 0;
        self.foreach_depth = 0;
        self.match_depth = 0;

        let mut var_names = Vec::new();
        for (pname, _, pann) in &func.params {
            var_names.push(pname.clone());
            if let Some(a) = pann {
                let vt = self.ann_to_val_type(a);
                self.var_types.insert(pname.clone(), vt);
            }
        }
        let mut fe_count = 0usize;
        let mut m_count = 0usize;
        self.collect_var_names(&func.body, &mut var_names, &mut fe_count, &mut m_count);

        for name in &var_names {
            self.get_var_offset(name);
        }
        let frame_size = ((self.stack_size + 15) / 16) * 16;

        let label = if func.name == "main" {
            "_ep_main".to_string()
        } else {
            self.func_labels.get(&func.name).cloned().unwrap_or(format!("_ep_{}", func.name))
        };

        self.emit(&format!(".globl {}", label));
        self.emit(&format!("{}:", label));

        // Prologue
        self.emit("    push rbp");
        self.emit("    mov rbp, rsp");
        if frame_size > 0 {
            self.emit(&format!("    sub rsp, {}", frame_size));
        }

        let param_regs = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];
        for (i, param) in func.params.iter().enumerate() {
            if i < 6 {
                let off = self.var_offsets.get(&param.0).copied().unwrap_or(0);
                self.emit(&format!("    mov [rbp + {}], {}", off, param_regs[i]));
            }
        }

        let cleanup_label = format!("{}_cleanup", label);
        for stmt in &func.body {
            self.gen_statement(stmt, &cleanup_label, frame_size)?;
        }

        self.emit(&format!("{}:", cleanup_label));
        if frame_size > 0 {
            self.emit("    mov rsp, rbp");
        }
        self.emit("    pop rbp");
        self.emit("    ret");
        self.emit("");

        Ok(())
    }

    fn collect_var_names(&mut self, stmts: &[Stmt], names: &mut Vec<String>, fe_count: &mut usize, m_count: &mut usize) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Set(name, expr, type_ann) => {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                    let vt = if let Some(ann) = type_ann {
                        self.ann_to_val_type(ann)
                    } else {
                        self.infer_val_type(expr)
                    };
                    if vt != X64ValType::Int || !self.var_types.contains_key(name) {
                        self.var_types.insert(name.clone(), vt);
                    }
                }
                StmtNode::If(_, then_branch, else_branch) => {
                    self.collect_var_names(then_branch, names, fe_count, m_count);
                    if let Some(eb) = else_branch {
                        self.collect_var_names(eb, names, fe_count, m_count);
                    }
                }
                StmtNode::RepeatWhile(_, body) => {
                    self.collect_var_names(body, names, fe_count, m_count);
                }
                StmtNode::Match(scrutinee, arms) => {
                    *m_count += 1;
                    let mslot = format!("_match_val_{}", *m_count);
                    if !names.contains(&mslot) {
                        names.push(mslot);
                    }
                    let scrut_enum = match self.infer_val_type(scrutinee) {
                        X64ValType::Enum(e) => Some(e),
                        _ => None,
                    };
                    for (vname, bindings, body) in arms {
                        let resolved_enum = scrut_enum.clone().or_else(|| {
                            self.variant_to_enum.get(vname).map(|(e, _)| e.clone())
                        });
                        let field_anns: Option<Vec<TypeAnnotation>> = resolved_enum
                            .as_ref()
                            .and_then(|en| self.enum_variants.get(en))
                            .and_then(|vs| vs.iter().find(|(vn, _)| vn == vname))
                            .map(|(_, fs)| fs.iter().map(|(_, ft)| ft.clone()).collect());
                        for (idx, b) in bindings.iter().enumerate() {
                            if !names.contains(b) {
                                names.push(b.clone());
                            }
                            if let Some(ref anns) = field_anns {
                                if let Some(ann) = anns.get(idx) {
                                    let vt = self.ann_to_val_type(ann);
                                    self.var_types.insert(b.clone(), vt);
                                }
                            }
                        }
                        self.collect_var_names(body, names, fe_count, m_count);
                    }
                }
                StmtNode::ForEach(var, _, body) => {
                    if !names.contains(var) {
                        names.push(var.clone());
                    }
                    *fe_count += 1;
                    let d = *fe_count;
                    for internal in &[
                        format!("_foreach_list_{}", d),
                        format!("_foreach_len_{}", d),
                        format!("_foreach_i_{}", d),
                    ] {
                        if !names.contains(internal) {
                            names.push(internal.clone());
                        }
                    }
                    self.collect_var_names(body, names, fe_count, m_count);
                }
                _ => {}
            }
        }
    }

    fn var_fp_offset(&self, name: &str) -> i64 {
        self.var_offsets.get(name).copied().unwrap_or(0)
    }

    fn contains_quantifier(expr: &Expr) -> bool {
        match &expr.node {
            ExprNode::ForAll { .. } | ExprNode::Exists { .. } | ExprNode::Old(_) => true,
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                Self::contains_quantifier(l) || Self::contains_quantifier(r)
            }
            ExprNode::UnaryNot(i) | ExprNode::UnaryNeg(i) => Self::contains_quantifier(i),
            ExprNode::Call(_, args) => args.iter().any(Self::contains_quantifier),
            _ => false,
        }
    }

    fn gen_statement(&mut self, stmt: &Stmt, cleanup_label: &str, frame_size: i64) -> Result<(), String> {
        match &stmt.node {
            StmtNode::Display(expr) => {
                let vt = self.infer_val_type(expr);
                if vt == X64ValType::Float {
                    self.gen_expr(expr, "rdi", frame_size)?;
                    let f2s = self.sym("ep_float_to_string");
                    self.emit(&format!("    call {}", f2s));
                } else {
                    self.gen_expr(expr, "rax", frame_size)?;
                }

                let use_str_fmt = matches!(vt, X64ValType::Str | X64ValType::Float);
                if use_str_fmt {
                    if self.is_macos {
                        self.emit("    lea rdi, [rip + fmt_str]");
                    } else {
                        self.emit("    lea rdi, [rip + .Lfmt_str]");
                    }
                } else {
                    if self.is_macos {
                        self.emit("    lea rdi, [rip + fmt_int]");
                    } else {
                        self.emit("    lea rdi, [rip + .Lfmt_int]");
                    }
                }
                self.emit("    mov rsi, rax");
                self.emit("    xor al, al");
                let printf_sym = self.sym("printf");
                self.emit(&format!("    call {}", printf_sym));
            }

            StmtNode::Set(name, expr, _) => {
                self.gen_expr(expr, "rax", frame_size)?;
                let off = self.var_fp_offset(name);
                self.emit(&format!("    mov [rbp + {}], rax", off));
            }

            StmtNode::FieldSet(obj, field_name, val) => {
                let sname = match self.infer_val_type(obj) {
                    X64ValType::Struct(s) => s,
                    other => {
                        return Err(format!(
                            "Native x86_64 backend: FieldSet '.{}' on non-struct ({:?})",
                            field_name, other
                        ));
                    }
                };
                let fidx = self
                    .struct_fields
                    .get(&sname)
                    .and_then(|fs| fs.iter().position(|(n, _)| n == field_name))
                    .ok_or_else(|| format!("Native x86_64 backend: unknown field '{}.{}'", sname, field_name))?;
                self.gen_expr(obj, "rax", frame_size)?;
                self.emit("    push rax");
                self.gen_expr(val, "rcx", frame_size)?;
                self.emit("    pop rax");
                let byte_off = (fidx as i64) * 8;
                if byte_off == 0 {
                    self.emit("    mov [rax], rcx");
                } else {
                    self.emit(&format!("    mov [rax + {}], rcx", byte_off));
                }
            }

            StmtNode::Return(expr) => {
                self.gen_expr(expr, "rax", frame_size)?;
                self.emit(&format!("    jmp {}", cleanup_label));
            }

            StmtNode::If(cond, then_branch, else_branch) => {
                let else_label = self.new_label("else");
                let end_label = self.new_label("endif");

                self.gen_expr(cond, "rax", frame_size)?;
                self.emit("    cmp rax, 0");
                self.emit(&format!("    je {}", else_label));

                for s in then_branch {
                    self.gen_statement(s, cleanup_label, frame_size)?;
                }
                self.emit(&format!("    jmp {}", end_label));

                self.emit(&format!("{}:", else_label));
                if let Some(eb) = else_branch {
                    for s in eb {
                        self.gen_statement(s, cleanup_label, frame_size)?;
                    }
                }
                self.emit(&format!("{}:", end_label));
            }

            StmtNode::Match(scrutinee, arms) => {
                let end_label = self.new_label("endmatch");
                self.match_depth += 1;
                let mslot_off = self.var_fp_offset(&format!("_match_val_{}", self.match_depth));
                self.gen_expr(scrutinee, "rax", frame_size)?;
                self.emit(&format!("    mov [rbp + {}], rax", mslot_off));

                for (vname, bindings, body) in arms {
                    let next_arm = self.new_label("nextarm");
                    if vname != "_" && vname != "otherwise" && vname != "else" {
                        let tag = self
                            .variant_to_enum
                            .get(vname)
                            .map(|(_, t)| *t as i64)
                            .unwrap_or(0);
                        self.emit(&format!("    mov rax, [rbp + {}]", mslot_off));
                        self.emit("    mov rcx, [rax]");
                        self.emit(&format!("    cmp rcx, {}", tag));
                        self.emit(&format!("    jne {}", next_arm));
                    }
                    if !bindings.is_empty() {
                        self.emit(&format!("    mov rax, [rbp + {}]", mslot_off));
                        for (j, bname) in bindings.iter().enumerate() {
                            let payload_off = ((j + 1) * 8) as i64;
                            self.emit(&format!("    mov rcx, [rax + {}]", payload_off));
                            let slot = self.var_fp_offset(bname);
                            self.emit(&format!("    mov [rbp + {}], rcx", slot));
                        }
                    }
                    for s in body {
                        if let StmtNode::MatchGuard(gcond) = &s.node {
                            self.gen_expr(gcond, "rax", frame_size)?;
                            self.emit("    cmp rax, 0");
                            self.emit(&format!("    je {}", next_arm));
                        } else {
                            self.gen_statement(s, cleanup_label, frame_size)?;
                        }
                    }
                    self.emit(&format!("    jmp {}", end_label));
                    self.emit(&format!("{}:", next_arm));
                }

                self.emit(&format!("{}:", end_label));
            }

            StmtNode::RepeatWhile(cond, body) => {
                let loop_label = self.new_label("loop");
                let end_label = self.new_label("endloop");

                let prev_break = self.loop_break_label.take();
                let prev_continue = self.loop_continue_label.take();
                self.loop_break_label = Some(end_label.clone());
                self.loop_continue_label = Some(loop_label.clone());

                self.emit(&format!("{}:", loop_label));
                self.gen_expr(cond, "rax", frame_size)?;
                self.emit("    cmp rax, 0");
                self.emit(&format!("    je {}", end_label));

                for s in body {
                    self.gen_statement(s, cleanup_label, frame_size)?;
                }
                self.emit(&format!("    jmp {}", loop_label));
                self.emit(&format!("{}:", end_label));

                self.loop_break_label = prev_break;
                self.loop_continue_label = prev_continue;
            }

            StmtNode::ExprStmt(expr) => {
                self.gen_expr(expr, "rax", frame_size)?;
            }
            StmtNode::Requires(cond) | StmtNode::Assert(cond) => {
                if !self.proven_contract_spans.contains(&(stmt.span.line, stmt.span.col))
                    && !Self::contains_quantifier(cond)
                {
                    let ok_lbl = self.new_label("contract_ok");
                    self.gen_expr(cond, "rax", frame_size)?;
                    self.emit("    cmp rax, 0");
                    self.emit(&format!("    jne {}", ok_lbl));
                    self.emit("    ud2");
                    self.emit(&format!("{}:", ok_lbl));
                }
            }
            StmtNode::MatchGuard(_)
            | StmtNode::Ensures(_)
            | StmtNode::Invariant(_)
            | StmtNode::Decreases(_)
            | StmtNode::GhostSet(_, _, _)
            | StmtNode::UseLemma(_, _) => {}

            StmtNode::Break => {
                if let Some(ref lbl) = self.loop_break_label {
                    self.emit(&format!("    jmp {}", lbl));
                }
            }

            StmtNode::Continue => {
                if let Some(ref lbl) = self.loop_continue_label {
                    self.emit(&format!("    jmp {}", lbl));
                }
            }

            StmtNode::ForEach(var_name, iterable, body) => {
                let loop_label = self.new_label("foreach");
                let cont_label = self.new_label("foreach_cont");
                let end_label = self.new_label("foreach_end");

                let prev_break = self.loop_break_label.take();
                let prev_continue = self.loop_continue_label.take();
                self.loop_break_label = Some(end_label.clone());
                self.loop_continue_label = Some(cont_label.clone());

                self.foreach_depth += 1;
                let d = self.foreach_depth;
                let list_off = self.var_fp_offset(&format!("_foreach_list_{}", d));
                let len_off = self.var_fp_offset(&format!("_foreach_len_{}", d));
                let i_off = self.var_fp_offset(&format!("_foreach_i_{}", d));

                self.gen_expr(iterable, "rax", frame_size)?;
                self.emit(&format!("    mov [rbp + {}], rax", list_off));

                self.emit("    mov rdi, rax");
                let len_sym = self.sym("length_list");
                self.emit(&format!("    call {}", len_sym));
                self.emit(&format!("    mov [rbp + {}], rax", len_off));

                self.emit(&format!("    mov QWORD PTR [rbp + {}], 0", i_off));

                self.emit(&format!("{}:", loop_label));
                self.emit(&format!("    mov rax, [rbp + {}]", i_off));
                self.emit(&format!("    cmp rax, [rbp + {}]", len_off));
                self.emit(&format!("    jge {}", end_label));

                self.emit(&format!("    mov rdi, [rbp + {}]", list_off));
                self.emit(&format!("    mov rsi, [rbp + {}]", i_off));
                let get_sym = self.sym("get_list");
                self.emit(&format!("    call {}", get_sym));
                let var_off = self.var_fp_offset(var_name);
                self.emit(&format!("    mov [rbp + {}], rax", var_off));

                for s in body {
                    self.gen_statement(s, cleanup_label, frame_size)?;
                }

                self.emit(&format!("{}:", cont_label));
                self.emit(&format!("    mov rax, [rbp + {}]", i_off));
                self.emit("    inc rax");
                self.emit(&format!("    mov [rbp + {}], rax", i_off));
                self.emit(&format!("    jmp {}", loop_label));

                self.emit(&format!("{}:", end_label));

                self.loop_break_label = prev_break;
                self.loop_continue_label = prev_continue;
            }

            _ => {
                return Err(format!("Native x86_64 backend: unsupported statement type: {:?}", stmt.node));
            }
        }
        Ok(())
    }

    fn gen_expr(&mut self, expr: &Expr, dest: &str, frame_size: i64) -> Result<(), String> {
        match &expr.node {
            ExprNode::Integer(n) => {
                self.emit(&format!("    mov {}, {}", dest, n));
            }

            ExprNode::StringLiteral(s) => {
                let idx = self.add_string(s);
                if self.is_macos {
                    self.emit(&format!("    lea {}, [rip + str_{}]", dest, idx));
                } else {
                    self.emit(&format!("    lea {}, [rip + .Lstr_{}]", dest, idx));
                }
            }

            ExprNode::Identifier(name) => {
                if !self.var_offsets.contains_key(name) {
                    if let Some((ename, tag)) = self.variant_to_enum.get(name).cloned() {
                        let max_fields = self
                            .enum_variants
                            .get(&ename)
                            .map(|vs| vs.iter().map(|(_, fs)| fs.len()).max().unwrap_or(0))
                            .unwrap_or(0);
                        let bytes = ((1 + max_fields) * 8) as i64;
                        self.emit("    mov rdi, 1");
                        self.emit(&format!("    mov rsi, {}", bytes));
                        let calloc_sym = self.sym("calloc");
                        self.emit(&format!("    call {}", calloc_sym));
                        self.emit(&format!("    mov QWORD PTR [rax], {}", tag));
                        if dest != "rax" {
                            self.emit(&format!("    mov {}, rax", dest));
                        }
                        return Ok(());
                    }
                }
                let off = self.var_fp_offset(name);
                self.emit(&format!("    mov {}, [rbp + {}]", dest, off));
            }

            ExprNode::Binary(left, op, right) => {
                let is_float = self.infer_val_type(left) == X64ValType::Float
                    || self.infer_val_type(right) == X64ValType::Float;
                self.gen_expr(left, "rax", frame_size)?;
                self.emit("    push rax");
                self.gen_expr(right, "rcx", frame_size)?;
                self.emit("    pop rax");

                if is_float {
                    if self.infer_val_type(left) != X64ValType::Float {
                        self.emit("    cvtsi2sd xmm0, rax");
                    } else {
                        self.emit("    movq xmm0, rax");
                    }
                    if self.infer_val_type(right) != X64ValType::Float {
                        self.emit("    cvtsi2sd xmm1, rcx");
                    } else {
                        self.emit("    movq xmm1, rcx");
                    }
                    match op {
                        Op::Add => self.emit("    addsd xmm0, xmm1"),
                        Op::Sub => self.emit("    subsd xmm0, xmm1"),
                        Op::Mul => self.emit("    mulsd xmm0, xmm1"),
                        Op::Div => self.emit("    divsd xmm0, xmm1"),
                        Op::Mod => {
                            let fmod_sym = self.sym("fmod");
                            self.emit(&format!("    call {}", fmod_sym));
                        }
                    }
                    self.emit("    movq rax, xmm0");
                    if dest != "rax" {
                        self.emit(&format!("    mov {}, rax", dest));
                    }
                    return Ok(());
                }

                let ovf_proven = self.proven_overflow_spans.contains(&(expr.span.line, expr.span.col));
                match op {
                    Op::Add => {
                        if self.check_overflow && !ovf_proven {
                            let ok_lbl = self.new_label("ovf_ok");
                            self.emit("    add rax, rcx");
                            self.emit(&format!("    jno {}", ok_lbl));
                            self.emit("    ud2");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            if self.check_overflow && ovf_proven {
                                self.emit(&format!("    # proven-no-overflow add @{}:{}", expr.span.line, expr.span.col));
                            }
                            self.emit("    add rax, rcx");
                        }
                    }
                    Op::Sub => {
                        if self.check_overflow && !ovf_proven {
                            let ok_lbl = self.new_label("ovf_ok");
                            self.emit("    sub rax, rcx");
                            self.emit(&format!("    jno {}", ok_lbl));
                            self.emit("    ud2");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            if self.check_overflow && ovf_proven {
                                self.emit(&format!("    # proven-no-overflow sub @{}:{}", expr.span.line, expr.span.col));
                            }
                            self.emit("    sub rax, rcx");
                        }
                    }
                    Op::Mul => {
                        if self.check_overflow && !ovf_proven {
                            let ok_lbl = self.new_label("ovf_ok");
                            self.emit("    imul rax, rcx");
                            self.emit(&format!("    jno {}", ok_lbl));
                            self.emit("    ud2");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            if self.check_overflow && ovf_proven {
                                self.emit(&format!("    # proven-no-overflow mul @{}:{}", expr.span.line, expr.span.col));
                            }
                            self.emit("    imul rax, rcx");
                        }
                    }
                    Op::Div => {
                        if !self.proven_div_spans.contains(&(expr.span.line, expr.span.col)) {
                            let ok_lbl = self.new_label("div_ok");
                            self.emit("    cmp rcx, 0");
                            self.emit(&format!("    jne {}", ok_lbl));
                            self.emit("    ud2");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            self.emit(&format!("    # proven-nonzero div @{}:{}", expr.span.line, expr.span.col));
                        }
                        self.emit("    cqo");
                        self.emit("    idiv rcx");
                    }
                    Op::Mod => {
                        if !self.proven_div_spans.contains(&(expr.span.line, expr.span.col)) {
                            let ok_lbl = self.new_label("mod_ok");
                            self.emit("    cmp rcx, 0");
                            self.emit(&format!("    jne {}", ok_lbl));
                            self.emit("    ud2");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            self.emit(&format!("    # proven-nonzero mod @{}:{}", expr.span.line, expr.span.col));
                        }
                        self.emit("    cqo");
                        self.emit("    idiv rcx");
                        self.emit("    mov rax, rdx");
                    }
                }
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::Comparison(left, cmp_op, right) => {
                let is_float = self.infer_val_type(left) == X64ValType::Float
                    || self.infer_val_type(right) == X64ValType::Float;
                self.gen_expr(left, "rax", frame_size)?;
                self.emit("    push rax");
                self.gen_expr(right, "rcx", frame_size)?;
                self.emit("    pop rax");

                if is_float {
                    if self.infer_val_type(left) != X64ValType::Float {
                        self.emit("    cvtsi2sd xmm0, rax");
                    } else {
                        self.emit("    movq xmm0, rax");
                    }
                    if self.infer_val_type(right) != X64ValType::Float {
                        self.emit("    cvtsi2sd xmm1, rcx");
                    } else {
                        self.emit("    movq xmm1, rcx");
                    }
                    self.emit("    ucomisd xmm0, xmm1");
                    let cond = match cmp_op {
                        CompOp::Equals => "e",
                        CompOp::NotEquals => "ne",
                        CompOp::LessThan => "b",
                        CompOp::GreaterThan => "a",
                        CompOp::LessEqual => "be",
                        CompOp::GreaterEqual => "ae",
                    };
                    self.emit(&format!("    set{} al", cond));
                    self.emit("    movzx rax, al");
                } else {
                    self.emit("    cmp rax, rcx");
                    let cond = match cmp_op {
                        CompOp::Equals => "e",
                        CompOp::NotEquals => "ne",
                        CompOp::LessThan => "l",
                        CompOp::GreaterThan => "g",
                        CompOp::LessEqual => "le",
                        CompOp::GreaterEqual => "ge",
                    };
                    self.emit(&format!("    set{} al", cond));
                    self.emit("    movzx rax, al");
                }
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::Logical(left, log_op, right) => {
                match log_op {
                    LogicalOp::And => {
                        let false_label = self.new_label("and_false");
                        let end_label = self.new_label("and_end");
                        self.gen_expr(left, "rax", frame_size)?;
                        self.emit("    cmp rax, 0");
                        self.emit(&format!("    je {}", false_label));
                        self.gen_expr(right, "rax", frame_size)?;
                        self.emit(&format!("    jmp {}", end_label));
                        self.emit(&format!("{}:", false_label));
                        self.emit("    mov rax, 0");
                        self.emit(&format!("{}:", end_label));
                    }
                    LogicalOp::Or => {
                        let true_label = self.new_label("or_true");
                        let end_label = self.new_label("or_end");
                        self.gen_expr(left, "rax", frame_size)?;
                        self.emit("    cmp rax, 0");
                        self.emit(&format!("    jne {}", true_label));
                        self.gen_expr(right, "rax", frame_size)?;
                        self.emit(&format!("    jmp {}", end_label));
                        self.emit(&format!("{}:", true_label));
                        self.emit("    mov rax, 1");
                        self.emit(&format!("{}:", end_label));
                    }
                }
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::Call(name, args) => {
                // Direct native bounds-check elision for statically proven `get_list` / `set_list`!
                if self.proven_bounds_spans.contains(&(expr.span.line, expr.span.col)) {
                    if name == "get_list" && args.len() == 2 {
                        self.gen_expr(&args[0], "rax", frame_size)?;
                        self.emit("    push rax");
                        self.gen_expr(&args[1], "rcx", frame_size)?;
                        self.emit("    pop rax");
                        self.emit(&format!("    # proven-inbounds get_list @{}:{}", expr.span.line, expr.span.col));
                        self.emit("    mov r11, [rax]");
                        self.emit(&format!("    mov {}, [r11 + rcx*8]", dest));
                        return Ok(());
                    }
                    if name == "set_list" && args.len() == 3 {
                        self.gen_expr(&args[0], "rax", frame_size)?;
                        self.emit("    push rax");
                        self.gen_expr(&args[1], "rcx", frame_size)?;
                        self.emit("    push rcx");
                        self.gen_expr(&args[2], "rdx", frame_size)?;
                        self.emit("    pop rcx");
                        self.emit("    pop rax");
                        self.emit(&format!("    # proven-inbounds set_list @{}:{}", expr.span.line, expr.span.col));
                        self.emit("    mov r11, [rax]");
                        self.emit("    mov [r11 + rcx*8], rdx");
                        if dest != "rdx" {
                            self.emit(&format!("    mov {}, rdx", dest));
                        }
                        return Ok(());
                    }
                }

                let param_regs = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];
                for arg in args {
                    self.gen_expr(arg, "rax", frame_size)?;
                    self.emit("    push rax");
                }
                for i in (0..args.len()).rev() {
                    if i < 6 {
                        self.emit(&format!("    pop {}", param_regs[i]));
                    }
                }

                let target = self
                    .func_labels
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| self.sym(name));
                self.emit(&format!("    call {}", target));

                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::StructCreate(sname, fields) => {
                let sfields = self
                    .struct_fields
                    .get(sname)
                    .cloned()
                    .ok_or_else(|| format!("Native x86_64 backend: unknown struct '{}'", sname))?;
                let n_bytes = (sfields.len().max(1) * 8) as i64;
                self.emit("    mov rdi, 1");
                self.emit(&format!("    mov rsi, {}", n_bytes));
                let calloc_sym = self.sym("calloc");
                self.emit(&format!("    call {}", calloc_sym));
                self.emit("    push rax");

                for (fname, fexpr) in fields {
                    let fidx = sfields
                        .iter()
                        .position(|(n, _)| n == fname)
                        .ok_or_else(|| format!("Native x86_64 backend: unknown field '{}.{}'", sname, fname))?;
                    self.gen_expr(fexpr, "rcx", frame_size)?;
                    self.emit("    mov rax, [rsp]");
                    let byte_off = (fidx as i64) * 8;
                    if byte_off == 0 {
                        self.emit("    mov [rax], rcx");
                    } else {
                        self.emit(&format!("    mov [rax + {}], rcx", byte_off));
                    }
                }
                self.emit("    pop rax");
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::FieldAccess(obj, field_name) => {
                let sname = match self.infer_val_type(obj) {
                    X64ValType::Struct(s) => s,
                    other => {
                        return Err(format!(
                            "Native x86_64 backend: field access '.{}' on non-struct ({:?})",
                            field_name, other
                        ));
                    }
                };
                let fidx = self
                    .struct_fields
                    .get(&sname)
                    .and_then(|fs| fs.iter().position(|(n, _)| n == field_name))
                    .ok_or_else(|| format!("Native x86_64 backend: unknown field '{}.{}'", sname, field_name))?;
                self.gen_expr(obj, "rax", frame_size)?;
                let byte_off = (fidx as i64) * 8;
                if byte_off == 0 {
                    self.emit(&format!("    mov {}, [rax]", dest));
                } else {
                    self.emit(&format!("    mov {}, [rax + {}]", dest, byte_off));
                }
            }

            ExprNode::EnumCreate(enum_name, variant_name, args) => {
                let (resolved_enum, tag) = if let Some((en, t)) = self.variant_to_enum.get(variant_name).cloned() {
                    (if enum_name.is_empty() { en } else { enum_name.clone() }, t)
                } else {
                    (enum_name.clone(), 0)
                };
                let max_fields = self
                    .enum_variants
                    .get(&resolved_enum)
                    .map(|vs| vs.iter().map(|(_, fs)| fs.len()).max().unwrap_or(args.len()))
                    .unwrap_or(args.len());
                let n_bytes = ((1 + max_fields) * 8) as i64;
                self.emit("    mov rdi, 1");
                self.emit(&format!("    mov rsi, {}", n_bytes));
                let calloc_sym = self.sym("calloc");
                self.emit(&format!("    call {}", calloc_sym));
                self.emit("    push rax");
                self.emit(&format!("    mov QWORD PTR [rax], {}", tag));

                for (j, arg) in args.iter().enumerate() {
                    self.gen_expr(arg, "rcx", frame_size)?;
                    self.emit("    mov rax, [rsp]");
                    let off = ((j + 1) * 8) as i64;
                    self.emit(&format!("    mov [rax + {}], rcx", off));
                }
                self.emit("    pop rax");
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::MethodCall(obj, method_name, args) => {
                let owner = match self.infer_val_type(obj) {
                    X64ValType::Struct(s) => s,
                    X64ValType::Enum(e) => e,
                    other => {
                        return Err(format!(
                            "Native x86_64 backend: method '.{}()' on non-struct/enum ({:?})",
                            method_name, other
                        ));
                    }
                };
                let key = format!("{}__{}", owner, method_name);
                let param_regs = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];
                self.gen_expr(obj, "rax", frame_size)?;
                self.emit("    push rax");
                for arg in args {
                    self.gen_expr(arg, "rax", frame_size)?;
                    self.emit("    push rax");
                }
                let total = 1 + args.len();
                for i in (0..total).rev() {
                    if i < 6 {
                        self.emit(&format!("    pop {}", param_regs[i]));
                    }
                }
                let target = self
                    .func_labels
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| format!("_ep_{}", key));
                self.emit(&format!("    call {}", target));
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::UnaryNot(inner) => {
                self.gen_expr(inner, "rax", frame_size)?;
                self.emit("    cmp rax, 0");
                self.emit("    sete al");
                self.emit("    movzx rax, al");
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::UnaryNeg(inner) => {
                let is_float = self.infer_val_type(inner) == X64ValType::Float;
                self.gen_expr(inner, "rax", frame_size)?;
                if is_float {
                    self.emit("    movabs rcx, -9223372036854775808");
                    self.emit("    xor rax, rcx");
                } else {
                    self.emit("    neg rax");
                }
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::BoolLiteral(b) => {
                self.emit(&format!("    mov {}, {}", dest, if *b { 1 } else { 0 }));
            }

            ExprNode::ListLiteral(elements) => {
                let create_sym = self.sym("create_list");
                self.emit(&format!("    call {}", create_sym));
                self.emit("    push rax");

                for elem in elements {
                    self.gen_expr(elem, "rax", frame_size)?;
                    self.emit("    mov rsi, rax");
                    self.emit("    mov rdi, [rsp]");
                    let append_sym = self.sym("append_list");
                    self.emit(&format!("    call {}", append_sym));
                }

                self.emit("    pop rax");
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::MapLiteral(entries) => {
                let create_sym = self.sym("create_map");
                self.emit(&format!("    call {}", create_sym));
                self.emit("    push rax");
                for (k, v) in entries {
                    self.gen_expr(k, "rax", frame_size)?;
                    self.emit("    push rax");
                    self.gen_expr(v, "rax", frame_size)?;
                    self.emit("    mov rdx, rax");
                    self.emit("    pop rsi");
                    self.emit("    mov rdi, [rsp]");
                    let ins_sym = self.sym("map_insert");
                    self.emit(&format!("    call {}", ins_sym));
                }
                self.emit("    pop rax");
                if dest != "rax" {
                    self.emit(&format!("    mov {}, rax", dest));
                }
            }

            ExprNode::FloatLiteral(f) => {
                let bits = f.to_bits() as i64;
                self.emit(&format!("    movabs {}, {}", dest, bits));
            }

            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Old(inner) => {
                self.gen_expr(inner, dest, frame_size)?;
            }

            ExprNode::Hole(_) | ExprNode::ForAll { .. } | ExprNode::Exists { .. } => {
                self.emit(&format!("    xor {}, {}", dest, dest));
            }

            _ => {
                return Err(format!("Native x86_64 backend: unsupported expression type: {:?}", expr.node));
            }
        }
        Ok(())
    }
}
