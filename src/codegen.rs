use crate::ast::{Program, Function, StructDef, EnumDef, MethodDef, TypeAnnotation, Stmt, StmtNode, Expr, ExprNode, Op, CompOp, LogicalOp};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
enum Type {
    Int,
    Float,
    Bool,
    Str,
    DynStr,
    List,
    Map,
    RefList,
    RefStr,
    Struct(String),
    Enum(String),
    TraitObj(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum OwnerState {
    Owned,
    Moved,
}

fn is_tracked(t: &Type) -> bool {
    matches!(t, Type::List | Type::Map | Type::Str | Type::DynStr | Type::RefList | Type::RefStr | Type::Struct(_) | Type::Enum(_) | Type::TraitObj(_))
}

fn expr_contains_var(expr: &Expr, var_name: &str) -> bool {
    match &expr.node {
        ExprNode::Identifier(name) => name == var_name,
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
            expr_contains_var(l, var_name) || expr_contains_var(r, var_name)
        }
        ExprNode::Call(_, args) => {
            args.iter().any(|arg| expr_contains_var(arg, var_name))
        }
        ExprNode::MethodCall(obj, _, args) => {
            expr_contains_var(obj, var_name) || args.iter().any(|arg| expr_contains_var(arg, var_name))
        }
        ExprNode::FieldAccess(obj, _) => {
            expr_contains_var(obj, var_name)
        }
        ExprNode::StructCreate(_, field_inits) => {
            field_inits.iter().any(|(_, fexpr)| expr_contains_var(fexpr, var_name))
        }
        ExprNode::EnumCreate(_, _, args) => {
            args.iter().any(|arg| expr_contains_var(arg, var_name))
        }
        ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) | ExprNode::TryExpr(inner) | ExprNode::Await(inner) | ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Receive(inner) => {
            expr_contains_var(inner, var_name)
        }
        ExprNode::ListLiteral(elements) => {
            elements.iter().any(|el| expr_contains_var(el, var_name))
        }
        ExprNode::MapLiteral(entries) => {
            entries.iter().any(|(k, v)| expr_contains_var(k, var_name) || expr_contains_var(v, var_name))
        }
        _ => false,
    }
}

fn is_primitive_op_expr(expr: &Expr, param_name: &str, prim_params: &HashMap<String, Vec<bool>>) -> bool {
    match &expr.node {
        ExprNode::Integer(_) | ExprNode::FloatLiteral(_) | ExprNode::BoolLiteral(_) | ExprNode::StringLiteral(_) => true,
        ExprNode::Identifier(_name) => {
            // The identifier itself is fine as long as we only use it in primitive context
            true
        }
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
            is_primitive_op_expr(l, param_name, prim_params) && is_primitive_op_expr(r, param_name, prim_params)
        }
        ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) => {
            is_primitive_op_expr(inner, param_name, prim_params)
        }
        ExprNode::Call(name, args) => {
            let primitive_arg_builtins = [
                "int_to_string", "int_to_float", "float_to_int", "char_from_code", "ep_abs",
                "ep_sleep_ms", "sleep_ms", "ep_time_ms", "ep_random_int"
            ];
            if primitive_arg_builtins.contains(&name.as_str()) {
                args.iter().all(|arg| is_primitive_op_expr(arg, param_name, prim_params))
            } else if let Some(flags) = prim_params.get(name.as_str()) {
                // User-defined callee: passing this variable into a parameter that
                // is DECLARED Int/Float/Bool keeps it primitive — the callee treats
                // it as a number, so no GC root is needed here (e.g. fib(n - 1)).
                args.iter().enumerate().all(|(i, arg)| {
                    if expr_contains_var(arg, param_name) {
                        flags.get(i).copied().unwrap_or(false)
                            && is_primitive_op_expr(arg, param_name, prim_params)
                    } else {
                        true
                    }
                })
            } else {
                !expr_contains_var(expr, param_name)
            }
        }
        _ => {
            !expr_contains_var(expr, param_name)
        }
    }
}

fn stmt_contains_non_primitive_usage(stmt: &Stmt, param_name: &str, prim_params: &HashMap<String, Vec<bool>>) -> bool {
    match &stmt.node {
        StmtNode::Set(_, expr, _) => {
            !is_primitive_op_expr(expr, param_name, prim_params)
        }
        StmtNode::If(cond, then_b, else_b) => {
            if !is_primitive_op_expr(cond, param_name, prim_params) { return true; }
            then_b.iter().any(|s| stmt_contains_non_primitive_usage(s, param_name, prim_params)) ||
            else_b.as_ref().map_or(false, |eb| eb.iter().any(|s| stmt_contains_non_primitive_usage(s, param_name, prim_params)))
        }
        StmtNode::RepeatWhile(cond, body) => {
            if !is_primitive_op_expr(cond, param_name, prim_params) { return true; }
            body.iter().any(|s| stmt_contains_non_primitive_usage(s, param_name, prim_params))
        }
        StmtNode::ForEach(loop_var, iterable, body) => {
            if loop_var == param_name { return true; }
            if !is_primitive_op_expr(iterable, param_name, prim_params) { return true; }
            body.iter().any(|s| stmt_contains_non_primitive_usage(s, param_name, prim_params))
        }
        StmtNode::Return(expr)
        | StmtNode::Display(expr)
        | StmtNode::ExprStmt(expr)
        | StmtNode::MatchGuard(expr)
        | StmtNode::Requires(expr)
        | StmtNode::Ensures(expr)
        | StmtNode::Invariant(expr)
        | StmtNode::Decreases(expr)
        | StmtNode::Assert(expr)
        | StmtNode::GhostSet(_, expr, _) => {
            !is_primitive_op_expr(expr, param_name, prim_params)
        }
        StmtNode::UseLemma(_, args) => {
            args.iter().any(|a| !is_primitive_op_expr(a, param_name, prim_params))
        }
        StmtNode::Send(expr, body) => {
            expr_contains_var(expr, param_name) || expr_contains_var(body, param_name)
        }
        StmtNode::FieldSet(obj, _, val) => {
            expr_contains_var(obj, param_name) || expr_contains_var(val, param_name)
        }
        StmtNode::Match(expr, arms) => {
            if expr_contains_var(expr, param_name) { return true; }
            for (_, bindings, body) in arms {
                if bindings.contains(&param_name.to_string()) { return true; }
                if body.iter().any(|s| stmt_contains_non_primitive_usage(s, param_name, prim_params)) { return true; }
            }
            false
        }
        _ => false,
    }
}

/// Whether a local variable needs to be registered as a GC root.
/// Only root variables whose inferred type could hold a heap pointer.
/// Int, Float, and Bool variables are never heap pointers and can skip
/// GC rooting entirely. This eliminates all GC overhead for pure-compute
/// functions like fib() that only use integer parameters.
fn needs_gc_root(t: &Type) -> bool {
    match t {
        Type::Int | Type::Float | Type::Bool => false,
        _ => true,
    }
}

pub struct Codegen {
    out: String,
    func_return_types: HashMap<String, Type>,
    current_return_type: Type,
    spawn_index: usize,
    spawn_wrapper_index: usize,
    pub is_test_mode: bool,
    struct_defs: HashMap<String, StructDef>,
    enum_defs: HashMap<String, EnumDef>,
    /// Maps variant name -> enum name for quick lookup
    variant_to_enum: HashMap<String, String>,
    /// Maps list variable name -> element type (for string list display)
    list_element_types: HashMap<String, Type>,
    /// Maps closure variable name -> generated C function name
    closure_c_names: HashMap<String, String>,
    /// Every lifted-closure C function name ever emitted (never cleared): used to
    /// keep names globally unique across functions and duplicated loop bodies.
    emitted_closure_names: std::collections::HashSet<String>,
    /// Function name -> per-parameter "declared Int/Float/Bool" flags. Lets the
    /// GC-root analysis treat passing an Int var to an Int-declared parameter as
    /// primitive usage (no rooting), so numeric hot paths pay zero GC overhead.
    prim_param_flags: HashMap<String, Vec<bool>>,
    /// Set by the Set handler to pass the variable name to Closure codegen
    pending_closure_name: Option<String>,
    /// Maps closure C function name -> list of captured variable names from outer scope
    closure_captures: HashMap<String, Vec<String>>,
    /// Set of C runtime builtin function names (used to skip conflicting stdlib imports)
    builtin_c_funcs: std::collections::HashSet<String>,
    /// Set of top-level constant names (emitted as C globals, not re-declared as locals)
    global_constants: std::collections::HashSet<String>,
    /// Inferred types of top-level globals so functions/methods format & access fields accurately
    global_constant_types: HashMap<String, Type>,
    is_async_func: bool,
    current_async_func_locals: std::collections::HashSet<String>,
    await_counter: usize,
    match_counter: usize,
    trait_impls: std::collections::HashSet<(String, String)>,
    trait_defs: HashMap<String, Vec<(String, usize)>>,
    func_param_types: HashMap<String, Vec<Type>>,
    boxed_cell_vars: std::collections::HashSet<String>,
    /// Static verification proofs forwarded from `ContractVerifier`:
    /// spans `(line, col)` where runtime bounds/contract/div checks can be elided.
    pub proven_bounds_spans: std::collections::HashSet<(usize, usize)>,
    pub proven_contract_spans: std::collections::HashSet<(usize, usize)>,
    pub proven_div_spans: std::collections::HashSet<(usize, usize)>,
    pub proven_overflow_spans: std::collections::HashSet<(usize, usize)>,
    pub check_overflow: bool,
    /// Active function metadata for runtime contract checks (`requires`/`ensures`/`old`).
    current_fn_name: String,
    current_fn_ensures: Vec<(Expr, crate::ast::Span)>,
    old_bindings: HashMap<String, String>,
    contract_counter: usize,
    /// When evaluating an `ensures` clause at a `return`, maps `"result"` to C temp var.
    ensures_result_var: Option<String>,
    /// Zero-GC deterministic ownership mode (`--no-gc` or per-function `nogc`/`Without GC.`).
    pub nogc_mode: bool,
    pub check_nogc_leaks: bool,
    pub drop_plans: HashMap<String, crate::ownership::FuncDropPlan>,
    current_fn_nogc: bool,
    current_fn_drop_plan: Option<crate::ownership::FuncDropPlan>,
}

impl Codegen {
    pub fn new() -> Self {
        Self {
            out: String::new(),
            func_return_types: HashMap::new(),
            current_return_type: Type::Int,
            spawn_index: 0,
            spawn_wrapper_index: 0,
            is_test_mode: false,
            struct_defs: HashMap::new(),
            enum_defs: HashMap::new(),
            variant_to_enum: HashMap::new(),
            list_element_types: HashMap::new(),
            closure_c_names: HashMap::new(),
            emitted_closure_names: std::collections::HashSet::new(),
            prim_param_flags: HashMap::new(),
            pending_closure_name: None,
            closure_captures: HashMap::new(),
            builtin_c_funcs: std::collections::HashSet::new(),
            global_constants: std::collections::HashSet::new(),
            global_constant_types: HashMap::new(),
            is_async_func: false,
            current_async_func_locals: std::collections::HashSet::new(),
            await_counter: 0,
            match_counter: 0,
            trait_impls: std::collections::HashSet::new(),
            trait_defs: HashMap::new(),
            func_param_types: HashMap::new(),
            boxed_cell_vars: std::collections::HashSet::new(),
            proven_bounds_spans: std::collections::HashSet::new(),
            proven_contract_spans: std::collections::HashSet::new(),
            proven_div_spans: std::collections::HashSet::new(),
            proven_overflow_spans: std::collections::HashSet::new(),
            check_overflow: false,
            current_fn_name: String::new(),
            current_fn_ensures: Vec::new(),
            old_bindings: HashMap::new(),
            contract_counter: 0,
            ensures_result_var: None,
            nogc_mode: false,
            check_nogc_leaks: false,
            drop_plans: HashMap::new(),
            current_fn_nogc: false,
            current_fn_drop_plan: None,
        }
    }

    /// Deterministically encode any non-ASCII UTF-8 identifier as a valid C identifier
    /// (`ep_u_<utf8_hex>`), leaving pure-ASCII names completely unchanged.
    fn mangle_c_ident(name: &str) -> String {
        if name.is_ascii() {
            return name.to_string();
        }
        let mut out = String::with_capacity(5 + name.len() * 2);
        out.push_str("ep_u_");
        for b in name.as_bytes() {
            out.push_str(&format!("{:02x}", b));
        }
        out
    }

    /// Sanitize an ErnosPlain identifier to avoid C reserved word collisions and non-ASCII bytes
    fn sanitize_c_name(name: &str) -> String {
        if !name.is_ascii() {
            return Self::mangle_c_ident(name);
        }
        const C_KEYWORDS: &[&str] = &[
            "auto", "break", "case", "char", "const", "continue", "default",
            "do", "double", "else", "enum", "extern", "float", "for", "goto",
            "if", "int", "long", "register", "return", "short", "signed",
            "sizeof", "static", "struct", "switch", "typedef", "union",
            "unsigned", "void", "volatile", "while",
            // C99+
            "inline", "restrict", "_Bool", "_Complex", "_Imaginary",
            // C11+
            "_Alignas", "_Alignof", "_Atomic", "_Generic", "_Noreturn",
            "_Static_assert", "_Thread_local",
            // Common clashes
            "main", "printf", "scanf", "malloc", "free", "exit",
            "read", "write", "open", "close", "send", "recv",
            "select", "remove", "rename", "time", "sleep",
        ];
        if C_KEYWORDS.contains(&name) {
            format!("ep_{}", name)
        } else {
            name.to_string()
        }
    }

