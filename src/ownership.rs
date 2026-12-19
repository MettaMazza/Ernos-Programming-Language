/// Zero-GC Deterministic Ownership & RAII Drop Insertion (`--no-gc` / `nogc` / `Without GC.`)
///
/// Mirrors Rattle's zero-GC deterministic memory model:
///   - Enforces strict linear/affine ownership on heap allocations (`List`, `Map`, `Struct`, `Enum`)
///     inside `--no-gc` compilations and `nogc` / `Deterministic` / `Without GC.` functions:
///       * Move-on-transfer (`Set b to a`, passing an owned handle by value to a consuming call,
///         returning an owned local, storing into a container/struct)
///       * Rejects use-after-move (`E0058`), double-move (`E0058`), mutation/move while
///         borrowed (`E0058`), returning a borrow of a local (`E0058`), and GC-backed
///         async/spawn inside zero-GC functions (`E0058`).
///   - Computes NLL-guided deterministic `MirInstr::Drop` sites using CFG liveness
///     (`MirFunction::live_in_per_block()`) and inserts explicit drops into MIR.
///   - Produces a `FuncDropPlan` per zero-GC function so C codegen emits ZERO GC roots,
///     ZERO stop-the-world safepoints, and deterministic `ep_nogc_drop_*` calls with
///     `ep_nogc_assert_zero_leaks()` verification!

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::{Expr, ExprNode, Program, Span, Stmt, StmtNode, TypeAnnotation};
use crate::mir::{MirFunction, MirInstr, MirModule, MirTerminator};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnedKind {
    List,
    Map,
    Struct,
    Enum,
}

