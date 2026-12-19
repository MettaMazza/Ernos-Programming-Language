// Native code generator for Ernos
// Translates AST to ARM64 assembly (AAPCS64), then uses system assembler + linker
// Supports: integers, IEEE-754 floats, strings, booleans, lists (with proven bounds-check
// elision), maps, structs & fields & methods, enums & `check` pattern matching, traits,
// closures, loops (`repeat while`, `for each`, `break`, `continue`), contracts, and
// `--check-overflow` hardware traps (with proven no-overflow elision).

use std::collections::{HashMap, HashSet};
use crate::ast::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum NativeValType {
    Int,
    Float,
    Str,
    Struct(String),
    Enum(String),
}

pub struct NativeCodegen {
    asm: String,
    string_literals: Vec<String>,
    label_counter: usize,
    func_labels: HashMap<String, String>,
    // Maps local variable names to stack offsets (negative from FP)
    var_offsets: HashMap<String, i64>,
    var_types: HashMap<String, NativeValType>,
    fn_ret_types: HashMap<String, NativeValType>,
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

impl NativeCodegen {
    pub fn new(is_macos: bool) -> Self {
        NativeCodegen {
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

    fn new_label(&mut self, prefix: &str) -> String {
        self.label_counter += 1;
        if self.is_macos {
            format!("L_{}_{}", prefix, self.label_counter)
        } else {
            format!(".L_{}_{}", prefix, self.label_counter)
        }
    }

    fn sym(&self, name: &str) -> String {
        if self.is_macos {
            format!("_{}", name)
        } else {
            name.to_string()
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

    fn ann_to_val_type(&self, ann: &TypeAnnotation) -> NativeValType {
        match ann {
            TypeAnnotation::Float => NativeValType::Float,
            TypeAnnotation::Str | TypeAnnotation::DynStr => NativeValType::Str,
            TypeAnnotation::UserDefined(n) | TypeAnnotation::Generic(n, _) => {
                if self.struct_fields.contains_key(n) {
                    NativeValType::Struct(n.clone())
                } else if self.enum_variants.contains_key(n) {
                    NativeValType::Enum(n.clone())
                } else {
                    NativeValType::Int
                }
            }
            _ => NativeValType::Int,
        }
    }

    fn infer_val_type(&self, expr: &Expr) -> NativeValType {
        match &expr.node {
            ExprNode::FloatLiteral(_) => NativeValType::Float,
            ExprNode::StringLiteral(_) => NativeValType::Str,
            ExprNode::StructCreate(sn, _) => NativeValType::Struct(sn.clone()),
            ExprNode::EnumCreate(en, vn, _) => {
                if !en.is_empty() {
                    NativeValType::Enum(en.clone())
                } else if let Some((resolved, _)) = self.variant_to_enum.get(vn) {
                    NativeValType::Enum(resolved.clone())
                } else {
                    NativeValType::Int
                }
            }
            ExprNode::Identifier(n) => {
                if let Some(vt) = self.var_types.get(n) {
                    vt.clone()
                } else if let Some((en, _)) = self.variant_to_enum.get(n) {
                    NativeValType::Enum(en.clone())
                } else {
                    NativeValType::Int
                }
            }
            ExprNode::FieldAccess(obj, fname) => {
                if let NativeValType::Struct(sn) = self.infer_val_type(obj) {
                    if let Some(fields) = self.struct_fields.get(&sn) {
                        if let Some((_, ann)) = fields.iter().find(|(n, _)| n == fname) {
                            return self.ann_to_val_type(ann);
                        }
                    }
                }
                NativeValType::Int
            }
            ExprNode::Binary(l, _, r) => {
                if self.infer_val_type(l) == NativeValType::Float
                    || self.infer_val_type(r) == NativeValType::Float
                {
                    NativeValType::Float
                } else {
                    NativeValType::Int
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
                    NativeValType::Str
                } else if let Some(rt) = self.fn_ret_types.get(name) {
                    rt.clone()
                } else {
                    NativeValType::Int
                }
            }
            ExprNode::MethodCall(obj, mname, _) => {
                let owner = match self.infer_val_type(obj) {
                    NativeValType::Struct(s) => s,
                    NativeValType::Enum(e) => e,
                    _ => String::new(),
                };
                if !owner.is_empty() {
                    if let Some(rt) = self.fn_ret_types.get(&format!("{}__{}", owner, mname)) {
                        return rt.clone();
                    }
                }
                NativeValType::Int
            }
            _ => NativeValType::Int,
        }
    }

    /// Generate assembly for the entire program
    pub fn generate(&mut self, program: &Program) -> Result<String, String> {
        // Register structs and enums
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

        // Collect all non-ghost function names & return types (ghost/lemma functions are erased!)
        for func in &program.functions {
            if func.is_ghost {
                continue;
            }
            let label = if func.name == "main" {
                self.sym("main")
            } else {
                format!("{}ep_{}", if self.is_macos { "_" } else { "" }, func.name)
            };
            self.func_labels.insert(func.name.clone(), label);
            if let Some(ref rt) = func.return_type {
                let vt = self.ann_to_val_type(rt);
                self.fn_ret_types.insert(func.name.clone(), vt);
            }
        }

        // Register methods & trait impl methods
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
            let label = format!("{}ep_{}", if self.is_macos { "_" } else { "" }, key);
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
        self.emit(".p2align 2");
        self.emit("");
        self.emit("");

        // Generate each non-ghost function
        for func in &program.functions {
            if func.is_ghost {
                continue;
            }
            self.gen_function(func)?;
        }

        // Generate each method as ep_<Struct>__<method>(self, params...)
        for md in &all_methods {
            let self_ann = if self.enum_variants.contains_key(&md.struct_name) {
                TypeAnnotation::UserDefined(md.struct_name.clone())
            } else {
                TypeAnnotation::UserDefined(md.struct_name.clone())
            };
            let mut params = vec![("self".to_string(), false, Some(self_ann))];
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
        self.emit("    stp x29, x30, [sp, #-16]!");
        self.emit("    mov x29, sp");
        let ep_main_sym = self.sym("ep_main");
        self.emit(&format!("    bl {}", ep_main_sym));
        // x0 already has the return value from ep_main
        self.emit("    ldp x29, x30, [sp], #16");
        self.emit("    ret");
        self.emit("");

        // String literals
        if !self.string_literals.is_empty() {
            if self.is_macos {
                self.emit(".section __TEXT,__cstring,cstring_literals");
            } else {
                self.emit(".section .rodata");
            }
            let strings: Vec<_> = self.string_literals.iter().cloned().collect();
            for (i, s) in strings.iter().enumerate() {
                let label = if self.is_macos {
                    format!("_str_{}", i)
                } else {
                    format!(".Lstr_{}", i)
                };
                self.emit(&format!("{}: .asciz \"{}\"", label, escape_asm_string(s)));
            }
            self.emit("");
        }

        // The printf format strings
        if self.is_macos {
            self.emit(".section __TEXT,__cstring,cstring_literals");
            self.emit("_fmt_int: .asciz \"%lld\\n\"");
            self.emit("_fmt_str: .asciz \"%s\\n\"");
        } else {
            self.emit(".section .rodata");
            self.emit(".Lfmt_int: .asciz \"%lld\\n\"");
            self.emit(".Lfmt_str: .asciz \"%s\\n\"");
        }
        self.emit("");

        // Suppress "missing .note.GNU-stack" linker warning on Linux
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

        // Pre-scan to allocate space & types for all variables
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

        // Allocate stack space (16-byte aligned)
        for name in &var_names {
            self.get_var_offset(name);
        }
        // Round up to 16-byte alignment, plus 16 for saved FP/LR
        let frame_size = ((self.stack_size + 15) / 16) * 16 + 16;

        let label = if func.name == "main" {
            self.sym("ep_main")
        } else {
            self.func_labels.get(&func.name).cloned().unwrap_or(format!("{}ep_{}", if self.is_macos { "_" } else { "" }, func.name))
        };

        self.emit(&format!(".globl {}", label));
        self.emit(&format!("{}:", label));

        // Prologue
        self.emit(&format!("    sub sp, sp, #{}", frame_size));
        self.emit(&format!("    stp x29, x30, [sp, #{}]", frame_size - 16));
        self.emit(&format!("    add x29, sp, #{}", frame_size - 16));

        // Store parameters (x0-x7) to their stack slots (FP-relative)
        for (i, param) in func.params.iter().enumerate() {
            if i < 8 {
                let off = self.var_offsets.get(&param.0).copied().unwrap_or(0);
                self.emit(&format!("    str x{}, [x29, #{}]", i, off));
            }
        }

        let cleanup_label = format!("{}_cleanup", label);
        
        // Generate body
        for stmt in &func.body {
            self.gen_statement(stmt, &cleanup_label, frame_size)?;
        }

        // Cleanup and return
        self.emit(&format!("{}:", cleanup_label));
        self.emit(&format!("    ldp x29, x30, [sp, #{}]", frame_size - 16));
        self.emit(&format!("    add sp, sp, #{}", frame_size));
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
                    if vt != NativeValType::Int || !self.var_types.contains_key(name) {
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
                        NativeValType::Enum(e) => Some(e),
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

    /// Check if an expression contains a ghost-only quantifier or `old(...)`.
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

    fn emit_load_imm(&mut self, dest: &str, n: i64) {
        if n >= 0 && n <= 0xFFFF {
            self.emit(&format!("    mov {}, #{}", dest, n));
        } else {
            let v = n as u64;
            self.emit(&format!("    movz {}, #{}", dest, v & 0xFFFF));
            if v > 0xFFFF {
                self.emit(&format!("    movk {}, #{}, lsl #16", dest, (v >> 16) & 0xFFFF));
            }
            if v > 0xFFFFFFFF {
                self.emit(&format!("    movk {}, #{}, lsl #32", dest, (v >> 32) & 0xFFFF));
            }
            if v > 0xFFFFFFFFFFFF {
                self.emit(&format!("    movk {}, #{}, lsl #48", dest, (v >> 48) & 0xFFFF));
            }
        }
    }

    fn gen_statement(&mut self, stmt: &Stmt, cleanup_label: &str, frame_size: i64) -> Result<(), String> {
        match &stmt.node {
            StmtNode::Display(expr) => {
                let vt = self.infer_val_type(expr);
                if vt == NativeValType::Float {
                    self.gen_expr(expr, "x0", frame_size)?;
                    let f2s = self.sym("ep_float_to_string");
                    self.emit(&format!("    bl {}", f2s));
                    self.emit("    mov x8, x0");
                } else {
                    self.gen_expr(expr, "x8", frame_size)?;
                }

                // Apple ARM64 ABI: variadic args go on the stack, not in registers
                self.emit("    sub sp, sp, #16");
                self.emit("    str x8, [sp]");

                let use_str_fmt = matches!(vt, NativeValType::Str | NativeValType::Float);
                if use_str_fmt {
                    if self.is_macos {
                        self.emit("    adrp x0, _fmt_str@PAGE");
                        self.emit("    add x0, x0, _fmt_str@PAGEOFF");
                    } else {
                        self.emit("    adrp x0, .Lfmt_str");
                        self.emit("    add x0, x0, :lo12:.Lfmt_str");
                    }
                } else {
                    if self.is_macos {
                        self.emit("    adrp x0, _fmt_int@PAGE");
                        self.emit("    add x0, x0, _fmt_int@PAGEOFF");
                    } else {
                        self.emit("    adrp x0, .Lfmt_int");
                        self.emit("    add x0, x0, :lo12:.Lfmt_int");
                    }
                }
                let printf_sym = self.sym("printf");
                self.emit(&format!("    bl {}", printf_sym));
                self.emit("    add sp, sp, #16");
            }

            StmtNode::Set(name, expr, _) => {
                self.gen_expr(expr, "x0", frame_size)?;
                let off = self.var_fp_offset(name);
                self.emit(&format!("    str x0, [x29, #{}]", off));
            }

            StmtNode::FieldSet(obj, field_name, val) => {
                let sname = match self.infer_val_type(obj) {
                    NativeValType::Struct(s) => s,
                    other => {
                        return Err(format!(
                            "Native ARM64 backend: FieldSet '.{}' on non-struct ({:?})",
                            field_name, other
                        ));
                    }
                };
                let fidx = self
                    .struct_fields
                    .get(&sname)
                    .and_then(|fs| fs.iter().position(|(n, _)| n == field_name))
                    .ok_or_else(|| format!("Native ARM64 backend: unknown field '{}.{}'", sname, field_name))?;
                self.gen_expr(obj, "x9", frame_size)?;
                self.emit("    str x9, [sp, #-16]!");
                self.gen_expr(val, "x10", frame_size)?;
                self.emit("    ldr x9, [sp], #16");
                let byte_off = (fidx as i64) * 8;
                if byte_off == 0 {
                    self.emit("    str x10, [x9]");
                } else {
                    self.emit(&format!("    str x10, [x9, #{}]", byte_off));
                }
            }

            StmtNode::Return(expr) => {
                self.gen_expr(expr, "x0", frame_size)?;
                self.emit(&format!("    b {}", cleanup_label));
            }

            StmtNode::If(cond, then_branch, else_branch) => {
                let else_label = self.new_label("else");
                let end_label = self.new_label("endif");

                self.gen_expr(cond, "x0", frame_size)?;
                self.emit("    cmp x0, #0");
                self.emit(&format!("    b.eq {}", else_label));

                for s in then_branch {
                    self.gen_statement(s, cleanup_label, frame_size)?;
                }
                self.emit(&format!("    b {}", end_label));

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
                // Evaluate enum pointer into dedicated FP slot so `sp` stays balanced on `return`/`break`
                self.gen_expr(scrutinee, "x0", frame_size)?;
                self.emit(&format!("    str x0, [x29, #{}]", mslot_off));

                for (vname, bindings, body) in arms {
                    let next_arm = self.new_label("nextarm");
                    if vname != "_" && vname != "otherwise" && vname != "else" {
                        let tag = self
                            .variant_to_enum
                            .get(vname)
                            .map(|(_, t)| *t as i64)
                            .unwrap_or(0);
                        self.emit(&format!("    ldr x9, [x29, #{}]", mslot_off));
                        self.emit("    ldr x10, [x9]"); // tag at offset 0
                        self.emit(&format!("    cmp x10, #{}", tag));
                        self.emit(&format!("    b.ne {}", next_arm));
                    }
                    // Bind variant payload fields from [x9, #8*(1+j)]
                    if !bindings.is_empty() {
                        self.emit(&format!("    ldr x9, [x29, #{}]", mslot_off));
                        for (j, bname) in bindings.iter().enumerate() {
                            let payload_off = ((j + 1) * 8) as i64;
                            self.emit(&format!("    ldr x10, [x9, #{}]", payload_off));
                            let slot = self.var_fp_offset(bname);
                            self.emit(&format!("    str x10, [x29, #{}]", slot));
                        }
                    }
                    // Emit arm body (handling MatchGuard by jumping to next_arm!)
                    for s in body {
                        if let StmtNode::MatchGuard(gcond) = &s.node {
                            self.gen_expr(gcond, "x0", frame_size)?;
                            self.emit("    cmp x0, #0");
                            self.emit(&format!("    b.eq {}", next_arm));
                        } else {
                            self.gen_statement(s, cleanup_label, frame_size)?;
                        }
                    }
                    self.emit(&format!("    b {}", end_label));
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
                self.gen_expr(cond, "x0", frame_size)?;
                self.emit("    cmp x0, #0");
                self.emit(&format!("    b.eq {}", end_label));

                for s in body {
                    self.gen_statement(s, cleanup_label, frame_size)?;
                }
                self.emit(&format!("    b {}", loop_label));
                self.emit(&format!("{}:", end_label));

                self.loop_break_label = prev_break;
                self.loop_continue_label = prev_continue;
            }

            StmtNode::ExprStmt(expr) => {
                self.gen_expr(expr, "x0", frame_size)?;
            }
            StmtNode::Requires(cond) | StmtNode::Assert(cond) => {
                if !self.proven_contract_spans.contains(&(stmt.span.line, stmt.span.col))
                    && !Self::contains_quantifier(cond)
                {
                    let ok_lbl = self.new_label("contract_ok");
                    self.gen_expr(cond, "x0", frame_size)?;
                    self.emit(&format!("    cbnz x0, {}", ok_lbl));
                    self.emit("    brk #2");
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
                    self.emit(&format!("    b {}", lbl));
                }
            }

            StmtNode::Continue => {
                if let Some(ref lbl) = self.loop_continue_label {
                    self.emit(&format!("    b {}", lbl));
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

                self.gen_expr(iterable, "x0", frame_size)?;
                self.emit(&format!("    str x0, [x29, #{}]", list_off));

                let len_sym = self.sym("length_list");
                self.emit(&format!("    bl {}", len_sym));
                self.emit(&format!("    str x0, [x29, #{}]", len_off));

                self.emit(&format!("    str xzr, [x29, #{}]", i_off));

                self.emit(&format!("{}:", loop_label));
                self.emit(&format!("    ldr x9, [x29, #{}]", i_off));
                self.emit(&format!("    ldr x10, [x29, #{}]", len_off));
                self.emit("    cmp x9, x10");
                self.emit(&format!("    b.ge {}", end_label));

                self.emit(&format!("    ldr x0, [x29, #{}]", list_off));
                self.emit(&format!("    ldr x1, [x29, #{}]", i_off));
                let get_sym = self.sym("get_list");
                self.emit(&format!("    bl {}", get_sym));
                let var_off = self.var_fp_offset(var_name);
                self.emit(&format!("    str x0, [x29, #{}]", var_off));

                for s in body {
                    self.gen_statement(s, cleanup_label, frame_size)?;
                }

                self.emit(&format!("{}:", cont_label));
                self.emit(&format!("    ldr x9, [x29, #{}]", i_off));
                self.emit("    add x9, x9, #1");
                self.emit(&format!("    str x9, [x29, #{}]", i_off));
                self.emit(&format!("    b {}", loop_label));

                self.emit(&format!("{}:", end_label));

                self.loop_break_label = prev_break;
                self.loop_continue_label = prev_continue;
            }

            _ => {
                return Err(format!("Native ARM64 backend: unsupported statement type: {:?}", stmt.node));
            }
        }
        Ok(())
    }

    fn gen_expr(&mut self, expr: &Expr, dest: &str, frame_size: i64) -> Result<(), String> {
        match &expr.node {
            ExprNode::Integer(n) => {
                self.emit_load_imm(dest, *n);
            }

            ExprNode::StringLiteral(s) => {
                let idx = self.add_string(s);
                let str_label = if self.is_macos {
                    format!("_str_{}", idx)
                } else {
                    format!(".Lstr_{}", idx)
                };
                if self.is_macos {
                    self.emit(&format!("    adrp {}, {}@PAGE", dest, str_label));
                    self.emit(&format!("    add {}, {}, {}@PAGEOFF", dest, dest, str_label));
                } else {
                    self.emit(&format!("    adrp {}, {}", dest, str_label));
                    self.emit(&format!("    add {}, {}, :lo12:{}", dest, dest, str_label));
                }
            }

            ExprNode::Identifier(name) => {
                if !self.var_offsets.contains_key(name) {
                    if let Some((ename, tag)) = self.variant_to_enum.get(name).cloned() {
                        // Fieldless enum variant constructor
                        let max_fields = self
                            .enum_variants
                            .get(&ename)
                            .map(|vs| vs.iter().map(|(_, fs)| fs.len()).max().unwrap_or(0))
                            .unwrap_or(0);
                        let bytes = ((1 + max_fields) * 8) as i64;
                        self.emit("    mov x0, #1");
                        self.emit_load_imm("x1", bytes);
                        let calloc_sym = self.sym("calloc");
                        self.emit(&format!("    bl {}", calloc_sym));
                        self.emit_load_imm("x9", tag as i64);
                        self.emit("    str x9, [x0]");
                        if dest != "x0" {
                            self.emit(&format!("    mov {}, x0", dest));
                        }
                        return Ok(());
                    }
                }
                let off = self.var_fp_offset(name);
                self.emit(&format!("    ldr {}, [x29, #{}]", dest, off));
            }

            ExprNode::Binary(left, op, right) => {
                let is_float = self.infer_val_type(left) == NativeValType::Float
                    || self.infer_val_type(right) == NativeValType::Float;
                self.gen_expr(left, "x9", frame_size)?;
                self.emit("    str x9, [sp, #-16]!");
                self.gen_expr(right, "x10", frame_size)?;
                self.emit("    ldr x9, [sp], #16");

                if is_float {
                    // Convert int operand to float if mixed int/float
                    if self.infer_val_type(left) != NativeValType::Float {
                        self.emit("    scvtf d0, x9");
                    } else {
                        self.emit("    fmov d0, x9");
                    }
                    if self.infer_val_type(right) != NativeValType::Float {
                        self.emit("    scvtf d1, x10");
                    } else {
                        self.emit("    fmov d1, x10");
                    }
                    match op {
                        Op::Add => self.emit("    fadd d0, d0, d1"),
                        Op::Sub => self.emit("    fsub d0, d0, d1"),
                        Op::Mul => self.emit("    fmul d0, d0, d1"),
                        Op::Div => self.emit("    fdiv d0, d0, d1"),
                        Op::Mod => {
                            let fmod_sym = self.sym("fmod");
                            self.emit(&format!("    bl {}", fmod_sym));
                        }
                    }
                    self.emit(&format!("    fmov {}, d0", dest));
                    return Ok(());
                }

                let ovf_proven = self.proven_overflow_spans.contains(&(expr.span.line, expr.span.col));
                match op {
                    Op::Add => {
                        if self.check_overflow && !ovf_proven {
                            let ok_lbl = self.new_label("ovf_ok");
                            self.emit(&format!("    adds {}, x9, x10", dest));
                            self.emit(&format!("    b.vc {}", ok_lbl));
                            self.emit("    brk #3");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            if self.check_overflow && ovf_proven {
                                self.emit(&format!("    // proven-no-overflow add @{}:{}", expr.span.line, expr.span.col));
                            }
                            self.emit(&format!("    add {}, x9, x10", dest));
                        }
                    }
                    Op::Sub => {
                        if self.check_overflow && !ovf_proven {
                            let ok_lbl = self.new_label("ovf_ok");
                            self.emit(&format!("    subs {}, x9, x10", dest));
                            self.emit(&format!("    b.vc {}", ok_lbl));
                            self.emit("    brk #3");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            if self.check_overflow && ovf_proven {
                                self.emit(&format!("    // proven-no-overflow sub @{}:{}", expr.span.line, expr.span.col));
                            }
                            self.emit(&format!("    sub {}, x9, x10", dest));
                        }
                    }
                    Op::Mul => {
                        if self.check_overflow && !ovf_proven {
                            let ok_lbl = self.new_label("ovf_ok");
                            self.emit("    mul x11, x9, x10");
                            self.emit("    smulh x12, x9, x10");
                            self.emit("    cmp x12, x11, asr #63");
                            self.emit(&format!("    b.eq {}", ok_lbl));
                            self.emit("    brk #3");
                            self.emit(&format!("{}:", ok_lbl));
                            self.emit(&format!("    mov {}, x11", dest));
                        } else {
                            if self.check_overflow && ovf_proven {
                                self.emit(&format!("    // proven-no-overflow mul @{}:{}", expr.span.line, expr.span.col));
                            }
                            self.emit(&format!("    mul {}, x9, x10", dest));
                        }
                    }
                    Op::Div => {
                        if !self.proven_div_spans.contains(&(expr.span.line, expr.span.col)) {
                            let ok_lbl = self.new_label("div_ok");
                            self.emit(&format!("    cbnz x10, {}", ok_lbl));
                            self.emit("    brk #1");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            self.emit(&format!("    // proven-nonzero div @{}:{}", expr.span.line, expr.span.col));
                        }
                        self.emit(&format!("    sdiv {}, x9, x10", dest));
                    }
                    Op::Mod => {
                        if !self.proven_div_spans.contains(&(expr.span.line, expr.span.col)) {
                            let ok_lbl = self.new_label("mod_ok");
                            self.emit(&format!("    cbnz x10, {}", ok_lbl));
                            self.emit("    brk #1");
                            self.emit(&format!("{}:", ok_lbl));
                        } else {
                            self.emit(&format!("    // proven-nonzero mod @{}:{}", expr.span.line, expr.span.col));
                        }
                        self.emit("    sdiv x11, x9, x10");
                        self.emit("    msub x11, x11, x10, x9");
                        self.emit(&format!("    mov {}, x11", dest));
                    }
                }
            }

            ExprNode::Comparison(left, cmp_op, right) => {
                let is_float = self.infer_val_type(left) == NativeValType::Float
                    || self.infer_val_type(right) == NativeValType::Float;
                self.gen_expr(left, "x9", frame_size)?;
                self.emit("    str x9, [sp, #-16]!");
                self.gen_expr(right, "x10", frame_size)?;
                self.emit("    ldr x9, [sp], #16");

                if is_float {
                    if self.infer_val_type(left) != NativeValType::Float {
                        self.emit("    scvtf d0, x9");
                    } else {
                        self.emit("    fmov d0, x9");
                    }
                    if self.infer_val_type(right) != NativeValType::Float {
                        self.emit("    scvtf d1, x10");
                    } else {
                        self.emit("    fmov d1, x10");
                    }
                    self.emit("    fcmp d0, d1");
                    let cond = match cmp_op {
                        CompOp::Equals => "eq",
                        CompOp::NotEquals => "ne",
                        CompOp::LessThan => "mi",
                        CompOp::GreaterThan => "gt",
                        CompOp::LessEqual => "ls",
                        CompOp::GreaterEqual => "ge",
                    };
                    self.emit(&format!("    cset {}, {}", dest, cond));
                } else {
                    self.emit("    cmp x9, x10");
                    let cond = match cmp_op {
                        CompOp::Equals => "eq",
                        CompOp::NotEquals => "ne",
                        CompOp::LessThan => "lt",
                        CompOp::GreaterThan => "gt",
                        CompOp::LessEqual => "le",
                        CompOp::GreaterEqual => "ge",
                    };
                    self.emit(&format!("    cset {}, {}", dest, cond));
                }
            }

            ExprNode::Logical(left, log_op, right) => {
                match log_op {
                    LogicalOp::And => {
                        let false_label = self.new_label("and_false");
                        let end_label = self.new_label("and_end");
                        self.gen_expr(left, dest, frame_size)?;
                        self.emit(&format!("    cbz {}, {}", dest, false_label));
                        self.gen_expr(right, dest, frame_size)?;
                        self.emit(&format!("    b {}", end_label));
                        self.emit(&format!("{}:", false_label));
                        self.emit(&format!("    mov {}, #0", dest));
                        self.emit(&format!("{}:", end_label));
                    }
                    LogicalOp::Or => {
                        let true_label = self.new_label("or_true");
                        let end_label = self.new_label("or_end");
                        self.gen_expr(left, dest, frame_size)?;
                        self.emit(&format!("    cbnz {}, {}", dest, true_label));
                        self.gen_expr(right, dest, frame_size)?;
                        self.emit(&format!("    b {}", end_label));
                        self.emit(&format!("{}:", true_label));
                        self.emit(&format!("    mov {}, #1", dest));
                        self.emit(&format!("{}:", end_label));
                    }
                }
            }

            ExprNode::Call(name, args) => {
                // Direct native bounds-check elision for statically proven `get_list` / `set_list`!
                if self.proven_bounds_spans.contains(&(expr.span.line, expr.span.col)) {
                    if name == "get_list" && args.len() == 2 {
                        self.gen_expr(&args[0], "x9", frame_size)?;
                        self.emit("    str x9, [sp, #-16]!");
                        self.gen_expr(&args[1], "x10", frame_size)?;
                        self.emit("    ldr x9, [sp], #16");
                        self.emit(&format!("    // proven-inbounds get_list @{}:{}", expr.span.line, expr.span.col));
                        self.emit("    ldr x11, [x9]");
                        self.emit(&format!("    ldr {}, [x11, x10, lsl #3]", dest));
                        return Ok(());
                    }
                    if name == "set_list" && args.len() == 3 {
                        self.gen_expr(&args[0], "x9", frame_size)?;
                        self.emit("    str x9, [sp, #-16]!");
                        self.gen_expr(&args[1], "x10", frame_size)?;
                        self.emit("    str x10, [sp, #-16]!");
                        self.gen_expr(&args[2], "x12", frame_size)?;
                        self.emit("    ldr x10, [sp], #16");
                        self.emit("    ldr x9, [sp], #16");
                        self.emit(&format!("    // proven-inbounds set_list @{}:{}", expr.span.line, expr.span.col));
                        self.emit("    ldr x11, [x9]");
                        self.emit("    str x12, [x11, x10, lsl #3]");
                        self.emit(&format!("    mov {}, x12", dest));
                        return Ok(());
                    }
                }

                // Evaluate args into x0-x7
                let mut saved = Vec::new();
                for (i, arg) in args.iter().enumerate() {
                    self.gen_expr(arg, "x0", frame_size)?;
                    if i < args.len() - 1 {
                        self.emit("    str x0, [sp, #-16]!");
                        saved.push(i);
                    } else if i > 0 {
                        self.emit(&format!("    mov x{}, x0", i));
                    }
                }
                for &i in saved.iter().rev() {
                    self.emit(&format!("    ldr x{}, [sp], #16", i));
                }

                let target = self
                    .func_labels
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| self.sym(name));
                self.emit(&format!("    bl {}", target));

                if dest != "x0" {
                    self.emit(&format!("    mov {}, x0", dest));
                }
            }

            ExprNode::StructCreate(sname, fields) => {
                let sfields = self
                    .struct_fields
                    .get(sname)
                    .cloned()
                    .ok_or_else(|| format!("Native ARM64 backend: unknown struct '{}'", sname))?;
                let n_bytes = (sfields.len().max(1) * 8) as i64;
                self.emit("    mov x0, #1");
                self.emit_load_imm("x1", n_bytes);
                let calloc_sym = self.sym("calloc");
                self.emit(&format!("    bl {}", calloc_sym));
                self.emit("    str x0, [sp, #-16]!");

                for (fname, fexpr) in fields {
                    let fidx = sfields
                        .iter()
                        .position(|(n, _)| n == fname)
                        .ok_or_else(|| format!("Native ARM64 backend: unknown field '{}.{}'", sname, fname))?;
                    self.gen_expr(fexpr, "x10", frame_size)?;
                    self.emit("    ldr x9, [sp]");
                    let byte_off = (fidx as i64) * 8;
                    if byte_off == 0 {
                        self.emit("    str x10, [x9]");
                    } else {
                        self.emit(&format!("    str x10, [x9, #{}]", byte_off));
                    }
                }
                self.emit("    ldr x0, [sp], #16");
                if dest != "x0" {
                    self.emit(&format!("    mov {}, x0", dest));
                }
            }

            ExprNode::FieldAccess(obj, field_name) => {
                let sname = match self.infer_val_type(obj) {
                    NativeValType::Struct(s) => s,
                    other => {
                        return Err(format!(
                            "Native ARM64 backend: field access '.{}' on non-struct ({:?})",
                            field_name, other
                        ));
                    }
                };
                let fidx = self
                    .struct_fields
                    .get(&sname)
                    .and_then(|fs| fs.iter().position(|(n, _)| n == field_name))
                    .ok_or_else(|| format!("Native ARM64 backend: unknown field '{}.{}'", sname, field_name))?;
                self.gen_expr(obj, "x9", frame_size)?;
                let byte_off = (fidx as i64) * 8;
                if byte_off == 0 {
                    self.emit(&format!("    ldr {}, [x9]", dest));
                } else {
                    self.emit(&format!("    ldr {}, [x9, #{}]", dest, byte_off));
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
                self.emit("    mov x0, #1");
                self.emit_load_imm("x1", n_bytes);
                let calloc_sym = self.sym("calloc");
                self.emit(&format!("    bl {}", calloc_sym));
                self.emit("    str x0, [sp, #-16]!");
                self.emit_load_imm("x10", tag as i64);
                self.emit("    str x10, [x0]");

                for (j, arg) in args.iter().enumerate() {
                    self.gen_expr(arg, "x10", frame_size)?;
                    self.emit("    ldr x9, [sp]");
                    let off = ((j + 1) * 8) as i64;
                    self.emit(&format!("    str x10, [x9, #{}]", off));
                }
                self.emit("    ldr x0, [sp], #16");
                if dest != "x0" {
                    self.emit(&format!("    mov {}, x0", dest));
                }
            }

            ExprNode::MethodCall(obj, method_name, args) => {
                let owner = match self.infer_val_type(obj) {
                    NativeValType::Struct(s) => s,
                    NativeValType::Enum(e) => e,
                    other => {
                        return Err(format!(
                            "Native ARM64 backend: method '.{}()' on non-struct/enum ({:?})",
                            method_name, other
                        ));
                    }
                };
                let key = format!("{}__{}", owner, method_name);
                // Evaluate self + args onto stack then pop into x0..x7
                let total = 1 + args.len();
                let mut saved = Vec::new();
                self.gen_expr(obj, "x0", frame_size)?;
                if total > 1 {
                    self.emit("    str x0, [sp, #-16]!");
                    saved.push(0usize);
                }
                for (i, arg) in args.iter().enumerate() {
                    let arg_idx = i + 1;
                    self.gen_expr(arg, "x0", frame_size)?;
                    if arg_idx < total - 1 {
                        self.emit("    str x0, [sp, #-16]!");
                        saved.push(arg_idx);
                    } else if arg_idx > 0 {
                        self.emit(&format!("    mov x{}, x0", arg_idx));
                    }
                }
                for &i in saved.iter().rev() {
                    self.emit(&format!("    ldr x{}, [sp], #16", i));
                }
                let target = self
                    .func_labels
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| self.sym(&format!("ep_{}", key)));
                self.emit(&format!("    bl {}", target));
                if dest != "x0" {
                    self.emit(&format!("    mov {}, x0", dest));
                }
            }

            ExprNode::UnaryNot(inner) => {
                self.gen_expr(inner, dest, frame_size)?;
                self.emit(&format!("    cmp {}, #0", dest));
                self.emit(&format!("    cset {}, eq", dest));
            }

            ExprNode::UnaryNeg(inner) => {
                let is_float = self.infer_val_type(inner) == NativeValType::Float;
                self.gen_expr(inner, dest, frame_size)?;
                if is_float {
                    self.emit(&format!("    fmov d0, {}", dest));
                    self.emit("    fneg d0, d0");
                    self.emit(&format!("    fmov {}, d0", dest));
                } else {
                    self.emit(&format!("    neg {}, {}", dest, dest));
                }
            }

            ExprNode::BoolLiteral(b) => {
                self.emit(&format!("    mov {}, #{}", dest, if *b { 1 } else { 0 }));
            }

            ExprNode::ListLiteral(elements) => {
                let create_sym = self.sym("create_list");
                self.emit(&format!("    bl {}", create_sym));
                self.emit("    str x0, [sp, #-16]!");

                for elem in elements {
                    self.gen_expr(elem, "x1", frame_size)?;
                    self.emit("    ldr x0, [sp]");
                    let append_sym = self.sym("append_list");
                    self.emit(&format!("    bl {}", append_sym));
                }

                self.emit("    ldr x0, [sp], #16");
                if dest != "x0" {
                    self.emit(&format!("    mov {}, x0", dest));
                }
            }

            ExprNode::MapLiteral(entries) => {
                let create_sym = self.sym("create_map");
                self.emit(&format!("    bl {}", create_sym));
                self.emit("    str x0, [sp, #-16]!");
                for (k, v) in entries {
                    self.gen_expr(k, "x1", frame_size)?;
                    self.emit("    str x1, [sp, #-16]!");
                    self.gen_expr(v, "x2", frame_size)?;
                    self.emit("    ldr x1, [sp], #16");
                    self.emit("    ldr x0, [sp]");
                    let ins_sym = self.sym("map_insert");
                    self.emit(&format!("    bl {}", ins_sym));
                }
                self.emit("    ldr x0, [sp], #16");
                if dest != "x0" {
                    self.emit(&format!("    mov {}, x0", dest));
                }
            }

            ExprNode::FloatLiteral(f) => {
                let bits = f.to_bits();
                self.emit(&format!("    movz {}, #{}", dest, bits & 0xFFFF));
                if bits > 0xFFFF {
                    self.emit(&format!("    movk {}, #{}, lsl #16", dest, (bits >> 16) & 0xFFFF));
                }
                if bits > 0xFFFFFFFF {
                    self.emit(&format!("    movk {}, #{}, lsl #32", dest, (bits >> 32) & 0xFFFF));
                }
                if bits > 0xFFFFFFFFFFFF {
                    self.emit(&format!("    movk {}, #{}, lsl #48", dest, (bits >> 48) & 0xFFFF));
                }
            }

            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Old(inner) => {
                self.gen_expr(inner, dest, frame_size)?;
            }

            ExprNode::Hole(_) | ExprNode::ForAll { .. } | ExprNode::Exists { .. } => {
                self.emit(&format!("    mov {}, #0", dest));
            }

            _ => {
                return Err(format!("Native ARM64 backend: unsupported expression type: {:?}", expr.node));
            }
        }
        Ok(())
    }
}