    fn count_awaits_in_expr(&self, expr: &Expr) -> usize {
        let mut count = 0;
        match &expr.node {
            ExprNode::Await(inner) => {
                count += 1 + self.count_awaits_in_expr(inner);
            }
            ExprNode::Binary(left, _, right) | ExprNode::Comparison(left, _, right) | ExprNode::Logical(left, _, right) => {
                count += self.count_awaits_in_expr(left) + self.count_awaits_in_expr(right);
            }
            ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) | ExprNode::TryExpr(inner) | ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Receive(inner) | ExprNode::FieldAccess(inner, _) => {
                count += self.count_awaits_in_expr(inner);
            }
            ExprNode::Call(_, args) | ExprNode::MethodCall(_, _, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
                for arg in args {
                    count += self.count_awaits_in_expr(arg);
                }
            }
            ExprNode::StructCreate(_, fields) => {
                for (_, f_expr) in fields {
                    count += self.count_awaits_in_expr(f_expr);
                }
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    count += self.count_awaits_in_expr(k) + self.count_awaits_in_expr(v);
                }
            }
            _ => {}
        }
        count
    }

    fn count_awaits_in_stmts(&self, stmts: &[Stmt]) -> usize {
        let mut count = 0;
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Set(_, expr, _) | StmtNode::ExprStmt(expr) | StmtNode::Display(expr) | StmtNode::Return(expr) | StmtNode::MatchGuard(expr) => {
                    count += self.count_awaits_in_expr(expr);
                }
                StmtNode::If(cond, then_branch, else_branch) => {
                    count += self.count_awaits_in_expr(cond);
                    count += self.count_awaits_in_stmts(then_branch);
                    if let Some(else_stmts) = else_branch {
                        count += self.count_awaits_in_stmts(else_stmts);
                    }
                }
                StmtNode::RepeatWhile(cond, body) => {
                    count += self.count_awaits_in_expr(cond);
                    count += self.count_awaits_in_stmts(body);
                }
                StmtNode::ForEach(_, list_expr, body) => {
                    count += self.count_awaits_in_expr(list_expr);
                    count += self.count_awaits_in_stmts(body);
                }
                StmtNode::Match(expr, arms) => {
                    count += self.count_awaits_in_expr(expr);
                    for (_, _, body) in arms {
                        count += self.count_awaits_in_stmts(body);
                    }
                }
                _ => {}
            }
        }
        count
    }

    fn emit_yields_for_expr(&mut self, expr: &Expr, var_types: &HashMap<String, Type>) -> Result<(), String> {
        match &expr.node {
            ExprNode::Await(inner) => {
                self.emit_yields_for_expr(inner, var_types)?;
                self.await_counter += 1;
                let inner_str = self.gen_expr(inner, var_types)?;
                let next_state = self.await_counter;
                
                self.out.push_str(&format!(
                    "            {{\n\
                     \x20               EpFuture* _f = (EpFuture*)({inner});\n\
                     \x20               args->awaited_fut_{id} = _f;\n\
                     \x20               if (_f && !_f->completed) {{\n\
                     \x20                   args->state = {next_state};\n\
                     \x20                   _f->waiting_task = ep_current_task;\n\
                     \x20                   return -999999;\n\
                     \x20               }}\n\
                     \x20           }}\n\
                     \x20           case {next_state}:\n",
                    inner = inner_str,
                    id = self.await_counter,
                    next_state = next_state
                ));
            }
            ExprNode::Binary(left, _, right) | ExprNode::Comparison(left, _, right) | ExprNode::Logical(left, _, right) => {
                self.emit_yields_for_expr(left, var_types)?;
                self.emit_yields_for_expr(right, var_types)?;
            }
            ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) | ExprNode::TryExpr(inner) | ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Receive(inner) | ExprNode::FieldAccess(inner, _) => {
                self.emit_yields_for_expr(inner, var_types)?;
            }
            ExprNode::Call(_, args) | ExprNode::MethodCall(_, _, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
                for arg in args {
                    self.emit_yields_for_expr(arg, var_types)?;
                }
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    self.emit_yields_for_expr(k, var_types)?;
                    self.emit_yields_for_expr(v, var_types)?;
                }
            }
            ExprNode::StructCreate(_, fields) => {
                for (_, f_expr) in fields {
                    self.emit_yields_for_expr(f_expr, var_types)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn emit_yields_for_statement(&mut self, stmt: &Stmt, var_types: &HashMap<String, Type>) -> Result<(), String> {
        match &stmt.node {
            StmtNode::Set(_, expr, _) | StmtNode::ExprStmt(expr) | StmtNode::Display(expr) | StmtNode::Return(expr) | StmtNode::MatchGuard(expr) => {
                self.emit_yields_for_expr(expr, var_types)?;
            }
            StmtNode::If(cond, then_branch, else_branch) => {
                self.emit_yields_for_expr(cond, var_types)?;
                for s in then_branch {
                    self.emit_yields_for_statement(s, var_types)?;
                }
                if let Some(else_stmts) = else_branch {
                    for s in else_stmts {
                        self.emit_yields_for_statement(s, var_types)?;
                    }
                }
            }
            StmtNode::RepeatWhile(cond, body) => {
                self.emit_yields_for_expr(cond, var_types)?;
                for s in body {
                    self.emit_yields_for_statement(s, var_types)?;
                }
            }
            StmtNode::ForEach(_, list_expr, body) => {
                self.emit_yields_for_expr(list_expr, var_types)?;
                for s in body {
                    self.emit_yields_for_statement(s, var_types)?;
                }
            }
            StmtNode::Match(expr, arms) => {
                self.emit_yields_for_expr(expr, var_types)?;
                for (_, _, body) in arms {
                    for s in body {
                        self.emit_yields_for_statement(s, var_types)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn type_annotation_to_type(&self, ann: &TypeAnnotation) -> Type {
        match ann {
            TypeAnnotation::Int => Type::Int,
            TypeAnnotation::Float => Type::Float,
            TypeAnnotation::Bool => Type::Bool,
            TypeAnnotation::Str => Type::Str,
            TypeAnnotation::DynStr => Type::DynStr,
            TypeAnnotation::List => Type::List,
            TypeAnnotation::UserDefined(name) => {
                if name == "Any" {
                    Type::Int
                } else if name == "Map" {
                    Type::Map
                } else if self.trait_defs.contains_key(name) {
                    Type::TraitObj(name.clone())
                } else if self.enum_defs.contains_key(name) {
                    Type::Enum(name.clone())
                } else if self.struct_defs.contains_key(name) {
                    Type::Struct(name.clone())
                } else {
                    Type::Int
                }
            }
            TypeAnnotation::TraitObj(name) => Type::TraitObj(name.clone()),
            TypeAnnotation::Generic(name, _) => {
                if name == "List" {
                    Type::List
                } else if name == "Map" {
                    Type::Map
                } else if self.enum_defs.contains_key(name) {
                    Type::Enum(name.clone())
                } else if self.struct_defs.contains_key(name) {
                    Type::Struct(name.clone())
                } else {
                    Type::Int
                }
            }
        }
    }

    fn analyze_return_types(&mut self, program: &Program) {
        self.func_return_types.clear();
        
        self.func_return_types.insert("read_file_content".to_string(), Type::DynStr);
        self.func_return_types.insert("create_list".to_string(), Type::List);
        self.func_return_types.insert("ep_md5".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_sha256".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_hmac_sha256".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_net_connect".to_string(), Type::Int);
        self.func_return_types.insert("ep_net_listen".to_string(), Type::Int);
        self.func_return_types.insert("ep_net_accept".to_string(), Type::Int);
        self.func_return_types.insert("ep_net_send".to_string(), Type::Int);
        self.func_return_types.insert("ep_net_send_raw".to_string(), Type::Int);
        self.func_return_types.insert("ep_net_recv".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_net_close".to_string(), Type::Int);
        self.func_return_types.insert("append_list".to_string(), Type::Int);
        self.func_return_types.insert("get_list".to_string(), Type::Int);
        self.func_return_types.insert("set_list".to_string(), Type::Int);
        self.func_return_types.insert("remove_list".to_string(), Type::Int);
        self.func_return_types.insert("length_list".to_string(), Type::Int);
        self.func_return_types.insert("string_length".to_string(), Type::Int);
        self.func_return_types.insert("get_character".to_string(), Type::Int);
        self.func_return_types.insert("display_string".to_string(), Type::Int);
        self.func_return_types.insert("screen_write".to_string(), Type::Int);
        self.func_return_types.insert("get_argument_count".to_string(), Type::Int);
        self.func_return_types.insert("get_argument".to_string(), Type::Str);
        self.func_return_types.insert("write_file_content".to_string(), Type::Int);
        self.func_return_types.insert("run_command".to_string(), Type::Int);
        self.func_return_types.insert("substring".to_string(), Type::DynStr);
        self.func_return_types.insert("string_from_list".to_string(), Type::DynStr);
        self.func_return_types.insert("pop_list".to_string(), Type::Int);
        self.func_return_types.insert("get_list_data_ptr".to_string(), Type::Int);
        self.func_return_types.insert("sqlite_get_callback_ptr".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_open".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_close".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_exec".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_prepare_v2".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_bind_text".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_bind_int".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_step".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_column_count".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_column_text".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_sqlite3_column_int".to_string(), Type::Int);
        self.func_return_types.insert("ep_sqlite3_finalize".to_string(), Type::Int);
        self.func_return_types.insert("free_list".to_string(), Type::Int);
        self.func_return_types.insert("create_map".to_string(), Type::Map);
        self.func_return_types.insert("map_insert".to_string(), Type::Int);
        self.func_return_types.insert("map_get_val".to_string(), Type::Int);
        self.func_return_types.insert("map_contains".to_string(), Type::Int);
        self.func_return_types.insert("map_delete".to_string(), Type::Int);
        self.func_return_types.insert("map_keys".to_string(), Type::List);
        self.func_return_types.insert("map_size".to_string(), Type::Int);
        self.func_return_types.insert("map_values".to_string(), Type::List);
        self.func_return_types.insert("free_map".to_string(), Type::Int);
        self.func_return_types.insert("map_set_str".to_string(), Type::Int);
        self.func_return_types.insert("map_get_str".to_string(), Type::DynStr);
        self.func_return_types.insert("create_deque".to_string(), Type::Int);
        self.func_return_types.insert("deque_push_back".to_string(), Type::Int);
        self.func_return_types.insert("deque_push_front".to_string(), Type::Int);
        self.func_return_types.insert("deque_pop_back".to_string(), Type::Int);
        self.func_return_types.insert("deque_pop_front".to_string(), Type::Int);
        self.func_return_types.insert("deque_length".to_string(), Type::Int);
        self.func_return_types.insert("free_deque".to_string(), Type::Int);
        self.func_return_types.insert("fs_scan_dir".to_string(), Type::List);
        self.func_return_types.insert("fs_copy_file".to_string(), Type::Int);
        self.func_return_types.insert("fs_delete_file".to_string(), Type::Int);
        self.func_return_types.insert("fs_move_file".to_string(), Type::Int);
        self.func_return_types.insert("fs_exists".to_string(), Type::Int);
        self.func_return_types.insert("fs_is_dir".to_string(), Type::Int);
        self.func_return_types.insert("fs_is_file".to_string(), Type::Int);
        self.func_return_types.insert("fs_get_size".to_string(), Type::Int);
        self.func_return_types.insert("ep_http_request".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_http_try_acquire_worker".to_string(), Type::Int);
        self.func_return_types.insert("ep_http_release_worker".to_string(), Type::Int);
        self.func_return_types.insert("ep_http_reserve_bytes".to_string(), Type::Int);
        self.func_return_types.insert("ep_http_release_bytes".to_string(), Type::Int);
        self.func_return_types.insert("ep_http_try_enqueue".to_string(), Type::Int);
        self.func_return_types.insert("ep_monotonic_ms".to_string(), Type::Int);
        self.func_return_types.insert("ep_net_recv_deadline".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_osascript_notify".to_string(), Type::Int);
        self.func_return_types.insert("ep_sb_free".to_string(), Type::Int);
        self.func_return_types.insert("ep_static_open_root".to_string(), Type::Int);
        self.func_return_types.insert("ep_static_close_root".to_string(), Type::Int);
        self.func_return_types.insert("ep_static_is_dir".to_string(), Type::Int);
        self.func_return_types.insert("ep_static_read_file".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_log_escape".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_realpath".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_len".to_string(), Type::Int);
        self.func_return_types.insert("ep_list_last".to_string(), Type::Int);
        self.func_return_types.insert("ep_join_text".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_sleep_ms".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlopen".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlsym".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlclose".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall0".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall1".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall2".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall3".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall4".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall5".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall6".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall7".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall8".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall9".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall10".to_string(), Type::Int);
        // Float FFI return types
        self.func_return_types.insert("ep_dlcall_f0".to_string(), Type::Float);
        self.func_return_types.insert("ep_dlcall_f1".to_string(), Type::Float);
        self.func_return_types.insert("ep_dlcall_f2".to_string(), Type::Float);
        self.func_return_types.insert("ep_dlcall_f3".to_string(), Type::Float);
        self.func_return_types.insert("ep_dlcall_f4".to_string(), Type::Float);
        self.func_return_types.insert("ep_dlcall_f5".to_string(), Type::Float);
        self.func_return_types.insert("ep_dlcall_f6".to_string(), Type::Float);
        self.func_return_types.insert("ep_dlcall_fd1".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall_fd2".to_string(), Type::Int);
        self.func_return_types.insert("ep_dlcall_fd3".to_string(), Type::Int);
        self.func_return_types.insert("ep_double_to_bits".to_string(), Type::Int);
        self.func_return_types.insert("ep_bits_to_double".to_string(), Type::Float);
        self.func_return_types.insert("ep_system".to_string(), Type::Int);
        self.func_return_types.insert("ep_play_sound".to_string(), Type::Int);
        self.func_return_types.insert("concat".to_string(), Type::DynStr);
        self.func_return_types.insert("int_to_string".to_string(), Type::DynStr);
        self.func_return_types.insert("read_line".to_string(), Type::DynStr);
        self.func_return_types.insert("read_int".to_string(), Type::Int);
        self.func_return_types.insert("read_float".to_string(), Type::Float);
        self.func_return_types.insert("read_key".to_string(), Type::Int);
        self.func_return_types.insert("terminal_columns".to_string(), Type::Int);
        self.func_return_types.insert("terminal_rows".to_string(), Type::Int);
        self.func_return_types.insert("int_to_float".to_string(), Type::Float);
        self.func_return_types.insert("float_to_int".to_string(), Type::Int);
        self.func_return_types.insert("file_read".to_string(), Type::DynStr);
        self.func_return_types.insert("file_write".to_string(), Type::Int);
        self.func_return_types.insert("file_append".to_string(), Type::Int);
        self.func_return_types.insert("file_exists".to_string(), Type::Int);
        self.func_return_types.insert("string_contains".to_string(), Type::Int);
        self.func_return_types.insert("string_index_of".to_string(), Type::Int);
        self.func_return_types.insert("string_replace".to_string(), Type::DynStr);
        self.func_return_types.insert("json_get_string".to_string(), Type::DynStr);
        self.func_return_types.insert("json_get_int".to_string(), Type::Int);
        self.func_return_types.insert("json_get_bool".to_string(), Type::Int);
        self.func_return_types.insert("ep_sha1".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_net_recv_bytes".to_string(), Type::DynStr);
        self.func_return_types.insert("channel_try_recv".to_string(), Type::Int);
        self.func_return_types.insert("channel_has_data".to_string(), Type::Int);
        self.func_return_types.insert("channel_select".to_string(), Type::Int);
        self.func_return_types.insert("ep_auto_to_string".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_float_to_string".to_string(), Type::DynStr);
        self.func_return_types.insert("string_upper".to_string(), Type::DynStr);
        self.func_return_types.insert("string_lower".to_string(), Type::DynStr);
        self.func_return_types.insert("string_trim".to_string(), Type::DynStr);
        self.func_return_types.insert("string_split".to_string(), Type::List);
        self.func_return_types.insert("string_to_list".to_string(), Type::List);
        self.func_return_types.insert("char_at".to_string(), Type::Int);
        self.func_return_types.insert("char_from_code".to_string(), Type::DynStr);
        self.func_return_types.insert("utf8_length".to_string(), Type::Int);
        self.func_return_types.insert("byte_length".to_string(), Type::Int);
        self.func_return_types.insert("utf8_substring".to_string(), Type::DynStr);
        self.func_return_types.insert("utf8_char_at".to_string(), Type::DynStr);
        self.func_return_types.insert("utf8_codepoint_at".to_string(), Type::Int);
        self.func_return_types.insert("utf8_from_codepoint".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_abs".to_string(), Type::Int);
        self.func_return_types.insert("string_to_int".to_string(), Type::Int);
        self.func_return_types.insert("ep_random_int".to_string(), Type::Int);
        self.func_return_types.insert("ep_time_ms".to_string(), Type::Int);
        self.func_return_types.insert("ep_uuid_v4".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_base64_encode".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_os_name".to_string(), Type::Str);
        self.func_return_types.insert("create_channel".to_string(), Type::Int);

        // Structured Concurrency builtins
        self.func_return_types.insert("create_task_group".to_string(), Type::Int);
        self.func_return_types.insert("add_task_group".to_string(), Type::Int);
        self.func_return_types.insert("wait_task_group".to_string(), Type::List);
        self.func_return_types.insert("async_timeout".to_string(), Type::Int);
        self.func_return_types.insert("cancel_task".to_string(), Type::Int);
        self.func_return_types.insert("sleep_ms".to_string(), Type::Int);
        self.func_return_types.insert("async_wait_readable".to_string(), Type::Int);

        // FFI pointer/byte builtins
        self.func_return_types.insert("str_to_ptr".to_string(), Type::Int);
        self.func_return_types.insert("ptr_to_str".to_string(), Type::DynStr);
        self.func_return_types.insert("ep_int_to_str".to_string(), Type::DynStr);
        self.func_return_types.insert("peek_byte".to_string(), Type::Int);
        self.func_return_types.insert("poke_byte".to_string(), Type::Int);
        self.func_return_types.insert("alloc_bytes".to_string(), Type::Int);
        self.func_return_types.insert("free_bytes".to_string(), Type::Int);
        self.func_return_types.insert("list_to_bytes".to_string(), Type::Int);
        self.func_return_types.insert("bytes_to_list".to_string(), Type::List);
        self.func_return_types.insert("ep_gc_get_minor_count".to_string(), Type::Int);
        self.func_return_types.insert("ep_gc_get_major_count".to_string(), Type::Int);
        self.func_return_types.insert("ep_gc_get_nursery_count".to_string(), Type::Int);
        self.func_return_types.insert("ep_nogc_live_count".to_string(), Type::Int);

        // Save the set of builtin C runtime names before externals/user funcs are added
        self.builtin_c_funcs = self.func_return_types.keys().cloned().collect();

        for ext in &program.externals {
            if let Some(ref rt) = ext.return_type {
                self.func_return_types.insert(ext.name.clone(), self.type_annotation_to_type(rt));
            } else if !self.func_return_types.contains_key(&ext.name) {
                self.func_return_types.insert(ext.name.clone(), Type::Int);
            }
        }

        // Per-parameter "declared primitive" flags for every user function, used
        // by the GC-root analysis: passing an Int var to an Int-declared
        // parameter is primitive usage and needs no root.
        for func in &program.functions {
            let flags: Vec<bool> = func.params.iter().map(|p| {
                matches!(p.2, Some(TypeAnnotation::Int) | Some(TypeAnnotation::Float) | Some(TypeAnnotation::Bool))
            }).collect();
            self.prim_param_flags.insert(func.name.clone(), flags);
        }

        // Fixed-point iteration for resolution of dependencies/mutual calls
        let mut changed = true;
        let mut pass = 0;
        while changed && pass < 20 {
            changed = false;
            pass += 1;

            // 1. Top-level functions
            for func in &program.functions {
                // If the function has an explicit return type annotation, use it
                if let Some(ref rt) = func.return_type {
                    let ty = self.type_annotation_to_type(rt);
                    if self.func_return_types.get(&func.name) != Some(&ty) {
                        self.func_return_types.insert(func.name.clone(), ty);
                        changed = true;
                    }
                    continue;
                }

                let mut var_types = HashMap::new();
                for param in &func.params {
                    let param_type = if let Some(ref ann) = param.2 {
                        self.type_annotation_to_type(ann)
                    } else if param.1 {
                        Type::RefList
                    } else {
                        // Try to infer struct type from field access patterns in the body
                        self.infer_param_struct_type(&param.0, &func.body).unwrap_or(Type::Int)
                    };
                    var_types.insert(param.0.clone(), param_type);
                }
                self.collect_var_types(&func.body, &mut var_types);
                
                let ret = self.determine_ret_type(&func.body, &var_types).unwrap_or(Type::Int);
                if self.func_return_types.get(&func.name) != Some(&ret) {
                    self.func_return_types.insert(func.name.clone(), ret);
                    changed = true;
                }
            }

            // 2. Methods
            for md in &program.method_defs {
                let key = format!("{}_{}", md.struct_name, md.name);
                if let Some(ref rt) = md.return_type {
                    let ty = self.type_annotation_to_type(rt);
                    if self.func_return_types.get(&key) != Some(&ty) {
                        self.func_return_types.insert(key, ty);
                        changed = true;
                    }
                    continue;
                }

                let mut var_types = HashMap::new();
                if self.enum_defs.contains_key(&md.struct_name) {
                    var_types.insert("self".to_string(), Type::Enum(md.struct_name.clone()));
                } else {
                    var_types.insert("self".to_string(), Type::Struct(md.struct_name.clone()));
                }

                for param in &md.params {
                    let param_type = if let Some(ref ann) = param.2 {
                        self.type_annotation_to_type(ann)
                    } else if param.1 {
                        Type::RefList
                    } else {
                        self.infer_param_struct_type(&param.0, &md.body).unwrap_or(Type::Int)
                    };
                    var_types.insert(param.0.clone(), param_type);
                }
                self.collect_var_types(&md.body, &mut var_types);

                let ret = self.determine_ret_type(&md.body, &var_types).unwrap_or(Type::Int);
                if self.func_return_types.get(&key) != Some(&ret) {
                    self.func_return_types.insert(key, ret);
                    changed = true;
                }
            }

            // 3. Trait impl methods
            for ti in &program.trait_impls {
                for m in &ti.methods {
                    let key = format!("{}_{}", ti.for_type, m.name);
                    if let Some(ref rt) = m.return_type {
                        let ty = self.type_annotation_to_type(rt);
                        if self.func_return_types.get(&key) != Some(&ty) {
                            self.func_return_types.insert(key, ty);
                            changed = true;
                        }
                        continue;
                    }

                    let mut var_types = HashMap::new();
                    if self.enum_defs.contains_key(&ti.for_type) {
                        var_types.insert("self".to_string(), Type::Enum(ti.for_type.clone()));
                    } else {
                        var_types.insert("self".to_string(), Type::Struct(ti.for_type.clone()));
                    }

                    for param in &m.params {
                        let param_type = if let Some(ref ann) = param.2 {
                            self.type_annotation_to_type(ann)
                        } else if param.1 {
                            Type::RefList
                        } else {
                            self.infer_param_struct_type(&param.0, &m.body).unwrap_or(Type::Int)
                        };
                        var_types.insert(param.0.clone(), param_type);
                    }
                    self.collect_var_types(&m.body, &mut var_types);

                    let ret = self.determine_ret_type(&m.body, &var_types).unwrap_or(Type::Int);
                    if self.func_return_types.get(&key) != Some(&ret) {
                        self.func_return_types.insert(key, ret);
                        changed = true;
                    }
                }
            }
        }
    }

    /// Collect all field names accessed on a variable via FieldAccess in the AST
    fn collect_field_accesses_expr(&self, param_name: &str, expr: &Expr, fields: &mut Vec<String>) {
        match &expr.node {
            ExprNode::FieldAccess(obj, field_name) => {
                if let ExprNode::Identifier(name) = &obj.node {
                    if name == param_name {
                        fields.push(field_name.clone());
                    }
                }
                self.collect_field_accesses_expr(param_name, obj, fields);
            }
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                self.collect_field_accesses_expr(param_name, l, fields);
                self.collect_field_accesses_expr(param_name, r, fields);
            }
            ExprNode::Call(_, args) => {
                for a in args { self.collect_field_accesses_expr(param_name, a, fields); }
            }
            ExprNode::MethodCall(obj, _, args) => {
                self.collect_field_accesses_expr(param_name, obj, fields);
                for a in args { self.collect_field_accesses_expr(param_name, a, fields); }
            }
            ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) | ExprNode::TryExpr(inner) | ExprNode::Await(inner) | ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Receive(inner) => {
                self.collect_field_accesses_expr(param_name, inner, fields);
            }
            ExprNode::StructCreate(_, field_inits) => {
                for (_, fexpr) in field_inits { self.collect_field_accesses_expr(param_name, fexpr, fields); }
            }
            ExprNode::EnumCreate(_, _, args) => {
                for a in args { self.collect_field_accesses_expr(param_name, a, fields); }
            }
            ExprNode::Closure(_, body) => {
                self.collect_field_accesses_stmts(param_name, body, fields);
            }
            _ => {}
        }
    }

    fn collect_field_accesses_stmts(&self, param_name: &str, stmts: &[Stmt], fields: &mut Vec<String>) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Display(e)
                | StmtNode::ExprStmt(e)
                | StmtNode::Return(e)
                | StmtNode::MatchGuard(e)
                | StmtNode::Requires(e)
                | StmtNode::Ensures(e)
                | StmtNode::Invariant(e)
                | StmtNode::Decreases(e)
                | StmtNode::Assert(e)
                | StmtNode::GhostSet(_, e, _) => {
                    self.collect_field_accesses_expr(param_name, e, fields);
                }
                StmtNode::UseLemma(_, args) => {
                    for a in args { self.collect_field_accesses_expr(param_name, a, fields); }
                }
                StmtNode::Set(_, expr, _) => {
                    self.collect_field_accesses_expr(param_name, expr, fields);
                }
                StmtNode::FieldSet(obj, field_name, expr) => {
                    // Also collect the field name from FieldSet (set p.field to ...)
                    if let ExprNode::Identifier(name) = &obj.node {
                        if name == param_name {
                            fields.push(field_name.clone());
                        }
                    }
                    self.collect_field_accesses_expr(param_name, obj, fields);
                    self.collect_field_accesses_expr(param_name, expr, fields);
                }
                StmtNode::If(cond, then_b, else_b) => {
                    self.collect_field_accesses_expr(param_name, cond, fields);
                    self.collect_field_accesses_stmts(param_name, then_b, fields);
                    if let Some(eb) = else_b { self.collect_field_accesses_stmts(param_name, eb, fields); }
                }
                StmtNode::RepeatWhile(cond, body) => {
                    self.collect_field_accesses_expr(param_name, cond, fields);
                    self.collect_field_accesses_stmts(param_name, body, fields);
                }
                StmtNode::ForEach(_, iter_expr, body) => {
                    self.collect_field_accesses_expr(param_name, iter_expr, fields);
                    self.collect_field_accesses_stmts(param_name, body, fields);
                }
                StmtNode::Send(val, chan) => {
                    self.collect_field_accesses_expr(param_name, val, fields);
                    self.collect_field_accesses_expr(param_name, chan, fields);
                }
                StmtNode::Spawn(_, args) => {
                    for a in args { self.collect_field_accesses_expr(param_name, a, fields); }
                }
                StmtNode::Match(expr, arms) => {
                    self.collect_field_accesses_expr(param_name, expr, fields);
                    for (_, _, body) in arms { self.collect_field_accesses_stmts(param_name, body, fields); }
                }
                _ => {}
            }
        }
    }

    /// Try to infer a struct type for a parameter by matching field access patterns
    fn infer_param_struct_type(&self, param_name: &str, body: &[Stmt]) -> Option<Type> {
        let mut accessed_fields = Vec::new();
        self.collect_field_accesses_stmts(param_name, body, &mut accessed_fields);
        if accessed_fields.is_empty() {
            return None;
        }
        // Deduplicate
        accessed_fields.sort();
        accessed_fields.dedup();
        
        // Find structs where ALL accessed fields exist
        let mut candidates = Vec::new();
        for (struct_name, sd) in &self.struct_defs {
            let struct_field_names: Vec<&str> = sd.fields.iter().map(|(n, _, _)| n.as_str()).collect();
            let all_match = accessed_fields.iter().all(|f| struct_field_names.contains(&f.as_str()));
            if all_match {
                candidates.push(struct_name.clone());
            }
        }
        
        if candidates.len() == 1 {
            Some(Type::Struct(candidates[0].clone()))
        } else {
            None // Ambiguous or no match — require explicit annotation
        }
    }

    fn infer_param_types_from_usage(&self, body: &[Stmt], var_types: &mut HashMap<String, Type>) {
        fn scan_expr(expr: &Expr, var_types: &mut HashMap<String, Type>) {
            match &expr.node {
                ExprNode::Call(name, args) => {
                    if name == "length_list" || name == "append_list" || name == "get_list" || 
                       name == "set_list" || name == "remove_list" || name == "pop_list" {
                        if let Some(ExprNode::Identifier(pname)) = args.first().map(|e| &e.node) {
                            if let Some(ty) = var_types.get_mut(pname) {
                                if *ty == Type::Int {
                                    *ty = Type::List;
                                }
                            }
                        }
                    }
                    if name == "map_insert" || name == "map_get_val" || name == "map_contains" || 
                       name == "map_delete" || name == "map_keys" || name == "map_size" || 
                       name == "map_values" || name == "map_set_str" || name == "map_get_str" {
                        if let Some(ExprNode::Identifier(pname)) = args.first().map(|e| &e.node) {
                            if let Some(ty) = var_types.get_mut(pname) {
                                if *ty == Type::Int {
                                    *ty = Type::Map;
                                }
                            }
                        }
                    }
                    if name == "string_length" || name == "get_character" || name == "char_at" ||
                       name == "utf8_length" || name == "byte_length" || name == "utf8_substring" ||
                       name == "utf8_char_at" || name == "utf8_codepoint_at" ||
                       name == "string_contains" || name == "string_index_of" || name == "string_replace" ||
                       name == "string_upper" || name == "string_lower" || name == "string_trim" ||
                       name == "string_split" || name == "string_to_list" || name == "json_get_string" || name == "json_get_int" ||
                       name == "json_get_bool" {
                        if let Some(ExprNode::Identifier(pname)) = args.first().map(|e| &e.node) {
                            if let Some(ty) = var_types.get_mut(pname) {
                                if *ty == Type::Int {
                                    *ty = Type::Str;
                                }
                            }
                        }
                    }
                    for arg in args {
                        scan_expr(arg, var_types);
                    }
                }
                ExprNode::MethodCall(obj, _, args) => {
                    scan_expr(obj, var_types);
                    for arg in args {
                        scan_expr(arg, var_types);
                    }
                }
                ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                    scan_expr(l, var_types);
                    scan_expr(r, var_types);
                }
                ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) | ExprNode::TryExpr(inner) | ExprNode::Await(inner) | ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Receive(inner) => {
                    scan_expr(inner, var_types);
                }
                ExprNode::StructCreate(_, field_inits) => {
                    for (_, fexpr) in field_inits {
                        scan_expr(fexpr, var_types);
                    }
                }
                ExprNode::EnumCreate(_, _, args) => {
                    for arg in args {
                        scan_expr(arg, var_types);
                    }
                }
                ExprNode::ListLiteral(elements) => {
                    for el in elements {
                        scan_expr(el, var_types);
                    }
                }
                ExprNode::MapLiteral(entries) => {
                    for (k, v) in entries {
                        scan_expr(k, var_types);
                        scan_expr(v, var_types);
                    }
                }
                _ => {}
            }
        }

        fn scan_stmts(stmts: &[Stmt], var_types: &mut HashMap<String, Type>) {
            for stmt in stmts {
                match &stmt.node {
                    StmtNode::Set(_, expr, _) => scan_expr(expr, var_types),
                    StmtNode::If(cond, then_b, else_b) => {
                        scan_expr(cond, var_types);
                        scan_stmts(then_b, var_types);
                        if let Some(eb) = else_b {
                            scan_stmts(eb, var_types);
                        }
                    }
                    StmtNode::RepeatWhile(cond, body) => {
                        scan_expr(cond, var_types);
                        scan_stmts(body, var_types);
                    }
                    StmtNode::ForEach(_, iterable, body) => {
                        scan_expr(iterable, var_types);
                        scan_stmts(body, var_types);
                    }
                    StmtNode::Return(expr) | StmtNode::Display(expr) | StmtNode::ExprStmt(expr) | StmtNode::MatchGuard(expr) => {
                        scan_expr(expr, var_types);
                    }
                    StmtNode::Send(expr, body) => {
                        scan_expr(expr, var_types);
                        scan_expr(body, var_types);
                    }
                    StmtNode::FieldSet(obj, _, val) => {
                        scan_expr(obj, var_types);
                        scan_expr(val, var_types);
                    }
                    StmtNode::Match(expr, arms) => {
                        scan_expr(expr, var_types);
                        for (_, _, body) in arms {
                            scan_stmts(body, var_types);
                        }
                    }
                    _ => {}
                }
            }
        }

        scan_stmts(body, var_types);
    }

    fn collect_var_types(&mut self, stmts: &[Stmt], var_types: &mut HashMap<String, Type>) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Set(name, expr, type_ann) => {
                    let t = if let Some(ann) = type_ann {
                        self.type_annotation_to_type(ann)
                    } else if matches!(var_types.get(name), Some(Type::TraitObj(_))) {
                        var_types.get(name).unwrap().clone()
                    } else {
                        self.infer_type(expr, var_types)
                    };
                    var_types.insert(name.clone(), t);
                    // Track element type for list literals with string elements
                    if let ExprNode::ListLiteral(elements) = &expr.node {
                        if elements.iter().any(|e| matches!(e.node, ExprNode::StringLiteral(_))) {
                            self.list_element_types.insert(name.clone(), Type::Str);
                        }
                    }
                    // Track element type when append_list(list_var, value) is called
                    // This allows for-each loops to give the loop variable the correct type
                    if let ExprNode::Call(func_name, args) = &expr.node {
                        if func_name == "append_list" && args.len() == 2 {
                            if let ExprNode::Identifier(list_name) = &args[0].node {
                                let elem_type = self.infer_type(&args[1], var_types);
                                match &elem_type {
                                    Type::Struct(_) | Type::Enum(_) | Type::Str | Type::TraitObj(_) => {
                                        self.list_element_types.insert(list_name.clone(), elem_type);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    // Pre-register closure variable → C function name mapping
                    if matches!(expr.node, ExprNode::Closure(_, _)) {
                        let c_name = format!("_ep_closure_{}", Self::sanitize_c_name(name));
                        self.closure_c_names.insert(name.clone(), c_name);
                    }
                }
                StmtNode::FieldSet(_, _, _) => {}
                StmtNode::If(_, then_branch, else_branch) => {
                    self.collect_var_types(then_branch, var_types);
                    if let Some(eb) = else_branch {
                        self.collect_var_types(eb, var_types);
                    }
                }
                StmtNode::RepeatWhile(_, body) => {
                    self.collect_var_types(body, var_types);
                }
                StmtNode::ForEach(loop_var, iterable, body) => {
                    let mut elem_type = Type::Int;
                    let iterable_type = self.infer_type(iterable, var_types);
                    let mut is_iterator = false;
                    let mut iter_type_name = String::new();
                    
                    match &iterable_type {
                        Type::Struct(name) | Type::Enum(name) => {
                            if self.trait_impls.contains(&("Iterator".to_string(), name.clone())) {
                                is_iterator = true;
                                iter_type_name = name.clone();
                            }
                        }
                        _ => {}
                    }
                    
                    if is_iterator {
                        let next_key = format!("{}_next", iter_type_name);
                        if let Some(Type::Enum(ename)) = self.func_return_types.get(&next_key) {
                            if let Some(ed) = self.enum_defs.get(ename) {
                                if let Some((_, fields)) = ed.variants.iter().find(|(vn, _)| vn == "Next") {
                                    if let Some((_, ann)) = fields.first() {
                                        elem_type = self.type_annotation_to_type(ann);
                                    }
                                }
                            }
                        }
                    } else {
                        // Determine loop variable type from the list's element type
                        elem_type = if let ExprNode::Identifier(list_name) = &iterable.node {
                            self.list_element_types.get(list_name).cloned().unwrap_or(Type::Int)
                        } else if let ExprNode::ListLiteral(elements) = &iterable.node {
                            if elements.iter().any(|e| matches!(e.node, ExprNode::StringLiteral(_))) {
                                Type::Str
                            } else {
                                Type::Int
                            }
                        } else {
                            Type::Int
                        };
                    }
                    var_types.insert(loop_var.clone(), elem_type);
                    self.collect_var_types(body, var_types);
                }
                StmtNode::Match(expr, arms) => {
                    let enum_type = self.infer_type(expr, var_types);
                    if let Type::Enum(enum_name) = &enum_type {
                         if let Some(ed) = self.enum_defs.get(enum_name).cloned() {
                            for (variant_name, bindings, body) in arms {
                                let first_v = variant_name.split('\x1f').next().unwrap_or(variant_name.as_str());
                                if let Some((_, fields)) = ed.variants.iter().find(|(vn, _)| vn == first_v) {
                                    for (i, binding) in bindings.iter().enumerate() {
                                        if i < fields.len() {
                                            let t = self.type_annotation_to_type(&fields[i].1);
                                            var_types.insert(binding.clone(), t);
                                        }
                                    }
                                }
                                self.collect_var_types(body, var_types);
                            }
                        }
                    } else {
                        for (_, _, body) in arms {
                            self.collect_var_types(body, var_types);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn determine_ret_type(&self, stmts: &[Stmt], var_types: &HashMap<String, Type>) -> Option<Type> {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Return(expr) => {
                    return Some(self.infer_type(expr, var_types));
                }
                StmtNode::If(_, then_branch, else_branch) => {
                    if let Some(t) = self.determine_ret_type(then_branch, var_types) {
                        return Some(t);
                    }
                    if let Some(eb) = else_branch {
                        if let Some(t) = self.determine_ret_type(eb, var_types) {
                            return Some(t);
                        }
                    }
                }
                StmtNode::RepeatWhile(_, body) => {
                    if let Some(t) = self.determine_ret_type(body, var_types) {
                        return Some(t);
                    }
                }
                StmtNode::ForEach(_, _, body) => {
                    if let Some(t) = self.determine_ret_type(body, var_types) {
                        return Some(t);
                    }
                }
                StmtNode::Match(_, arms) => {
                    for (_, _, body) in arms {
                        if let Some(t) = self.determine_ret_type(body, var_types) {
                            return Some(t);
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn infer_type(&self, expr: &Expr, var_types: &HashMap<String, Type>) -> Type {
        match &expr.node {
            ExprNode::Integer(_) => Type::Int,
            ExprNode::FloatLiteral(_) => Type::Float,
            ExprNode::BoolLiteral(_) => Type::Bool,
            ExprNode::StringLiteral(_) => Type::Str,
            ExprNode::Identifier(name) => {
                // Check if it's a known enum variant (bare variant without data)
                if let Some(enum_name) = self.variant_to_enum.get(name) {
                    Type::Enum(enum_name.clone())
                } else {
                    var_types.get(name).cloned().unwrap_or(Type::Int)
                }
            }
            ExprNode::Binary(left, _, right) => {
                let lt = self.infer_type(left, var_types);
                let rt = self.infer_type(right, var_types);
                if lt == Type::Float || rt == Type::Float { Type::Float } else { Type::Int }
            }
            ExprNode::Comparison(_, _, _) => Type::Int,
            ExprNode::Logical(_, _, _) => Type::Int,
            ExprNode::Call(name, _) => {
                self.func_return_types.get(name).cloned().unwrap_or(Type::Int)
            }
            ExprNode::Channel => Type::Int,
            ExprNode::Receive(_) => Type::Int,
            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                let t = self.infer_type(inner, var_types);
                match t {
                    Type::List | Type::RefList => Type::RefList,
                    Type::Str | Type::DynStr | Type::RefStr => Type::RefStr,
                    Type::Struct(_) | Type::Enum(_) | Type::Map | Type::TraitObj(_) => t,
                    _ => Type::RefList,
                }
            }
            ExprNode::FieldAccess(obj, field_name) => {
                let obj_type = self.infer_type(obj, var_types);
                if let Type::Struct(struct_name) = obj_type {
                    if let Some(sd) = self.struct_defs.get(&struct_name) {
                        for (fname, ftype, _) in &sd.fields {
                            if fname == field_name {
                                return self.type_annotation_to_type(ftype);
                            }
                        }
                    }
                }
                Type::Int
            }
            ExprNode::StructCreate(struct_name, _) => Type::Struct(struct_name.clone()),
            ExprNode::EnumCreate(enum_name, variant_name, _) => {
                // If enum_name is empty, look it up from variant_to_enum
                if enum_name.is_empty() {
                    if let Some(en) = self.variant_to_enum.get(variant_name) {
                        Type::Enum(en.clone())
                    } else {
                        Type::Int
                    }
                } else {
                    Type::Enum(enum_name.clone())
                }
            }
            ExprNode::MethodCall(obj, method_name, _) => {
                let obj_type = self.infer_type(obj, var_types);
                let type_name = match &obj_type {
                    Type::Struct(s) => Some(s.clone()),
                    Type::Enum(e) => Some(e.clone()),
                    Type::TraitObj(t) => Some(t.clone()),
                    _ => None,
                };
                if let Some(name) = type_name {
                    let key = format!("{}_{}", name, method_name);
                    self.func_return_types.get(&key).cloned().unwrap_or(Type::Int)
                } else {
                    Type::Int
                }
            }
            ExprNode::UnaryNot(_) => Type::Int,
            ExprNode::UnaryNeg(inner) => self.infer_type(inner, var_types),
            ExprNode::TryExpr(inner) => {
                // Preserve the inner expression's type
                self.infer_type(inner, var_types)
            }
            ExprNode::Closure(_, _) => Type::Int, // closure is a function pointer (long long)
            ExprNode::Await(inner) => self.infer_type(inner, var_types),
            ExprNode::ListLiteral(_) => Type::List,
            ExprNode::MapLiteral(_) => Type::Map,
            ExprNode::Old(inner) => self.infer_type(inner, var_types),
            ExprNode::Hole(_) => Type::Int,
            ExprNode::ForAll { .. } | ExprNode::Exists { .. } => Type::Bool,
        }
    }

    fn check_expr_reads(
        &self,
        expr: &Expr,
        var_types: &HashMap<String, Type>,
        owner_states: &HashMap<String, OwnerState>,
    ) -> Result<(), String> {
        match &expr.node {
            ExprNode::Integer(_) | ExprNode::FloatLiteral(_) | ExprNode::BoolLiteral(_) | ExprNode::StringLiteral(_) | ExprNode::Channel => Ok(()),
            ExprNode::Identifier(name) => {
                let t = var_types.get(name).cloned().unwrap_or(Type::Int);
                if is_tracked(&t) {
                    if let Some(OwnerState::Moved) = owner_states.get(name) {
                        return Err(format!("Safety Error: Use of moved value: {}", name));
                    }
                }
                Ok(())
            }
            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                self.check_expr_reads(inner, var_types, owner_states)
            }
            ExprNode::Binary(left, _, right) | ExprNode::Comparison(left, _, right) | ExprNode::Logical(left, _, right) => {
                self.check_expr_reads(left, var_types, owner_states)?;
                self.check_expr_reads(right, var_types, owner_states)?;
                Ok(())
            }
            ExprNode::Call(_, args) => {
                for arg in args {
                    self.check_expr_reads(arg, var_types, owner_states)?;
                }
                Ok(())
            }
            ExprNode::Receive(inner) => {
                self.check_expr_reads(inner, var_types, owner_states)
            }
            ExprNode::FieldAccess(inner, _) => {
                self.check_expr_reads(inner, var_types, owner_states)
            }
            ExprNode::StructCreate(_, fields) => {
                for (_, expr) in fields {
                    self.check_expr_reads(expr, var_types, owner_states)?;
                }
                Ok(())
            }
            ExprNode::EnumCreate(_, _, args) => {
                for arg in args {
                    self.check_expr_reads(arg, var_types, owner_states)?;
                }
                Ok(())
            }
            ExprNode::MethodCall(obj, _, args) => {
                self.check_expr_reads(obj, var_types, owner_states)?;
                for arg in args {
                    self.check_expr_reads(arg, var_types, owner_states)?;
                }
                Ok(())
            }
            ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) => {
                self.check_expr_reads(inner, var_types, owner_states)?;
                Ok(())
            }
            ExprNode::TryExpr(inner) => {
                self.check_expr_reads(inner, var_types, owner_states)?;
                Ok(())
            }
            ExprNode::Closure(params, body) => {
                // Verify closures do not capture already-moved outer variables
                let param_set: std::collections::HashSet<&String> = params.iter().collect();
                let mut captured_err: Option<String> = None;
                Self::collect_identifiers_in_stmts(body, &mut |ident| {
                    if captured_err.is_none() && !param_set.contains(ident) {
                        if let Some(t) = var_types.get(ident) {
                            if is_tracked(t) && matches!(owner_states.get(ident), Some(OwnerState::Moved)) {
                                captured_err = Some(format!("Safety Error: Use of moved value in closure: {}", ident));
                            }
                        }
                    }
                });
                if let Some(err) = captured_err {
                    return Err(err);
                }
                Ok(())
            }
            ExprNode::ListLiteral(elements) => {
                for e in elements { self.check_expr_reads(e, var_types, owner_states)?; }
                Ok(())
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    self.check_expr_reads(k, var_types, owner_states)?;
                    self.check_expr_reads(v, var_types, owner_states)?;
                }
                Ok(())
            }
            ExprNode::Await(inner) | ExprNode::Old(inner) => {
                self.check_expr_reads(inner, var_types, owner_states)?;
                Ok(())
            }
            ExprNode::Hole(_) => Ok(()),
            ExprNode::ForAll { domain, body, .. } | ExprNode::Exists { domain, body, .. } => {
                match domain {
                    crate::ast::QuantDomain::Range(lo, hi) => {
                        self.check_expr_reads(lo, var_types, owner_states)?;
                        self.check_expr_reads(hi, var_types, owner_states)?;
                    }
                    crate::ast::QuantDomain::List(xs) => {
                        self.check_expr_reads(xs, var_types, owner_states)?;
                    }
                }
                self.check_expr_reads(body, var_types, owner_states)
            }
        }
    }

    fn nll_collect_reads_expr(expr: &Expr, pos: usize, last_read: &mut HashMap<String, usize>) {
        Self::collect_identifiers_in_expr(expr, &mut |name| {
            let entry = last_read.entry(name.to_string()).or_insert(0);
            if pos > *entry {
                *entry = pos;
            }
        });
    }

    fn nll_collect_reads_stmts(stmts: &[Stmt], pos: &mut usize, last_read: &mut HashMap<String, usize>) {
        for stmt in stmts {
            *pos += 1;
            let cur = *pos;
            match &stmt.node {
                StmtNode::Set(_, expr, _) => Self::nll_collect_reads_expr(expr, cur, last_read),
                StmtNode::Return(e)
                | StmtNode::Display(e)
                | StmtNode::ExprStmt(e)
                | StmtNode::MatchGuard(e)
                | StmtNode::Requires(e)
                | StmtNode::Ensures(e)
                | StmtNode::Invariant(e)
                | StmtNode::Decreases(e)
                | StmtNode::Assert(e)
                | StmtNode::GhostSet(_, e, _) => {
                    Self::nll_collect_reads_expr(e, cur, last_read);
                }
                StmtNode::UseLemma(_, args) => {
                    for a in args { Self::nll_collect_reads_expr(a, cur, last_read); }
                }
                StmtNode::Send(c, v) => {
                    Self::nll_collect_reads_expr(c, cur, last_read);
                    Self::nll_collect_reads_expr(v, cur, last_read);
                }
                StmtNode::Spawn(_, args) => {
                    for a in args {
                        Self::nll_collect_reads_expr(a, cur, last_read);
                    }
                }
                StmtNode::FieldSet(o, _, v) => {
                    Self::nll_collect_reads_expr(o, cur, last_read);
                    Self::nll_collect_reads_expr(v, cur, last_read);
                }
                StmtNode::If(c, tb, eb) => {
                    Self::nll_collect_reads_expr(c, cur, last_read);
                    Self::nll_collect_reads_stmts(tb, pos, last_read);
                    if let Some(e) = eb {
                        Self::nll_collect_reads_stmts(e, pos, last_read);
                    }
                }
                StmtNode::RepeatWhile(c, body) => {
                    Self::nll_collect_reads_expr(c, cur, last_read);
                    Self::nll_collect_reads_stmts(body, pos, last_read);
                    let loop_end = *pos;
                    for v in last_read.values_mut() {
                        if *v >= cur {
                            *v = loop_end;
                        }
                    }
                }
                StmtNode::ForEach(_, it, body) => {
                    Self::nll_collect_reads_expr(it, cur, last_read);
                    Self::nll_collect_reads_stmts(body, pos, last_read);
                    let loop_end = *pos;
                    for v in last_read.values_mut() {
                        if *v >= cur {
                            *v = loop_end;
                        }
                    }
                }
                StmtNode::Match(e, arms) => {
                    Self::nll_collect_reads_expr(e, cur, last_read);
                    for (_, _, body) in arms {
                        Self::nll_collect_reads_stmts(body, pos, last_read);
                    }
                }
                StmtNode::Break | StmtNode::Continue => {}
            }
        }
    }

    fn nll_expire_borrows(
        cur_pos: usize,
        borrows: &mut HashMap<String, String>,
        borrow_counts: &mut HashMap<String, usize>,
        borrow_births: &mut HashMap<String, usize>,
        last_read: &HashMap<String, usize>,
    ) {
        let expired: Vec<(String, String)> = borrows
            .iter()
            .filter_map(|(b, target)| {
                let born = *borrow_births.get(b).unwrap_or(&0);
                let lu = *last_read.get(b).unwrap_or(&0);
                if lu > born && cur_pos > lu {
                    Some((b.clone(), target.clone()))
                } else {
                    None
                }
            })
            .collect();
        for (b, target) in expired {
            borrows.remove(&b);
            borrow_births.remove(&b);
            if let Some(c) = borrow_counts.get_mut(&target) {
                if *c > 0 {
                    *c -= 1;
                }
            }
        }
    }

    fn check_safety_stmts(
        &self,
        func: &Function,
        stmts: &[Stmt],
        var_types: &HashMap<String, Type>,
        owner_states: &mut HashMap<String, OwnerState>,
        borrows: &mut HashMap<String, String>,
        borrow_counts: &mut HashMap<String, usize>,
        borrow_births: &mut HashMap<String, usize>,
        last_read: &HashMap<String, usize>,
        pos: &mut usize,
    ) -> Result<(), String> {
        for stmt in stmts {
            *pos += 1;
            let cur_pos = *pos;
            Self::nll_expire_borrows(cur_pos, borrows, borrow_counts, borrow_births, last_read);
            match &stmt.node {
                StmtNode::Set(name, expr, _type_ann) => {
                    self.check_expr_reads(expr, var_types, owner_states)?;

                    if let Some(old_target) = borrows.remove(name) {
                        borrow_births.remove(name);
                        if let Some(count) = borrow_counts.get_mut(&old_target) {
                            if *count > 0 {
                                *count -= 1;
                            }
                        }
                    }

                    match &expr.node {
                        ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                            if let ExprNode::Identifier(target) = &inner.node {
                                if let Some(OwnerState::Moved) = owner_states.get(target) {
                                    return Err(format!("Safety Error: Cannot borrow moved variable: {}", target));
                                }
                                borrows.insert(name.clone(), target.clone());
                                borrow_births.insert(name.clone(), cur_pos);
                                *borrow_counts.entry(target.clone()).or_insert(0) += 1;
                            } else {
                                return Err("Safety Error: Expected identifier in borrow expression".to_string());
                            }
                        }
                        _ => {
                            let bc = *borrow_counts.get(name).unwrap_or(&0);
                            if bc > 0 {
                                return Err(format!("Safety Error: Cannot modify variable because it is currently borrowed: {}", name));
                            }

                            let t = var_types.get(name).cloned().unwrap_or(Type::Int);
                            if is_tracked(&t) {
                                if let ExprNode::Identifier(src) = &expr.node {
                                    let src_t = var_types.get(src).cloned().unwrap_or(Type::Int);
                                    if is_tracked(&src_t) {
                                        if let Some(OwnerState::Moved) = owner_states.get(src) {
                                            return Err(format!("Safety Error: Use of moved value: {}", src));
                                        }
                                        let src_bc = *borrow_counts.get(src).unwrap_or(&0);
                                        if src_bc > 0 {
                                            return Err(format!("Safety Error: Cannot move variable because it is currently borrowed: {}", src));
                                        }
                                        if src_t != Type::RefList && src_t != Type::RefStr
                                            && src_t != Type::Str && src_t != Type::DynStr {
                                            owner_states.insert(src.clone(), OwnerState::Moved);
                                        }
                                    }
                                }
                                owner_states.insert(name.clone(), OwnerState::Owned);
                            }
                        }
                    }
                }
                StmtNode::Send(chan, val) => {
                    self.check_expr_reads(chan, var_types, owner_states)?;
                    if let ExprNode::Identifier(src) = &val.node {
                        let src_t = var_types.get(src).cloned().unwrap_or(Type::Int);
                        if is_tracked(&src_t) {
                            if let Some(OwnerState::Moved) = owner_states.get(src) {
                                return Err(format!("Safety Error: Use of moved value: {}", src));
                            }
                            let src_bc = *borrow_counts.get(src).unwrap_or(&0);
                            if src_bc > 0 {
                                return Err(format!("Safety Error: Cannot move variable because it is currently borrowed: {}", src));
                            }
                            if src_t != Type::RefList && src_t != Type::RefStr
                                && src_t != Type::Str && src_t != Type::DynStr {
                                owner_states.insert(src.clone(), OwnerState::Moved);
                            }
                        } else {
                            self.check_expr_reads(val, var_types, owner_states)?;
                        }
                    } else {
                        self.check_expr_reads(val, var_types, owner_states)?;
                    }
                }
                StmtNode::Spawn(_func_name, args) => {
                    for arg in args {
                        if let ExprNode::Identifier(src) = &arg.node {
                            let src_t = var_types.get(src).cloned().unwrap_or(Type::Int);
                            if is_tracked(&src_t) {
                                if let Some(OwnerState::Moved) = owner_states.get(src) {
                                    return Err(format!("Safety Error: Use of moved value: {}", src));
                                }
                                let src_bc = *borrow_counts.get(src).unwrap_or(&0);
                                if src_bc > 0 {
                                    return Err(format!("Safety Error: Cannot move variable because it is currently borrowed: {}", src));
                                }
                                if src_t != Type::RefList && src_t != Type::RefStr
                                    && src_t != Type::Str && src_t != Type::DynStr {
                                    owner_states.insert(src.clone(), OwnerState::Moved);
                                }
                            } else {
                                self.check_expr_reads(arg, var_types, owner_states)?;
                            }
                        } else {
                            self.check_expr_reads(arg, var_types, owner_states)?;
                        }
                    }
                }
                StmtNode::Display(expr) => {
                    self.check_expr_reads(expr, var_types, owner_states)?;
                }
                StmtNode::Return(expr) => {
                    self.check_expr_reads(expr, var_types, owner_states)?;
                    if let ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) = &expr.node {
                        if let ExprNode::Identifier(target) = &inner.node {
                            let is_borrowed_param = func.params.iter().any(|(p_name, is_borrow, _)| {
                                p_name == target && *is_borrow
                            });
                            if !is_borrowed_param {
                                return Err(format!("Safety Error: Cannot return reference to local variable: {}", target));
                            }
                        }
                    } else if let ExprNode::Identifier(name) = &expr.node {
                        let t = var_types.get(name).cloned().unwrap_or(Type::Int);
                        if t == Type::RefList || t == Type::RefStr {
                            let target = borrows.get(name).unwrap_or(name);
                            let is_borrowed_param = func.params.iter().any(|(p_name, is_borrow, _)| {
                                p_name == target && *is_borrow
                            });
                            if !is_borrowed_param {
                                return Err(format!("Safety Error: Cannot return reference to local variable: {}", target));
                            }
                        }
                    }
                }
                StmtNode::If(cond, then_branch, else_branch) => {
                    self.check_expr_reads(cond, var_types, owner_states)?;

                    let mut then_owner_states = owner_states.clone();
                    let mut then_borrows = borrows.clone();
                    let mut then_borrow_counts = borrow_counts.clone();
                    let mut then_births = borrow_births.clone();

                    self.check_safety_stmts(
                        func,
                        then_branch,
                        var_types,
                        &mut then_owner_states,
                        &mut then_borrows,
                        &mut then_borrow_counts,
                        &mut then_births,
                        last_read,
                        pos,
                    )?;

                    let mut else_owner_states = owner_states.clone();
                    let mut else_borrows = borrows.clone();
                    let mut else_borrow_counts = borrow_counts.clone();
                    let mut else_births = borrow_births.clone();

                    if let Some(eb) = else_branch {
                        self.check_safety_stmts(
                            func,
                            eb,
                            var_types,
                            &mut else_owner_states,
                            &mut else_borrows,
                            &mut else_borrow_counts,
                            &mut else_births,
                            last_read,
                            pos,
                        )?;
                    }

                    // Merge owner states
                    for (var_name, state) in owner_states.iter_mut() {
                        let then_val = then_owner_states.get(var_name).unwrap_or(&OwnerState::Owned);
                        let else_val = else_owner_states.get(var_name).unwrap_or(&OwnerState::Owned);
                        if *then_val == OwnerState::Moved || *else_val == OwnerState::Moved {
                            *state = OwnerState::Moved;
                        }
                    }

                    // Merge borrows & birth positions
                    for (k, v) in then_borrows {
                        borrows.insert(k, v);
                    }
                    for (k, v) in else_borrows {
                        borrows.insert(k, v);
                    }
                    for (k, v) in then_births {
                        borrow_births.insert(k, v);
                    }
                    for (k, v) in else_births {
                        borrow_births.insert(k, v);
                    }

                    // Merge borrow counts
                    for (k, v) in then_borrow_counts {
                        let cur_v = borrow_counts.entry(k).or_insert(0);
                        if v > *cur_v {
                            *cur_v = v;
                        }
                    }
                    for (k, v) in else_borrow_counts {
                        let cur_v = borrow_counts.entry(k).or_insert(0);
                        if v > *cur_v {
                            *cur_v = v;
                        }
                    }
                }
                StmtNode::RepeatWhile(cond, body) => {
                    self.check_expr_reads(cond, var_types, owner_states)?;

                    let start_owner_states = owner_states.clone();

                    self.check_safety_stmts(
                        func,
                        body,
                        var_types,
                        owner_states,
                        borrows,
                        borrow_counts,
                        borrow_births,
                        last_read,
                        pos,
                    )?;

                    for (var_name, start_state) in start_owner_states {
                        let end_state = owner_states.get(&var_name).unwrap_or(&OwnerState::Owned);
                        if start_state == OwnerState::Owned && *end_state == OwnerState::Moved {
                            return Err(format!("Safety Error: Variable is moved inside a loop and not reinitialized: {}", var_name));
                        }
                    }

                    self.check_expr_reads(cond, var_types, owner_states)?;
                }
                StmtNode::ForEach(loop_var, iterable, body) => {
                    self.check_expr_reads(iterable, var_types, owner_states)?;

                    // The loop variable is owned within the loop body
                    owner_states.insert(loop_var.clone(), OwnerState::Owned);

                    let start_owner_states = owner_states.clone();

                    self.check_safety_stmts(
                        func,
                        body,
                        var_types,
                        owner_states,
                        borrows,
                        borrow_counts,
                        borrow_births,
                        last_read,
                        pos,
                    )?;

                    for (var_name, start_state) in start_owner_states {
                        let end_state = owner_states.get(&var_name).unwrap_or(&OwnerState::Owned);
                        if start_state == OwnerState::Owned && *end_state == OwnerState::Moved {
                            return Err(format!("Safety Error: Variable is moved inside a loop and not reinitialized: {}", var_name));
                        }
                    }
                }
                StmtNode::FieldSet(obj, _, expr) => {
                    self.check_expr_reads(obj, var_types, owner_states)?;
                    if let ExprNode::Identifier(name) = &obj.node {
                        let bc = *borrow_counts.get(name).unwrap_or(&0);
                        if bc > 0 {
                            return Err(format!("Safety Error: Cannot modify field of variable because it is currently borrowed: {}", name));
                        }
                    }
                    self.check_expr_reads(expr, var_types, owner_states)?;
                }
                StmtNode::Match(expr, arms) => {
                    self.check_expr_reads(expr, var_types, owner_states)?;
                    for (_, _, body) in arms {
                        let mut arm_owner_states = owner_states.clone();
                        let mut arm_borrows = borrows.clone();
                        let mut arm_borrow_counts = borrow_counts.clone();
                        let mut arm_births = borrow_births.clone();
                        self.check_safety_stmts(
                            func,
                            body,
                            var_types,
                            &mut arm_owner_states,
                            &mut arm_borrows,
                            &mut arm_borrow_counts,
                            &mut arm_births,
                            last_read,
                            pos,
                        )?;
                        // Merge: if moved in any arm, mark as moved
                        for (var_name, state) in owner_states.iter_mut() {
                            if let Some(OwnerState::Moved) = arm_owner_states.get(var_name) {
                                *state = OwnerState::Moved;
                            }
                        }
                    }
                }
                StmtNode::Break | StmtNode::Continue => {}
                StmtNode::ExprStmt(expr)
                | StmtNode::MatchGuard(expr)
                | StmtNode::Requires(expr)
                | StmtNode::Invariant(expr)
                | StmtNode::Decreases(expr)
                | StmtNode::Assert(expr) => {
                    self.check_expr_reads(expr, var_types, owner_states)?;
                }
                StmtNode::Ensures(_) | StmtNode::GhostSet(_, _, _) | StmtNode::UseLemma(_, _) => {}
            }
        }
        Ok(())
    }

    fn gen_statement(
        &mut self,
        stmt: &Stmt,
        var_types: &HashMap<String, Type>,
    ) -> Result<(), String> {
        match &stmt.node {
            StmtNode::Set(name, expr, _type_ann) => {
                let safe_name = if self.is_async_func {
                    format!("args->{}", Self::sanitize_c_name(name))
                } else {
                    Self::sanitize_c_name(name)
                };
                let _t = var_types.get(name);
                // If this is a closure assignment, pass the variable name to Closure codegen
                if matches!(expr.node, ExprNode::Closure(_, _)) {
                    self.pending_closure_name = Some(name.clone());
                }
                let expr_str = self.gen_expr(expr, var_types)?;

                if self.current_fn_nogc {
                    let owned_kind = self
                        .current_fn_drop_plan
                        .as_ref()
                        .and_then(|p| p.owned_vars.get(name).cloned());
                    if self.boxed_cell_vars.contains(name) {
                        self.out.push_str(&format!("    ep_cell_set({}, (long long)({}));\n", safe_name, expr_str));
                    } else if let Some(kind) = owned_kind {
                        let tmp_id = self.contract_counter;
                        self.contract_counter += 1;
                        let effective_val = if kind == crate::ownership::OwnedKind::DynStr
                            && matches!(expr.node, ExprNode::StringLiteral(_))
                        {
                            format!("(long long)ep_nogc_alloc_str((const char*)({}))", expr_str)
                        } else {
                            expr_str.clone()
                        };
                        let drop_call = kind.emit_c_drop_call(&safe_name);
                        self.out.push_str(&format!(
                            "    {{ long long _ng_new_{id} = (long long)({val}); if ({var} != 0 && {var} != _ng_new_{id}) {{ {drop}; }} {var} = _ng_new_{id}; }}\n",
                            id = tmp_id, val = effective_val, var = safe_name, drop = drop_call
                        ));
                    } else {
                        self.out.push_str(&format!("    {} = {};\n", safe_name, expr_str));
                    }
                    // If moving an owned local (`Set b to a`), null out `a` so L_cleanup won't double-free
                    if let ExprNode::Identifier(src) = &expr.node {
                        if src != name
                            && self
                                .current_fn_drop_plan
                                .as_ref()
                                .is_some_and(|p| p.owned_vars.contains_key(src))
                        {
                            self.out.push_str(&format!("    {} = 0;\n", Self::sanitize_c_name(src)));
                        }
                    }
                } else {
                    if self.boxed_cell_vars.contains(name) {
                        self.out.push_str(&format!("    ep_cell_set({}, (long long)({}));\n", safe_name, expr_str));
                    } else {
                        let wrapped_expr = if let Some(Type::TraitObj(ref tname)) = var_types.get(name) {
                            match self.infer_type(expr, var_types) {
                                Type::Struct(ref sn) | Type::Enum(ref sn) => {
                                    let mk = if self.current_fn_nogc { "ep_nogc_make_trait_obj" } else { "ep_make_trait_obj" };
                                    format!("{}({}, (long long)&_ep_vt_{}_{})", mk, expr_str, Self::mangle_c_ident(tname), Self::mangle_c_ident(sn))
                                }
                                _ => expr_str.clone(),
                            }
                        } else {
                            expr_str.clone()
                        };
                        self.out.push_str(&format!("    {} = {};\n", safe_name, wrapped_expr));
                    }
                }

                // After free_list/free_map calls, null-out the freed variable to prevent
                // double-free when the variable is later reassigned (pre-free pattern)
                if let ExprNode::Call(func_name, args) = &expr.node {
                    if (func_name == "free_list" || func_name == "free_map") && !args.is_empty() {
                        if let ExprNode::Identifier(arg_name) = &args[0].node {
                            let safe_arg = if self.is_async_func {
                                format!("args->{}", Self::sanitize_c_name(arg_name))
                            } else {
                                Self::sanitize_c_name(arg_name)
                            };
                            self.out.push_str(&format!("    {} = 0;\n", safe_arg));
                        }
                    }
                }
            }
            StmtNode::Return(expr) => {
                let expr_str = self.gen_expr(expr, var_types)?;
                if self.is_async_func {
                    if !self.current_fn_ensures.is_empty() {
                        let rid = self.contract_counter;
                        self.contract_counter += 1;
                        let rvar = format!("_ep_ret_{}", rid);
                        self.out.push_str(&format!("    long long {} = {};\n", rvar, expr_str));
                        self.emit_ensures_checks(&rvar, var_types)?;
                        self.out.push_str(&format!("    return {};\n", rvar));
                    } else {
                        self.out.push_str(&format!("    return {};\n", expr_str));
                    }
                } else {
                    self.out.push_str(&format!("    ret_val = {};\n", expr_str));
                    self.emit_ensures_checks("ret_val", var_types)?;

                    if let ExprNode::Identifier(name) = &expr.node {
                        let t = var_types.get(name);
                        let is_nogc_owned = self.current_fn_nogc
                            && self
                                .current_fn_drop_plan
                                .as_ref()
                                .is_some_and(|p| p.owned_vars.contains_key(name));
                        if is_nogc_owned || t == Some(&Type::List) || t == Some(&Type::Map) || matches!(t, Some(Type::Enum(_))) {
                            self.out.push_str(&format!("    {} = 0;\n", Self::sanitize_c_name(name)));
                        }
                    }
                    self.out.push_str("    goto L_cleanup;\n");
                }
            }
            StmtNode::Display(expr) => {
                let t = self.infer_type(expr, var_types);
                let expr_str = self.gen_expr(expr, var_types)?;
                match t {
                    Type::Str | Type::DynStr | Type::RefStr => {
                        self.out.push_str(&format!("    printf(\"%s\\n\", (char*){});\n", expr_str));
                    }
                    Type::Float => {
                        self.out.push_str(&format!("    {{ long long _ftmp = {}; double _dv; memcpy(&_dv, &_ftmp, sizeof(double)); printf(\"%.15g\\n\", _dv); }}\n", expr_str));
                    }
                    Type::Bool => {
                        self.out.push_str(&format!("    printf(\"%s\\n\", ({}) ? \"true\" : \"false\");\n", expr_str));
                    }
                    Type::Enum(ref enum_name) => {
                        self.out.push_str(&format!("    printf(\"%s\\n\", display_enum_{}({}));\n", Self::mangle_c_ident(enum_name), expr_str));
                    }
                    _ => {
                        // Smart display: detect if value is a string pointer or an integer
                        // ep_auto_to_string returns the pointer unchanged if it's a string,
                        // or allocates a new buffer with the int-to-string conversion
                        self.out.push_str(&format!(
                            "    {{ long long _dv = (long long){0}; long long _sv = ep_auto_to_string(_dv); printf(\"%s\\n\", (char*)_sv); }}\n",
                            expr_str
                        ));
                    }
                }
            }
            StmtNode::If(cond, then_branch, else_branch) => {
                let cond_str = self.gen_expr(cond, var_types)?;
                self.out.push_str(&format!("    if ({}) {{\n", cond_str));
                for s in then_branch {
                    self.gen_statement(s, var_types)?;
                }
                self.out.push_str("    }");
                if let Some(eb) = else_branch {
                    self.out.push_str(" else {\n");
                    for s in eb {
                        self.gen_statement(s, var_types)?;
                    }
                    self.out.push_str("    }\n");
                } else {
                    self.out.push_str("\n");
                }
            }
            StmtNode::RepeatWhile(cond, body) => {
                let cond_str = self.gen_expr(cond, var_types)?;
                let loop_dec = body.iter().find_map(|s| match &s.node {
                    StmtNode::Decreases(e) => Some((e, s.span)),
                    _ => None,
                });
                if let Some((dec_expr, dec_span)) = loop_dec {
                    let did = self.contract_counter;
                    self.contract_counter += 1;
                    self.out.push_str(&format!("    long long _ep_dec_has_{0} = 0, _ep_dec_prev_{0} = 0;\n", did));
                    self.out.push_str(&format!("    while ({}) {{\n", cond_str));
                    let dec_c = self.gen_expr(dec_expr, var_types)?;
                    let fn_esc = Self::c_escape_str(&self.current_fn_name);
                    let dec_esc = Self::c_escape_str(&crate::mir::fmt_expr(dec_expr));
                    self.out.push_str(&format!(
                        "        {{ long long _ep_dec_cur_{0} = ({1}); if (_ep_dec_cur_{0} < 0) ep_contract_fail(\"decreases (>= 0)\", \"{2}\", \"{3}\", {4}LL); if (_ep_dec_has_{0} && _ep_dec_cur_{0} >= _ep_dec_prev_{0}) ep_contract_fail(\"decreases (strictly decreasing)\", \"{2}\", \"{3}\", {4}LL); _ep_dec_prev_{0} = _ep_dec_cur_{0}; _ep_dec_has_{0} = 1; }}\n",
                        did, dec_c, fn_esc, dec_esc, dec_span.line
                    ));
                    for s in body {
                        self.gen_statement(s, var_types)?;
                    }
                    self.out.push_str("    }\n");
                } else {
                    self.out.push_str(&format!("    while ({}) {{\n", cond_str));
                    for s in body {
                        self.gen_statement(s, var_types)?;
                    }
                    self.out.push_str("    }\n");
                }
            }
            StmtNode::Spawn(_func_name, args) => {
                let idx = self.spawn_wrapper_index;
                self.spawn_wrapper_index += 1;
                self.out.push_str("    {\n");
                self.out.push_str(&format!("        spawn_args_{}* s_args = malloc(sizeof(spawn_args_{}));\n", idx, idx));
                for (j, arg) in args.iter().enumerate() {
                    let arg_str = self.gen_expr(arg, var_types)?;
                    self.out.push_str(&format!("        s_args->arg{} = {};\n", j, arg_str));
                }
                self.out.push_str("        #ifdef _WIN32\n");
                self.out.push_str(&format!("        HANDLE t = CreateThread(NULL, 0, (LPTHREAD_START_ROUTINE)spawn_wrapper_{}, s_args, 0, NULL);\n", idx));
                self.out.push_str("        if (t) CloseHandle(t);\n");
                self.out.push_str("        #else\n");
                self.out.push_str("        pthread_t t;\n");
                self.out.push_str(&format!("        int rc = pthread_create(&t, NULL, spawn_wrapper_{}, s_args);\n", idx));
                self.out.push_str("        if (rc != 0) { printf(\"DEBUG: pthread_create failed: %d\\n\", rc); }\n");
                self.out.push_str("        pthread_detach(t);\n");
                self.out.push_str("        #endif\n");
                self.out.push_str("    }\n");
            }
            StmtNode::Send(chan, val) => {
                let chan_str = self.gen_expr(chan, var_types)?;
                let val_str = self.gen_expr(val, var_types)?;
                self.out.push_str(&format!("    send_channel({}, {});\n", chan_str, val_str));
                if let ExprNode::Identifier(name) = &val.node {
                    let vt = var_types.get(name);
                    if vt == Some(&Type::List) || vt == Some(&Type::Map) {
                        let safe = if self.is_async_func {
                            format!("args->{}", Self::sanitize_c_name(name))
                        } else {
                            Self::sanitize_c_name(name)
                        };
                        self.out.push_str(&format!("    {} = 0;\n", safe));
                    }
                }
            }
            StmtNode::FieldSet(obj, field_name, expr) => {
                let obj_str = self.gen_expr(obj, var_types)?;
                let expr_str = self.gen_expr(expr, var_types)?;
                let obj_type = self.infer_type(obj, var_types);
                if let Type::Struct(struct_name) = obj_type {
                    let fs_id = self.spawn_index;
                    self.spawn_index += 1;
                    let is_float_field = self.struct_defs.get(&struct_name)
                        .and_then(|sd| sd.fields.iter().find(|(n, _, _)| n == field_name))
                        .is_some_and(|(_, ft, _)| matches!(ft, TypeAnnotation::Float));
                    self.out.push_str("    {\n");
                    self.out.push_str(&format!("        long long _fs_obj_{} = {};\n", fs_id, obj_str));
                    if !self.current_fn_nogc {
                        self.out.push_str(&format!("        ep_gc_push_root(&_fs_obj_{});\n", fs_id));
                    }
                    self.out.push_str(&format!("        long long _fs_val_{} = {};\n", fs_id, expr_str));
                    self.out.push_str(&format!("        ((EpStruct_{}*)(_fs_obj_{}))->{} = _fs_val_{};\n", Self::mangle_c_ident(&struct_name), fs_id, Self::mangle_c_ident(field_name), fs_id));
                    if !self.current_fn_nogc && !is_float_field {
                        self.out.push_str(&format!("        ep_gc_write_barrier((void*)(_fs_obj_{}), _fs_val_{});\n", fs_id, fs_id));
                    }
                    if !self.current_fn_nogc {
                        self.out.push_str("        ep_gc_pop_roots(1);\n");
                    }
                    self.out.push_str("    }\n");
                } else {
                    // Fail loudly rather than silently dropping the assignment —
                    // emitting nothing here produced a struct whose field was
                    // never written (silent miscompile). Mirrors FieldAccess reads.
                    let var_name = if let ExprNode::Identifier(n) = &obj.node { n.clone() } else { "?".to_string() };
                    return Err(format!("Field assignment '.{}' on non-struct variable '{}' (type: {:?}) at line {}:{}. Add a type annotation like 'with {} as StructName'",
                        field_name, var_name, obj_type, stmt.span.line, stmt.span.col, var_name));
                }
            }
            StmtNode::Match(match_expr, arms) => {
                let expr_str = self.gen_expr(match_expr, var_types)?;
                let enum_type = self.infer_type(match_expr, var_types);
                let has_guards = arms.iter().any(|(_, _, body)| {
                    matches!(body.first().map(|s| &s.node), Some(StmtNode::MatchGuard(_)))
                });
                let hit_var = if has_guards {
                    self.match_counter += 1;
                    format!("_match_hit_{}", self.match_counter)
                } else {
                    String::new()
                };

                if let Type::Enum(enum_name) = enum_type {
                    let c_enum = Self::mangle_c_ident(&enum_name);
                    self.out.push_str("    {\n");
                    self.out.push_str(&format!("        EpEnum_{}* _match_ptr = (EpEnum_{}*){};\n", c_enum, c_enum, expr_str));
                    self.out.push_str("        long long _match_tag = _match_ptr->tag;\n");
                    if has_guards {
                        self.out.push_str(&format!("        int {} = 0;\n", hit_var));
                    }

                    let ed = self.enum_defs.get(&enum_name).cloned();
                    for (arm_idx, (variant_name, bindings, body)) in arms.iter().enumerate() {
                        let is_wildcard = variant_name == "_" || variant_name == "default";
                        let cond_str = if is_wildcard {
                            "1".to_string()
                        } else {
                            let parts: Vec<String> = variant_name
                                .split('\x1f')
                                .map(|sub| format!("_match_tag == EP_TAG_{}_{}", c_enum, Self::mangle_c_ident(sub)))
                                .collect();
                            parts.join(" || ")
                        };
                        if has_guards {
                            self.out.push_str(&format!("        if (!{} && ({})) {{\n", hit_var, cond_str));
                        } else if is_wildcard {
                            let header = if arm_idx == 0 { "if (1)" } else { "else" };
                            self.out.push_str(&format!("        {} {{\n", header));
                        } else {
                            let keyword = if arm_idx == 0 { "if" } else { "else if" };
                            self.out.push_str(&format!("        {} ({}) {{\n", keyword, cond_str));
                        }

                        if !is_wildcard {
                            let first_sub = variant_name.split('\x1f').next().unwrap_or(variant_name.as_str());
                            if let Some(ref ed) = ed {
                                if let Some((_, fields)) = ed.variants.iter().find(|(vn, _)| vn == first_sub) {
                                    for (j, binding) in bindings.iter().enumerate() {
                                        if j < fields.len() {
                                            self.out.push_str(&format!("            long long {} = _match_ptr->data{};\n", Self::sanitize_c_name(binding), j));
                                        }
                                    }
                                }
                            }
                        }

                        if let Some(Stmt { node: StmtNode::MatchGuard(guard_expr), .. }) = body.first() {
                            let guard_c = self.gen_expr(guard_expr, var_types)?;
                            self.out.push_str(&format!("            if ({}) {{\n", guard_c));
                            self.out.push_str(&format!("                {} = 1;\n", hit_var));
                            for s in &body[1..] {
                                self.gen_statement(s, var_types)?;
                            }
                            self.out.push_str("            }\n");
                        } else {
                            if has_guards {
                                self.out.push_str(&format!("            {} = 1;\n", hit_var));
                            }
                            for s in body {
                                self.gen_statement(s, var_types)?;
                            }
                        }
                        self.out.push_str("        }\n");
                    }

                    // Exhaustive match check: warn about missing variants (skip if unconditional wildcard present)
                    if let Some(ref ed) = ed {
                        let mut unconditional_variants: Vec<&str> = Vec::new();
                        let mut has_wildcard = false;
                        for (vn, _, body) in arms {
                            let is_guarded = matches!(body.first().map(|s| &s.node), Some(StmtNode::MatchGuard(_)));
                            if !is_guarded {
                                for sub in vn.split('\x1f') {
                                    if sub == "_" || sub == "default" {
                                        has_wildcard = true;
                                    } else {
                                        unconditional_variants.push(sub);
                                    }
                                }
                            }
                        }
                        if !has_wildcard {
                            let missing: Vec<&str> = ed.variants.iter()
                                .map(|(vn, _)| vn.as_str())
                                .filter(|vn| !unconditional_variants.contains(vn))
                                .collect();
                            if !missing.is_empty() {
                                eprintln!("\x1b[1;33mWarning\x1b[0m: Non-exhaustive check on '{}' — missing variants: {}",
                                    enum_name, missing.join(", "));
                            }
                        }
                    }

                    self.out.push_str("    }\n");
                } else if matches!(enum_type, Type::Str | Type::DynStr) {
                    // String matching via strcmp
                    self.out.push_str("    {\n");
                    self.out.push_str(&format!("        const char* _match_val = (const char*){};\n", expr_str));
                    self.out.push_str("        if (_match_val) {\n");
                    if has_guards {
                        self.out.push_str(&format!("        int {} = 0;\n", hit_var));
                    }
                    for (arm_idx, (pattern, _bindings, body)) in arms.iter().enumerate() {
                        let is_wildcard = pattern == "_" || pattern == "default";
                        let cond_str = if is_wildcard {
                            "1".to_string()
                        } else {
                            let parts: Vec<String> = pattern
                                .split('\x1f')
                                .map(|sub| {
                                    let escaped = sub.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
                                    format!("strcmp(_match_val, \"{}\") == 0", escaped)
                                })
                                .collect();
                            parts.join(" || ")
                        };
                        if has_guards {
                            self.out.push_str(&format!("        if (!{} && ({})) {{\n", hit_var, cond_str));
                        } else if is_wildcard {
                            let header = if arm_idx == 0 { "if (1)" } else { "else" };
                            self.out.push_str(&format!("        {} {{\n", header));
                        } else {
                            let keyword = if arm_idx == 0 { "if" } else { "else if" };
                            self.out.push_str(&format!("        {} ({}) {{\n", keyword, cond_str));
                        }
                        if let Some(Stmt { node: StmtNode::MatchGuard(guard_expr), .. }) = body.first() {
                            let guard_c = self.gen_expr(guard_expr, var_types)?;
                            self.out.push_str(&format!("            if ({}) {{\n", guard_c));
                            self.out.push_str(&format!("                {} = 1;\n", hit_var));
                            for s in &body[1..] {
                                self.gen_statement(s, var_types)?;
                            }
                            self.out.push_str("            }\n");
                        } else {
                            if has_guards {
                                self.out.push_str(&format!("            {} = 1;\n", hit_var));
                            }
                            for s in body {
                                self.gen_statement(s, var_types)?;
                            }
                        }
                        self.out.push_str("        }\n");
                    }
                    self.out.push_str("        }\n"); // close if (_match_val)
                    self.out.push_str("    }\n");
                } else if matches!(enum_type, Type::Int) {
                    // Integer matching via ==
                    self.out.push_str("    {\n");
                    self.out.push_str(&format!("        long long _match_val = {};\n", expr_str));
                    if has_guards {
                        self.out.push_str(&format!("        int {} = 0;\n", hit_var));
                    }
                    for (arm_idx, (pattern, _bindings, body)) in arms.iter().enumerate() {
                        let is_wildcard = pattern == "_" || pattern == "default";
                        let cond_str = if is_wildcard {
                            "1".to_string()
                        } else {
                            let parts: Vec<String> = pattern
                                .split('\x1f')
                                .map(|sub| format!("_match_val == {}", sub))
                                .collect();
                            parts.join(" || ")
                        };
                        if has_guards {
                            self.out.push_str(&format!("        if (!{} && ({})) {{\n", hit_var, cond_str));
                        } else if is_wildcard {
                            let header = if arm_idx == 0 { "if (1)" } else { "else" };
                            self.out.push_str(&format!("        {} {{\n", header));
                        } else {
                            let keyword = if arm_idx == 0 { "if" } else { "else if" };
                            self.out.push_str(&format!("        {} ({}) {{\n", keyword, cond_str));
                        }
                        if let Some(Stmt { node: StmtNode::MatchGuard(guard_expr), .. }) = body.first() {
                            let guard_c = self.gen_expr(guard_expr, var_types)?;
                            self.out.push_str(&format!("            if ({}) {{\n", guard_c));
                            self.out.push_str(&format!("                {} = 1;\n", hit_var));
                            for s in &body[1..] {
                                self.gen_statement(s, var_types)?;
                            }
                            self.out.push_str("            }\n");
                        } else {
                            if has_guards {
                                self.out.push_str(&format!("            {} = 1;\n", hit_var));
                            }
                            for s in body {
                                self.gen_statement(s, var_types)?;
                            }
                        }
                        self.out.push_str("        }\n");
                    }
                    self.out.push_str("    }\n");
                } else {
                    return Err("Match/check statement on non-enum type".to_string());
                }
            }
            StmtNode::ForEach(loop_var, iterable, body) => {
                let iterable_type = self.infer_type(iterable, var_types);
                let mut is_iterator = false;
                let mut iter_type_name = String::new();
                
                match &iterable_type {
                    Type::Struct(name) | Type::Enum(name) => {
                        if self.trait_impls.contains(&("Iterator".to_string(), name.clone())) {
                            is_iterator = true;
                            iter_type_name = name.clone();
                        }
                    }
                    _ => {}
                }
                
                if is_iterator {
                    let iter_expr_str = self.gen_expr(iterable, var_types)?;
                    let next_key = format!("{}_next", iter_type_name);
                    let return_enum_name = match self.func_return_types.get(&next_key) {
                        Some(Type::Enum(ename)) => ename.clone(),
                        _ => "IterResult".to_string(),
                    };
                    
                    let unique_idx = self.spawn_index;
                    self.spawn_index += 1;
                    
                    let c_iter_t = Self::mangle_c_ident(&iter_type_name);
                    let c_ret_e = Self::mangle_c_ident(&return_enum_name);
                    self.out.push_str("    {\n");
                    self.out.push_str(&format!("        long long _foreach_iter_{} = {};\n", unique_idx, iter_expr_str));
                    self.out.push_str("        while (1) {\n");
                    self.out.push_str(&format!("            long long _res_{} = {}__next(_foreach_iter_{});\n", unique_idx, c_iter_t, unique_idx));
                    self.out.push_str(&format!("            if (_res_{} == 0) break;\n", unique_idx));
                    self.out.push_str(&format!("            EpEnum_{}* _res_ptr_{} = (EpEnum_{}*)_res_{};\n", c_ret_e, unique_idx, c_ret_e, unique_idx));
                    self.out.push_str(&format!("            if (_res_ptr_{}->tag == EP_TAG_{}_Done) break;\n", unique_idx, c_ret_e));
                    self.out.push_str(&format!("            {} = _res_ptr_{}->data0;\n", Self::sanitize_c_name(loop_var), unique_idx));
                    for s in body {
                        self.gen_statement(s, var_types)?;
                    }
                    self.out.push_str("        }\n");
                    self.out.push_str("    }\n");
                } else if let ExprNode::Call(func_name, args) = &iterable.node {
                    if func_name == "range" {
                        let (start_str, end_str) = if args.len() == 2 {
                            let s = self.gen_expr(&args[0], var_types)?;
                            let e = self.gen_expr(&args[1], var_types)?;
                            (s, e)
                        } else if args.len() == 1 {
                            let e = self.gen_expr(&args[0], var_types)?;
                            ("0".to_string(), e)
                        } else {
                            return Err("range() expects 1 or 2 arguments".to_string());
                        };
                        let c_loop_var = Self::sanitize_c_name(loop_var);
                        self.out.push_str(&format!("    for ({} = {}; {} < {}; {}++) {{\n",
                            c_loop_var, start_str, c_loop_var, end_str, c_loop_var));
                        for s in body {
                            self.gen_statement(s, var_types)?;
                        }
                        self.out.push_str("    }\n");
                    } else {
                        let list_str = self.gen_expr(iterable, var_types)?;
                        self.out.push_str("    {\n");
                        self.out.push_str(&format!("        long long _foreach_list = {};\n", list_str));
                        self.out.push_str("        long long _foreach_len = length_list(_foreach_list);\n");
                        self.out.push_str("        for (long long _foreach_i = 0; _foreach_i < _foreach_len; _foreach_i++) {\n");
                        self.out.push_str(&format!("            {} = get_list(_foreach_list, _foreach_i);\n", Self::sanitize_c_name(loop_var)));
                        for s in body {
                            self.gen_statement(s, var_types)?;
                        }
                        self.out.push_str("        }\n");
                        self.out.push_str("    }\n");
                    }
                } else {
                    let list_str = self.gen_expr(iterable, var_types)?;
                    self.out.push_str("    {\n");
                    self.out.push_str(&format!("        long long _foreach_len = length_list({});\n", list_str));
                    self.out.push_str("        for (long long _foreach_i = 0; _foreach_i < _foreach_len; _foreach_i++) {\n");
                    self.out.push_str(&format!("            {} = get_list({}, _foreach_i);\n", Self::sanitize_c_name(loop_var), list_str));
                    for s in body {
                        self.gen_statement(s, var_types)?;
                    }
                    self.out.push_str("        }\n");
                    self.out.push_str("    }\n");
                }
            }
            StmtNode::Break => {
                self.out.push_str("    break;\n");
            }
            StmtNode::Continue => {
                self.out.push_str("    continue;\n");
            }
            StmtNode::ExprStmt(expr) => {
                let expr_str = self.gen_expr(expr, var_types)?;
                self.out.push_str(&format!("    (void)({});\n", expr_str));

                // After free_list/free_map calls, null-out the freed variable to prevent
                // double-free when the variable is later reassigned (pre-free pattern)
                if let ExprNode::Call(func_name, args) = &expr.node {
                    if (func_name == "free_list" || func_name == "free_map") && !args.is_empty() {
                        if let ExprNode::Identifier(arg_name) = &args[0].node {
                            let safe_arg = Self::sanitize_c_name(arg_name);
                            self.out.push_str(&format!("    {} = 0;\n", safe_arg));
                        }
                    }
                }
            }
            StmtNode::Invariant(cond) => {
                if self.proven_contract_spans.contains(&(stmt.span.line, stmt.span.col)) {
                    self.out.push_str("    /* invariant proven statically */\n");
                } else {
                    let cond_c = self.gen_expr(cond, var_types)?;
                    let fn_esc = Self::c_escape_str(&self.current_fn_name);
                    let expr_esc = Self::c_escape_str(&crate::mir::fmt_expr(cond));
                    self.out.push_str(&format!(
                        "    if (!({})) ep_contract_fail(\"invariant\", \"{}\", \"{}\", {}LL);\n",
                        cond_c, fn_esc, expr_esc, stmt.span.line
                    ));
                }
            }
            StmtNode::Assert(cond) => {
                if self.proven_contract_spans.contains(&(stmt.span.line, stmt.span.col)) {
                    self.out.push_str("    /* assert proven statically */\n");
                } else {
                    let cond_c = self.gen_expr(cond, var_types)?;
                    let fn_esc = Self::c_escape_str(&self.current_fn_name);
                    let expr_esc = Self::c_escape_str(&crate::mir::fmt_expr(cond));
                    self.out.push_str(&format!(
                        "    if (!({})) ep_contract_fail(\"assert\", \"{}\", \"{}\", {}LL);\n",
                        cond_c, fn_esc, expr_esc, stmt.span.line
                    ));
                }
            }
            StmtNode::GhostSet(_, _, _) | StmtNode::UseLemma(_, _) => {
                // Proof-only ghost statements are completely erased at runtime
            }
            StmtNode::MatchGuard(_)
            | StmtNode::Requires(_)
            | StmtNode::Ensures(_)
            | StmtNode::Decreases(_) => {}
        }
        Ok(())
    }

    fn gen_expr(
        &mut self,
        expr: &Expr,
        var_types: &HashMap<String, Type>,
    ) -> Result<String, String> {
        match &expr.node {
            ExprNode::Integer(val) => {
                if *val == i64::MIN {
                    Ok("(-9223372036854775807LL - 1LL)".to_string())
                } else {
                    Ok(format!("{}", val))
                }
            }
            ExprNode::FloatLiteral(val) => {
                Ok(format!("(long long)0x{:016x}ULL", val.to_bits()))
            }
            ExprNode::BoolLiteral(b) => Ok(if *b { "1LL".to_string() } else { "0LL".to_string() }),
            ExprNode::StringLiteral(s) => {
                let escaped = s
                    .replace("\\", "\\\\")
                    .replace("\"", "\\\"")
                    .replace("\n", "\\n")
                    .replace("\t", "\\t")
                    .replace("\r", "\\r");
                Ok(format!("(long long)\"{}\"", escaped))
            }
            ExprNode::Identifier(name) => {
                if name == "result" {
                    if let Some(ref rv) = self.ensures_result_var {
                        return Ok(rv.clone());
                    }
                }
                // Check if this is a bare enum variant (no data); local variables shadow variant names
                if !var_types.contains_key(name) {
                    if let Some(enum_name) = self.variant_to_enum.get(name) {
                        // It's a bare variant — generate enum creation with no args
                        let pfx = if self.current_fn_nogc { "create_nogc" } else { "create" };
                        return Ok(format!("{}_{}_{}()", pfx, Self::mangle_c_ident(enum_name), Self::mangle_c_ident(name)));
                    }
                }
                // If this identifier is a known function name (not a variable),
                // cast to (long long) so it can be passed as a HOF argument
                if !var_types.contains_key(name) && self.func_return_types.contains_key(name) {
                    return Ok(format!("(long long){}", Self::sanitize_c_name(name)));
                }
                if self.is_async_func && (var_types.contains_key(name) || self.current_async_func_locals.contains(name)) {
                    return Ok(format!("args->{}", Self::sanitize_c_name(name)));
                }
                if self.boxed_cell_vars.contains(name) {
                    return Ok(format!("ep_cell_get({})", Self::sanitize_c_name(name)));
                }
                Ok(Self::sanitize_c_name(name))
            }
            ExprNode::Binary(left, op, right) => {
                let left_str = self.gen_expr(left, var_types)?;
                let right_str = self.gen_expr(right, var_types)?;
                let lt = self.infer_type(left, var_types);
                let rt = self.infer_type(right, var_types);
                let is_float = lt == Type::Float || rt == Type::Float;
                if is_float {
                    let op_str = match op {
                        Op::Add => "+",
                        Op::Sub => "-",
                        Op::Mul => "*",
                        Op::Div => "/",
                        Op::Mod => return Err("Modulo is not supported on floats".to_string()),
                    };
                    // Unpack both as double, compute, repack as long long
                    let l_unpack = if lt == Type::Float {
                        format!("({{ long long _lt = {}; double _d; memcpy(&_d, &_lt, sizeof(double)); _d; }})", left_str)
                    } else {
                        format!("(double)({})", left_str)
                    };
                    let r_unpack = if rt == Type::Float {
                        format!("({{ long long _rt = {}; double _d; memcpy(&_d, &_rt, sizeof(double)); _d; }})", right_str)
                    } else {
                        format!("(double)({})", right_str)
                    };
                    Ok(format!("({{ double _r = {} {} {}; long long _v; memcpy(&_v, &_r, sizeof(double)); _v; }})", l_unpack, op_str, r_unpack))
                } else {
                    match op {
                        Op::Add => {
                            if self.check_overflow {
                                if self.proven_overflow_spans.contains(&(expr.span.line, expr.span.col)) {
                                    Ok(format!("(/* overflow-free proven statically */ ({} + {}))", left_str, right_str))
                                } else {
                                    Ok(format!("ep_checked_add({}, {})", left_str, right_str))
                                }
                            } else {
                                Ok(format!("({} + {})", left_str, right_str))
                            }
                        }
                        Op::Sub => {
                            if self.check_overflow {
                                if self.proven_overflow_spans.contains(&(expr.span.line, expr.span.col)) {
                                    Ok(format!("(/* overflow-free proven statically */ ({} - {}))", left_str, right_str))
                                } else {
                                    Ok(format!("ep_checked_sub({}, {})", left_str, right_str))
                                }
                            } else {
                                Ok(format!("({} - {})", left_str, right_str))
                            }
                        }
                        Op::Mul => {
                            if self.check_overflow {
                                if self.proven_overflow_spans.contains(&(expr.span.line, expr.span.col)) {
                                    Ok(format!("(/* overflow-free proven statically */ ({} * {}))", left_str, right_str))
                                } else {
                                    Ok(format!("ep_checked_mul({}, {})", left_str, right_str))
                                }
                            } else {
                                Ok(format!("({} * {})", left_str, right_str))
                            }
                        }
                        Op::Div => {
                            if self.proven_div_spans.contains(&(expr.span.line, expr.span.col)) {
                                Ok(format!("(/* nonzero proven statically */ ep_div_nonzero({}, {}))", left_str, right_str))
                            } else {
                                Ok(format!("ep_div({}, {})", left_str, right_str))
                            }
                        }
                        Op::Mod => {
                            if self.proven_div_spans.contains(&(expr.span.line, expr.span.col)) {
                                Ok(format!("(/* nonzero proven statically */ ep_mod_nonzero({}, {}))", left_str, right_str))
                            } else {
                                Ok(format!("ep_mod({}, {})", left_str, right_str))
                            }
                        }
                    }
                }
            }
            ExprNode::Comparison(left, op, right) => {
                let left_str = self.gen_expr(left, var_types)?;
                let right_str = self.gen_expr(right, var_types)?;
                
                let left_type = self.infer_type(left, var_types);
                let right_type = self.infer_type(right, var_types);
                let inferred_string = left_type == Type::Str || left_type == Type::DynStr
                    || right_type == Type::Str || right_type == Type::DynStr;
                let has_string_literal = matches!(&left.node, ExprNode::StringLiteral(_))
                    || matches!(&right.node, ExprNode::StringLiteral(_));
                let is_string = inferred_string || has_string_literal;
                // Check if comparing a string to integer 0 (null check pattern from try expressions)
                let right_is_zero = matches!(&right.node, ExprNode::Integer(0));
                let left_is_zero = matches!(&left.node, ExprNode::Integer(0));
                if is_string && (right_is_zero || left_is_zero) {
                    // Null check: use pointer comparison, not strcmp (strcmp(str, NULL) crashes)
                    let op_str = match op {
                        CompOp::Equals => "==",
                        CompOp::NotEquals => "!=",
                        _ => "==",
                    };
                    Ok(format!("({} {} {})", left_str, op_str, right_str))
                } else if is_string {
                    match op {
                        CompOp::Equals => {
                            Ok(format!("ep_str_equals({}, {})", left_str, right_str))
                        }
                        CompOp::NotEquals => {
                            Ok(format!("(!ep_str_equals({}, {}))", left_str, right_str))
                        }
                        _ => {
                            // Ordering comparisons — null-safe: if either is null, return 0 (false)
                            let cmp_op = match op {
                                CompOp::LessThan => "< 0",
                                CompOp::GreaterThan => "> 0",
                                CompOp::LessEqual => "<= 0",
                                CompOp::GreaterEqual => ">= 0",
                                _ => unreachable!(),
                            };
                            Ok(format!("((char*){l} && (char*){r} ? strcmp((char*){l}, (char*){r}) {cmp} : 0)",
                                l=left_str, r=right_str, cmp=cmp_op))
                        }
                    }
                } else if left_type == Type::Float || right_type == Type::Float {
                    // Unpack Float operands to IEEE-754 double so negative ordering,
                    // NaN != NaN, -0.0 == +0.0, and mixed Int/Float comparisons work properly.
                    let l_unpack = if left_type == Type::Float {
                        format!("ep_ll_to_double({})", left_str)
                    } else {
                        format!("(double)({})", left_str)
                    };
                    let r_unpack = if right_type == Type::Float {
                        format!("ep_ll_to_double({})", right_str)
                    } else {
                        format!("(double)({})", right_str)
                    };
                    let op_str = match op {
                        CompOp::Equals => "==",
                        CompOp::NotEquals => "!=",
                        CompOp::LessThan => "<",
                        CompOp::GreaterThan => ">",
                        CompOp::LessEqual => "<=",
                        CompOp::GreaterEqual => ">=",
                    };
                    Ok(format!("(({}) {} ({}))", l_unpack, op_str, r_unpack))
                } else {
                    match op {
                        CompOp::Equals => {
                            Ok(format!("{} == {}", left_str, right_str))
                        }
                        CompOp::NotEquals => {
                            Ok(format!("{} != {}", left_str, right_str))
                        }
                        _ => {
                            let op_str = match op {
                                CompOp::LessThan => "<",
                                CompOp::GreaterThan => ">",
                                CompOp::LessEqual => "<=",
                                CompOp::GreaterEqual => ">=",
                                _ => unreachable!(),
                            };
                            Ok(format!("{} {} {}", left_str, op_str, right_str))
                        }
                    }
                }
            }
            ExprNode::Logical(left, op, right) => {
                let left_str = self.gen_expr(left, var_types)?;
                let right_str = self.gen_expr(right, var_types)?;
                let op_str = match op {
                    LogicalOp::And => "&&",
                    LogicalOp::Or => "||",
                };
                Ok(format!("({} {} {})", left_str, op_str, right_str))
            }
            ExprNode::Call(name, args) => {
                // Static bounds-check elimination: proven in-bounds `get_list` / `set_list`
                if self.proven_bounds_spans.contains(&(expr.span.line, expr.span.col)) {
                    if name == "get_list" && args.len() == 2 {
                        let lst_c = self.gen_expr(&args[0], var_types)?;
                        let idx_c = self.gen_expr(&args[1], var_types)?;
                        let idx_simple = matches!(
                            args[1].node,
                            ExprNode::Identifier(_) | ExprNode::Integer(_) | ExprNode::Binary(_, _, _)
                        );
                        if idx_simple {
                            return Ok(format!(
                                "(/* bounds proven statically */ ((EpList*)({}))->data[{}])",
                                lst_c, idx_c
                            ));
                        } else {
                            let bid = self.contract_counter;
                            self.contract_counter += 1;
                            if self.current_fn_nogc {
                                return Ok(format!(
                                    "({{ /* bounds proven statically (zero-GC) */ long long _bp_l_{id} = {lst}; long long _bp_i_{id} = {idx}; ((EpList*)_bp_l_{id})->data[_bp_i_{id}]; }})",
                                    id = bid, lst = lst_c, idx = idx_c
                                ));
                            }
                            return Ok(format!(
                                "({{ /* bounds proven statically */ long long _bp_l_{id} = {lst}; ep_gc_push_root(&_bp_l_{id}); long long _bp_i_{id} = {idx}; long long _bp_r_{id} = ((EpList*)_bp_l_{id})->data[_bp_i_{id}]; ep_gc_pop_roots(1); _bp_r_{id}; }})",
                                id = bid, lst = lst_c, idx = idx_c
                            ));
                        }
                    } else if name == "set_list" && args.len() == 3 {
                        let lst_c = self.gen_expr(&args[0], var_types)?;
                        let idx_c = self.gen_expr(&args[1], var_types)?;
                        let val_c = self.gen_expr(&args[2], var_types)?;
                        let bid = self.contract_counter;
                        self.contract_counter += 1;
                        if self.current_fn_nogc {
                            return Ok(format!(
                                "({{ /* bounds proven statically (zero-GC) */ long long _bp_l_{id} = {lst}; long long _bp_i_{id} = {idx}; long long _bp_v_{id} = {val}; ((EpList*)_bp_l_{id})->data[_bp_i_{id}] = _bp_v_{id}; _bp_v_{id}; }})",
                                id = bid, lst = lst_c, idx = idx_c, val = val_c
                            ));
                        }
                        return Ok(format!(
                            "({{ /* bounds proven statically */ long long _bp_l_{id} = {lst}; ep_gc_push_root(&_bp_l_{id}); long long _bp_i_{id} = {idx}; long long _bp_v_{id} = {val}; ((EpList*)_bp_l_{id})->data[_bp_i_{id}] = _bp_v_{id}; ep_gc_write_barrier((void*)_bp_l_{id}, _bp_v_{id}); ep_gc_pop_roots(1); _bp_v_{id}; }})",
                            id = bid, lst = lst_c, idx = idx_c, val = val_c
                        ));
                    }
                }

                // In zero-GC mode, route list/map allocators & frees directly to deterministic ep_nogc_*
                if self.current_fn_nogc {
                    if name == "create_list" && args.is_empty() {
                        return Ok("ep_nogc_create_list()".to_string());
                    }
                    if name == "create_map" && args.is_empty() {
                        return Ok("ep_nogc_create_map()".to_string());
                    }
                    if name == "free_list" && args.len() == 1 {
                        let a0 = self.gen_expr(&args[0], var_types)?;
                        return Ok(format!("ep_nogc_drop_list({})", a0));
                    }
                    if name == "free_map" && args.len() == 1 {
                        let a0 = self.gen_expr(&args[0], var_types)?;
                        return Ok(format!("ep_nogc_drop_map({})", a0));
                    }
                    if (name == "concat" || name == "ep_join_text") && args.len() == 2 {
                        let a0 = self.gen_expr(&args[0], var_types)?;
                        let a1 = self.gen_expr(&args[1], var_types)?;
                        return Ok(format!(
                            "(long long)ep_nogc_concat_str((const char*)({}), (const char*)({}))",
                            a0, a1
                        ));
                    }
                }

                // F-string interpolation of a Float: ep_auto_to_string would print
                // the double's raw bits as an integer, so route to the float
                // formatter (same %.15g as `display`).
                if name == "ep_auto_to_string" && args.len() == 1
                    && self.infer_type(&args[0], var_types) == Type::Float
                {
                    let inner = self.gen_expr(&args[0], var_types)?;
                    return Ok(format!("ep_float_to_string({})", inner));
                }

                let mut args_str = Vec::new();
                for arg in args {
                    args_str.push(self.gen_expr(arg, var_types)?);
                }

                // For multi-argument calls, evaluate arguments strictly left-to-right into
                // GC-rooted temporaries (skipped in zero-GC mode where GC is disabled).
                let use_rooted_temps = args_str.len() >= 2 && !self.current_fn_nogc;
                let call_id = if use_rooted_temps {
                    let id = self.spawn_index;
                    self.spawn_index += 1;
                    id
                } else {
                    0
                };
                let effective_args: Vec<String> = if use_rooted_temps {
                    (0..args_str.len()).map(|i| format!("_ca_{}_{}", call_id, i)).collect()
                } else {
                    args_str.clone()
                };

                let mut formatted_args = Vec::new();
                for (i, arg_val) in effective_args.iter().enumerate() {
                    let casted = match name.as_str() {
                        "read_file_content" | "string_length" | "display_string" | "screen_write" | "run_command" | "ep_md5" | "ep_sha256" | "ep_net_connect" if i == 0 => {
                            format!("(char*){}", arg_val)
                        }
                        "get_character" | "substring" | "string_to_list" if i == 0 => {
                            format!("(char*){}", arg_val)
                        }
                        "write_file_content" => {
                            if i == 0 || i == 1 {
                                format!("(char*){}", arg_val)
                            } else {
                                arg_val.clone()
                            }
                        }
                        "ep_net_send" if i == 1 => {
                            format!("(char*){}", arg_val)
                        }
                        _ => {
                            if let Some(pts) = self.func_param_types.get(name) {
                                if let Some(Type::TraitObj(tname)) = pts.get(i) {
                                    match self.infer_type(&args[i], var_types) {
                                        Type::Struct(ref sn) | Type::Enum(ref sn) => {
                                            let mk = if self.current_fn_nogc { "ep_nogc_make_trait_obj" } else { "ep_make_trait_obj" };
                                            format!("{}({}, (long long)&_ep_vt_{}_{})", mk, arg_val, Self::mangle_c_ident(tname), Self::mangle_c_ident(sn))
                                        }
                                        _ => arg_val.clone(),
                                    }
                                } else {
                                    arg_val.clone()
                                }
                            } else {
                                arg_val.clone()
                            }
                        }
                    };
                    formatted_args.push(casted);
                }

                let safe_name = Self::sanitize_c_name(name);
                let call_str = format!("{}({})", safe_name, formatted_args.join(", "));
                
                // Check if this is a closure call (variable holding a function pointer)
                let final_call_expr = if let Some(c_func_name) = self.closure_c_names.get(name).cloned() {
                    // Direct call to a known closure — pass env from its EpClosure struct
                    let joined = formatted_args.join(", ");
                    let env_arg = format!("(long long)((EpClosure*){})->env", safe_name);
                    if joined.is_empty() {
                        format!("{}({})", c_func_name, env_arg)
                    } else {
                        format!("{}({}, {})", c_func_name, env_arg, joined)
                    }
                } else if var_types.contains_key(name) && !self.func_return_types.contains_key(name) {
                    // Indirect call through a variable — could be an EpClosure or a raw fn ptr
                    // Use magic number dispatch to handle both
                    let n_args = args.len();
                    let mut env_arg_types = vec!["long long".to_string()]; // env param
                    for _ in 0..n_args { env_arg_types.push("long long".to_string()); }
                    let closure_fn_type = format!("long long(*)({})", env_arg_types.join(", "));

                    let mut raw_arg_types: Vec<String> = Vec::new();
                    for _ in 0..n_args { raw_arg_types.push("long long".to_string()); }
                    let raw_fn_type = format!("long long(*)({})", if raw_arg_types.is_empty() { "void".to_string() } else { raw_arg_types.join(", ") });

                    let joined = formatted_args.join(", ");
                    let closure_call = if joined.is_empty() {
                        format!("(({})_cl->fn_ptr)((long long)_cl->env)", closure_fn_type)
                    } else {
                        format!("(({})_cl->fn_ptr)((long long)_cl->env, {})", closure_fn_type, joined)
                    };
                    let raw_call = if joined.is_empty() {
                        format!("(({}){})()", raw_fn_type, safe_name)
                    } else {
                        format!("(({}){safe_name})({})", raw_fn_type, joined, safe_name = safe_name)
                    };

                    format!(
                        "({{ long long _fv = {sv}; EpClosure* _cl = (EpClosure*)_fv; (_fv != 0 && _cl->magic == EP_CLOSURE_MAGIC) ? {cl_call} : {raw_call}; }})",
                        sv = safe_name, cl_call = closure_call, raw_call = raw_call
                    )
                } else {
                    match name.as_str() {
                        "read_file_content" | "get_argument" | "substring" | "string_from_list" | "ep_net_recv" | "ep_md5" | "ep_sha256" => {
                            format!("(long long){}", call_str)
                        }
                        _ => call_str,
                    }
                };

                let moved_vars = if self.current_fn_nogc {
                    self.current_fn_drop_plan
                        .as_ref()
                        .and_then(|p| p.moved_vars_at_call.get(&(expr.span.line, expr.span.col)))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

                if use_rooted_temps {
                    let mut parts = Vec::new();
                    parts.push("({".to_string());
                    for (i, raw_expr) in args_str.iter().enumerate() {
                        parts.push(format!(" long long _ca_{id}_{i} = {expr}; ep_gc_push_root(&_ca_{id}_{i});", id = call_id, i = i, expr = raw_expr));
                    }
                    parts.push(format!(" long long _cr_{id} = {call}; ep_gc_pop_roots({n}); _cr_{id}; }})", id = call_id, call = final_call_expr, n = args_str.len()));
                    Ok(parts.join(""))
                } else if !moved_vars.is_empty() {
                    let mid = self.contract_counter;
                    self.contract_counter += 1;
                    let mut nulls = String::new();
                    for mv in &moved_vars {
                        nulls.push_str(&format!(" {} = 0;", Self::sanitize_c_name(mv)));
                    }
                    Ok(format!(
                        "({{ long long _mcr_{id} = {call};{nulls} _mcr_{id}; }})",
                        id = mid, call = final_call_expr, nulls = nulls
                    ))
                } else {
                    Ok(final_call_expr)
                }
            }
            ExprNode::Channel => Ok("create_channel()".to_string()),
            ExprNode::Receive(chan) => {
                let chan_str = self.gen_expr(chan, var_types)?;
                Ok(format!("receive_channel({})", chan_str))
            }
            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => self.gen_expr(inner, var_types),
            ExprNode::FieldAccess(obj, field_name) => {
                let obj_str = self.gen_expr(obj, var_types)?;
                let obj_type = self.infer_type(obj, var_types);
                if let Type::Struct(struct_name) = obj_type {
                    // Null pointer protection: check before dereferencing
                    Ok(format!(
                        "({{ long long _fap = {}; if (_fap == 0) {{ fprintf(stderr, \"Error: Null pointer when accessing field '{}' on '{}'\\n\"); exit(1); }} ((EpStruct_{}*)(_fap))->{}; }})",
                        obj_str, field_name, struct_name, Self::mangle_c_ident(&struct_name), Self::mangle_c_ident(field_name)
                    ))
                } else {
                    let var_name = if let ExprNode::Identifier(n) = &obj.node { n.clone() } else { "?".to_string() };
                    Err(format!("Field access '.{}' on non-struct variable '{}' (type: {:?}) at line {}:{}. Add a type annotation like 'with {} as StructName'",
                        field_name, var_name, obj_type, expr.span.line, expr.span.col, var_name))
                }
            }
            ExprNode::StructCreate(struct_name, fields) => {
                let c_name = format!("EpStruct_{}", Self::mangle_c_ident(struct_name));
                let sc_id = self.spawn_index;
                self.spawn_index += 1;
                let sd_opt = self.struct_defs.get(struct_name).cloned();
                let total_fields = sd_opt.as_ref().map(|sd| sd.fields.len()).unwrap_or(fields.len());

                let mut lines = Vec::new();
                lines.push("({".to_string());
                if self.current_fn_nogc {
                    lines.push(format!("    {}* _s_{} = ({}*)ep_nogc_alloc_obj(sizeof({}));", c_name, sc_id, c_name, c_name));
                    lines.push(format!("    long long _sr_{} = (long long)_s_{};", sc_id, sc_id));
                } else {
                    // Zero-init and register with GC BEFORE evaluating field initializers,
                    // keeping the struct rooted on the shadow stack so earlier fields survive
                    // any GC triggered while evaluating later fields.
                    lines.push(format!("    {}* _s_{} = ({}*)calloc(1, sizeof({}));", c_name, sc_id, c_name, c_name));
                    lines.push(format!("    ep_gc_register_fields(_s_{}, EP_OBJ_STRUCT, {});", sc_id, total_fields));
                    lines.push(format!("    long long _sr_{} = (long long)_s_{};", sc_id, sc_id));
                    lines.push(format!("    ep_gc_push_root(&_sr_{});", sc_id));
                }
                
                let provided: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                
                for (fname, fexpr) in fields {
                    let c_fname = Self::mangle_c_ident(fname);
                    let fval = self.gen_expr(fexpr, var_types)?;
                    let field_ann = sd_opt.as_ref()
                        .and_then(|sd| sd.fields.iter().find(|(n, _, _)| n == fname))
                        .map(|(_, ft, _)| ft);
                    let is_float = field_ann.is_some_and(|ft| matches!(ft, TypeAnnotation::Float));
                    let is_dynstr = field_ann.is_some_and(|ft| matches!(ft, TypeAnnotation::DynStr));
                    if self.current_fn_nogc {
                        let effective_fval = if is_dynstr && matches!(fexpr.node, ExprNode::StringLiteral(_)) {
                            format!("(long long)ep_nogc_alloc_str((const char*)({}))", fval)
                        } else {
                            fval
                        };
                        lines.push(format!("    _s_{}->{} = (long long)({});", sc_id, c_fname, effective_fval));
                        if let ExprNode::Identifier(src) = &fexpr.node {
                            if self.current_fn_drop_plan.as_ref().is_some_and(|p| p.owned_vars.contains_key(src)) {
                                lines.push(format!("    {} = 0;", Self::sanitize_c_name(src)));
                            }
                        }
                    } else if is_float {
                        lines.push(format!("    _s_{}->{} = {};", sc_id, c_fname, fval));
                    } else {
                        lines.push(format!("    {{ long long _fv = {}; _s_{}->{} = _fv; ep_gc_write_barrier(_s_{}, _fv); }}", fval, sc_id, c_fname, sc_id));
                    }
                }
                
                if let Some(ref sd) = sd_opt {
                    for (fname, ftype, default_expr) in &sd.fields {
                        if !provided.contains(&fname.as_str()) {
                            let c_fname = Self::mangle_c_ident(fname);
                            if let Some(def_expr) = default_expr {
                                let def_val = self.gen_expr(def_expr, var_types)?;
                                if self.current_fn_nogc || matches!(ftype, TypeAnnotation::Float) {
                                    lines.push(format!("    _s_{}->{} = {};", sc_id, c_fname, def_val));
                                } else {
                                    lines.push(format!("    {{ long long _fv = {}; _s_{}->{} = _fv; ep_gc_write_barrier(_s_{}, _fv); }}", def_val, sc_id, c_fname, sc_id));
                                }
                            } else {
                                match ftype {
                                    TypeAnnotation::DynStr if self.current_fn_nogc => {
                                        lines.push(format!("    _s_{}->{} = (long long)ep_nogc_alloc_str(\"\");", sc_id, c_fname));
                                    }
                                    TypeAnnotation::Str | TypeAnnotation::DynStr => {
                                        lines.push(format!("    _s_{}->{} = (long long)\"\";", sc_id, c_fname));
                                    }
                                    TypeAnnotation::List => {
                                        if self.current_fn_nogc {
                                            lines.push(format!("    _s_{}->{} = ep_nogc_create_list();", sc_id, c_fname));
                                        } else {
                                            lines.push(format!("    {{ long long _fv = create_list(); _s_{}->{} = _fv; ep_gc_write_barrier(_s_{}, _fv); }}", sc_id, c_fname, sc_id));
                                        }
                                    }
                                    _ => {
                                        lines.push(format!("    _s_{}->{} = 0;", sc_id, c_fname));
                                    }
                                }
                            }
                        }
                    }
                }
                
                if !self.current_fn_nogc {
                    lines.push("    ep_gc_pop_roots(1);".to_string());
                }
                lines.push(format!("    _sr_{};", sc_id));
                lines.push("})".to_string());
                Ok(lines.join("\n"))
            }
            ExprNode::EnumCreate(enum_name, variant_name, args) => {
                let resolved_enum = if enum_name.is_empty() {
                    self.variant_to_enum.get(variant_name).cloned().unwrap_or_default()
                } else {
                    enum_name.clone()
                };
                let mut args_str = Vec::new();
                for arg in args {
                    args_str.push(self.gen_expr(arg, var_types)?);
                }
                if self.current_fn_nogc {
                    let ec_id = self.spawn_index;
                    self.spawn_index += 1;
                    let mut parts = vec!["({".to_string()];
                    let mut names = Vec::new();
                    for (i, a) in args_str.iter().enumerate() {
                        let tmp = format!("_ea_{}_{}", ec_id, i);
                        parts.push(format!(" long long {} = (long long)({});", tmp, a));
                        if let ExprNode::Identifier(src) = &args[i].node {
                            if self.current_fn_drop_plan.as_ref().is_some_and(|p| p.owned_vars.contains_key(src)) {
                                parts.push(format!(" {} = 0;", Self::sanitize_c_name(src)));
                            }
                        }
                        names.push(tmp);
                    }
                    parts.push(format!(
                        " long long _er_{} = create_nogc_{}_{}({}); _er_{}; }})",
                        ec_id,
                        Self::mangle_c_ident(&resolved_enum),
                        Self::mangle_c_ident(variant_name),
                        names.join(", "),
                        ec_id
                    ));
                    Ok(parts.join(""))
                } else if args_str.len() >= 2 {
                    let ec_id = self.spawn_index;
                    self.spawn_index += 1;
                    let mut parts = vec!["({".to_string()];
                    let mut names = Vec::new();
                    for (i, a) in args_str.iter().enumerate() {
                        let tmp = format!("_ea_{}_{}", ec_id, i);
                        parts.push(format!(" long long {} = {}; ep_gc_push_root(&{});", tmp, a, tmp));
                        names.push(tmp);
                    }
                    parts.push(format!(" long long _er_{} = create_{}_{}({}); ep_gc_pop_roots({}); _er_{}; }})",
                        ec_id, Self::mangle_c_ident(&resolved_enum), Self::mangle_c_ident(variant_name), names.join(", "), args_str.len(), ec_id));
                    Ok(parts.join(""))
                } else {
                    Ok(format!("create_{}_{}({})", Self::mangle_c_ident(&resolved_enum), Self::mangle_c_ident(variant_name), args_str.join(", ")))
                }
            }
            ExprNode::MethodCall(obj, method_name, args) => {
                let obj_str = self.gen_expr(obj, var_types)?;
                let obj_type = self.infer_type(obj, var_types);
                if let Type::TraitObj(ref trait_name) = obj_type {
                    let mut extra_args = Vec::new();
                    for arg in args {
                        extra_args.push(self.gen_expr(arg, var_types)?);
                    }
                    let tc_id = self.spawn_index;
                    self.spawn_index += 1;
                    let c_tn = Self::mangle_c_ident(trait_name);
                    let c_mn = Self::mangle_c_ident(method_name);
                    let call_args = if extra_args.is_empty() {
                        format!("_to_{}->data", tc_id)
                    } else {
                        format!("_to_{}->data, {}", tc_id, extra_args.join(", "))
                    };
                    return Ok(format!(
                        "({{ EpTraitObj* _to_{id} = (EpTraitObj*)({obj}); ((EpVTable_{tn}*)_to_{id}->vtable)->{mn}({args}); }})",
                        id = tc_id, obj = obj_str, tn = c_tn, mn = c_mn, args = call_args
                    ));
                }
                let struct_name = match &obj_type {
                    Type::Struct(s) => s.clone(),
                    Type::Enum(e) => e.clone(),
                    _ => {
                        let var_name = if let ExprNode::Identifier(n) = &obj.node { n.clone() } else { "?".to_string() };
                        return Err(format!("Method '.{}()' called on non-struct/enum variable '{}' (type: {:?}) at line {}:{}",
                            method_name, var_name, obj_type, expr.span.line, expr.span.col));
                    }
                };
                let mut all_args = vec![obj_str];
                for arg in args {
                    all_args.push(self.gen_expr(arg, var_types)?);
                }
                let c_sn = Self::mangle_c_ident(&struct_name);
                let c_mn = Self::mangle_c_ident(method_name);
                if all_args.len() >= 2 && !self.current_fn_nogc {
                    let mc_id = self.spawn_index;
                    self.spawn_index += 1;
                    let mut parts = vec!["({".to_string()];
                    let mut names = Vec::new();
                    for (i, a) in all_args.iter().enumerate() {
                        let tmp = format!("_ma_{}_{}", mc_id, i);
                        parts.push(format!(" long long {} = {}; ep_gc_push_root(&{});", tmp, a, tmp));
                        names.push(tmp);
                    }
                    parts.push(format!(" long long _mr_{} = {}__{}({}); ep_gc_pop_roots({}); _mr_{}; }})",
                        mc_id, c_sn, c_mn, names.join(", "), all_args.len(), mc_id));
                    Ok(parts.join(""))
                } else {
                    Ok(format!("{}__{}({})", c_sn, c_mn, all_args.join(", ")))
                }
            }
            ExprNode::UnaryNot(inner) => {
                let inner_str = self.gen_expr(inner, var_types)?;
                Ok(format!("(!({}))", inner_str))
            }
            ExprNode::UnaryNeg(inner) => {
                let inner_str = self.gen_expr(inner, var_types)?;
                let it = self.infer_type(inner, var_types);
                if it == Type::Float {
                    Ok(format!("({{ double _un = -ep_ll_to_double({}); ep_double_to_ll(_un); }})", inner_str))
                } else {
                    Ok(format!("(-({}))", inner_str))
                }
            }
            ExprNode::TryExpr(inner) => {
                let inner_str = self.gen_expr(inner, var_types)?;
                let try_id = self.spawn_index;
                self.spawn_index += 1;
                let inner_type = self.infer_type(inner, var_types);
                
                // If the inner expression returns an Enum (Result-style), do proper unwrapping
                if let Type::Enum(ref enum_name) = inner_type {
                    if let Some(ed) = self.enum_defs.get(enum_name).cloned() {
                        // Convention: first variant is the "success" variant (Ok),
                        // second variant is the "error" variant (Error) that gets propagated
                        if ed.variants.len() >= 2 {
                            return Ok(format!(
                                "({{ \
                                    long long _try_enum_{id} = {inner}; \
                                    EpEnum_{ename}* _try_ptr_{id} = (EpEnum_{ename}*)_try_enum_{id}; \
                                    if (_try_ptr_{id}->tag != EP_TAG_{ename}_{ok_variant}) {{ \
                                        ret_val = _try_enum_{id}; \
                                        goto L_cleanup; \
                                    }} \
                                    _try_ptr_{id}->data0; \
                                }})",
                                id = try_id,
                                inner = inner_str,
                                ename = Self::mangle_c_ident(enum_name),
                                ok_variant = Self::mangle_c_ident(&ed.variants[0].0),
                            ));
                        }
                    }
                }
                
                // Fallback: non-enum try — nestable, thread-local setjmp/longjmp crash guard
                // that restores the GC shadow-stack pointer on caught signals.
                let zero_val = match inner_type {
                    Type::Str | Type::DynStr | Type::RefStr => "(long long)\"\"",
                    _ => "0",
                };
                Ok(format!(
                    "({{ jmp_buf _prev_try_buf_{id}; memcpy(&_prev_try_buf_{id}, &ep_try_buf, sizeof(jmp_buf)); \
                    int _prev_try_act_{id} = ep_try_active; \
                    volatile int _try_sp_{id} = ep_gc_root_sp; \
                    volatile long long _try_r_{id} = {zero}; \
                    if (setjmp(ep_try_buf) == 0) {{ \
                        ep_try_active = 1; \
                        _try_r_{id} = {inner}; \
                        ep_try_active = _prev_try_act_{id}; \
                    }} else {{ \
                        ep_gc_restore_root_sp(_try_sp_{id}); \
                        ep_try_active = _prev_try_act_{id}; \
                        _try_r_{id} = {zero}; \
                    }} \
                    memcpy(&ep_try_buf, &_prev_try_buf_{id}, sizeof(jmp_buf)); \
                    _try_r_{id}; }})",
                    id = try_id,
                    inner = inner_str,
                    zero = zero_val
                ))
            }
            ExprNode::Await(inner) => {
                if self.is_async_func {
                    self.await_counter += 1;
                    Ok(format!("(args->awaited_fut_{} ? args->awaited_fut_{}->value : 0)", self.await_counter, self.await_counter))
                } else {
                    let inner_str = self.gen_expr(inner, var_types)?;
                    Ok(format!("ep_await_future((EpFuture*){})", inner_str))
                }
            }
            ExprNode::Closure(params, body) => {
                // Generate a static closure function
                // Use pre-registered name if this closure is being assigned to a named variable
                let closure_name = if let Some(var_name) = self.pending_closure_name.take() {
                    let base = self.closure_c_names.get(&var_name)
                        .cloned()
                        .unwrap_or_else(|| format!("_ep_closure_{}", Self::sanitize_c_name(&var_name)));
                    // Every emission gets a globally unique C name: the same variable
                    // name in two functions (or the same closure duplicated by loop
                    // unrolling) must not produce colliding function definitions.
                    let unique = if self.emitted_closure_names.contains(&base) {
                        loop {
                            let candidate = format!("{}_{}", base, self.spawn_index);
                            self.spawn_index += 1;
                            if !self.emitted_closure_names.contains(&candidate) {
                                break candidate;
                            }
                        }
                    } else {
                        base
                    };
                    self.emitted_closure_names.insert(unique.clone());
                    // Later call sites resolve through this map, so point the
                    // variable at the name we actually emitted.
                    self.closure_c_names.insert(var_name, unique.clone());
                    unique
                } else {
                    let name = format!("_ep_closure_{}", self.spawn_index);
                    self.spawn_index += 1;
                    self.emitted_closure_names.insert(name.clone());
                    name
                };

                // Detect captured variables: identifiers in body that exist in outer
                // var_types but are NOT closure parameters and NOT known functions
                let param_set: std::collections::HashSet<&String> = params.iter().collect();
                let mut captured: Vec<String> = Vec::new();
                let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
                Self::collect_identifiers_in_stmts(body, &mut |ident| {
                    if !param_set.contains(ident)
                        && !seen.contains(ident)
                        && var_types.contains_key(ident)
                        && !self.func_return_types.contains_key(ident)
                        && ident != "ret_val"
                    {
                        captured.push(ident.clone());
                        seen.insert(ident.clone());
                    }
                });

                // Build parameter list: _ep_env (first), then explicit params
                let mut c_params: Vec<String> = vec!["long long _ep_env".to_string()];
                for p in params.iter() {
                    c_params.push(format!("long long {}", Self::sanitize_c_name(p)));
                }
                let c_param_str = c_params.join(", ");

                let n_captures = captured.len();

                // Store captures for this closure so call sites can pass them
                self.closure_captures.insert(closure_name.clone(), captured.clone());

                // Generate the closure body using buffer swapping
                // Start with a COPY of outer scope's var_types so closures can reference
                // outer variables (including other closures)
                let mut closure_var_types = var_types.clone();
                for p in params {
                    closure_var_types.insert(p.clone(), Type::Int);
                }

                // Generate closure body into a fresh buffer
                let saved_out = std::mem::take(&mut self.out);

                self.out.push_str(&format!("long long {}({}) {{\n", closure_name, c_param_str));
                self.out.push_str("    long long ret_val = 0;\n    int _ep_saved_root_sp = ep_gc_root_sp;\n");

                // Unpack captured variables from _ep_env array and root them
                for (i, cap) in captured.iter().enumerate() {
                    let safe_cap = Self::sanitize_c_name(cap);
                    self.out.push_str(&format!("    long long {} = ((long long*)_ep_env)[{}];\n", safe_cap, i));
                    self.out.push_str(&format!("    ep_gc_push_root(&{});\n", safe_cap));
                }
                for p in params {
                    let safe_p = Self::sanitize_c_name(p);
                    self.out.push_str(&format!("    ep_gc_push_root(&{});\n", safe_p));
                }

                // Declare and root local variables in the closure body
                // (variables defined by set/for-each that aren't params or captures)
                let mut body_var_types = HashMap::new();
                self.collect_var_types(body, &mut body_var_types);
                let mut sorted_body_vars: Vec<&String> = body_var_types.keys().collect();
                sorted_body_vars.sort();
                for var_name in &sorted_body_vars {
                    let safe = Self::sanitize_c_name(var_name);
                    let is_param = params.iter().any(|p| p == *var_name);
                    let is_capture = captured.iter().any(|c| c == *var_name);
                    if !is_param && !is_capture && *var_name != "ret_val" {
                        self.out.push_str(&format!("    long long {} = 0;\n", safe));
                        self.out.push_str(&format!("    ep_gc_push_root(&{});\n", safe));
                    }
                }

                let saved_cl_boxed = self.boxed_cell_vars.clone();
                for p in params {
                    self.boxed_cell_vars.remove(p);
                }
                for var_name in &sorted_body_vars {
                    let is_param = params.iter().any(|p| p == *var_name);
                    let is_capture = captured.iter().any(|c| c == *var_name);
                    if !is_param && !is_capture && *var_name != "ret_val" {
                        self.boxed_cell_vars.remove(*var_name);
                    }
                }
                for stmt in body {
                    self.gen_statement(stmt, &closure_var_types)?;
                }
                self.boxed_cell_vars = saved_cl_boxed;
                self.out.push_str("L_cleanup:\n");
                self.out.push_str("    if (ep_gc_root_sp != _ep_saved_root_sp) ep_gc_restore_root_sp(_ep_saved_root_sp);\n");
                self.out.push_str("    return ret_val;\n");
                self.out.push_str("}\n\n");

                // Insert closure function at the bodies marker (after runtime defs and forward decls)
                let closure_code = std::mem::take(&mut self.out);
                let bodies_marker = "/* EP_CLOSURE_BODIES */\n";
                if let Some(marker_pos) = saved_out.find(bodies_marker) {
                    let insert_pos = marker_pos + bodies_marker.len();
                    let (before, after) = saved_out.split_at(insert_pos);
                    self.out = format!("{}{}{}", before, closure_code, after);
                } else {
                    // Fallback: append closure before current content
                    self.out = closure_code + &saved_out;
                }

                // Return a GC-registered EpClosure struct with captures packed in env[]
                // so the GC traces all captured heap references across collections.
                let cl_id = self.spawn_index;
                self.spawn_index += 1;
                let mut create_parts = Vec::new();
                if self.current_fn_nogc {
                    create_parts.push(format!(
                        "({{ EpClosure* _cl_{0} = (EpClosure*)ep_nogc_alloc_obj(sizeof(EpClosure) + {1} * sizeof(long long)); _cl_{0}->magic = EP_CLOSURE_MAGIC; _cl_{0}->fn_ptr = (long long){2};",
                        cl_id, n_captures, closure_name
                    ));
                    for (i, cap) in captured.iter().enumerate() {
                        create_parts.push(format!(" _cl_{}->env[{}] = {};", cl_id, i, Self::sanitize_c_name(cap)));
                    }
                    create_parts.push(format!(" (long long)_cl_{0}; }})", cl_id));
                } else {
                    create_parts.push(format!(
                        "({{ EpClosure* _cl_{0} = (EpClosure*)calloc(1, sizeof(EpClosure) + {1} * sizeof(long long)); _cl_{0}->magic = EP_CLOSURE_MAGIC; _cl_{0}->fn_ptr = (long long){2};",
                        cl_id, n_captures, closure_name
                    ));
                    for (i, cap) in captured.iter().enumerate() {
                        create_parts.push(format!(" _cl_{}->env[{}] = {};", cl_id, i, Self::sanitize_c_name(cap)));
                    }
                    create_parts.push(format!(" ep_gc_register_fields(_cl_{0}, EP_OBJ_CLOSURE, {1}); (long long)_cl_{0}; }})", cl_id, n_captures));
                }
                Ok(create_parts.join(""))
            }
            ExprNode::ListLiteral(elements) => {
                // Generate a uniquely named list literal; zero-GC mode uses ep_nogc_create_list()
                // with zero GC root pushes.
                let ll_id = self.spawn_index;
                self.spawn_index += 1;
                let mut parts = Vec::new();
                if self.current_fn_nogc {
                    parts.push(format!("({{ long long _ll_{0} = ep_nogc_create_list();", ll_id));
                } else {
                    parts.push(format!("({{ long long _ll_{0} = create_list(); ep_gc_push_root(&_ll_{0});", ll_id));
                }
                for elem in elements {
                    let elem_str = self.gen_expr(elem, var_types)?;
                    let elem_type = self.infer_type(elem, var_types);
                    let cast = match elem_type {
                        Type::Str | Type::DynStr => format!("(long long){}", elem_str),
                        _ => elem_str,
                    };
                    parts.push(format!(" append_list(_ll_{}, {});", ll_id, cast));
                    if self.current_fn_nogc {
                        if let ExprNode::Identifier(src) = &elem.node {
                            if self.current_fn_drop_plan.as_ref().is_some_and(|p| p.owned_vars.contains_key(src)) {
                                parts.push(format!(" {} = 0;", Self::sanitize_c_name(src)));
                            }
                        }
                    }
                }
                if self.current_fn_nogc {
                    parts.push(format!(" _ll_{}; }})", ll_id));
                } else {
                    parts.push(format!(" ep_gc_pop_roots(1); _ll_{}; }})", ll_id));
                }
                Ok(parts.join(""))
            }
            ExprNode::MapLiteral(entries) => {
                let ml_id = self.spawn_index;
                self.spawn_index += 1;
                let mut parts = Vec::new();
                if self.current_fn_nogc {
                    parts.push(format!("({{ long long _ml_{0} = ep_nogc_create_map();", ml_id));
                } else {
                    parts.push(format!("({{ long long _ml_{0} = create_map(); ep_gc_push_root(&_ml_{0});", ml_id));
                }
                for (k, v) in entries {
                    let k_str = self.gen_expr(k, var_types)?;
                    let v_str = self.gen_expr(v, var_types)?;
                    parts.push(format!(" map_insert(_ml_{}, (long long)({}), (long long)({}));", ml_id, k_str, v_str));
                    if self.current_fn_nogc {
                        if let ExprNode::Identifier(src) = &v.node {
                            if self.current_fn_drop_plan.as_ref().is_some_and(|p| p.owned_vars.contains_key(src)) {
                                parts.push(format!(" {} = 0;", Self::sanitize_c_name(src)));
                            }
                        }
                    }
                }
                if self.current_fn_nogc {
                    parts.push(format!(" _ml_{}; }})", ml_id));
                } else {
                    parts.push(format!(" ep_gc_pop_roots(1); _ml_{}; }})", ml_id));
                }
                Ok(parts.join(""))
            }
            ExprNode::Old(inner) => {
                let key = crate::mir::fmt_expr(inner);
                if let Some(c_var) = self.old_bindings.get(&key).cloned() {
                    Ok(c_var)
                } else {
                    self.gen_expr(inner, var_types)
                }
            }
            ExprNode::Hole(_) => Ok("0LL".to_string()),
            ExprNode::ForAll { var, domain, body } | ExprNode::Exists { var, domain, body } => {
                let is_forall = matches!(expr.node, ExprNode::ForAll { .. });
                let qid = self.contract_counter;
                self.contract_counter += 1;
                let ok_var = format!("_ep_qok_{}", qid);
                let qvar_c = Self::sanitize_c_name(var);
                let mut inner_types = var_types.clone();
                inner_types.insert(var.clone(), Type::Int);
                let body_c = self.gen_expr(body, &inner_types)?;
                let init = if is_forall { "1LL" } else { "0LL" };
                let check = if is_forall {
                    format!("if (!({})) {{ {} = 0LL; break; }}", body_c, ok_var)
                } else {
                    format!("if ({}) {{ {} = 1LL; break; }}", body_c, ok_var)
                };
                match domain {
                    crate::ast::QuantDomain::Range(lo, hi) => {
                        let lo_c = self.gen_expr(lo, var_types)?;
                        let hi_c = self.gen_expr(hi, var_types)?;
                        Ok(format!(
                            "({{ long long {} = {}; for (long long {} = ({}); {} < ({}); {}++) {{ {} }} {}; }})",
                            ok_var, init, qvar_c, lo_c, qvar_c, hi_c, qvar_c, check, ok_var
                        ))
                    }
                    crate::ast::QuantDomain::List(xs) => {
                        let xs_c = self.gen_expr(xs, var_types)?;
                        let lvar = format!("_ep_ql_{}", qid);
                        let ivar = format!("_ep_qi_{}", qid);
                        Ok(format!(
                            "({{ long long {} = {}; EpList* {} = (EpList*)({}); for (long long {} = 0; {} && {} < {}->length; {}++) {{ long long {} = {}->data[{}]; {} }} {}; }})",
                            ok_var, init, lvar, xs_c, ivar, lvar, ivar, lvar, ivar, qvar_c, lvar, ivar, check, ok_var
                        ))
                    }
                }
            }
        }
    }
}

// ========== Closure capture helpers ==========

impl Codegen {
    /// Walk statements and call `callback` with each identifier found
    fn collect_identifiers_in_stmts(stmts: &[Stmt], callback: &mut dyn FnMut(&String)) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Set(_, expr, _)
                | StmtNode::ExprStmt(expr)
                | StmtNode::Return(expr)
                | StmtNode::Display(expr)
                | StmtNode::MatchGuard(expr)
                | StmtNode::Requires(expr)
                | StmtNode::Ensures(expr)
                | StmtNode::Invariant(expr)
                | StmtNode::Decreases(expr)
                | StmtNode::Assert(expr)
                | StmtNode::GhostSet(_, expr, _) => {
                    Self::collect_identifiers_in_expr(expr, callback);
                }
                StmtNode::UseLemma(_, args) => {
                    for a in args { Self::collect_identifiers_in_expr(a, callback); }
                }
                StmtNode::FieldSet(obj, _, val) => {
                    Self::collect_identifiers_in_expr(obj, callback);
                    Self::collect_identifiers_in_expr(val, callback);
                }
                StmtNode::If(cond, then_b, else_b) => {
                    Self::collect_identifiers_in_expr(cond, callback);
                    Self::collect_identifiers_in_stmts(then_b, callback);
                    if let Some(eb) = else_b {
                        Self::collect_identifiers_in_stmts(eb, callback);
                    }
                }
                StmtNode::RepeatWhile(cond, body) => {
                    Self::collect_identifiers_in_expr(cond, callback);
                    Self::collect_identifiers_in_stmts(body, callback);
                }
                StmtNode::ForEach(_, iter, body) => {
                    Self::collect_identifiers_in_expr(iter, callback);
                    Self::collect_identifiers_in_stmts(body, callback);
                }
                StmtNode::Match(expr, arms) => {
                    Self::collect_identifiers_in_expr(expr, callback);
                    for (_, _, body) in arms {
                        Self::collect_identifiers_in_stmts(body, callback);
                    }
                }
                StmtNode::Spawn(_, args) => {
                    for a in args { Self::collect_identifiers_in_expr(a, callback); }
                }
                StmtNode::Send(a, b) => {
                    Self::collect_identifiers_in_expr(a, callback);
                    Self::collect_identifiers_in_expr(b, callback);
                }
                StmtNode::Break | StmtNode::Continue => {}
            }
        }
    }

    /// Walk an expression and call `callback` with each identifier found
    fn collect_identifiers_in_expr(expr: &Expr, callback: &mut dyn FnMut(&String)) {
        match &expr.node {
            ExprNode::Identifier(name) => callback(name),
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                Self::collect_identifiers_in_expr(l, callback);
                Self::collect_identifiers_in_expr(r, callback);
            }
            ExprNode::Call(_, args) | ExprNode::EnumCreate(_, _, args) => {
                for a in args { Self::collect_identifiers_in_expr(a, callback); }
            }
            ExprNode::UnaryNot(inner) | ExprNode::UnaryNeg(inner) | ExprNode::TryExpr(inner) | ExprNode::Await(inner)
            | ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) | ExprNode::Receive(inner) => {
                Self::collect_identifiers_in_expr(inner, callback);
            }
            ExprNode::FieldAccess(obj, _) => {
                Self::collect_identifiers_in_expr(obj, callback);
            }
            ExprNode::MethodCall(obj, _, args) => {
                Self::collect_identifiers_in_expr(obj, callback);
                for a in args { Self::collect_identifiers_in_expr(a, callback); }
            }
            ExprNode::StructCreate(_, field_inits) => {
                for (_, fexpr) in field_inits { Self::collect_identifiers_in_expr(fexpr, callback); }
            }
            ExprNode::ListLiteral(elems) => {
                for e in elems { Self::collect_identifiers_in_expr(e, callback); }
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    Self::collect_identifiers_in_expr(k, callback);
                    Self::collect_identifiers_in_expr(v, callback);
                }
            }
            ExprNode::Closure(_, body) => {
                Self::collect_identifiers_in_stmts(body, callback);
            }
            _ => {} // Integer, Float, Bool, String literals, Channel
        }
    }
}

// ========== analyze_safety, generate, gen_function ==========

impl Codegen {
    /// Run the code generator's ownership/lifetime analysis without emitting C.
    /// This keeps `check` and non-C backends aligned with the safety guarantees
    /// enforced by the normal C generation path.
    pub fn validate_safety(&mut self, program: &Program) -> Result<(), String> {
        for sd in &program.struct_defs {
            self.struct_defs.insert(sd.name.clone(), sd.clone());
        }
        for ed in &program.enum_defs {
            self.enum_defs.insert(ed.name.clone(), ed.clone());
        }
        self.analyze_return_types(program);
        self.analyze_safety(program)
    }

    fn analyze_safety(&mut self, program: &Program) -> Result<(), String> {
        for func in &program.functions {
            let mut var_types = HashMap::new();
            for param in &func.params {
                let param_type = if let Some(ref ann) = param.2 {
                    self.type_annotation_to_type(ann)
                } else if param.1 {
                    Type::RefList
                } else {
                    Type::Int
                };
                var_types.insert(param.0.clone(), param_type);
            }
            self.collect_var_types(&func.body, &mut var_types);

            let mut owner_states = HashMap::new();
            for param in &func.params {
                let t = var_types.get(&param.0).cloned().unwrap_or(Type::Int);
                if is_tracked(&t) {
                    owner_states.insert(param.0.clone(), OwnerState::Owned);
                }
            }

            let mut borrows = HashMap::new();
            let mut borrow_counts = HashMap::new();
            let mut borrow_births = HashMap::new();
            let mut last_read = HashMap::new();
            let mut pre_pos = 0usize;
            Self::nll_collect_reads_stmts(&func.body, &mut pre_pos, &mut last_read);
            let mut run_pos = 0usize;

            self.check_safety_stmts(
                func,
                &func.body,
                &var_types,
                &mut owner_states,
                &mut borrows,
                &mut borrow_counts,
                &mut borrow_births,
                &last_read,
                &mut run_pos,
            )?;
        }

        // Also enforce ownership/borrow safety inside struct/enum methods
        for md in &program.method_defs {
            let mut var_types = HashMap::new();
            let self_type = if self.enum_defs.contains_key(&md.struct_name) {
                Type::Enum(md.struct_name.clone())
            } else {
                Type::Struct(md.struct_name.clone())
            };
            var_types.insert("self".to_string(), self_type);
            for param in &md.params {
                let param_type = if let Some(ref ann) = param.2 {
                    self.type_annotation_to_type(ann)
                } else if param.1 {
                    Type::RefList
                } else {
                    Type::Int
                };
                var_types.insert(param.0.clone(), param_type);
            }
            self.collect_var_types(&md.body, &mut var_types);

            let mut owner_states = HashMap::new();
            owner_states.insert("self".to_string(), OwnerState::Owned);
            for param in &md.params {
                let t = var_types.get(&param.0).cloned().unwrap_or(Type::Int);
                if is_tracked(&t) {
                    owner_states.insert(param.0.clone(), OwnerState::Owned);
                }
            }
            let synth_func = Function {
                name: format!("{}_{}", md.struct_name, md.name),
                type_params: Vec::new(),
                params: md.params.clone(),
                mut_borrow_params: md.mut_borrow_params.clone(),
                return_type: md.return_type.clone(),
                body: Vec::new(),
                is_async: false,
                is_private: false,
                is_total: md.is_total,
                is_ghost: false,
                is_nogc: md.is_nogc,
                doc_comment: None,
            };
            let mut borrows = HashMap::new();
            let mut borrow_counts = HashMap::new();
            let mut borrow_births = HashMap::new();
            let mut last_read = HashMap::new();
            let mut pre_pos = 0usize;
            Self::nll_collect_reads_stmts(&md.body, &mut pre_pos, &mut last_read);
            let mut run_pos = 0usize;
            self.check_safety_stmts(
                &synth_func,
                &md.body,
                &var_types,
                &mut owner_states,
                &mut borrows,
                &mut borrow_counts,
                &mut borrow_births,
                &last_read,
                &mut run_pos,
            )?;
        }

        // Also enforce ownership/borrow safety inside trait implementations
        for ti in &program.trait_impls {
            for func in &ti.methods {
                let mut var_types = HashMap::new();
                let self_type = if self.enum_defs.contains_key(&ti.for_type) {
                    Type::Enum(ti.for_type.clone())
                } else {
                    Type::Struct(ti.for_type.clone())
                };
                var_types.insert("self".to_string(), self_type);
                for param in &func.params {
                    let param_type = if let Some(ref ann) = param.2 {
                        self.type_annotation_to_type(ann)
                    } else if param.1 {
                        Type::RefList
                    } else {
                        Type::Int
                    };
                    var_types.insert(param.0.clone(), param_type);
                }
                self.collect_var_types(&func.body, &mut var_types);

                let mut owner_states = HashMap::new();
                owner_states.insert("self".to_string(), OwnerState::Owned);
                for param in &func.params {
                    let t = var_types.get(&param.0).cloned().unwrap_or(Type::Int);
                    if is_tracked(&t) {
                        owner_states.insert(param.0.clone(), OwnerState::Owned);
                    }
                }
                let mut borrows = HashMap::new();
                let mut borrow_counts = HashMap::new();
                let mut borrow_births = HashMap::new();
                let mut last_read = HashMap::new();
                let mut pre_pos = 0usize;
                Self::nll_collect_reads_stmts(&func.body, &mut pre_pos, &mut last_read);
                let mut run_pos = 0usize;
                self.check_safety_stmts(
                    func,
                    &func.body,
                    &var_types,
                    &mut owner_states,
                    &mut borrows,
                    &mut borrow_counts,
                    &mut borrow_births,
                    &last_read,
                    &mut run_pos,
                )?;
            }
        }
        Ok(())
    }

    fn collect_spawns_in_stmts(&self, stmts: &[Stmt], spawn_list: &mut Vec<Stmt>) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Spawn(_, _) => spawn_list.push(stmt.clone()),
                StmtNode::If(_, then_branch, else_branch) => {
                    self.collect_spawns_in_stmts(then_branch, spawn_list);
                    if let Some(eb) = else_branch {
                        self.collect_spawns_in_stmts(eb, spawn_list);
                    }
                }
                StmtNode::RepeatWhile(_, body) => {
                    self.collect_spawns_in_stmts(body, spawn_list);
                }
                StmtNode::ForEach(_, _, body) => {
                    self.collect_spawns_in_stmts(body, spawn_list);
                }
                StmtNode::Match(_, arms) => {
                    for (_, _, body) in arms {
                        self.collect_spawns_in_stmts(body, spawn_list);
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_all_spawns(&self, program: &Program) -> Vec<Stmt> {
        let mut spawn_list = Vec::new();
        for func in &program.functions {
            self.collect_spawns_in_stmts(&func.body, &mut spawn_list);
        }
        spawn_list
    }

    fn get_c_test_main_source(&self, program: &Program) -> String {
        let mut test_cases = Vec::new();
        for func in &program.functions {
            if func.name.starts_with("test_") {
                test_cases.push(func.name.clone());
            }
        }
        
        let test_count = test_cases.len();
        let mut lines = Vec::new();
        lines.push("\n/* Test runner C main */\n".to_string());
        lines.push("#ifndef __wasm__\n".to_string());
        lines.push("#include <sys/types.h>\n".to_string());
        lines.push("#include <sys/wait.h>\n".to_string());
        lines.push("#include <unistd.h>\n".to_string());
        lines.push("#endif\n".to_string());
        lines.push("#include <stdio.h>\n".to_string());
        lines.push("#include <stdlib.h>\n".to_string());
        lines.push("#include <stdint.h>\n\n".to_string());
        
        lines.push("#ifdef __wasm__\n".to_string());
        lines.push("int run_test(long long (*test_func)(void), const char* name) {\n".to_string());
        lines.push("    printf(\"test_%s ... \", name);\n".to_string());
        lines.push("    fflush(stdout);\n".to_string());
        lines.push("    long long res = test_func();\n".to_string());
        lines.push("    if (res == 0) {\n".to_string());
        lines.push("        printf(\"OK\\n\");\n".to_string());
        lines.push("        return 1;\n".to_string());
        lines.push("    } else {\n".to_string());
        lines.push("        printf(\"FAILED\\n\");\n".to_string());
        lines.push("        return 0;\n".to_string());
        lines.push("    }\n".to_string());
        lines.push("}\n".to_string());
        lines.push("#else\n".to_string());
        lines.push("int run_test(long long (*test_func)(void), const char* name) {\n".to_string());
        lines.push("    printf(\"test_%s ... \", name);\n".to_string());
        lines.push("    fflush(stdout);\n".to_string());
        lines.push("    pid_t pid = fork();\n".to_string());
        lines.push("    if (pid < 0) {\n".to_string());
        lines.push("        printf(\"FAILED (fork failed)\\n\");\n".to_string());
        lines.push("        return 0;\n".to_string());
        lines.push("    }\n".to_string());
        lines.push("    if (pid == 0) {\n".to_string());
        lines.push("        exit((int)test_func());\n".to_string());
        lines.push("    } else {\n".to_string());
        lines.push("        int status;\n".to_string());
        lines.push("        waitpid(pid, &status, 0);\n".to_string());
        lines.push("        if (WIFEXITED(status)) {\n".to_string());
        lines.push("            int exit_code = WEXITSTATUS(status);\n".to_string());
        lines.push("            if (exit_code == 0) {\n".to_string());
        lines.push("                printf(\"OK\\n\");\n".to_string());
        lines.push("                return 1;\n".to_string());
        lines.push("            } else {\n".to_string());
        lines.push("                printf(\"FAILED (exit code %d)\\n\", exit_code);\n".to_string());
        lines.push("                return 0;\n".to_string());
        lines.push("            }\n".to_string());
        lines.push("        } else if (WIFSIGNALED(status)) {\n".to_string());
        lines.push("            int sig = WTERMSIG(status);\n".to_string());
        lines.push("            printf(\"FAILED (crashed/signal %d)\\n\", sig);\n".to_string());
        lines.push("            return 0;\n".to_string());
        lines.push("        } else {\n".to_string());
        lines.push("            printf(\"FAILED\\n\");\n".to_string());
        lines.push("            return 0;\n".to_string());
        lines.push("        }\n".to_string());
        lines.push("    }\n".to_string());
        lines.push("}\n".to_string());
        lines.push("#endif\n\n".to_string());
        
        lines.push("int main(int argc, char** argv) {\n".to_string());
        lines.push("    init_ep_args(argc, argv);\n".to_string());
        lines.push(format!("    printf(\"Running {} tests...\\n\");\n", test_count));
        lines.push("    int passed = 0;\n".to_string());
        lines.push("    int failed = 0;\n".to_string());
        lines.push("    int total = 0;\n\n".to_string());
        
        for name in &test_cases {
            lines.push("    total++;\n".to_string());
            lines.push(format!("    if (run_test((long long (*)(void)){}, \"{}\")) passed++; else failed++;\n", name, name));
        }
        
        lines.push("\n    printf(\"\\nResult: %d passed; %d failed\\n\", passed, failed);\n".to_string());
        lines.push("    if (failed > 0) return 1;\n".to_string());
        lines.push("    return 0;\n".to_string());
        lines.push("}\n".to_string());
        
        lines.concat()
    }

    /// Emit a standalone C file containing ONLY the runtime and program-specific
    /// struct/enum definitions. No user function code, no main wrapper.
    /// Used by the native backend: the runtime compiles to a .o that links
    /// with the native assembly .o to produce a complete binary.
    pub fn emit_runtime_c(&mut self, program: &Program) -> String {
        let mut out = String::new();

        // Register struct/enum definitions (needed for struct/enum codegen)
        for sd in &program.struct_defs {
            self.struct_defs.insert(sd.name.clone(), sd.clone());
        }
        for ed in &program.enum_defs {
            self.enum_defs.insert(ed.name.clone(), ed.clone());
            for (variant_name, _) in &ed.variants {
                self.variant_to_enum.insert(variant_name.clone(), ed.name.clone());
            }
        }

        // 1. The full C runtime header + implementation
        out.push_str(RUNTIME_HEADER_AND_SRC);

        // 2. User-defined struct typedefs and free functions
        if !program.struct_defs.is_empty() {
            out.push_str("\n/* User-Defined Structures */\n");
            for sd in &program.struct_defs {
                let c_sd = Self::mangle_c_ident(&sd.name);
                out.push_str(&format!("typedef struct {{\n"));
                for (fname, _ftype, _) in &sd.fields {
                    out.push_str(&format!("    long long {};\n", Self::mangle_c_ident(fname)));
                }
                out.push_str(&format!("}} EpStruct_{};\n\n", c_sd));

                out.push_str(&format!("void free_struct_{}(long long ptr) {{\n", c_sd));
                out.push_str("    if (ptr == 0) return;\n");
                out.push_str("    if (!ep_gc_find((void*)ptr)) return;\n");
                out.push_str("    ep_gc_unregister((void*)ptr);\n");
                out.push_str(&format!("    EpStruct_{}* s = (EpStruct_{}*)ptr;\n", c_sd, c_sd));
                for (fname, ftype, _) in &sd.fields {
                    let c_fn = Self::mangle_c_ident(fname);
                    match ftype {
                        TypeAnnotation::List => {
                            out.push_str(&format!("    free_list(s->{});\n", c_fn));
                        }
                        // DynStr fields may hold string literals or GC-tracked strings; leave to GC.
                        TypeAnnotation::DynStr => {}
                        TypeAnnotation::UserDefined(inner_name) => {
                            if inner_name != "Any" {
                                let c_in = Self::mangle_c_ident(inner_name);
                                if self.enum_defs.contains_key(inner_name) {
                                    out.push_str(&format!("    free_enum_{}(s->{});\n", c_in, c_fn));
                                } else if self.struct_defs.contains_key(inner_name) {
                                    out.push_str(&format!("    free_struct_{}(s->{});\n", c_in, c_fn));
                                }
                            }
                        }
                        TypeAnnotation::Generic(inner_name, _) => {
                            if inner_name != "Any" {
                                let c_in = Self::mangle_c_ident(inner_name);
                                if self.enum_defs.contains_key(inner_name) {
                                    out.push_str(&format!("    free_enum_{}(s->{});\n", c_in, c_fn));
                                } else if self.struct_defs.contains_key(inner_name) {
                                    out.push_str(&format!("    free_struct_{}(s->{});\n", c_in, c_fn));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                out.push_str("    free(s);\n");
                out.push_str("}\n\n");
            }
        }

        // 3. User-defined enum typedefs, constructors, and free functions
        if !program.enum_defs.is_empty() {
            out.push_str("\n/* User-Defined Choices (Enums) */\n");
            for ed in &program.enum_defs {
                let c_ed = Self::mangle_c_ident(&ed.name);
                for (i, (vname, _)) in ed.variants.iter().enumerate() {
                    out.push_str(&format!("#define EP_TAG_{}_{} {}\n", c_ed, Self::mangle_c_ident(vname), i));
                }
                out.push_str("\n");

                let max_fields = ed.variants.iter().map(|(_, fields)| fields.len()).max().unwrap_or(0);
                out.push_str("typedef struct {\n");
                out.push_str("    long long tag;\n");
                for j in 0..max_fields {
                    out.push_str(&format!("    long long data{};\n", j));
                }
                out.push_str(&format!("}} EpEnum_{};\n\n", c_ed));

                out.push_str(&format!("void free_enum_{}(long long ptr) {{\n", c_ed));
                out.push_str("    if (ptr == 0) return;\n");
                out.push_str("    if (!ep_gc_find((void*)ptr)) return;\n");
                out.push_str("    ep_gc_unregister((void*)ptr);\n");
                out.push_str("    free((void*)ptr);\n");
                out.push_str("}\n\n");

                for (_i, (vname, fields)) in ed.variants.iter().enumerate() {
                    let c_vn = Self::mangle_c_ident(vname);
                    let mut params = Vec::new();
                    for (j, _) in fields.iter().enumerate() {
                        params.push(format!("long long arg{}", j));
                    }
                    let params_str = if params.is_empty() { "void".to_string() } else { params.join(", ") };
                    out.push_str(&format!("long long create_{}_{}({}) {{\n", c_ed, c_vn, params_str));
                    out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)calloc(1, sizeof(EpEnum_{}));\n", c_ed, c_ed, c_ed));
                    out.push_str(&format!("    e->tag = EP_TAG_{}_{};\n", c_ed, c_vn));
                    for (j, _) in fields.iter().enumerate() {
                        out.push_str(&format!("    e->data{} = arg{};\n", j, j));
                    }
                    out.push_str(&format!("    ep_gc_register_fields(e, EP_OBJ_ENUM, {});\n", max_fields));
                    out.push_str("    return (long long)e;\n");
                    out.push_str("}\n\n");
                }

                out.push_str(&format!("const char* display_enum_{}(long long ptr) {{\n", c_ed));
                out.push_str("    if (ptr == 0) return \"(null)\";\n");
                out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)ptr;\n", c_ed, c_ed));
                for (i, (vname, _)) in ed.variants.iter().enumerate() {
                    out.push_str(&format!("    if (e->tag == {}) return \"{}\";\n", i, vname));
                }
                out.push_str("    return \"(unknown)\";\n");
                out.push_str("}\n\n");
            }
        }

        // 4. Builtin helper functions that are emitted inline by generate()
        out.push_str("\n/* Built-in: string concatenation */\n");
        out.push_str("long long concat(long long a, long long b) {\n");
        out.push_str("    const char* sa = a ? (const char*)a : \"\";\n");
        out.push_str("    const char* sb = b ? (const char*)b : \"\";\n");
        out.push_str("    long long la = strlen(sa);\n");
        out.push_str("    long long lb = strlen(sb);\n");
        out.push_str("    char* result = malloc(la + lb + 1);\n");
        out.push_str("    memcpy(result, sa, la);\n");
        out.push_str("    memcpy(result + la, sb, lb);\n");
        out.push_str("    result[la + lb] = '\\0';\n");
        out.push_str("    ep_gc_register(result, EP_OBJ_STRING);\n");
        out.push_str("    return (long long)result;\n");
        out.push_str("}\n\n");

        out.push_str("long long int_to_string(long long val) {\n");
        out.push_str("    char* buf = malloc(32);\n");
        out.push_str("    snprintf(buf, 32, \"%lld\", val);\n");
        out.push_str("    ep_gc_register(buf, EP_OBJ_STRING);\n");
        out.push_str("    return (long long)buf;\n");
        out.push_str("}\n\n");

        // ep_int_to_str alias
        out.push_str("long long ep_int_to_str(long long val) { return int_to_string(val); }\n\n");

        // FFI pointer/byte builtins
        out.push_str("long long str_to_ptr(long long s) { return s; }\n");
        out.push_str("long long ptr_to_str(long long p) {\n");
        out.push_str("    if (p == 0) return (long long)strdup(\"\");\n");
        out.push_str("    char* copy = strdup((const char*)p);\n");
        out.push_str("    ep_gc_register(copy, EP_OBJ_STRING);\n");
        out.push_str("    return (long long)copy;\n");
        out.push_str("}\n\n");
        out.push_str("long long peek_byte(long long ptr, long long offset) {\n");
        out.push_str("    return (long long)((unsigned char*)ptr)[offset];\n");
        out.push_str("}\n");
        out.push_str("long long poke_byte(long long ptr, long long offset, long long value) {\n");
        out.push_str("    ((unsigned char*)ptr)[offset] = (unsigned char)value;\n");
        out.push_str("    return 0;\n");
        out.push_str("}\n");
        out.push_str("long long alloc_bytes(long long size) {\n");
        out.push_str("    return (long long)calloc((size_t)size, 1);\n");
        out.push_str("}\n");
        out.push_str("long long free_bytes(long long ptr) {\n");
        out.push_str("    free((void*)ptr);\n");
        out.push_str("    return 0;\n");
        out.push_str("}\n");
        out.push_str("long long list_to_bytes(long long list_ptr) {\n");
        out.push_str("    long long len = length_list(list_ptr);\n");
        out.push_str("    unsigned char* buf = (unsigned char*)malloc(len);\n");
        out.push_str("    for (long long i = 0; i < len; i++) {\n");
        out.push_str("        buf[i] = (unsigned char)get_list(list_ptr, i);\n");
        out.push_str("    }\n");
        out.push_str("    return (long long)buf;\n");
        out.push_str("}\n");
        out.push_str("long long bytes_to_list(long long ptr, long long len) {\n");
        out.push_str("    long long list = create_list();\n");
        out.push_str("    unsigned char* buf = (unsigned char*)ptr;\n");
        out.push_str("    for (long long i = 0; i < len; i++) {\n");
        out.push_str("        append_list(list, (long long)buf[i]);\n");
        out.push_str("    }\n");
        out.push_str("    return list;\n");
        out.push_str("}\n\n");
        out.push_str("long long ep_gc_get_minor_count() {\n");
        out.push_str("    return ep_gc_minor_count;\n");
        out.push_str("}\n");
        out.push_str("long long ep_gc_get_major_count() {\n");
        out.push_str("    return ep_gc_major_count;\n");
        out.push_str("}\n");
        out.push_str("long long ep_gc_get_nursery_count() {\n");
        out.push_str("    return ep_gc_nursery_count;\n");
        out.push_str("}\n\n");

        out.push_str("long long string_to_int(long long s) {\n");
        out.push_str("    if (s == 0) return 0;\n");
        out.push_str("    return atoll((const char*)s);\n");
        out.push_str("}\n\n");

        out.push_str("long long read_line() {\n");
        out.push_str("    char buf[4096];\n");
        out.push_str("    if (fgets(buf, sizeof(buf), stdin) == NULL) { buf[0] = '\\0'; }\n");
        out.push_str("    size_t len = strlen(buf);\n");
        out.push_str("    if (len > 0 && buf[len-1] == '\\n') buf[len-1] = '\\0';\n");
        out.push_str("    char* result = strdup(buf);\n");
        out.push_str("    ep_gc_register(result, EP_OBJ_STRING);\n");
        out.push_str("    return (long long)result;\n");
        out.push_str("}\n\n");

        out.push_str("long long read_int() {\n");
        out.push_str("    long long val = 0;\n");
        out.push_str("    scanf(\"%lld\", &val);\n");
        out.push_str("    while(getchar() != '\\n');\n");
        out.push_str("    return val;\n");
        out.push_str("}\n\n");

        out
    }

    pub fn generate(&mut self, program: &Program) -> Result<String, String> {
        self.out.clear();

        // Register struct definitions
        for sd in &program.struct_defs {
            self.struct_defs.insert(sd.name.clone(), sd.clone());
        }

        // Register enum definitions and build variant lookup
        for ed in &program.enum_defs {
            self.enum_defs.insert(ed.name.clone(), ed.clone());
            for (variant_name, _) in &ed.variants {
                self.variant_to_enum.insert(variant_name.clone(), ed.name.clone());
            }
        }

        // Register trait definitions & function parameter types (for dynamic TraitObj wrapping)
        self.trait_defs.clear();
        for td in &program.trait_defs {
            let sigs: Vec<(String, usize)> = td
                .method_signatures
                .iter()
                .map(|(m, ps, _)| (m.clone(), ps.len()))
                .collect();
            for (m, _, ret_ann) in &td.method_signatures {
                if let Some(ra) = ret_ann {
                    let rt = self.type_annotation_to_type(ra);
                    self.func_return_types.insert(format!("{}_{}", td.name, m), rt);
                }
            }
            self.trait_defs.insert(td.name.clone(), sigs);
        }
        self.func_param_types.clear();
        for f in &program.functions {
            let pts: Vec<Type> = f
                .params
                .iter()
                .map(|(_, _, ann)| ann.as_ref().map(|a| self.type_annotation_to_type(a)).unwrap_or(Type::Int))
                .collect();
            self.func_param_types.insert(f.name.clone(), pts);
        }

        // Register trait implementations
        for ti in &program.trait_impls {
            self.trait_impls.insert((ti.trait_name.clone(), ti.for_type.clone()));
        }

        self.analyze_return_types(program);
        self.analyze_safety(program)?;

        // Register top-level constant names and inferred types as globals
        for stmt in &program.top_level_constants {
            if let StmtNode::Set(name, expr, type_ann) = &stmt.node {
                self.global_constants.insert(name.clone());
                let ty = if let Some(ann) = type_ann {
                    self.type_annotation_to_type(ann)
                } else {
                    self.infer_type(expr, &self.global_constant_types)
                };
                self.global_constant_types.insert(name.clone(), ty);
            }
        }

        // Register method return types
        for md in &program.method_defs {
            let key = format!("{}_{}", md.struct_name, md.name);
            if let Some(ref rt) = md.return_type {
                self.func_return_types.insert(key, self.type_annotation_to_type(rt));
            }
        }
        for ti in &program.trait_impls {
            for m in &ti.methods {
                let key = format!("{}_{}", ti.for_type, m.name);
                if let Some(ref rt) = m.return_type {
                    self.func_return_types.insert(key, self.type_annotation_to_type(rt));
                }
            }
        }

        // Write C Runtime
        self.out.push_str(RUNTIME_HEADER_AND_SRC);

        // Emit C struct typedefs
        if !program.struct_defs.is_empty() {
            self.out.push_str("\n/* User-Defined Structures */\n");
            for sd in &program.struct_defs {
                self.out.push_str(&format!("typedef struct {{\n"));
                for (fname, ftype, _) in &sd.fields {
                    let c_type = match ftype {
                        TypeAnnotation::Int => "long long",
                        TypeAnnotation::Float => "long long",
                        TypeAnnotation::Bool => "long long",
                        TypeAnnotation::Str => "long long",
                        TypeAnnotation::DynStr => "long long",
                        TypeAnnotation::List => "long long",
                        TypeAnnotation::UserDefined(_) => "long long",
                        TypeAnnotation::Generic(_, _) => "long long",
                        TypeAnnotation::TraitObj(_) => "long long",
                    };
                    self.out.push_str(&format!("    {} {};\n", c_type, Self::mangle_c_ident(fname)));
                }
                let c_sd = Self::mangle_c_ident(&sd.name);
                self.out.push_str(&format!("}} EpStruct_{};\n\n", c_sd));

                self.out.push_str(&format!("void free_struct_{}(long long ptr) {{\n", c_sd));
                self.out.push_str("    if (ptr == 0) return;\n");
                self.out.push_str("    /* Skip if already freed and unregister FIRST to prevent cycles/double-free */\n");
                self.out.push_str("    if (!ep_gc_find((void*)ptr)) return;\n");
                self.out.push_str("    ep_gc_unregister((void*)ptr);\n");
                self.out.push_str(&format!("    EpStruct_{}* s = (EpStruct_{}*)ptr;\n", c_sd, c_sd));
                for (fname, ftype, _) in &sd.fields {
                    let c_fn = Self::mangle_c_ident(fname);
                    match ftype {
                        TypeAnnotation::List => {
                            self.out.push_str(&format!("    free_list(s->{});\n", c_fn));
                        }
                        // DynStr fields may hold string literals or GC-managed strings — never call raw free().
                        TypeAnnotation::DynStr => {}
                        TypeAnnotation::UserDefined(inner_name) => {
                            if inner_name != "Any" {
                                let c_in = Self::mangle_c_ident(inner_name);
                                if self.enum_defs.contains_key(inner_name) {
                                    self.out.push_str(&format!("    free_enum_{}(s->{});\n", c_in, c_fn));
                                } else if self.struct_defs.contains_key(inner_name) {
                                    self.out.push_str(&format!("    free_struct_{}(s->{});\n", c_in, c_fn));
                                }
                            }
                        }
                        TypeAnnotation::Generic(inner_name, _) => {
                            if inner_name != "Any" {
                                let c_in = Self::mangle_c_ident(inner_name);
                                if self.enum_defs.contains_key(inner_name) {
                                    self.out.push_str(&format!("    free_enum_{}(s->{});\n", c_in, c_fn));
                                } else if self.struct_defs.contains_key(inner_name) {
                                    self.out.push_str(&format!("    free_struct_{}(s->{});\n", c_in, c_fn));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.out.push_str("    free(s);\n");
                self.out.push_str("}\n\n");
            }
        }

        // Emit C tagged-union structs for enums
        if !program.enum_defs.is_empty() {
            self.out.push_str("\n/* User-Defined Choices (Enums) */\n");
            for ed in &program.enum_defs {
                let c_ed = Self::mangle_c_ident(&ed.name);
                for (i, (vname, _)) in ed.variants.iter().enumerate() {
                    self.out.push_str(&format!("#define EP_TAG_{}_{} {}\n", c_ed, Self::mangle_c_ident(vname), i));
                }
                self.out.push_str("\n");

                let max_fields = ed.variants.iter().map(|(_, fields)| fields.len()).max().unwrap_or(0);
                self.out.push_str(&format!("typedef struct {{\n"));
                self.out.push_str("    long long tag;\n");
                for j in 0..max_fields {
                    self.out.push_str(&format!("    long long data{};\n", j));
                }
                self.out.push_str(&format!("}} EpEnum_{};\n\n", c_ed));

                self.out.push_str(&format!("void free_enum_{}(long long ptr) {{\n", c_ed));
                self.out.push_str("    if (ptr == 0) return;\n");
                self.out.push_str("    /* Skip if already freed (idempotent — prevents double-free in recursive enums) */\n");
                self.out.push_str("    if (!ep_gc_find((void*)ptr)) return;\n");
                self.out.push_str("    ep_gc_unregister((void*)ptr);\n");
                self.out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)ptr;\n", c_ed, c_ed));
                for (_i, (vname, fields)) in ed.variants.iter().enumerate() {
                    if fields.iter().any(|(_, ft)| matches!(ft, TypeAnnotation::List | TypeAnnotation::UserDefined(_) | TypeAnnotation::Generic(_, _))) {
                        self.out.push_str(&format!("    if (e->tag == EP_TAG_{}_{}) {{\n", c_ed, Self::mangle_c_ident(vname)));
                        for (j, (_fname, ftype)) in fields.iter().enumerate() {
                            match ftype {
                                TypeAnnotation::List => {
                                    self.out.push_str(&format!("        free_list(e->data{});\n", j));
                                }
                                TypeAnnotation::DynStr => {}
                                TypeAnnotation::UserDefined(inner_name) => {
                                    if inner_name != "Any" {
                                        let c_in = Self::mangle_c_ident(inner_name);
                                        if self.enum_defs.contains_key(inner_name) {
                                            self.out.push_str(&format!("        free_enum_{}(e->data{});\n", c_in, j));
                                        } else if self.struct_defs.contains_key(inner_name) {
                                            self.out.push_str(&format!("        free_struct_{}(e->data{});\n", c_in, j));
                                        }
                                    }
                                }
                                TypeAnnotation::Generic(inner_name, _) => {
                                    if inner_name != "Any" {
                                        let c_in = Self::mangle_c_ident(inner_name);
                                        if self.enum_defs.contains_key(inner_name) {
                                            self.out.push_str(&format!("        free_enum_{}(e->data{});\n", c_in, j));
                                        } else if self.struct_defs.contains_key(inner_name) {
                                            self.out.push_str(&format!("        free_struct_{}(e->data{});\n", c_in, j));
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        self.out.push_str("    }\n");
                    }
                }
                self.out.push_str("    free(e);\n");
                self.out.push_str("}\n\n");

                for (_i, (vname, fields)) in ed.variants.iter().enumerate() {
                    let c_vn = Self::mangle_c_ident(vname);
                    let mut params = Vec::new();
                    for (j, _) in fields.iter().enumerate() {
                        params.push(format!("long long arg{}", j));
                    }
                    let params_str = if params.is_empty() { "void".to_string() } else { params.join(", ") };
                    self.out.push_str(&format!("long long create_{}_{}({}) {{\n", c_ed, c_vn, params_str));
                    if self.nogc_mode {
                        self.out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)ep_nogc_alloc_obj(sizeof(EpEnum_{}));\n", c_ed, c_ed, c_ed));
                        self.out.push_str(&format!("    e->tag = EP_TAG_{}_{};\n", c_ed, c_vn));
                        for (j, _) in fields.iter().enumerate() {
                            self.out.push_str(&format!("    e->data{} = arg{};\n", j, j));
                        }
                    } else {
                        self.out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)calloc(1, sizeof(EpEnum_{}));\n", c_ed, c_ed, c_ed));
                        self.out.push_str(&format!("    e->tag = EP_TAG_{}_{};\n", c_ed, c_vn));
                        for (j, _) in fields.iter().enumerate() {
                            self.out.push_str(&format!("    e->data{} = arg{};\n", j, j));
                        }
                        self.out.push_str(&format!("    ep_gc_register_fields(e, EP_OBJ_ENUM, {});\n", max_fields));
                    }
                    self.out.push_str("    return (long long)e;\n");
                    self.out.push_str("}\n\n");
                }

                // Generate display helper: maps tag to variant name string
                self.out.push_str(&format!("const char* display_enum_{}(long long ptr) {{\n", c_ed));
                self.out.push_str(&format!("    if (ptr == 0) return \"(null)\";\n"));
                self.out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)ptr;\n", c_ed, c_ed));
                for (i, (vname, _)) in ed.variants.iter().enumerate() {
                    self.out.push_str(&format!("    if (e->tag == {}) return \"{}\";\n", i, vname));
                }
                self.out.push_str("    return \"(unknown)\";\n");
                self.out.push_str("}\n\n");
            }
        }

        // Deterministic Zero-GC Deep Recursive RAII Destructors + Zero-GC Enum Constructors
        let has_any_nogc = self.nogc_mode
            || program.functions.iter().any(|f| f.is_nogc)
            || program.method_defs.iter().any(|m| m.is_nogc)
            || program.trait_impls.iter().any(|ti| ti.methods.iter().any(|m| m.is_nogc));
        if has_any_nogc && (!program.struct_defs.is_empty() || !program.enum_defs.is_empty()) {
            let struct_names_set: std::collections::HashSet<String> =
                program.struct_defs.iter().map(|s| s.name.clone()).collect();
            let enum_names_set: std::collections::HashSet<String> =
                program.enum_defs.iter().map(|e| e.name.clone()).collect();
            self.out.push_str("\n/* Deterministic Zero-GC Deep Recursive RAII Destructors */\n");
            // Forward declarations first so mutually recursive structs/enums drop cleanly
            for sd in &program.struct_defs {
                let c_sd = Self::mangle_c_ident(&sd.name);
                self.out.push_str(&format!("static void ep_nogc_drop_struct_{}(long long ptr);\n", c_sd));
            }
            for ed in &program.enum_defs {
                let c_ed = Self::mangle_c_ident(&ed.name);
                self.out.push_str(&format!("static void ep_nogc_drop_enum_{}(long long ptr);\n", c_ed));
            }
            self.out.push_str("\n");
            // Zero-GC enum constructors
            for ed in &program.enum_defs {
                let c_ed = Self::mangle_c_ident(&ed.name);
                for (vname, fields) in &ed.variants {
                    let c_vn = Self::mangle_c_ident(vname);
                    let params: Vec<String> = (0..fields.len()).map(|j| format!("long long arg{}", j)).collect();
                    let params_str = if params.is_empty() { "void".to_string() } else { params.join(", ") };
                    self.out.push_str(&format!("static long long create_nogc_{}_{}({}) {{\n", c_ed, c_vn, params_str));
                    self.out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)ep_nogc_alloc_obj(sizeof(EpEnum_{}));\n", c_ed, c_ed, c_ed));
                    self.out.push_str(&format!("    e->tag = EP_TAG_{}_{};\n", c_ed, c_vn));
                    for j in 0..fields.len() {
                        self.out.push_str(&format!("    e->data{} = arg{};\n", j, j));
                    }
                    self.out.push_str("    return (long long)e;\n}\n\n");
                }
            }
            // Recursive struct destructors
            for sd in &program.struct_defs {
                let c_sd = Self::mangle_c_ident(&sd.name);
                self.out.push_str(&format!("static void ep_nogc_drop_struct_{}(long long ptr) {{\n", c_sd));
                self.out.push_str("    if (ptr == 0) return;\n");
                self.out.push_str(&format!("    EpStruct_{}* s = (EpStruct_{}*)ptr;\n", c_sd, c_sd));
                for (fname, ftype, _) in &sd.fields {
                    if let Some(kind) = crate::ownership::type_ann_to_owned_kind(ftype, &struct_names_set, &enum_names_set) {
                        let c_fn = Self::mangle_c_ident(fname);
                        let drop_call = kind.emit_c_drop_call(&format!("s->{}", c_fn));
                        self.out.push_str(&format!("    if (s->{0} != 0) {{ {1}; s->{0} = 0; }}\n", c_fn, drop_call));
                    }
                }
                self.out.push_str("    ep_nogc_drop_obj(ptr);\n}\n\n");
            }
            // Recursive enum destructors
            for ed in &program.enum_defs {
                let c_ed = Self::mangle_c_ident(&ed.name);
                self.out.push_str(&format!("static void ep_nogc_drop_enum_{}(long long ptr) {{\n", c_ed));
                self.out.push_str("    if (ptr == 0) return;\n");
                self.out.push_str(&format!("    EpEnum_{}* e = (EpEnum_{}*)ptr;\n", c_ed, c_ed));
                for (vname, fields) in &ed.variants {
                    let owned_fields: Vec<(usize, crate::ownership::OwnedKind)> = fields
                        .iter()
                        .enumerate()
                        .filter_map(|(j, (_, ft))| {
                            crate::ownership::type_ann_to_owned_kind(ft, &struct_names_set, &enum_names_set)
                                .map(|k| (j, k))
                        })
                        .collect();
                    if !owned_fields.is_empty() {
                        self.out.push_str(&format!("    if (e->tag == EP_TAG_{}_{}) {{\n", c_ed, Self::mangle_c_ident(vname)));
                        for (j, kind) in owned_fields {
                            let drop_call = kind.emit_c_drop_call(&format!("e->data{}", j));
                            self.out.push_str(&format!("        if (e->data{0} != 0) {{ {1}; e->data{0} = 0; }}\n", j, drop_call));
                        }
                        self.out.push_str("    }\n");
                    }
                }
                self.out.push_str("    ep_nogc_drop_obj(ptr);\n}\n\n");
            }
        }

        // Static builtin layer shared with the self-hosted compiler — single
        // source of truth in runtime/ep_builtins.c (see runtime/ep_runtime.c note).
        self.out.push_str(EP_BUILTINS_SRC);

        self.out.push_str("\n/* External Function Prototypes (FFI) */\n");
        for ext in &program.externals {
            // Skip forward declarations for functions already in the C runtime
            if self.builtin_c_funcs.contains(&ext.name) {
                continue;
            }
            let mut params_str = Vec::new();
            for _ in &ext.params {
                params_str.push("long long");
            }
            self.out.push_str(&format!("long long {}({});\n", ext.name, params_str.join(", ")));
        }
        self.out.push_str("\n");

        // Declare top-level constant globals BEFORE function prototypes/definitions
        // so bridge constants (e.g. SDL_HANDLE) are visible to all functions
        if !program.top_level_constants.is_empty() {
            self.out.push_str("\n/* Top-Level Constant Globals (Bridge Libraries) */\n");
            for stmt in &program.top_level_constants {
                if let StmtNode::Set(name, _, _) = &stmt.node {
                    self.out.push_str(&format!("long long {} = 0;\n", Self::sanitize_c_name(name)));
                }
            }
            self.out.push_str("\n");
        }

        self.out.push_str("\n/* User Function Prototypes */\n");
        for func in &program.functions {
            // Skip ghost/lemma functions (erased at runtime) and functions shadowing C runtime builtins
            if func.is_ghost || self.builtin_c_funcs.contains(&func.name) {
                continue;
            }
            let mut params_str = Vec::new();
            for _ in &func.params {
                params_str.push("long long");
            }
            let name = if func.name == "main" { "_main".to_string() } else { Self::sanitize_c_name(&func.name) };
            self.out.push_str(&format!("long long {}({});\n", name, params_str.join(", ")));
            if func.is_async {
                self.out.push_str(&format!("long long {}_impl({});\n", name, params_str.join(", ")));
                self.out.push_str(&format!("void* {}_async_wrapper(void* r);\n", name));
            }
        }
        self.out.push_str("\n");

        // Method prototypes
        for md in &program.method_defs {
            let mut params_str = vec!["long long".to_string()]; // self
            for _ in &md.params {
                params_str.push("long long".to_string());
            }
            self.out.push_str(&format!("long long {}__{}({});\n", Self::mangle_c_ident(&md.struct_name), Self::mangle_c_ident(&md.name), params_str.join(", ")));
        }
        for ti in &program.trait_impls {
            for m in &ti.methods {
                let mut params_str = vec!["long long".to_string()]; // self
                for _ in &m.params {
                    params_str.push("long long".to_string());
                }
                self.out.push_str(&format!("long long {}__{}({});\n", Self::mangle_c_ident(&ti.for_type), Self::mangle_c_ident(&m.name), params_str.join(", ")));
            }
        }
        // Dynamic trait object vtable definitions & per-impl static vtable instances
        if !program.trait_defs.is_empty() {
            self.out.push_str("\n/* Dynamic Trait Object VTables */\n");
            for td in &program.trait_defs {
                let c_tn = Self::mangle_c_ident(&td.name);
                self.out.push_str("typedef struct {\n");
                for (mname, params, _) in &td.method_signatures {
                    let mut sig_args = vec!["long long".to_string()]; // self
                    for _ in params {
                        sig_args.push("long long".to_string());
                    }
                    self.out.push_str(&format!(
                        "    long long (*{})({});\n",
                        Self::mangle_c_ident(mname),
                        sig_args.join(", ")
                    ));
                }
                if td.method_signatures.is_empty() {
                    self.out.push_str("    int _dummy;\n");
                }
                self.out.push_str(&format!("}} EpVTable_{};\n", c_tn));
            }
            for ti in &program.trait_impls {
                if let Some(td) = program.trait_defs.iter().find(|t| t.name == ti.trait_name) {
                    let c_tn = Self::mangle_c_ident(&ti.trait_name);
                    let c_ft = Self::mangle_c_ident(&ti.for_type);
                    let mut entries = Vec::new();
                    for (mname, _, _) in &td.method_signatures {
                        entries.push(format!("{}__{}", c_ft, Self::mangle_c_ident(mname)));
                    }
                    if entries.is_empty() {
                        entries.push("0".to_string());
                    }
                    self.out.push_str(&format!(
                        "static EpVTable_{} _ep_vt_{}_{} = {{ {} }};\n",
                        c_tn, c_tn, c_ft, entries.join(", ")
                    ));
                }
            }
        }
        self.out.push_str("\n");
        // Marker for closure forward declarations (inserted after codegen)
        self.out.push_str("/* EP_CLOSURE_FWD_DECLS */\n");
        // Marker for closure function bodies (inserted during codegen)
        self.out.push_str("/* EP_CLOSURE_BODIES */\n");

        let spawn_list = self.collect_all_spawns(program);
        self.out.push_str("\n/* Thread Spawn Wrappers */\n");
        for (idx, spawn_stmt) in spawn_list.iter().enumerate() {
            if let StmtNode::Spawn(func_name, args) = &spawn_stmt.node {
                self.out.push_str(&format!("typedef struct {{\n"));
                for j in 0..args.len() {
                    self.out.push_str(&format!("    long long arg{};\n", j));
                }
                if args.is_empty() {
                    self.out.push_str("    int dummy;\n");
                }
                self.out.push_str(&format!("}} spawn_args_{};\n\n", idx));

                let c_name = if func_name == "main" { "_main".to_string() } else { Self::sanitize_c_name(func_name) };
                self.out.push_str(&format!("void* spawn_wrapper_{}(void* r) {{\n", idx));
                self.out.push_str("    int stack_dummy;\n");
                self.out.push_str("    ep_gc_register_thread(&stack_dummy);\n");
                self.out.push_str(&format!("    spawn_args_{}* args = (spawn_args_{}*)r;\n", idx, idx));
                
                let mut args_joined = Vec::new();
                for j in 0..args.len() {
                    args_joined.push(format!("args->arg{}", j));
                }
                self.out.push_str(&format!("    {}({});\n", c_name, args_joined.join(", ")));
                self.out.push_str("    free(args);\n");
                self.out.push_str("    ep_gc_unregister_thread();\n");
                self.out.push_str("    return NULL;\n");
                self.out.push_str("}\n\n");
            }
        }
        self.out.push_str("\n");

        self.spawn_index = 0;
        self.spawn_wrapper_index = 0;

        // Pre-scan all functions to collect closure names and emit forward declarations
        self.closure_c_names.clear();
        self.closure_captures.clear();
        for func in &program.functions {
            let mut var_types = HashMap::new();
            for param in &func.params {
                let t = if let Some(ann) = &param.2 {
                    self.type_annotation_to_type(ann)
                } else {
                    Type::Int
                };
                var_types.insert(param.0.clone(), t);
            }
            self.collect_var_types(&func.body, &mut var_types);
        }
        
        // Note: closure forward declarations are deferred until after gen_function
        // because capture analysis happens during codegen
        let closure_fwd_decls_placeholder = true; // marker for post-codegen generation

        for func in &program.functions {
            // Skip ghost/lemma functions (erased at runtime) and functions shadowing C runtime builtins
            if func.is_ghost || self.builtin_c_funcs.contains(&func.name) {
                continue;
            }
            self.gen_function(func)?;
        }

        // Generate method implementations
        for md in &program.method_defs {
            self.gen_method(md)?;
        }
        for ti in &program.trait_impls {
            for m in &ti.methods {
                let md = MethodDef {
                    name: m.name.clone(),
                    struct_name: ti.for_type.clone(),
                    params: m.params.clone(),
                    mut_borrow_params: m.mut_borrow_params.clone(),
                    return_type: m.return_type.clone(),
                    body: m.body.clone(),
                    is_total: m.is_total,
                    is_nogc: m.is_nogc,
                    doc_comment: m.doc_comment.clone(),
                };
                self.gen_method(&md)?;
            }
        }

        if self.is_test_mode {
            self.out.push_str(&self.get_c_test_main_source(program));
        } else {
            // Emit top-level constant init function (globals already declared earlier)
            if !program.top_level_constants.is_empty() {
                // Generate GC marking functions for top-level globals. These are
                // roots that live outside any function frame, so the collector
                // must trace them or objects reachable only via a global get swept.
                let global_names: Vec<&String> = program.top_level_constants.iter()
                    .filter_map(|stmt| match &stmt.node {
                        StmtNode::Set(name, _, _) => Some(name),
                        _ => None,
                    })
                    .collect();
                self.out.push_str("\nstatic void __ep_mark_globals_major(void) {\n");
                for name in &global_names {
                    let sname = Self::sanitize_c_name(name);
                    self.out.push_str(&format!("    if ({} != 0) ep_gc_mark_object((void*){});\n", sname, sname));
                }
                self.out.push_str("}\n");
                self.out.push_str("static void __ep_mark_globals_minor(void) {\n");
                for name in &global_names {
                    let sname = Self::sanitize_c_name(name);
                    self.out.push_str(&format!("    if ({} != 0) ep_gc_mark_object_minor((void*){});\n", sname, sname));
                }
                self.out.push_str("}\n");

                // Generate init function
                self.out.push_str("\nvoid __ep_init_constants(void) {\n");
                self.out.push_str("    ep_gc_mark_globals_major = __ep_mark_globals_major;\n");
                self.out.push_str("    ep_gc_mark_globals_minor = __ep_mark_globals_minor;\n");
                let global_types = self.global_constant_types.clone();
                for stmt in &program.top_level_constants {
                    if let StmtNode::Set(name, expr, _) = &stmt.node {
                        let val = self.gen_expr(expr, &global_types)?;
                        self.out.push_str(&format!("    {} = {};\n", Self::sanitize_c_name(name), val));
                    }
                }
                self.out.push_str("}\n\n");
                let main_is_async = program.functions.iter().any(|f| f.name == "main" && f.is_async);
                let main_call = if main_is_async {
                    "    EpFuture* fut = (EpFuture*)_main();\n    ep_async_loop_run();\n    int result = (int)(fut ? fut->value : 0);"
                } else {
                    "    int result = (int)_main();\n    ep_async_loop_run();"
                };
                let main_epilogue = if self.nogc_mode {
                    if self.check_nogc_leaks {
                        "    ep_nogc_assert_zero_leaks();"
                    } else {
                        "    /* zero-GC mode: deterministic RAII cleanup complete */"
                    }
                } else {
                    "    ep_gc_shutdown();"
                };
                let nogc_init = if self.nogc_mode { "    ep_gc_enabled = 0;\n" } else { "" };
                self.out.push_str(&format!(r#"/* Bootstrapper C main */
int main(int argc, char** argv) {{
{nogc_init}    {{
        unsigned int seed;
        FILE* urand = fopen("/dev/urandom", "rb");
        if (urand && fread(&seed, sizeof(seed), 1, urand) == 1) {{
            fclose(urand);
        }} else {{
            if (urand) fclose(urand);
            seed = (unsigned int)time(NULL) ^ (unsigned int)getpid();
        }}
        srand(seed);
    }}
    init_ep_args(argc, argv);
    __ep_init_constants();
{main_call}
{main_epilogue}
    return result;
}}
"#, nogc_init = nogc_init, main_call = main_call, main_epilogue = main_epilogue));
            } else {
                let main_is_async = program.functions.iter().any(|f| f.name == "main" && f.is_async);
                let main_call = if main_is_async {
                    "    EpFuture* fut = (EpFuture*)_main();\n    ep_async_loop_run();\n    int result = (int)(fut ? fut->value : 0);"
                } else {
                    "    int result = (int)_main();\n    ep_async_loop_run();"
                };
                let main_epilogue = if self.nogc_mode {
                    if self.check_nogc_leaks {
                        "    ep_nogc_assert_zero_leaks();"
                    } else {
                        "    /* zero-GC mode: deterministic RAII cleanup complete */"
                    }
                } else {
                    "    ep_gc_shutdown();"
                };
                let nogc_init = if self.nogc_mode { "    ep_gc_enabled = 0;\n" } else { "" };
                self.out.push_str(&format!(r#"
/* Bootstrapper C main */
int main(int argc, char** argv) {{
{nogc_init}    {{
        unsigned int seed;
        FILE* urand = fopen("/dev/urandom", "rb");
        if (urand && fread(&seed, sizeof(seed), 1, urand) == 1) {{
            fclose(urand);
        }} else {{
            if (urand) fclose(urand);
            seed = (unsigned int)time(NULL) ^ (unsigned int)getpid();
        }}
        srand(seed);
    }}
    init_ep_args(argc, argv);
{main_call}
{main_epilogue}
    return result;
}}
"#, nogc_init = nogc_init, main_call = main_call, main_epilogue = main_epilogue));
            }
        }

        // Generate closure forward declarations now that captures are known
        let _ = closure_fwd_decls_placeholder; // suppress unused warning
        if !self.closure_c_names.is_empty() {
            let mut closure_fwd_decls = String::new();
            closure_fwd_decls.push_str("\n/* Forward declarations for closures */\n");
            for func in &program.functions {
                for stmt in &func.body {
                    if let StmtNode::Set(name, expr, _) = &stmt.node {
                        if let ExprNode::Closure(params, _) = &expr.node {
                            if let Some(c_name) = self.closure_c_names.get(name) {
                                // Always: _ep_env + user params
                                let param_count = 1 + params.len();
                                let param_str = (0..param_count).map(|_| "long long").collect::<Vec<_>>().join(", ");
                                closure_fwd_decls.push_str(&format!("long long {}({});\n", c_name, param_str));
                            }
                        }
                    }
                }
            }
            closure_fwd_decls.push('\n');
            // Insert at marker position (after runtime defs, before user functions)
            self.out = self.out.replace("/* EP_CLOSURE_FWD_DECLS */\n", &closure_fwd_decls);
        } else {
            // Remove the markers if no closures
            self.out = self.out.replace("/* EP_CLOSURE_FWD_DECLS */\n", "");
        }
        // Clean up bodies marker (already consumed during codegen, but might remain)
        self.out = self.out.replace("/* EP_CLOSURE_BODIES */\n", "");

        Ok(self.out.clone())
    }

    fn gen_function(&mut self, func: &Function) -> Result<(), String> {
        let mut var_types = self.global_constant_types.clone();

        /* Clear per-function state that would otherwise leak across functions.
           list_element_types: bare variable names like "votes" collide between
           functions, causing wrong for-each loop variable types.
           closure_c_names: a closure named "x" in function A would cause
           function B's call to a regular function "x" to be misrouted.
           We clear both and re-collect for THIS function only. */
        self.list_element_types.clear();
        self.closure_c_names.clear();

        for param in &func.params {
            let param_type = if let Some(ref ann) = param.2 {
                self.type_annotation_to_type(ann)
            } else if param.1 {
                Type::RefList
            } else {
                // Try to infer struct type from field access patterns
                self.infer_param_struct_type(&param.0, &func.body).unwrap_or(Type::Int)
            };
            var_types.insert(param.0.clone(), param_type);
        }
        /* collect_var_types populates list_element_types and closure_c_names
           for THIS function's body only (since we cleared them above). */
        self.collect_var_types(&func.body, &mut var_types);
        self.infer_param_types_from_usage(&func.body, &mut var_types);

        self.current_return_type = self.func_return_types.get(&func.name).cloned().unwrap_or(Type::Int);

        let name = if func.name == "main" {
            "_main".to_string()
        } else {
            Self::sanitize_c_name(&func.name)
        };
        
        let mut params_decl = Vec::new();
        for param in &func.params {
            params_decl.push(format!("long long {}", Self::sanitize_c_name(&param.0)));
        }

        if func.is_async {
            // 1. Generate the argument struct
            self.out.push_str(&format!("typedef struct {{\n"));
            self.out.push_str("    int state;\n");
            self.out.push_str("    EpFuture* fut;\n");
            // Parameters:
            for param in &func.params {
                self.out.push_str(&format!("    long long {};\n", Self::sanitize_c_name(&param.0)));
            }
            // Local variables:
            // Sorted iteration: HashMap order is nondeterministic and would make the
        // emitted C differ run-to-run (breaks reproducible builds + the
        // byte-identical parity gate between ernos and epc).
        for var_name in { let mut _sv: Vec<&String> = var_types.keys().collect(); _sv.sort(); _sv } {
                let is_param = func.params.iter().any(|p| &p.0 == var_name);
                let is_global = self.global_constants.contains(var_name);
                if !is_param && !is_global {
                    self.out.push_str(&format!("    long long {};\n", Self::sanitize_c_name(var_name)));
                }
            }
            // Awaited futures:
            let await_count = self.count_awaits_in_stmts(&func.body);
            for i in 1..=await_count {
                self.out.push_str(&format!("    EpFuture* awaited_fut_{};\n", i));
            }
            if func.params.is_empty() && var_types.len() == func.params.len() && await_count == 0 {
                self.out.push_str("    int dummy;\n");
            }
            self.out.push_str(&format!("}} {}_async_args;\n\n", name));

            // 2. Generate the step function
            self.out.push_str(&format!("long long {}_step(void* r) {{\n", name));
            self.out.push_str(&format!("    {}_async_args* args = ({}_async_args*)r;\n", name, name));
            self.out.push_str("    switch (args->state) {\n");
            self.out.push_str("        case 0:\n");

            // Compile the statements:
            self.await_counter = 0;
            self.is_async_func = true;
            self.current_async_func_locals.clear();
            for k in var_types.keys() {
                self.current_async_func_locals.insert(k.clone());
            }

            self.setup_fn_contracts(&func.name, &func.body, &var_types)?;

            for stmt in &func.body {
                let saved_await_counter = self.await_counter;
                self.emit_yields_for_statement(stmt, &var_types)?;
                let post_scan_await_counter = self.await_counter;
                self.await_counter = saved_await_counter;

                self.gen_statement(stmt, &var_types)?;

                self.await_counter = post_scan_await_counter;
            }

            self.out.push_str("            args->state = -1;\n");
            self.out.push_str("            return 0;\n");
            self.out.push_str("    }\n");
            self.out.push_str("    return 0;\n");
            self.out.push_str("}\n\n");

            // 3. Generate the public wrapper function (the entry point for calling the async function)
            self.out.push_str(&format!("long long {}({}) {{\n", name, params_decl.join(", ")));
            self.out.push_str("    EpFuture* fut = (EpFuture*)calloc(1, sizeof(EpFuture));\n");
            self.out.push_str("    ep_gc_register_fields(fut, EP_OBJ_STRUCT, 3);\n");
            self.out.push_str(&format!("    {}_async_args* args = ({}_async_args*)malloc(sizeof({}_async_args));\n", name, name, name));
            self.out.push_str(&format!("    memset(args, 0, sizeof({}_async_args));\n", name));
            self.out.push_str("    args->state = 0;\n");
            self.out.push_str("    args->fut = fut;\n");
            for param in &func.params {
                self.out.push_str(&format!("    args->{} = {};\n", Self::sanitize_c_name(&param.0), Self::sanitize_c_name(&param.0)));
            }
            self.out.push_str("    EpTask* task = (EpTask*)malloc(sizeof(EpTask));\n");
            self.out.push_str(&format!("    task->step = {}_step;\n", name));
            self.out.push_str("    task->args = args;\n");
            self.out.push_str(&format!("    task->args_size_bytes = sizeof({}_async_args);\n", name));
            self.out.push_str("    task->fut = fut;\n");
            self.out.push_str("    task->state = 0;\n");
            self.out.push_str("    task->is_cancelled = 0;\n");
            self.out.push_str("    task->parent = ep_current_task;\n");
            self.out.push_str("    ep_task_enqueue(task);\n");
            self.out.push_str("    return (long long)fut;\n");
            self.out.push_str("}\n\n");

            self.is_async_func = false;
            self.current_async_func_locals.clear();
            return Ok(());
        }

        let impl_name = if func.is_async {
            format!("{}_impl", name)
        } else {
            name.clone()
        };
        self.out.push_str(&format!("long long {}({}) {{\n", impl_name, params_decl.join(", ")));

        let mut borrowed_vars = std::collections::HashSet::new();
        for param in &func.params {
            borrowed_vars.insert(param.0.clone());
        }

        fn is_borrow_expr(expr: &Expr, borrowed: &std::collections::HashSet<String>) -> bool {
            match &expr.node {
                ExprNode::Borrow(_) | ExprNode::MutBorrow(_) => true,
                ExprNode::FieldAccess(_, _) => true,
                ExprNode::Identifier(name) => borrowed.contains(name),
                ExprNode::Call(name, _) => {
                    let name_lower = name.to_lowercase();
                    name_lower.contains("get") || name_lower.contains("peek")
                }
                ExprNode::MethodCall(_, name, _) => {
                    let name_lower = name.to_lowercase();
                    name_lower.contains("get") || name_lower.contains("peek")
                }
                _ => false,
            }
        }

        fn scan_stmts_for_borrows(
            stmts: &[Stmt],
            borrowed: &mut std::collections::HashSet<String>,
        ) {
            for stmt in stmts {
                match &stmt.node {
                    StmtNode::Set(name, expr, _) => {
                        if is_borrow_expr(expr, borrowed) {
                            borrowed.insert(name.clone());
                        } else {
                            borrowed.remove(name);
                        }
                    }
                    StmtNode::If(_, then_branch, else_branch) => {
                        scan_stmts_for_borrows(then_branch, borrowed);
                        if let Some(else_stmts) = else_branch {
                            scan_stmts_for_borrows(else_stmts, borrowed);
                        }
                    }
                    StmtNode::RepeatWhile(_, body) => {
                        scan_stmts_for_borrows(body, borrowed);
                    }
                    StmtNode::ForEach(loop_var, _, body) => {
                        borrowed.insert(loop_var.clone());
                        scan_stmts_for_borrows(body, borrowed);
                    }
                    StmtNode::Match(_, arms) => {
                        for (_, bindings, body) in arms {
                            for binding in bindings {
                                borrowed.insert(binding.clone());
                            }
                            scan_stmts_for_borrows(body, borrowed);
                        }
                    }
                    _ => {}
                }
            }
        }

        scan_stmts_for_borrows(&func.body, &mut borrowed_vars);

        // Identify variables mutated inside nested closures and box them in shared EpCells!
        let saved_boxed = std::mem::take(&mut self.boxed_cell_vars);
        let mut closure_mut_vars = std::collections::HashSet::new();
        Self::collect_closure_mutated_vars(&func.body, &var_types, &mut closure_mut_vars);
        self.boxed_cell_vars = closure_mut_vars;
        self.current_fn_nogc = self.nogc_mode || func.is_nogc;
        self.current_fn_drop_plan = self.drop_plans.get(&func.name).cloned();
        
        // Sorted iteration: HashMap order is nondeterministic and would make the
        // emitted C differ run-to-run (breaks reproducible builds + the
        // byte-identical parity gate between ernos and epc).
        for var_name in { let mut _sv: Vec<&String> = var_types.keys().collect(); _sv.sort(); _sv } {
            let is_param = func.params.iter().any(|p| &p.0 == var_name);
            let is_global = self.global_constants.contains(var_name);
            if !is_param && !is_global {
                let safe_var = Self::sanitize_c_name(var_name);
                if self.boxed_cell_vars.contains(var_name) {
                    let cell_fn = if self.current_fn_nogc { "ep_nogc_cell_new" } else { "ep_cell_new" };
                    self.out.push_str(&format!("    long long {} = {}(0);\n", safe_var, cell_fn));
                } else {
                    self.out.push_str(&format!("    long long {} = 0;\n", safe_var));
                }
            }
        }
        // Box mutated-in-closure parameters into EpCells too
        for param in &func.params {
            if self.boxed_cell_vars.contains(&param.0) {
                let safe_p = Self::sanitize_c_name(&param.0);
                let cell_fn = if self.current_fn_nogc { "ep_nogc_cell_new" } else { "ep_cell_new" };
                self.out.push_str(&format!("    {0} = {1}({0});\n", safe_p, cell_fn));
            }
        }

        if self.current_fn_nogc {
            self.out.push_str("    /* zero-GC deterministic ownership mode: 0 GC roots, deterministic RAII drops */\n");
            self.out.push_str("    long long ret_val = 0;\n\n");
        } else {
            self.out.push_str("    long long ret_val = 0;\n    int _ep_saved_root_sp = ep_gc_root_sp;\n\n");

            // Push GC roots for all locals
            let mut gc_root_count = 0;
            // Sorted iteration: HashMap order is nondeterministic and would make the
            // emitted C differ run-to-run (breaks reproducible builds + the
            // byte-identical parity gate between ernos and epc).
            for var_name in { let mut _sv: Vec<&String> = var_types.keys().collect(); _sv.sort(); _sv } {
                let is_param = func.params.iter().any(|p| &p.0 == var_name);
                let is_global = self.global_constants.contains(var_name);
                if !is_param && !is_global {
                    let t = var_types.get(var_name);
                    let should_root = self.boxed_cell_vars.contains(var_name) || t.map(|ty| {
                        if !needs_gc_root(ty) {
                            func.body.iter().any(|s| stmt_contains_non_primitive_usage(s, var_name, &self.prim_param_flags))
                        } else {
                            true
                        }
                    }).unwrap_or(true);
                    if should_root {
                        self.out.push_str(&format!("    ep_gc_push_root(&{});\n", Self::sanitize_c_name(var_name)));
                        gc_root_count += 1;
                    }
                }
            }
            // Also push params as GC roots
            for param in &func.params {
                let t = var_types.get(&param.0);
                let should_root = self.boxed_cell_vars.contains(&param.0) || t.map(|ty| {
                    if !needs_gc_root(ty) {
                        func.body.iter().any(|s| stmt_contains_non_primitive_usage(s, &param.0, &self.prim_param_flags))
                    } else {
                        true
                    }
                }).unwrap_or(true);
                if should_root {
                    self.out.push_str(&format!("    ep_gc_push_root(&{});\n", Self::sanitize_c_name(&param.0)));
                    gc_root_count += 1;
                }
            }
            if gc_root_count > 0 {
                self.out.push_str("\n");
            }

            // GC safe point: collect only if this function uses heap-allocated data
            let needs_gc = gc_root_count > 0 || var_types.values().any(|t| 
                matches!(t, Type::List | Type::Map | Type::DynStr | Type::Struct(_) | Type::Enum(_) | Type::RefList | Type::TraitObj(_))
            );
            if needs_gc {
                self.out.push_str("    ep_gc_maybe_collect();\n\n");
            }
        }

        self.setup_fn_contracts(&func.name, &func.body, &var_types)?;

        for stmt in &func.body {
            self.gen_statement(stmt, &var_types)?;
        }

        self.out.push_str("L_cleanup:\n");
        if self.current_fn_nogc {
            if let Some(ref plan) = self.current_fn_drop_plan {
                for (var_name, kind) in plan.owned_vars.iter().rev() {
                    let safe_v = Self::sanitize_c_name(var_name);
                    let drop_call = kind.emit_c_drop_call(&safe_v);
                    self.out.push_str(&format!(
                        "    if ({0} != 0) {{ {1}; {0} = 0; }}\n",
                        safe_v, drop_call
                    ));
                }
            }
            for cell_var in { let mut cv: Vec<&String> = self.boxed_cell_vars.iter().collect(); cv.sort(); cv } {
                let safe_c = Self::sanitize_c_name(cell_var);
                self.out.push_str(&format!("    if ({0} != 0) {{ ep_nogc_drop_cell({0}); {0} = 0; }}\n", safe_c));
            }
        } else {
            // Restore GC root stack — unreachable locals are reclaimed by the tracing GC
            // rather than eagerly freed here, matching ep_codegen.ep and avoiding UAF
            // when locals escape via struct/enum fields, closures, or spawned threads.
            self.out.push_str("    if (ep_gc_root_sp != _ep_saved_root_sp) ep_gc_restore_root_sp(_ep_saved_root_sp);\n");
        }
        let _ = &borrowed_vars;
        self.out.push_str("    return ret_val;\n}\n\n");

        self.current_fn_nogc = false;
        self.current_fn_drop_plan = None;
        self.current_fn_ensures.clear();
        self.old_bindings.clear();
        self.ensures_result_var = None;
        self.boxed_cell_vars = saved_boxed;

        Ok(())
    }

    /// Collect outer variables mutated (`StmtNode::Set`) inside any nested closure.
    fn collect_closure_mutated_vars(
        stmts: &[Stmt],
        outer_vars: &HashMap<String, Type>,
        out: &mut std::collections::HashSet<String>,
    ) {
        for s in stmts {
            match &s.node {
                StmtNode::Set(_, e, _)
                | StmtNode::GhostSet(_, e, _)
                | StmtNode::Display(e)
                | StmtNode::Return(e)
                | StmtNode::ExprStmt(e)
                | StmtNode::MatchGuard(e) => {
                    Self::collect_closure_mutated_expr(e, outer_vars, out);
                }
                StmtNode::FieldSet(o, _, v) => {
                    Self::collect_closure_mutated_expr(o, outer_vars, out);
                    Self::collect_closure_mutated_expr(v, outer_vars, out);
                }
                StmtNode::Send(o, v) => {
                    Self::collect_closure_mutated_expr(o, outer_vars, out);
                    Self::collect_closure_mutated_expr(v, outer_vars, out);
                }
                StmtNode::If(c, tb, eb) => {
                    Self::collect_closure_mutated_expr(c, outer_vars, out);
                    Self::collect_closure_mutated_vars(tb, outer_vars, out);
                    if let Some(e) = eb {
                        Self::collect_closure_mutated_vars(e, outer_vars, out);
                    }
                }
                StmtNode::RepeatWhile(c, b) | StmtNode::ForEach(_, c, b) => {
                    Self::collect_closure_mutated_expr(c, outer_vars, out);
                    Self::collect_closure_mutated_vars(b, outer_vars, out);
                }
                StmtNode::Match(sc, arms) => {
                    Self::collect_closure_mutated_expr(sc, outer_vars, out);
                    for (_, _, ab) in arms {
                        Self::collect_closure_mutated_vars(ab, outer_vars, out);
                    }
                }
                StmtNode::Spawn(_, args) => {
                    for a in args {
                        Self::collect_closure_mutated_expr(a, outer_vars, out);
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_closure_mutated_expr(
        expr: &Expr,
        outer_vars: &HashMap<String, Type>,
        out: &mut std::collections::HashSet<String>,
    ) {
        match &expr.node {
            ExprNode::Closure(params, body) => {
                let pset: std::collections::HashSet<&String> = params.iter().collect();
                let mut mutated = std::collections::HashSet::new();
                Self::collect_assigned_names(body, &mut mutated);
                for v in mutated {
                    if !pset.contains(&v) && outer_vars.contains_key(&v) {
                        out.insert(v);
                    }
                }
                // Recurse into nested closures too
                Self::collect_closure_mutated_vars(body, outer_vars, out);
            }
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                Self::collect_closure_mutated_expr(l, outer_vars, out);
                Self::collect_closure_mutated_expr(r, outer_vars, out);
            }
            ExprNode::Call(_, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
                for a in args {
                    Self::collect_closure_mutated_expr(a, outer_vars, out);
                }
            }
            ExprNode::MethodCall(o, _, args) => {
                Self::collect_closure_mutated_expr(o, outer_vars, out);
                for a in args {
                    Self::collect_closure_mutated_expr(a, outer_vars, out);
                }
            }
            ExprNode::StructCreate(_, fields) => {
                for (_, fe) in fields {
                    Self::collect_closure_mutated_expr(fe, outer_vars, out);
                }
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    Self::collect_closure_mutated_expr(k, outer_vars, out);
                    Self::collect_closure_mutated_expr(v, outer_vars, out);
                }
            }
            ExprNode::UnaryNot(i)
            | ExprNode::UnaryNeg(i)
            | ExprNode::TryExpr(i)
            | ExprNode::Await(i)
            | ExprNode::Borrow(i)
            | ExprNode::MutBorrow(i)
            | ExprNode::Receive(i)
            | ExprNode::FieldAccess(i, _) => {
                Self::collect_closure_mutated_expr(i, outer_vars, out);
            }
            _ => {}
        }
    }

    fn collect_assigned_names(stmts: &[Stmt], out: &mut std::collections::HashSet<String>) {
        for s in stmts {
            match &s.node {
                StmtNode::Set(name, _, _) => {
                    out.insert(name.clone());
                }
                StmtNode::If(_, tb, eb) => {
                    Self::collect_assigned_names(tb, out);
                    if let Some(e) = eb {
                        Self::collect_assigned_names(e, out);
                    }
                }
                StmtNode::RepeatWhile(_, b) | StmtNode::ForEach(_, _, b) => {
                    Self::collect_assigned_names(b, out);
                }
                StmtNode::Match(_, arms) => {
                    for (_, _, ab) in arms {
                        Self::collect_assigned_names(ab, out);
                    }
                }
                _ => {}
            }
        }
    }

    /// Scan statements for explicit free_list/free_map calls and collect the variable names
    #[allow(dead_code)]
    fn collect_user_freed(stmts: &[Stmt], freed: &mut std::collections::HashSet<String>) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Set(_, expr, _) | StmtNode::ExprStmt(expr) => {
                    // Check if the expression is a call to free_list or free_map
                    if let ExprNode::Call(name, args) = &expr.node {
                        if (name == "free_list" || name == "free_map") && !args.is_empty() {
                            if let ExprNode::Identifier(var_name) = &args[0].node {
                                freed.insert(var_name.clone());
                            }
                        }
                    }
                }
                StmtNode::If(_, then_branch, else_branch) => {
                    Self::collect_user_freed(then_branch, freed);
                    if let Some(else_stmts) = else_branch {
                        Self::collect_user_freed(else_stmts, freed);
                    }
                }
                StmtNode::RepeatWhile(_, body) => {
                    Self::collect_user_freed(body, freed);
                }
                StmtNode::ForEach(_, _, body) => {
                    Self::collect_user_freed(body, freed);
                }
                _ => {}
            }
        }
    }

    /// Scan statements for ownership-transferring calls and collect variable names.
    /// When a list/map/struct variable is passed as a value to a container-insertion
    /// function, ownership is transferred — the container now owns it.
    /// Also tracks variables passed to user-defined functions, since the caller
    /// can't know whether the callee stores the value in a container.
    #[allow(dead_code)]
    fn collect_transferred(stmts: &[Stmt], transferred: &mut std::collections::HashSet<String>,
                           builtins: &std::collections::HashSet<String>) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Set(_, expr, _) | StmtNode::ExprStmt(expr) => {
                    Self::collect_transferred_from_expr(expr, transferred, builtins);
                }
                StmtNode::If(_, then_branch, else_branch) => {
                    Self::collect_transferred(then_branch, transferred, builtins);
                    if let Some(else_stmts) = else_branch {
                        Self::collect_transferred(else_stmts, transferred, builtins);
                    }
                }
                StmtNode::RepeatWhile(_, body) => {
                    Self::collect_transferred(body, transferred, builtins);
                }
                StmtNode::ForEach(_, _, body) => {
                    Self::collect_transferred(body, transferred, builtins);
                }
                StmtNode::Send(_, val) => {
                    // Sending a value over a channel transfers ownership
                    if let ExprNode::Identifier(var_name) = &val.node {
                        transferred.insert(var_name.clone());
                    }
                }
                StmtNode::Return(expr) => {
                    // A return expression may call user functions that consume locals
                    Self::collect_transferred_from_expr(expr, transferred, builtins);
                    // Also mark any identifier directly returned as transferred
                    // (it's being moved out of the function via ret_val)
                    if let ExprNode::Identifier(var_name) = &expr.node {
                        transferred.insert(var_name.clone());
                    }
                }
                StmtNode::Display(expr) => {
                    Self::collect_transferred_from_expr(expr, transferred, builtins);
                }
                StmtNode::Match(_, arms) => {
                    for (_, _, body) in arms {
                        Self::collect_transferred(body, transferred, builtins);
                    }
                }
                _ => {}
            }
        }
    }

    #[allow(dead_code)]
    fn collect_transferred_from_expr(expr: &Expr, transferred: &mut std::collections::HashSet<String>,
                                     builtins: &std::collections::HashSet<String>) {
        if let ExprNode::Call(name, args) = &expr.node {
            match name.as_str() {
                // map_insert(map, key, value) — 3rd arg (index 2) is transferred
                "map_insert" if args.len() >= 3 => {
                    if let ExprNode::Identifier(var_name) = &args[2].node {
                        transferred.insert(var_name.clone());
                    }
                }
                // append_list(list, value) — 2nd arg (index 1) is transferred
                "append_list" if args.len() >= 2 => {
                    if let ExprNode::Identifier(var_name) = &args[1].node {
                        transferred.insert(var_name.clone());
                    }
                }
                // set_list(list, index, value) — 3rd arg (index 2) is transferred
                "set_list" if args.len() >= 3 => {
                    if let ExprNode::Identifier(var_name) = &args[2].node {
                        transferred.insert(var_name.clone());
                    }
                }
                _ => {
                    // For user-defined functions (not builtins), any argument
                    // could be stored in a container by the callee — we can't
                    // know, so mark all identifier args as potentially transferred.
                    if !builtins.contains(name) {
                        for arg in args {
                            if let ExprNode::Identifier(var_name) = &arg.node {
                                transferred.insert(var_name.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    fn gen_method(&mut self, md: &MethodDef) -> Result<(), String> {
        let mut var_types = self.global_constant_types.clone();
        self.list_element_types.clear();
        self.closure_c_names.clear();

        // Type self correctly based on whether the target is an enum or struct
        if self.enum_defs.contains_key(&md.struct_name) {
            var_types.insert("self".to_string(), Type::Enum(md.struct_name.clone()));
        } else {
            var_types.insert("self".to_string(), Type::Struct(md.struct_name.clone()));
        }

        for param in &md.params {
            let param_type = if let Some(ref ann) = param.2 {
                self.type_annotation_to_type(ann)
            } else if param.1 {
                Type::RefList
            } else {
                self.infer_param_struct_type(&param.0, &md.body).unwrap_or(Type::Int)
            };
            var_types.insert(param.0.clone(), param_type);
        }
        self.collect_var_types(&md.body, &mut var_types);
        self.infer_param_types_from_usage(&md.body, &mut var_types);

        let key = format!("{}_{}", md.struct_name, md.name);
        self.current_return_type = self.func_return_types.get(&key).cloned().unwrap_or(Type::Int);

        let mut params_decl = vec!["long long self".to_string()];
        for param in &md.params {
            params_decl.push(format!("long long {}", Self::sanitize_c_name(&param.0)));
        }

        self.out.push_str(&format!("long long {}__{}({}) {{\n", Self::mangle_c_ident(&md.struct_name), Self::mangle_c_ident(&md.name), params_decl.join(", ")));

        // Sorted iteration: HashMap order is nondeterministic and would make the
        // emitted C differ run-to-run (breaks reproducible builds + the
        // byte-identical parity gate between ernos and epc).
        for var_name in { let mut _sv: Vec<&String> = var_types.keys().collect(); _sv.sort(); _sv } {
            let is_param = var_name == "self" || md.params.iter().any(|p| &p.0 == var_name);
            let is_global = self.global_constants.contains(var_name);
            if !is_param && !is_global {
                let safe_var = Self::sanitize_c_name(var_name);
                self.out.push_str(&format!("    long long {} = 0;\n", safe_var));
            }
        }
        self.out.push_str("    long long ret_val = 0;\n    int _ep_saved_root_sp = ep_gc_root_sp;\n\n");

        // Push GC roots for all locals
        let mut gc_root_count = 0;
        // Sorted iteration: HashMap order is nondeterministic and would make the
        // emitted C differ run-to-run (breaks reproducible builds + the
        // byte-identical parity gate between ernos and epc).
        for var_name in { let mut _sv: Vec<&String> = var_types.keys().collect(); _sv.sort(); _sv } {
            let is_param = var_name == "self" || md.params.iter().any(|p| &p.0 == var_name);
            let is_global = self.global_constants.contains(var_name);
            if !is_param && !is_global {
                let t = var_types.get(var_name);
                let should_root = t.map(|ty| {
                    if !needs_gc_root(ty) {
                        md.body.iter().any(|s| stmt_contains_non_primitive_usage(s, var_name, &self.prim_param_flags))
                    } else {
                        true
                    }
                }).unwrap_or(true);
                if should_root {
                    self.out.push_str(&format!("    ep_gc_push_root(&{});\n", Self::sanitize_c_name(var_name)));
                    gc_root_count += 1;
                }
            }
        }
        // Also push self as GC root
        {
            let t = var_types.get("self");
            let should_root = t.map(|ty| {
                if !needs_gc_root(ty) {
                    md.body.iter().any(|s| stmt_contains_non_primitive_usage(s, "self", &self.prim_param_flags))
                } else {
                    true
                }
            }).unwrap_or(true);
            if should_root {
                self.out.push_str("    ep_gc_push_root(&self);\n");
                gc_root_count += 1;
            }
        }
        // Also push params as GC roots
        for param in &md.params {
            let t = var_types.get(&param.0);
            let should_root = t.map(|ty| {
                if !needs_gc_root(ty) {
                    md.body.iter().any(|s| stmt_contains_non_primitive_usage(s, &param.0, &self.prim_param_flags))
                } else {
                    true
                }
            }).unwrap_or(true);
            if should_root {
                self.out.push_str(&format!("    ep_gc_push_root(&{});\n", Self::sanitize_c_name(&param.0)));
                gc_root_count += 1;
            }
        }
        if gc_root_count > 0 {
            self.out.push_str("\n");
        }

        // GC safe point: collect only if this function uses heap-allocated data
        let needs_gc = gc_root_count > 0 || var_types.values().any(|t| 
            matches!(t, Type::List | Type::Map | Type::DynStr | Type::Struct(_) | Type::Enum(_) | Type::RefList)
        );
        if needs_gc {
            self.out.push_str("    ep_gc_maybe_collect();\n\n");
        }

        let method_label = format!("{}.{}", md.struct_name, md.name);
        self.setup_fn_contracts(&method_label, &md.body, &var_types)?;

        for stmt in &md.body {
            self.gen_statement(stmt, &var_types)?;
        }

        self.out.push_str("L_cleanup:\n");
        // Restore GC root stack
        self.out.push_str("    if (ep_gc_root_sp != _ep_saved_root_sp) ep_gc_restore_root_sp(_ep_saved_root_sp);\n");
        self.out.push_str("    return ret_val;\n}\n\n");

        self.current_fn_ensures.clear();
        self.old_bindings.clear();
        self.ensures_result_var = None;

        Ok(())
    }

    fn c_escape_str(s: &str) -> String {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t")
    }

    fn collect_old_exprs(expr: &Expr, seen: &mut std::collections::HashSet<String>, out: &mut Vec<(String, Expr)>) {
        match &expr.node {
            ExprNode::Old(inner) => {
                let key = crate::mir::fmt_expr(inner);
                if seen.insert(key.clone()) {
                    out.push((key, (**inner).clone()));
                }
            }
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                Self::collect_old_exprs(l, seen, out);
                Self::collect_old_exprs(r, seen, out);
            }
            ExprNode::UnaryNot(i)
            | ExprNode::UnaryNeg(i)
            | ExprNode::Borrow(i)
            | ExprNode::MutBorrow(i)
            | ExprNode::Receive(i)
            | ExprNode::FieldAccess(i, _)
            | ExprNode::TryExpr(i)
            | ExprNode::Await(i) => Self::collect_old_exprs(i, seen, out),
            ExprNode::Call(_, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
                for a in args {
                    Self::collect_old_exprs(a, seen, out);
                }
            }
            ExprNode::MethodCall(o, _, args) => {
                Self::collect_old_exprs(o, seen, out);
                for a in args {
                    Self::collect_old_exprs(a, seen, out);
                }
            }
            ExprNode::StructCreate(_, fs) => {
                for (_, v) in fs {
                    Self::collect_old_exprs(v, seen, out);
                }
            }
            ExprNode::MapLiteral(es) => {
                for (k, v) in es {
                    Self::collect_old_exprs(k, seen, out);
                    Self::collect_old_exprs(v, seen, out);
                }
            }
            _ => {}
        }
    }

    fn setup_fn_contracts(
        &mut self,
        fn_name: &str,
        body: &[Stmt],
        var_types: &HashMap<String, Type>,
    ) -> Result<(), String> {
        self.current_fn_name = fn_name.to_string();
        self.current_fn_ensures.clear();
        self.old_bindings.clear();
        self.ensures_result_var = None;

        let mut reqs: Vec<(Expr, crate::ast::Span)> = Vec::new();
        let mut enss: Vec<(Expr, crate::ast::Span)> = Vec::new();
        for s in body {
            match &s.node {
                StmtNode::Requires(e) => reqs.push((e.clone(), s.span)),
                StmtNode::Ensures(e) => enss.push((e.clone(), s.span)),
                _ => {}
            }
        }
        if reqs.is_empty() && enss.is_empty() {
            return Ok(());
        }

        let fn_esc = Self::c_escape_str(fn_name);
        for (req_expr, sp) in &reqs {
            let cond_c = self.gen_expr(req_expr, var_types)?;
            let expr_esc = Self::c_escape_str(&crate::mir::fmt_expr(req_expr));
            self.out.push_str(&format!(
                "    if (!({})) ep_contract_fail(\"requires\", \"{}\", \"{}\", {}LL);\n",
                cond_c, fn_esc, expr_esc, sp.line
            ));
        }

        // Snapshot all `old(...)` expressions referenced in `ensures` at function entry
        let mut seen_old = std::collections::HashSet::new();
        let mut old_exprs = Vec::new();
        for (ens_expr, sp) in &enss {
            if !self.proven_contract_spans.contains(&(sp.line, sp.col)) {
                Self::collect_old_exprs(ens_expr, &mut seen_old, &mut old_exprs);
            }
        }
        for (key, inner_expr) in old_exprs {
            let oid = self.contract_counter;
            self.contract_counter += 1;
            let ovar = format!("_ep_old_{}", oid);
            let val_c = self.gen_expr(&inner_expr, var_types)?;
            self.out.push_str(&format!("    long long {} = {};\n", ovar, val_c));
            self.old_bindings.insert(key, ovar);
        }

        self.current_fn_ensures = enss;
        Ok(())
    }

    fn emit_ensures_checks(
        &mut self,
        ret_var: &str,
        var_types: &HashMap<String, Type>,
    ) -> Result<(), String> {
        if self.current_fn_ensures.is_empty() {
            return Ok(());
        }
        let ensures = self.current_fn_ensures.clone();
        let fn_esc = Self::c_escape_str(&self.current_fn_name);
        let prev_ret = self.ensures_result_var.replace(ret_var.to_string());
        for (ens_expr, sp) in ensures {
            if self.proven_contract_spans.contains(&(sp.line, sp.col)) {
                self.out.push_str(&format!(
                    "    /* ensures proven statically: {} */\n",
                    crate::mir::fmt_expr(&ens_expr).replace("*/", "* /")
                ));
            } else {
                let cond_c = self.gen_expr(&ens_expr, var_types)?;
                let expr_esc = Self::c_escape_str(&crate::mir::fmt_expr(&ens_expr));
                self.out.push_str(&format!(
                    "    if (!({})) ep_contract_fail(\"ensures\", \"{}\", \"{}\", {}LL);\n",
                    cond_c, fn_esc, expr_esc, sp.line
                ));
            }
        }
        self.ensures_result_var = prev_ret;
        Ok(())
    }
}

const RUNTIME_HEADER_AND_SRC: &str = include_str!("../runtime/ep_runtime.c");
const EP_BUILTINS_SRC: &str = include_str!("../runtime/ep_builtins.c");

#[allow(dead_code)]
const C_MAIN_BOOTSTRAPPER: &str = r#"
/* Bootstrapper C main */
int main(int argc, char** argv) {
    {
        unsigned int seed;
        FILE* urand = fopen("/dev/urandom", "rb");
        if (urand && fread(&seed, sizeof(seed), 1, urand) == 1) {
            fclose(urand);
        } else {
            if (urand) fclose(urand);
            seed = (unsigned int)time(NULL) ^ (unsigned int)getpid();
        }
        srand(seed);
    }
    init_ep_args(argc, argv);
    int result = (int)_main();
    ep_gc_shutdown();
    return result;
}
"#;