#[derive(Debug, Clone)]
pub struct OwnershipError {
    pub code: &'static str,
    pub fn_name: String,
    pub message: String,
    pub span: Span,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FuncDropPlan {
    pub fn_name: String,
    pub is_nogc: bool,
    /// Owned heap variables (locals + non-borrowed owned heap params) that must be
    /// deterministically dropped if non-null on reassignment or function exit.
    pub owned_vars: BTreeMap<String, OwnedKind>,
    /// Variables moved out at statement spans `(line, col) -> var_name` (for null-out).
    pub moved_vars_at_call: HashMap<(usize, usize), Vec<String>>,
    /// Number of `MirInstr::Drop` instructions inserted into MIR for this function.
    pub mir_drops_inserted: usize,
}

#[derive(Debug, Clone, Default)]
pub struct OwnershipReport {
    pub errors: Vec<OwnershipError>,
    pub plans: HashMap<String, FuncDropPlan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarState {
    Owned,
    Moved,
    Borrowed,
}

/// Analyze ownership for all zero-GC functions (or all functions when `global_nogc == true`),
/// enforce strict linear/affine safety (`E0058`), insert `MirInstr::Drop` into `mir_mod`,
/// and return per-function `FuncDropPlan`s for deterministic C codegen.
pub fn analyze_program(
    program: &Program,
    mir_mod: &mut MirModule,
    global_nogc: bool,
) -> OwnershipReport {
    let mut report = OwnershipReport::default();

    // Collect callee parameter borrow-ness and return ownership kinds
    let mut fn_param_borrows: HashMap<String, Vec<bool>> = HashMap::new();
    let mut fn_return_kind: HashMap<String, OwnedKind> = HashMap::new();
    let mut async_fns: HashSet<String> = HashSet::new();
    let mut struct_names: HashSet<String> = program.struct_defs.iter().map(|s| s.name.clone()).collect();
    let enum_names: HashSet<String> = program.enum_defs.iter().map(|e| e.name.clone()).collect();
    let mut variant_to_enum: HashSet<String> = HashSet::new();
    for ed in &program.enum_defs {
        for (v, _) in &ed.variants {
            variant_to_enum.insert(v.clone());
        }
    }
    let _ = &mut struct_names;

    for f in &program.functions {
        if f.is_async {
            async_fns.insert(f.name.clone());
        }
        fn_param_borrows.insert(
            f.name.clone(),
            f.params.iter().map(|(_, is_b, _)| *is_b).collect(),
        );
        if let Some(ref rt) = f.return_type {
            if let Some(k) = type_ann_to_owned_kind(rt, &struct_names, &enum_names) {
                fn_return_kind.insert(f.name.clone(), k);
            }
        }
    }

    for func in &program.functions {
        if func.is_ghost {
            continue;
        }
        let is_nogc = global_nogc || func.is_nogc;
        if !is_nogc {
            continue;
        }
        if func.is_async {
            report.errors.push(OwnershipError {
                code: "E0058",
                fn_name: func.name.clone(),
                message: format!(
                    "Zero-GC function '{}' cannot be `async` (async coroutines use GC-managed task frames)",
                    func.name
                ),
                span: func.body.first().map(|s| s.span).unwrap_or_default(),
                hint: Some("Remove `async` or drop `--no-gc`/`Without GC.` from this function.".to_string()),
            });
            continue;
        }

        let mut ctx = FuncOwnershipCtx {
            fn_name: func.name.clone(),
            struct_names: &struct_names,
            enum_names: &enum_names,
            variant_to_enum: &variant_to_enum,
            fn_param_borrows: &fn_param_borrows,
            fn_return_kind: &fn_return_kind,
            async_fns: &async_fns,
            kinds: BTreeMap::new(),
            states: HashMap::new(),
            borrows_of: HashMap::new(),
            borrow_target: HashMap::new(),
            borrowed_params: HashSet::new(),
            moved_vars_at_call: HashMap::new(),
            errors: Vec::new(),
        };

        // Register parameters
        for (pname, is_borrow, ann) in &func.params {
            if *is_borrow {
                ctx.borrowed_params.insert(pname.clone());
                ctx.states.insert(pname.clone(), VarState::Borrowed);
            } else if let Some(ta) = ann {
                if let Some(k) = type_ann_to_owned_kind(ta, &struct_names, &enum_names) {
                    ctx.kinds.insert(pname.clone(), k);
                    ctx.states.insert(pname.clone(), VarState::Owned);
                }
            }
        }

        ctx.check_stmts(&func.body);

        // Insert deterministic `MirInstr::Drop` into MIR using CFG liveness
        let mut mir_drops = 0usize;
        if let Some(mf) = mir_mod.functions.iter_mut().find(|m| m.name == func.name) {
            mf.is_nogc = true;
            mir_drops = insert_mir_drops(mf, &ctx.kinds);
        }

        report.errors.extend(ctx.errors);
        report.plans.insert(
            func.name.clone(),
            FuncDropPlan {
                fn_name: func.name.clone(),
                is_nogc: true,
                owned_vars: ctx.kinds,
                moved_vars_at_call: ctx.moved_vars_at_call,
                mir_drops_inserted: mir_drops,
            },
        );
    }

    report
}

fn type_ann_to_owned_kind(
    ann: &TypeAnnotation,
    structs: &HashSet<String>,
    enums: &HashSet<String>,
) -> Option<OwnedKind> {
    match ann {
        TypeAnnotation::List => Some(OwnedKind::List),
        TypeAnnotation::UserDefined(n) => {
            if n == "Map" || n == "map" {
                Some(OwnedKind::Map)
            } else if n == "List" || n == "list" {
                Some(OwnedKind::List)
            } else if structs.contains(n) {
                Some(OwnedKind::Struct)
            } else if enums.contains(n) {
                Some(OwnedKind::Enum)
            } else {
                None
            }
        }
        TypeAnnotation::Generic(n, _) => {
            if n == "List" || n == "list" {
                Some(OwnedKind::List)
            } else if n == "Map" || n == "map" {
                Some(OwnedKind::Map)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Built-in functions that only READ (borrow) their handle argument(s) without taking ownership.
fn is_borrowing_builtin(name: &str) -> bool {
    matches!(
        name,
        "length_list"
            | "ep_len"
            | "get_list"
            | "set_list"
            | "append_list"
            | "pop_list"
            | "remove_list"
            | "ep_list_last"
            | "map_insert"
            | "map_get_val"
            | "map_contains"
            | "map_delete"
            | "map_size"
            | "map_keys"
            | "map_values"
            | "display_string"
            | "string_length"
            | "utf8_length"
            | "byte_length"
            | "ep_abs"
            | "ep_nogc_live_count"
    )
}

struct FuncOwnershipCtx<'a> {
    fn_name: String,
    struct_names: &'a HashSet<String>,
    enum_names: &'a HashSet<String>,
    variant_to_enum: &'a HashSet<String>,
    fn_param_borrows: &'a HashMap<String, Vec<bool>>,
    fn_return_kind: &'a HashMap<String, OwnedKind>,
    async_fns: &'a HashSet<String>,
    kinds: BTreeMap<String, OwnedKind>,
    states: HashMap<String, VarState>,
    borrows_of: HashMap<String, usize>,
    borrow_target: HashMap<String, String>,
    borrowed_params: HashSet<String>,
    moved_vars_at_call: HashMap<(usize, usize), Vec<String>>,
    errors: Vec<OwnershipError>,
}

impl<'a> FuncOwnershipCtx<'a> {
    fn infer_expr_kind(&self, expr: &Expr) -> Option<OwnedKind> {
        match &expr.node {
            ExprNode::ListLiteral(_) => Some(OwnedKind::List),
            ExprNode::MapLiteral(_) => Some(OwnedKind::Map),
            ExprNode::StructCreate(_, _) => Some(OwnedKind::Struct),
            ExprNode::EnumCreate(_, _, _) => Some(OwnedKind::Enum),
            ExprNode::Identifier(n) => {
                if let Some(&k) = self.kinds.get(n) {
                    Some(k)
                } else if self.variant_to_enum.contains(n) {
                    Some(OwnedKind::Enum)
                } else {
                    None
                }
            }
            ExprNode::Call(callee, _) => match callee.as_str() {
                "create_list" => Some(OwnedKind::List),
                "create_map" => Some(OwnedKind::Map),
                other => self.fn_return_kind.get(other).copied(),
            },
            _ => None,
        }
    }

    fn err(&mut self, msg: String, span: Span, hint: Option<String>) {
        self.errors.push(OwnershipError {
            code: "E0058",
            fn_name: self.fn_name.clone(),
            message: msg,
            span,
            hint,
        });
    }

    fn ensure_readable(&mut self, name: &str, span: Span) {
        if self.states.get(name) == Some(&VarState::Moved) {
            self.err(
                format!(
                    "Zero-GC ownership error in '{}': use of moved value '{}'",
                    self.fn_name, name
                ),
                span,
                Some(format!(
                    "Pass `borrow {}` if you want to keep using '{}' after the call/transfer.",
                    name, name
                )),
            );
        }
    }

    fn move_var(&mut self, name: &str, span: Span, reason: &str) {
        if !self.kinds.contains_key(name) {
            return;
        }
        if self.states.get(name) == Some(&VarState::Moved) {
            self.err(
                format!(
                    "Zero-GC ownership error in '{}': value '{}' was already moved ({})",
                    self.fn_name, name, reason
                ),
                span,
                Some("Each owned heap handle in zero-GC mode has exactly one owner.".to_string()),
            );
            return;
        }
        if *self.borrows_of.get(name).unwrap_or(&0) > 0 {
            self.err(
                format!(
                    "Zero-GC ownership error in '{}': cannot move '{}' while it is borrowed ({})",
                    self.fn_name, name, reason
                ),
                span,
                Some("Finish using any active borrows before moving this handle.".to_string()),
            );
            return;
        }
        self.states.insert(name.to_string(), VarState::Moved);
    }

    fn check_expr(&mut self, expr: &Expr) {
        match &expr.node {
            ExprNode::Identifier(n) => {
                self.ensure_readable(n, expr.span);
            }
            ExprNode::Borrow(inner) => {
                if let ExprNode::Identifier(n) = &inner.node {
                    self.ensure_readable(n, expr.span);
                } else {
                    self.check_expr(inner);
                }
            }
            ExprNode::Binary(l, _, r)
            | ExprNode::Comparison(l, _, r)
            | ExprNode::Logical(l, _, r) => {
                self.check_expr(l);
                self.check_expr(r);
            }
            ExprNode::UnaryNot(i)
            | ExprNode::UnaryNeg(i)
            | ExprNode::FieldAccess(i, _)
            | ExprNode::TryExpr(i)
            | ExprNode::Old(i) => {
                self.check_expr(i);
            }
            ExprNode::Await(_) => {
                self.err(
                    format!("Zero-GC function '{}' cannot use `await`", self.fn_name),
                    expr.span,
                    None,
                );
            }
            ExprNode::ListLiteral(elems) => {
                for el in elems {
                    self.check_expr(el);
                    if let ExprNode::Identifier(n) = &el.node {
                        self.move_var(n, el.span, "stored into list literal");
                    }
                }
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    self.check_expr(k);
                    self.check_expr(v);
                    if let ExprNode::Identifier(n) = &v.node {
                        self.move_var(n, v.span, "stored into map literal");
                    }
                }
            }
            ExprNode::StructCreate(_, fields) => {
                for (_, v) in fields {
                    self.check_expr(v);
                    if let ExprNode::Identifier(n) = &v.node {
                        self.move_var(n, v.span, "moved into struct field");
                    }
                }
            }
            ExprNode::EnumCreate(_, _, args) => {
                for a in args {
                    self.check_expr(a);
                    if let ExprNode::Identifier(n) = &a.node {
                        self.move_var(n, a.span, "moved into enum payload");
                    }
                }
            }
            ExprNode::Call(callee, args) => {
                if self.async_fns.contains(callee) {
                    self.err(
                        format!(
                            "Zero-GC function '{}' cannot call async function '{}'",
                            self.fn_name, callee
                        ),
                        expr.span,
                        None,
                    );
                }
                if callee == "free_list" || callee == "free_map" {
                    if let Some(first) = args.first() {
                        if let ExprNode::Identifier(n) = &first.node {
                            self.move_var(n, first.span, "explicitly freed");
                        }
                    }
                    return;
                }
                let borrows_sig = self.fn_param_borrows.get(callee);
                let mut moved_here = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    self.check_expr(a);
                    if let ExprNode::Identifier(n) = &a.node {
                        if !self.kinds.contains_key(n) {
                            continue;
                        }
                        if is_borrowing_builtin(callee) {
                            // Container insertion moves the VALUE argument if it is itself an owned handle
                            let moves_val = (callee == "append_list" && i == 1)
                                || (callee == "set_list" && i == 2)
                                || (callee == "map_insert" && i == 2);
                            if moves_val {
                                self.move_var(n, a.span, &format!("moved into {}", callee));
                                moved_here.push(n.clone());
                            }
                        } else {
                            let param_is_borrow = borrows_sig
                                .and_then(|v| v.get(i).copied())
                                .unwrap_or(false);
                            if !param_is_borrow {
                                self.move_var(n, a.span, &format!("passed by value to '{}'", callee));
                                moved_here.push(n.clone());
                            }
                        }
                    }
                }
                if !moved_here.is_empty() {
                    self.moved_vars_at_call
                        .entry((expr.span.line, expr.span.col))
                        .or_default()
                        .extend(moved_here);
                }
            }
            ExprNode::MethodCall(obj, _, args) => {
                self.check_expr(obj);
                for a in args {
                    self.check_expr(a);
                }
            }
            ExprNode::Closure(_, _) => {
                self.err(
                    format!(
                        "Zero-GC function '{}' cannot allocate GC-managed heap closures",
                        self.fn_name
                    ),
                    expr.span,
                    Some("Use a named helper function instead of a capturing closure in zero-GC mode.".to_string()),
                );
            }
            _ => {}
        }
    }

    fn check_stmts(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Set(name, expr, type_ann) => {
                    // Reject overwriting a variable that currently has active borrows
                    if *self.borrows_of.get(name).unwrap_or(&0) > 0 {
                        self.err(
                            format!(
                                "Zero-GC ownership error in '{}': cannot reassign '{}' while it is borrowed",
                                self.fn_name, name
                            ),
                            stmt.span,
                            None,
                        );
                    }
                    // Release any previous borrow held by `name`
                    if let Some(prev_target) = self.borrow_target.remove(name) {
                        if let Some(c) = self.borrows_of.get_mut(&prev_target) {
                            *c = c.saturating_sub(1);
                        }
                    }

                    if let ExprNode::Borrow(inner) = &expr.node {
                        if let ExprNode::Identifier(target) = &inner.node {
                            self.ensure_readable(target, expr.span);
                            self.borrow_target.insert(name.clone(), target.clone());
                            *self.borrows_of.entry(target.clone()).or_insert(0) += 1;
                            self.states.insert(name.clone(), VarState::Borrowed);
                        } else {
                            self.check_expr(inner);
                        }
                        continue;
                    }

                    // Check reads/moves in RHS
                    self.check_expr(expr);

                    // Direct ownership transfer: `Set b to a`
                    if let ExprNode::Identifier(src) = &expr.node {
                        if src != name && self.kinds.contains_key(src) {
                            let k = self.kinds[src];
                            self.move_var(src, expr.span, &format!("assigned to '{}'", name));
                            self.kinds.insert(name.clone(), k);
                            self.states.insert(name.clone(), VarState::Owned);
                            continue;
                        }
                    }

                    let inferred = type_ann
                        .as_ref()
                        .and_then(|ta| type_ann_to_owned_kind(ta, self.struct_names, self.enum_names))
                        .or_else(|| self.infer_expr_kind(expr));
                    if let Some(k) = inferred {
                        self.kinds.insert(name.clone(), k);
                        self.states.insert(name.clone(), VarState::Owned);
                    }
                }
                StmtNode::Return(expr) => {
                    self.check_expr(expr);
                    match &expr.node {
                        ExprNode::Borrow(inner) => {
                            if let ExprNode::Identifier(target) = &inner.node {
                                if !self.borrowed_params.contains(target) {
                                    self.err(
                                        format!(
                                            "Zero-GC ownership error in '{}': cannot return borrow of local '{}'",
                                            self.fn_name, target
                                        ),
                                        stmt.span,
                                        Some("Return the owned value directly instead of borrowing a local.".to_string()),
                                    );
                                }
                            }
                        }
                        ExprNode::Identifier(n) => {
                            if self.states.get(n) == Some(&VarState::Borrowed)
                                && !self.borrowed_params.contains(n)
                            {
                                self.err(
                                    format!(
                                        "Zero-GC ownership error in '{}': cannot return local borrow '{}'",
                                        self.fn_name, n
                                    ),
                                    stmt.span,
                                    None,
                                );
                            } else if self.kinds.contains_key(n) {
                                self.move_var(n, expr.span, "returned to caller");
                            }
                        }
                        _ => {}
                    }
                }
                StmtNode::If(cond, tb, eb) => {
                    self.check_expr(cond);
                    let saved_states = self.states.clone();
                    let saved_borrows = self.borrows_of.clone();
                    let saved_targets = self.borrow_target.clone();
                    self.check_stmts(tb);
                    let then_states = self.states.clone();

                    self.states = saved_states.clone();
                    self.borrows_of = saved_borrows.clone();
                    self.borrow_target = saved_targets.clone();
                    if let Some(e) = eb {
                        self.check_stmts(e);
                    }
                    let else_states = self.states.clone();

                    // Conservative join: if moved on either branch, consider moved after merge
                    for (k, st) in &mut self.states {
                        if then_states.get(k) == Some(&VarState::Moved)
                            || else_states.get(k) == Some(&VarState::Moved)
                        {
                            *st = VarState::Moved;
                        }
                    }
                    for (k, st) in then_states {
                        self.states.entry(k).or_insert(st);
                    }
                    for (k, st) in else_states {
                        self.states.entry(k).or_insert(st);
                    }
                }
                StmtNode::RepeatWhile(cond, body) => {
                    self.check_expr(cond);
                    self.check_stmts(body);
                }
                StmtNode::ForEach(_, iter, body) => {
                    self.check_expr(iter);
                    self.check_stmts(body);
                }
                StmtNode::Display(e)
                | StmtNode::ExprStmt(e)
                | StmtNode::MatchGuard(e)
                | StmtNode::Requires(e)
                | StmtNode::Invariant(e)
                | StmtNode::Decreases(e)
                | StmtNode::Assert(e) => {
                    self.check_expr(e);
                }
                StmtNode::FieldSet(o, _, v) => {
                    self.check_expr(o);
                    self.check_expr(v);
                    if let ExprNode::Identifier(n) = &v.node {
                        self.move_var(n, v.span, "moved into struct field");
                    }
                }
                StmtNode::Match(e, arms) => {
                    self.check_expr(e);
                    for (_, _, body) in arms {
                        self.check_stmts(body);
                    }
                }
                StmtNode::Spawn(_, _) | StmtNode::Send(_, _) => {
                    self.err(
                        format!(
                            "Zero-GC function '{}' cannot spawn detached GC threads or channels",
                            self.fn_name
                        ),
                        stmt.span,
                        None,
                    );
                }
                StmtNode::Ensures(_)
                | StmtNode::GhostSet(_, _, _)
                | StmtNode::UseLemma(_, _)
                | StmtNode::Break
                | StmtNode::Continue => {}
            }
        }
    }
}

/// Insert deterministic `MirInstr::Drop { var, span }` instructions into a `MirFunction`
/// before every `MirTerminator::Return` for owned locals that are NOT the returned identifier,
/// plus early dead-after-use drops guided by CFG `live_in_per_block()`.
fn insert_mir_drops(mf: &mut MirFunction, owned_vars: &BTreeMap<String, OwnedKind>) -> usize {
    if owned_vars.is_empty() {
        return 0;
    }
    let live_in = mf.live_in_per_block();
    let mut inserted = 0usize;

    for bb in &mut mf.blocks {
        if let MirTerminator::Return(ret_opt, span) = &bb.terminator {
            let returned_var = ret_opt.as_ref().and_then(|e| match &e.node {
                ExprNode::Identifier(n) => Some(n.as_str()),
                _ => None,
            });
            // Drop every owned var in reverse deterministic order unless it's being returned
            for var in owned_vars.keys().rev() {
                if returned_var == Some(var.as_str()) {
                    continue;
                }
                let already_dropped = bb
                    .instrs
                    .iter()
                    .any(|i| matches!(i, MirInstr::Drop { var: v, .. } if v == var));
                if !already_dropped {
                    bb.instrs.push(MirInstr::Drop {
                        var: var.clone(),
                        span: *span,
                    });
                    inserted += 1;
                }
            }
        } else {
            // If an owned var is assigned in this block and dead in ALL successor blocks, drop at end of block!
            let succs: Vec<usize> = match &bb.terminator {
                MirTerminator::Goto(t) => vec![*t],
                MirTerminator::Branch { then_bb, else_bb, .. } => vec![*then_bb, *else_bb],
                MirTerminator::Switch { targets, default_bb, .. } => {
                    let mut v: Vec<usize> = targets.iter().map(|(_, b)| *b).collect();
                    if let Some(d) = default_bb {
                        v.push(*d);
                    }
                    v
                }
                MirTerminator::Return(_, _) => vec![],
            };
            let mut defined_here = Vec::new();
            for ins in &bb.instrs {
                if let MirInstr::Assign { dst, span, .. } = ins {
                    if owned_vars.contains_key(dst) {
                        defined_here.push((dst.clone(), *span));
                    }
                }
            }
            for (var, span) in defined_here {
                let live_after = succs
                    .iter()
                    .any(|sid| live_in.get(sid).is_some_and(|s| s.contains(&var)));
                if !live_after {
                    bb.instrs.push(MirInstr::Drop { var, span });
                    inserted += 1;
                }
            }
        }
    }
    inserted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::mir::MirModule;
    use crate::parser::Parser;

    fn run_ownership(src: &str, global_nogc: bool) -> (OwnershipReport, MirModule) {
        let mut lex = Lexer::new(src);
        let toks = lex.tokenize().expect("lex");
        let mut par = Parser::new(toks);
        let prog = par.parse_program().expect("parse");
        let mut mir_mod = MirModule::lower_program(&prog);
        let rep = analyze_program(&prog, &mut mir_mod, global_nogc);
        (rep, mir_mod)
    }

    #[test]
    fn test_nogc_inserts_deterministic_mir_drops_and_plans() {
        let src = r#"
To build_sum returning Int:
    Without GC.
    Let xs be [10, 20, 30].
    Let total be get_list(xs and 0) + get_list(xs and 2).
    Return total.
"#;
        let (rep, mir_mod) = run_ownership(src, false);
        assert!(rep.errors.is_empty(), "unexpected errors: {:?}", rep.errors);
        let plan = rep.plans.get("build_sum").expect("plan");
        assert_eq!(plan.owned_vars.get("xs"), Some(&OwnedKind::List));
        assert!(plan.mir_drops_inserted >= 1, "expected MirInstr::Drop insertion");
        let dump = mir_mod.dump();
        assert!(dump.contains("drop xs"), "expected `drop xs` in MIR:\n{}", dump);
    }

    #[test]
    fn test_nogc_rejects_use_after_move() {
        let src = r#"
To bad_move returning Int:
    Without GC.
    Let a be [1, 2, 3].
    Let b be a.
    Return length_list(a) + length_list(b).
"#;
        let (rep, _) = run_ownership(src, false);
        assert!(
            rep.errors.iter().any(|e| e.code == "E0058" && e.message.contains("use of moved value 'a'")),
            "expected E0058 use-after-move, got {:?}",
            rep.errors
        );
    }

    #[test]
    fn test_nogc_rejects_return_of_local_borrow() {
        let src = r#"
To bad_borrow returning List:
    Without GC.
    Let xs be [1, 2].
    Let r be borrow xs.
    Return r.
"#;
        let (rep, _) = run_ownership(src, false);
        assert!(
            rep.errors.iter().any(|e| e.code == "E0058" && e.message.contains("local borrow")),
            "expected E0058 local borrow rejection, got {:?}",
            rep.errors
        );
    }
}
