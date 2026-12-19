#![deny(unused_imports)]
pub mod token;
pub mod lexer;
pub mod ast;
pub mod parser;
pub mod codegen;
pub mod type_check;
pub mod diagnostics;
pub mod borrow_check;
pub mod optimizer;
pub mod arm64;
pub mod native_codegen;
pub mod x86_64_codegen;
pub mod llvm_codegen;
pub mod bind_c;
pub mod lsp;
pub mod transpile_py;
pub mod transpile_c;
pub mod transpile_js;
pub mod transpile_go;
pub mod transpile_rb;
pub mod transpile_rs;
pub mod transpile_java;
pub mod transpile_ts;
pub mod emit_python;
pub mod emit_js;
pub mod emit_c;
pub mod emit_prose;
pub mod i18n_tables;
pub mod i18n;
pub mod package_fs;
pub mod mir;
pub mod mir_opt;
pub mod machine_model;
pub mod ownership;
pub mod proof_kernel;
pub mod smt;
pub mod verify_cache;
pub mod verifier;

use std::env;
use std::fs;
use std::process::Command;
use std::path::{Path, PathBuf};
use std::collections::HashSet;

fn resolve_import_path(current_file: &Path, import_path: &str) -> PathBuf {
    let stdlib_modules = ["math", "hash", "net", "json", "string", "sql", "gui", "crypto", "fs", "http", "collections", "sort", "datetime", "os", "test", "log", "sync", "regex", "csv", "websocket", "static_server", "toml", "select", "structured"];
    if stdlib_modules.contains(&import_path) {
        let stdlib_path = Path::new("stdlib").join(format!("{}.ep", import_path));
        if stdlib_path.exists() {
            return stdlib_path;
        }
        if let Ok(exe_path) = env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                let exe_stdlib = exe_dir.join("stdlib").join(format!("{}.ep", import_path));
                if exe_stdlib.exists() {
                    return exe_stdlib;
                }
            }
        }
    }

    let mut resolved = current_file.parent().unwrap_or(Path::new("")).join(import_path);
    if !resolved.exists() && !import_path.ends_with(".ep") {
        resolved.set_extension("ep");
    }
    if resolved.exists() {
        return resolved;
    }

    // Try resolving from local packages directory 'ernos_modules'
    // 1. Relative to the current source file being compiled
    if let Some(parent) = current_file.parent() {
        let rel_modules = parent.join("ernos_modules").join(import_path);
        let src_lib = rel_modules.join("src").join("lib.ep");
        if src_lib.exists() {
            return src_lib;
        }
        let lib_ep = rel_modules.join("lib.ep");
        if lib_ep.exists() {
            return lib_ep;
        }
    }

    // 2. Relative to CWD
    let ernos_modules_path = Path::new("ernos_modules").join(import_path);
    let src_lib = ernos_modules_path.join("src").join("lib.ep");
    if src_lib.exists() {
        return src_lib;
    }
    let lib_ep = ernos_modules_path.join("lib.ep");
    if lib_ep.exists() {
        return lib_ep;
    }

    resolved
}

fn rewrite_type_ann_privates(ta: &mut ast::TypeAnnotation, priv_types: &std::collections::HashMap<String, String>) {
    match ta {
        ast::TypeAnnotation::UserDefined(name) => {
            if let Some(mangled) = priv_types.get(name.as_str()) {
                *name = mangled.clone();
            }
        }
        ast::TypeAnnotation::Generic(name, args) => {
            if let Some(mangled) = priv_types.get(name.as_str()) {
                *name = mangled.clone();
            }
            for a in args.iter_mut() {
                rewrite_type_ann_privates(a, priv_types);
            }
        }
        _ => {}
    }
}

fn rewrite_expr_privates(
    expr: &mut ast::Expr,
    priv_funcs: &std::collections::HashMap<String, String>,
    priv_types: &std::collections::HashMap<String, String>,
    priv_variants: &std::collections::HashMap<String, String>,
) {
    match &mut expr.node {
        ast::ExprNode::Identifier(name) => {
            if let Some(m) = priv_variants.get(name.as_str()).or_else(|| priv_funcs.get(name.as_str())) {
                *name = m.clone();
            }
        }
        ast::ExprNode::Call(callee, args) => {
            if let Some(m) = priv_funcs.get(callee.as_str()) {
                *callee = m.clone();
            }
            for a in args.iter_mut() {
                rewrite_expr_privates(a, priv_funcs, priv_types, priv_variants);
            }
        }
        ast::ExprNode::StructCreate(sname, fields) => {
            if let Some(m) = priv_types.get(sname.as_str()) {
                *sname = m.clone();
            }
            for (_, v) in fields.iter_mut() {
                rewrite_expr_privates(v, priv_funcs, priv_types, priv_variants);
            }
        }
        ast::ExprNode::EnumCreate(ename, vname, args) => {
            if let Some(m) = priv_types.get(ename.as_str()) {
                *ename = m.clone();
            }
            if let Some(m) = priv_variants.get(vname.as_str()) {
                *vname = m.clone();
            }
            for a in args.iter_mut() {
                rewrite_expr_privates(a, priv_funcs, priv_types, priv_variants);
            }
        }
        ast::ExprNode::Binary(l, _, r) | ast::ExprNode::Comparison(l, _, r) | ast::ExprNode::Logical(l, _, r) => {
            rewrite_expr_privates(l, priv_funcs, priv_types, priv_variants);
            rewrite_expr_privates(r, priv_funcs, priv_types, priv_variants);
        }
        ast::ExprNode::UnaryNot(e)
        | ast::ExprNode::UnaryNeg(e)
        | ast::ExprNode::Borrow(e)
        | ast::ExprNode::MutBorrow(e)
        | ast::ExprNode::Receive(e)
        | ast::ExprNode::FieldAccess(e, _)
        | ast::ExprNode::TryExpr(e)
        | ast::ExprNode::Await(e) => {
            rewrite_expr_privates(e, priv_funcs, priv_types, priv_variants);
        }
        ast::ExprNode::MethodCall(recv, _, args) => {
            rewrite_expr_privates(recv, priv_funcs, priv_types, priv_variants);
            for a in args.iter_mut() {
                rewrite_expr_privates(a, priv_funcs, priv_types, priv_variants);
            }
        }
        ast::ExprNode::ListLiteral(elems) => {
            for e in elems.iter_mut() {
                rewrite_expr_privates(e, priv_funcs, priv_types, priv_variants);
            }
        }
        ast::ExprNode::MapLiteral(entries) => {
            for (k, v) in entries.iter_mut() {
                rewrite_expr_privates(k, priv_funcs, priv_types, priv_variants);
                rewrite_expr_privates(v, priv_funcs, priv_types, priv_variants);
            }
        }
        ast::ExprNode::Closure(_, body) => {
            rewrite_stmts_privates(body, priv_funcs, priv_types, priv_variants);
        }
        ast::ExprNode::Old(inner) => {
            rewrite_expr_privates(inner, priv_funcs, priv_types, priv_variants);
        }
        ast::ExprNode::ForAll { domain, body, .. } | ast::ExprNode::Exists { domain, body, .. } => {
            match domain {
                ast::QuantDomain::Range(lo, hi) => {
                    rewrite_expr_privates(lo, priv_funcs, priv_types, priv_variants);
                    rewrite_expr_privates(hi, priv_funcs, priv_types, priv_variants);
                }
                ast::QuantDomain::List(xs) => {
                    rewrite_expr_privates(xs, priv_funcs, priv_types, priv_variants);
                }
            }
            rewrite_expr_privates(body, priv_funcs, priv_types, priv_variants);
        }
        ast::ExprNode::Hole(_)
        | ast::ExprNode::Integer(_)
        | ast::ExprNode::FloatLiteral(_)
        | ast::ExprNode::BoolLiteral(_)
        | ast::ExprNode::StringLiteral(_)
        | ast::ExprNode::Channel => {}
    }
}

fn rewrite_stmts_privates(
    stmts: &mut [ast::Stmt],
    priv_funcs: &std::collections::HashMap<String, String>,
    priv_types: &std::collections::HashMap<String, String>,
    priv_variants: &std::collections::HashMap<String, String>,
) {
    for stmt in stmts.iter_mut() {
        match &mut stmt.node {
            ast::StmtNode::Set(_, e, ta) => {
                rewrite_expr_privates(e, priv_funcs, priv_types, priv_variants);
                if let Some(t) = ta {
                    rewrite_type_ann_privates(t, priv_types);
                }
            }
            ast::StmtNode::If(c, tb, eb) => {
                rewrite_expr_privates(c, priv_funcs, priv_types, priv_variants);
                rewrite_stmts_privates(tb, priv_funcs, priv_types, priv_variants);
                if let Some(e) = eb {
                    rewrite_stmts_privates(e, priv_funcs, priv_types, priv_variants);
                }
            }
            ast::StmtNode::RepeatWhile(c, body) => {
                rewrite_expr_privates(c, priv_funcs, priv_types, priv_variants);
                rewrite_stmts_privates(body, priv_funcs, priv_types, priv_variants);
            }
            ast::StmtNode::Return(e)
            | ast::StmtNode::Display(e)
            | ast::StmtNode::ExprStmt(e)
            | ast::StmtNode::MatchGuard(e)
            | ast::StmtNode::Requires(e)
            | ast::StmtNode::Ensures(e)
            | ast::StmtNode::Invariant(e)
            | ast::StmtNode::Decreases(e)
            | ast::StmtNode::Assert(e) => {
                rewrite_expr_privates(e, priv_funcs, priv_types, priv_variants);
            }
            ast::StmtNode::GhostSet(_, e, ta) => {
                rewrite_expr_privates(e, priv_funcs, priv_types, priv_variants);
                if let Some(t) = ta {
                    rewrite_type_ann_privates(t, priv_types);
                }
            }
            ast::StmtNode::UseLemma(fname, args) => {
                if let Some(m) = priv_funcs.get(fname.as_str()) {
                    *fname = m.clone();
                }
                for a in args.iter_mut() {
                    rewrite_expr_privates(a, priv_funcs, priv_types, priv_variants);
                }
            }
            ast::StmtNode::Spawn(fname, args) => {
                if let Some(m) = priv_funcs.get(fname.as_str()) {
                    *fname = m.clone();
                }
                for a in args.iter_mut() {
                    rewrite_expr_privates(a, priv_funcs, priv_types, priv_variants);
                }
            }
            ast::StmtNode::Send(v, c) => {
                rewrite_expr_privates(v, priv_funcs, priv_types, priv_variants);
                rewrite_expr_privates(c, priv_funcs, priv_types, priv_variants);
            }
            ast::StmtNode::FieldSet(o, _, v) => {
                rewrite_expr_privates(o, priv_funcs, priv_types, priv_variants);
                rewrite_expr_privates(v, priv_funcs, priv_types, priv_variants);
            }
            ast::StmtNode::Match(e, arms) => {
                rewrite_expr_privates(e, priv_funcs, priv_types, priv_variants);
                for (pat, _, body) in arms.iter_mut() {
                    if !priv_variants.is_empty() {
                        let mapped: Vec<String> = pat
                            .split('\x1f')
                            .map(|sub| priv_variants.get(sub).cloned().unwrap_or_else(|| sub.to_string()))
                            .collect();
                        *pat = mapped.join("\x1f");
                    }
                    rewrite_stmts_privates(body, priv_funcs, priv_types, priv_variants);
                }
            }
            ast::StmtNode::ForEach(_, it, body) => {
                rewrite_expr_privates(it, priv_funcs, priv_types, priv_variants);
                rewrite_stmts_privates(body, priv_funcs, priv_types, priv_variants);
            }
            ast::StmtNode::Break | ast::StmtNode::Continue => {}
        }
    }
}

fn mangle_module_privates(
    program: &mut ast::Program,
    mod_idx: usize,
    canonical_path: &Path,
    private_symbols: &mut std::collections::HashMap<String, String>,
) {
    let mut priv_funcs = std::collections::HashMap::new();
    let mut priv_types = std::collections::HashMap::new();
    let mut priv_variants = std::collections::HashMap::new();
    let mod_label = canonical_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("module")
        .to_string();

    for f in &mut program.functions {
        if f.is_private {
            let orig = f.name.clone();
            let mangled = format!("__ep_priv_{}_{}", mod_idx, orig);
            priv_funcs.insert(orig.clone(), mangled.clone());
            if mod_idx > 0 {
                private_symbols.entry(orig).or_insert_with(|| mod_label.clone());
            }
            f.name = mangled;
        }
    }
    for sd in &mut program.struct_defs {
        if sd.is_private {
            let orig = sd.name.clone();
            let mangled = format!("__ep_priv_{}_{}", mod_idx, orig);
            priv_types.insert(orig.clone(), mangled.clone());
            if mod_idx > 0 {
                private_symbols.entry(orig).or_insert_with(|| mod_label.clone());
            }
            sd.name = mangled;
        }
    }
    for ed in &mut program.enum_defs {
        if ed.is_private {
            let orig = ed.name.clone();
            let mangled = format!("__ep_priv_{}_{}", mod_idx, orig);
            priv_types.insert(orig.clone(), mangled.clone());
            if mod_idx > 0 {
                private_symbols.entry(orig).or_insert_with(|| mod_label.clone());
            }
            ed.name = mangled;
            for (vname, _) in &mut ed.variants {
                let vorig = vname.clone();
                let vmangled = format!("__ep_priv_{}_{}", mod_idx, vorig);
                priv_variants.insert(vorig.clone(), vmangled.clone());
                if mod_idx > 0 {
                    private_symbols.entry(vorig).or_insert_with(|| mod_label.clone());
                }
                *vname = vmangled;
            }
        }
    }
    if priv_funcs.is_empty() && priv_types.is_empty() && priv_variants.is_empty() {
        return;
    }

    for f in &mut program.functions {
        for (_, _, ta) in &mut f.params {
            if let Some(t) = ta {
                rewrite_type_ann_privates(t, &priv_types);
            }
        }
        if let Some(rt) = &mut f.return_type {
            rewrite_type_ann_privates(rt, &priv_types);
        }
        rewrite_stmts_privates(&mut f.body, &priv_funcs, &priv_types, &priv_variants);
    }
    for sd in &mut program.struct_defs {
        for (_, ta, def_e) in &mut sd.fields {
            rewrite_type_ann_privates(ta, &priv_types);
            if let Some(e) = def_e {
                rewrite_expr_privates(e, &priv_funcs, &priv_types, &priv_variants);
            }
        }
    }
    for ed in &mut program.enum_defs {
        for (_, vfields) in &mut ed.variants {
            for (_, ta) in vfields {
                rewrite_type_ann_privates(ta, &priv_types);
            }
        }
    }
    for md in &mut program.method_defs {
        if let Some(m) = priv_types.get(md.struct_name.as_str()) {
            md.struct_name = m.clone();
        }
        for (_, _, ta) in &mut md.params {
            if let Some(t) = ta {
                rewrite_type_ann_privates(t, &priv_types);
            }
        }
        if let Some(rt) = &mut md.return_type {
            rewrite_type_ann_privates(rt, &priv_types);
        }
        rewrite_stmts_privates(&mut md.body, &priv_funcs, &priv_types, &priv_variants);
    }
    for ti in &mut program.trait_impls {
        if let Some(m) = priv_types.get(ti.for_type.as_str()) {
            ti.for_type = m.clone();
        }
        for m in &mut ti.methods {
            rewrite_stmts_privates(&mut m.body, &priv_funcs, &priv_types, &priv_variants);
        }
    }
    rewrite_stmts_privates(&mut program.top_level_constants, &priv_funcs, &priv_types, &priv_variants);
}

fn check_private_visibility_expr(
    expr: &ast::Expr,
    public_defs: &HashSet<String>,
    private_symbols: &std::collections::HashMap<String, String>,
) -> Result<(), String> {
    let check_name = |name: &str| -> Result<(), String> {
        if !public_defs.contains(name) {
            if let Some(mod_name) = private_symbols.get(name) {
                return Err(format!("Visibility error: cannot access private symbol '{}' defined in module '{}'", name, mod_name));
            }
        }
        Ok(())
    };
    match &expr.node {
        ast::ExprNode::Call(callee, args) => {
            check_name(callee)?;
            for a in args {
                check_private_visibility_expr(a, public_defs, private_symbols)?;
            }
        }
        ast::ExprNode::StructCreate(sname, fields) => {
            check_name(sname)?;
            for (_, v) in fields {
                check_private_visibility_expr(v, public_defs, private_symbols)?;
            }
        }
        ast::ExprNode::EnumCreate(ename, vname, args) => {
            if !ename.is_empty() {
                check_name(ename)?;
            }
            check_name(vname)?;
            for a in args {
                check_private_visibility_expr(a, public_defs, private_symbols)?;
            }
        }
        ast::ExprNode::Binary(l, _, r) | ast::ExprNode::Comparison(l, _, r) | ast::ExprNode::Logical(l, _, r) => {
            check_private_visibility_expr(l, public_defs, private_symbols)?;
            check_private_visibility_expr(r, public_defs, private_symbols)?;
        }
        ast::ExprNode::UnaryNot(e)
        | ast::ExprNode::UnaryNeg(e)
        | ast::ExprNode::Borrow(e)
        | ast::ExprNode::MutBorrow(e)
        | ast::ExprNode::Receive(e)
        | ast::ExprNode::FieldAccess(e, _)
        | ast::ExprNode::TryExpr(e)
        | ast::ExprNode::Await(e) => {
            check_private_visibility_expr(e, public_defs, private_symbols)?;
        }
        ast::ExprNode::MethodCall(r, _, args) => {
            check_private_visibility_expr(r, public_defs, private_symbols)?;
            for a in args {
                check_private_visibility_expr(a, public_defs, private_symbols)?;
            }
        }
        ast::ExprNode::ListLiteral(elems) => {
            for e in elems {
                check_private_visibility_expr(e, public_defs, private_symbols)?;
            }
        }
        ast::ExprNode::MapLiteral(entries) => {
            for (k, v) in entries {
                check_private_visibility_expr(k, public_defs, private_symbols)?;
                check_private_visibility_expr(v, public_defs, private_symbols)?;
            }
        }
        ast::ExprNode::Closure(_, body) => {
            check_private_visibility_stmts(body, public_defs, private_symbols)?;
        }
        ast::ExprNode::Identifier(_) => {}
        _ => {}
    }
    Ok(())
}

fn check_private_visibility_stmts(
    stmts: &[ast::Stmt],
    public_defs: &HashSet<String>,
    private_symbols: &std::collections::HashMap<String, String>,
) -> Result<(), String> {
    for stmt in stmts {
        match &stmt.node {
            ast::StmtNode::Set(_, e, _) => check_private_visibility_expr(e, public_defs, private_symbols)?,
            ast::StmtNode::If(c, tb, eb) => {
                check_private_visibility_expr(c, public_defs, private_symbols)?;
                check_private_visibility_stmts(tb, public_defs, private_symbols)?;
                if let Some(e) = eb {
                    check_private_visibility_stmts(e, public_defs, private_symbols)?;
                }
            }
            ast::StmtNode::RepeatWhile(c, body) => {
                check_private_visibility_expr(c, public_defs, private_symbols)?;
                check_private_visibility_stmts(body, public_defs, private_symbols)?;
            }
            ast::StmtNode::Return(e)
            | ast::StmtNode::Display(e)
            | ast::StmtNode::ExprStmt(e)
            | ast::StmtNode::MatchGuard(e)
            | ast::StmtNode::Requires(e)
            | ast::StmtNode::Ensures(e)
            | ast::StmtNode::Invariant(e)
            | ast::StmtNode::Decreases(e)
            | ast::StmtNode::Assert(e)
            | ast::StmtNode::GhostSet(_, e, _) => check_private_visibility_expr(e, public_defs, private_symbols)?,
            ast::StmtNode::UseLemma(fname, args) => {
                if !public_defs.contains(fname.as_str()) {
                    if let Some(mod_name) = private_symbols.get(fname.as_str()) {
                        return Err(format!("Visibility error: cannot access private symbol '{}' defined in module '{}'", fname, mod_name));
                    }
                }
                for a in args {
                    check_private_visibility_expr(a, public_defs, private_symbols)?;
                }
            }
            ast::StmtNode::Spawn(fname, args) => {
                if !public_defs.contains(fname.as_str()) {
                    if let Some(mod_name) = private_symbols.get(fname.as_str()) {
                        return Err(format!("Visibility error: cannot access private symbol '{}' defined in module '{}'", fname, mod_name));
                    }
                }
                for a in args {
                    check_private_visibility_expr(a, public_defs, private_symbols)?;
                }
            }
            ast::StmtNode::Send(v, c) => {
                check_private_visibility_expr(v, public_defs, private_symbols)?;
                check_private_visibility_expr(c, public_defs, private_symbols)?;
            }
            ast::StmtNode::FieldSet(o, _, v) => {
                check_private_visibility_expr(o, public_defs, private_symbols)?;
                check_private_visibility_expr(v, public_defs, private_symbols)?;
            }
            ast::StmtNode::Match(e, arms) => {
                check_private_visibility_expr(e, public_defs, private_symbols)?;
                for (pat, _, body) in arms {
                    for sub in pat.split('\x1f') {
                        if !public_defs.contains(sub) {
                            if let Some(mod_name) = private_symbols.get(sub) {
                                return Err(format!("Visibility error: cannot access private symbol '{}' defined in module '{}'", sub, mod_name));
                            }
                        }
                    }
                    check_private_visibility_stmts(body, public_defs, private_symbols)?;
                }
            }
            ast::StmtNode::ForEach(_, it, body) => {
                check_private_visibility_expr(it, public_defs, private_symbols)?;
                check_private_visibility_stmts(body, public_defs, private_symbols)?;
            }
            ast::StmtNode::Break | ast::StmtNode::Continue => {}
        }
    }
    Ok(())
}

fn check_private_visibility(
    program: &ast::Program,
    private_symbols: &std::collections::HashMap<String, String>,
) -> Result<(), String> {
    if private_symbols.is_empty() {
        return Ok(());
    }
    let mut public_defs = HashSet::new();
    for f in &program.functions {
        if !f.is_private {
            public_defs.insert(f.name.clone());
        }
    }
    for e in &program.externals {
        public_defs.insert(e.name.clone());
    }
    for sd in &program.struct_defs {
        if !sd.is_private {
            public_defs.insert(sd.name.clone());
        }
    }
    for ed in &program.enum_defs {
        if !ed.is_private {
            public_defs.insert(ed.name.clone());
            for (v, _) in &ed.variants {
                public_defs.insert(v.clone());
            }
        }
    }
    for f in &program.functions {
        let mut local_public = public_defs.clone();
        for (p, _, _) in &f.params {
            local_public.insert(p.clone());
        }
        for s in &f.body {
            if let ast::StmtNode::Set(n, _, _) = &s.node {
                local_public.insert(n.clone());
            }
        }
        check_private_visibility_stmts(&f.body, &local_public, private_symbols)?;
    }
    for md in &program.method_defs {
        let mut local_public = public_defs.clone();
        for (p, _, _) in &md.params {
            local_public.insert(p.clone());
        }
        check_private_visibility_stmts(&md.body, &local_public, private_symbols)?;
    }
    for ti in &program.trait_impls {
        for m in &ti.methods {
            let mut local_public = public_defs.clone();
            for (p, _, _) in &m.params {
                local_public.insert(p.clone());
            }
            check_private_visibility_stmts(&m.body, &local_public, private_symbols)?;
        }
    }
    check_private_visibility_stmts(&program.top_level_constants, &public_defs, private_symbols)?;
    Ok(())
}

fn parse_all_modules(
    entry_path: &Path,
    lang_override: Option<&str>,
    parsed_files: &mut HashSet<PathBuf>,
    all_functions: &mut Vec<ast::Function>,
    all_externals: &mut Vec<ast::ExternalFunction>,
    all_struct_defs: &mut Vec<ast::StructDef>,
    all_enum_defs: &mut Vec<ast::EnumDef>,
    all_method_defs: &mut Vec<ast::MethodDef>,
    all_trait_defs: &mut Vec<ast::TraitDef>,
    all_trait_impls: &mut Vec<ast::TraitImpl>,
    all_top_level_constants: &mut Vec<ast::Stmt>,
    private_symbols: &mut std::collections::HashMap<String, String>,
) -> Result<(), String> {
    let canonical_path = entry_path.canonicalize().map_err(|e| format!("Could not canonicalize path '{}': {}", entry_path.display(), e))?;
    
    if parsed_files.contains(&canonical_path) {
        return Ok(());
    }
    let mod_idx = parsed_files.len();
    parsed_files.insert(canonical_path.clone());

    let source = fs::read_to_string(&canonical_path).map_err(|e| format!("Error reading file '{}': {}", canonical_path.display(), e))?;
    
    let mut lexer = lexer::Lexer::new_with_lang(&source, lang_override);
    let tokens = match lexer.tokenize() {
        Ok(toks) => toks,
        Err(e) => {
            print_diagnostic(canonical_path.to_str().unwrap_or(""), &source, &e.message, e.span.line, e.span.col);
            return Err("Lexer error".to_string());
        }
    };

    let mut parser = parser::Parser::new(tokens);
    let mut program = match parser.parse_program() {
        Ok(prog) => prog,
        Err(errors) => {
            for e in &errors {
                print_diagnostic(canonical_path.to_str().unwrap_or(""), &source, &e.message, e.span.line, e.span.col);
            }
            return Err(format!("{} parse error(s)", errors.len()));
        }
    };

    mangle_module_privates(&mut program, mod_idx, &canonical_path, private_symbols);

    all_functions.extend(program.functions);
    all_externals.extend(program.externals);
    all_struct_defs.extend(program.struct_defs);
    all_enum_defs.extend(program.enum_defs);
    all_method_defs.extend(program.method_defs);
    all_trait_defs.extend(program.trait_defs);
    all_trait_impls.extend(program.trait_impls);
    all_top_level_constants.extend(program.top_level_constants);

    for (imp, alias) in program.imports {
        let resolved_path = resolve_import_path(&canonical_path, &imp);
        if !resolved_path.exists() {
            return Err(format!("Import error in '{}': module '{}' not found at '{}'", canonical_path.display(), imp, resolved_path.display()));
        }

        if let Some(ref prefix) = alias {
            // Aliased import: parse the module, then add BOTH prefixed and original names.
            // Prefixed names allow the caller to use alias_function_name().
            // Original names are needed because the module's own functions reference each other.
            let mut mod_funcs: Vec<ast::Function> = Vec::new();
            let mut mod_externs: Vec<ast::ExternalFunction> = Vec::new();
            let mut mod_structs: Vec<ast::StructDef> = Vec::new();
            let mut mod_enums: Vec<ast::EnumDef> = Vec::new();
            let mut mod_methods: Vec<ast::MethodDef> = Vec::new();
            let mut mod_traits: Vec<ast::TraitDef> = Vec::new();
            let mut mod_trait_impls: Vec<ast::TraitImpl> = Vec::new();
            let mut mod_constants: Vec<ast::Stmt> = Vec::new();
            parse_all_modules(&resolved_path, None, parsed_files, &mut mod_funcs, &mut mod_externs, &mut mod_structs, &mut mod_enums, &mut mod_methods, &mut mod_traits, &mut mod_trait_impls, &mut mod_constants, private_symbols)?;
            all_top_level_constants.extend(mod_constants);

            // Add original-named functions (for internal module calls)
            for f in &mod_funcs {
                all_functions.push(f.clone());
            }
            // Add prefixed aliases (skip private functions!)
            for f in mod_funcs {
                if f.is_private {
                    if let Some(rest) = f.name.strip_prefix("__ep_priv_") {
                        if let Some(idx) = rest.find('_') {
                            let orig = &rest[idx + 1..];
                            let mod_label = resolved_path.file_name().and_then(|s| s.to_str()).unwrap_or("module").to_string();
                            private_symbols.entry(format!("{}_{}", prefix, orig)).or_insert(mod_label);
                        }
                    }
                    continue;
                }
                let mut aliased = f;
                aliased.name = format!("{}_{}", prefix, aliased.name);
                all_functions.push(aliased);
            }
            for e in &mod_externs {
                all_externals.push(e.clone());
            }
            for e in mod_externs {
                let mut aliased = e;
                aliased.name = format!("{}_{}", prefix, aliased.name);
                all_externals.push(aliased);
            }
            all_struct_defs.extend(mod_structs);
            all_enum_defs.extend(mod_enums);
            all_method_defs.extend(mod_methods);
            all_trait_defs.extend(mod_traits);
            all_trait_impls.extend(mod_trait_impls);
        } else {
            // Unaliased import: dump everything into global namespace (backward compatible)
            parse_all_modules(&resolved_path, None, parsed_files, all_functions, all_externals, all_struct_defs, all_enum_defs, all_method_defs, all_trait_defs, all_trait_impls, all_top_level_constants, private_symbols)?;
        }
    }

    Ok(())
}

struct PackageManifest {
    name: String,
    version: String,
    dependencies: Vec<(String, String)>,
}

fn parse_manifest(content: &str) -> Result<PackageManifest, String> {
    let mut name = String::new();
    let mut version = String::new();
    let mut dependencies = Vec::new();
    let mut section = "";

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = &line[1..line.len() - 1];
            continue;
        }
        if let Some(idx) = line.find('=') {
            let key = line[..idx].trim();
            let mut val = line[idx + 1..].trim();
            if (val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\'')) {
                val = &val[1..val.len() - 1];
            }
            match section {
                "package" => {
                    if key == "name" {
                        name = val.to_string();
                    } else if key == "version" {
                        version = val.to_string();
                    }
                }
                "dependencies" => {
                    dependencies.push((key.to_string(), val.to_string()));
                }
                _ => {}
            }
        }
    }

    if name.is_empty() {
        return Err("Manifest missing package name".to_string());
    }
    Ok(PackageManifest { name, version, dependencies })
}

fn format_type_annotation(ta: &ast::TypeAnnotation) -> String {
    match ta {
        ast::TypeAnnotation::Int => "Int".to_string(),
        ast::TypeAnnotation::Float => "Float".to_string(),
        ast::TypeAnnotation::Bool => "Bool".to_string(),
        ast::TypeAnnotation::Str => "Str".to_string(),
        ast::TypeAnnotation::DynStr => "DynStr".to_string(),
        ast::TypeAnnotation::List => "List".to_string(),
        ast::TypeAnnotation::UserDefined(name) => name.clone(),
        ast::TypeAnnotation::Generic(name, params) => {
            if params.is_empty() {
                name.clone()
            } else {
                let params_str: Vec<_> = params.iter().map(format_type_annotation).collect();
                format!("{} of {}", name, params_str.join(" and "))
            }
        }
        ast::TypeAnnotation::TraitObj(name) => format!("any {}", name),
    }
}

fn doc_gen_module(
    file_path: &Path,
    parsed_files: &mut HashSet<PathBuf>,
    output_dir: &Path,
) -> Result<(), String> {
    let canonical_path = file_path.canonicalize().map_err(|e| format!("Could not canonicalize path '{}': {}", file_path.display(), e))?;
    if parsed_files.contains(&canonical_path) {
        return Ok(());
    }
    parsed_files.insert(canonical_path.clone());

    let source = fs::read_to_string(&canonical_path).map_err(|e| format!("Error reading file '{}': {}", canonical_path.display(), e))?;
    
    let mut lexer = lexer::Lexer::new(&source);
    let tokens = match lexer.tokenize() {
        Ok(toks) => toks,
        Err(e) => {
            print_diagnostic(canonical_path.to_str().unwrap_or(""), &source, &e.message, e.span.line, e.span.col);
            return Err("Lexer error".to_string());
        }
    };

    let mut parser = parser::Parser::new(tokens);
    let program = match parser.parse_program() {
        Ok(prog) => prog,
        Err(errors) => {
            for e in &errors {
                print_diagnostic(canonical_path.to_str().unwrap_or(""), &source, &e.message, e.span.line, e.span.col);
            }
            return Err(format!("{} parse error(s)", errors.len()));
        }
    };

    // Recursively parse imports first
    for (imp, _) in &program.imports {
        let resolved_path = resolve_import_path(&canonical_path, imp);
        if resolved_path.exists() {
            doc_gen_module(&resolved_path, parsed_files, output_dir)?;
        }
    }

    // Now document the current file
    let mut markdown = String::new();
    let filename = canonical_path.file_name().and_then(|s| s.to_str()).unwrap_or("module.ep");
    markdown.push_str(&format!("# API Reference: {}\n\n", filename));

    let mut has_docs = false;

    // 1. Structures
    let documented_structs: Vec<_> = program.struct_defs.iter().filter(|s| s.doc_comment.is_some()).collect();
    if !documented_structs.is_empty() {
        has_docs = true;
        markdown.push_str("## Structures\n\n");
        for sd in documented_structs {
            markdown.push_str(&format!("### `structure {}`\n\n", sd.name));
            if let Some(ref doc) = sd.doc_comment {
                markdown.push_str(&format!("{}\n\n", doc));
            }
            markdown.push_str("**Fields:**\n");
            for (fname, ftype, default_val) in &sd.fields {
                let ftype_str = format_type_annotation(ftype);
                let default_str = if let Some(ref def) = default_val {
                    format!(" (default: {:?})", def)
                } else {
                    "".to_string()
                };
                markdown.push_str(&format!("- `{}` as `{}`{}\n", fname, ftype_str, default_str));
            }
            markdown.push_str("\n");
        }
    }

    // 2. Choices (Enums)
    let documented_enums: Vec<_> = program.enum_defs.iter().filter(|e| e.doc_comment.is_some()).collect();
    if !documented_enums.is_empty() {
        has_docs = true;
        markdown.push_str("## Choices\n\n");
        for ed in documented_enums {
            markdown.push_str(&format!("### `choice {}`\n\n", ed.name));
            if let Some(ref doc) = ed.doc_comment {
                markdown.push_str(&format!("{}\n\n", doc));
            }
            markdown.push_str("**Variants:**\n");
            for (vname, fields) in &ed.variants {
                if fields.is_empty() {
                    markdown.push_str(&format!("- `variant {}`\n", vname));
                } else {
                    let fields_str: Vec<_> = fields.iter().map(|(fname, ftype)| {
                        format!("`{}` as `{}`", fname, format_type_annotation(ftype))
                    }).collect();
                    markdown.push_str(&format!("- `variant {}` with {}\n", vname, fields_str.join(" and ")));
                }
            }
            markdown.push_str("\n");
        }
    }

    // 3. Traits
    let documented_traits: Vec<_> = program.trait_defs.iter().filter(|t| t.doc_comment.is_some()).collect();
    if !documented_traits.is_empty() {
        has_docs = true;
        markdown.push_str("## Traits\n\n");
        for td in documented_traits {
            markdown.push_str(&format!("### `trait {}`\n\n", td.name));
            if let Some(ref doc) = td.doc_comment {
                markdown.push_str(&format!("{}\n\n", doc));
            }
            markdown.push_str("**Methods:**\n");
            for (mname, params, ret_type) in &td.method_signatures {
                let params_str: Vec<_> = params.iter().map(|(pname, is_borrow, ptype)| {
                    let borrow_prefix = if *is_borrow { "borrow " } else { "" };
                    let type_suffix = if let Some(ref pt) = ptype {
                        format!(" as {}", format_type_annotation(pt))
                    } else {
                        "".to_string()
                    };
                    format!("{}{}{}", borrow_prefix, pname, type_suffix)
                }).collect();
                let ret_str = if let Some(ref rt) = ret_type {
                    format!(" returning {}", format_type_annotation(rt))
                } else {
                    "".to_string()
                };
                let with_str = if params_str.is_empty() {
                    "".to_string()
                } else {
                    format!(" with {}", params_str.join(" and "))
                };
                markdown.push_str(&format!("- `define {}{}{}`\n", mname, with_str, ret_str));
            }
            markdown.push_str("\n");
        }
    }

    // 4. Functions
    let documented_funcs: Vec<_> = program.functions.iter().filter(|f| f.doc_comment.is_some()).collect();
    if !documented_funcs.is_empty() {
        has_docs = true;
        markdown.push_str("## Functions\n\n");
        for f in documented_funcs {
            let async_prefix = if f.is_async { "async " } else { "" };
            let params_str: Vec<_> = f.params.iter().map(|(pname, is_borrow, ptype)| {
                let borrow_prefix = if *is_borrow { "borrow " } else { "" };
                let type_suffix = if let Some(ref pt) = ptype {
                    format!(" as {}", format_type_annotation(pt))
                } else {
                    "".to_string()
                };
                format!("{}{}{}", borrow_prefix, pname, type_suffix)
            }).collect();
            let ret_str = if let Some(ref rt) = f.return_type {
                format!(" returning {}", format_type_annotation(rt))
            } else {
                "".to_string()
            };
            let with_str = if params_str.is_empty() {
                "".to_string()
            } else {
                format!(" with {}", params_str.join(" and "))
            };
            markdown.push_str(&format!("### `{}define {}{}{}`\n\n", async_prefix, f.name, with_str, ret_str));
            if let Some(ref doc) = f.doc_comment {
                markdown.push_str(&format!("{}\n\n", doc));
            }
        }
    }

    // 5. Methods
    let documented_methods: Vec<_> = program.method_defs.iter().filter(|m| m.doc_comment.is_some()).collect();
    if !documented_methods.is_empty() {
        has_docs = true;
        markdown.push_str("## Methods\n\n");
        for m in documented_methods {
            let params_str: Vec<_> = m.params.iter().map(|(pname, is_borrow, ptype)| {
                let borrow_prefix = if *is_borrow { "borrow " } else { "" };
                let type_suffix = if let Some(ref pt) = ptype {
                    format!(" as {}", format_type_annotation(pt))
                } else {
                    "".to_string()
                };
                format!("{}{}{}", borrow_prefix, pname, type_suffix)
            }).collect();
            let ret_str = if let Some(ref rt) = m.return_type {
                format!(" returning {}", format_type_annotation(rt))
            } else {
                "".to_string()
            };
            let with_str = if params_str.is_empty() {
                "".to_string()
            } else {
                format!(" with {}", params_str.join(" and "))
            };
            markdown.push_str(&format!("### `define {} on {}{}{}`\n\n", m.name, m.struct_name, with_str, ret_str));
            if let Some(ref doc) = m.doc_comment {
                markdown.push_str(&format!("{}\n\n", doc));
            }
        }
    }

    if has_docs {
        let out_file_stem = canonical_path.file_stem().and_then(|s| s.to_str()).unwrap_or("module");
        let out_file_path = output_dir.join(format!("{}.md", out_file_stem));
        fs::write(&out_file_path, &markdown).map_err(|e| format!("Error writing doc file '{}': {}", out_file_path.display(), e))?;
        println!("Generated documentation for {} -> {}", filename, out_file_path.display());
    }

    Ok(())
}

fn handle_package_command(args: &[String]) {
    if args.len() < 3 {
        eprintln!("Usage: ernos package <init|install|publish>");
        std::process::exit(1);
    }
    let sub = &args[2];
    match sub.as_str() {
        "init" => {
            let cur_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("ernos_package"));
            let name = cur_dir.file_name().and_then(|n| n.to_str()).unwrap_or("ernos_package");
            let manifest_content = format!(
                "[package]\nname = \"{}\"\nversion = \"0.1.0\"\ndescription = \"An ErnosPlain package\"\n\n[dependencies]\n",
                name
            );
            let toml_path = Path::new("ernos.toml");
            if toml_path.exists() {
                eprintln!("Error: ernos.toml already exists!");
                std::process::exit(1);
            }
            fs::write(toml_path, manifest_content).expect("Failed to write ernos.toml");
            fs::create_dir_all("src").expect("Failed to create src dir");
            let lib_path = Path::new("src").join("lib.ep");
            if !lib_path.exists() {
                fs::write(&lib_path, "define greet:\n    display \"Hello from package!\"\n    return 0\n").expect("Failed to write src/lib.ep");
            }
            println!("Initialized package '{}' in current directory.", name);
        }
        "publish" => {
            let toml_content = fs::read_to_string("ernos.toml")
                .unwrap_or_else(|_| {
                    eprintln!("Error: ernos.toml not found in current directory!");
                    std::process::exit(1);
                });
            let manifest = parse_manifest(&toml_content).unwrap_or_else(|e| {
                eprintln!("Error parsing manifest: {}", e);
                std::process::exit(1);
            });
            let pkg_name = package_fs::validate_single_component("package name", &manifest.name)
                .unwrap_or_else(|e| {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                });
            let pkg_version = package_fs::validate_single_component("package version", &manifest.version)
                .unwrap_or_else(|e| {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                });
            let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
            let registry_root = Path::new(&home).join(".ernos_registry");
            if let Err(e) = package_fs::publish_package_dir(&registry_root, pkg_name, pkg_version, Path::new(".")) {
                eprintln!("Error publishing package: {}", e);
                std::process::exit(1);
            }
            println!("Successfully published package '{}' version {} to local registry.", pkg_name, pkg_version);
        }
        "install" => {
            let toml_content = fs::read_to_string("ernos.toml")
                .unwrap_or_else(|_| {
                    eprintln!("Error: ernos.toml not found in current directory!");
                    std::process::exit(1);
                });
            let manifest = parse_manifest(&toml_content).unwrap_or_else(|e| {
                eprintln!("Error parsing manifest: {}", e);
                std::process::exit(1);
            });

            // Validate ALL dependency names and versions BEFORE making any filesystem changes
            for (dep_name, dep_ver) in &manifest.dependencies {
                if let Err(e) = package_fs::validate_single_component("dependency name", dep_name) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
                if let Err(e) = package_fs::validate_single_component("dependency version", dep_ver) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }

            let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
            let registry_root = Path::new(&home).join(".ernos_registry");
            let modules_root = Path::new("ernos_modules");

            // Check that every dependency exists in registry before modifying ernos_modules
            for (dep_name, dep_ver) in &manifest.dependencies {
                let reg_dep_dir = registry_root.join(dep_name).join(dep_ver);
                let Ok(meta) = fs::symlink_metadata(&reg_dep_dir) else {
                    eprintln!("Error: Dependency '{}' version '{}' not found in registry!", dep_name, dep_ver);
                    std::process::exit(1);
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    eprintln!("Error: Registry entry '{}' version '{}' is invalid (symlink or non-directory)!", dep_name, dep_ver);
                    std::process::exit(1);
                }
            }

            for (dep_name, dep_ver) in &manifest.dependencies {
                let reg_dep_dir = registry_root.join(dep_name).join(dep_ver);
                if let Err(e) = package_fs::install_package_dir(modules_root, dep_name, &reg_dep_dir) {
                    eprintln!("Failed to install dependency '{}': {}", dep_name, e);
                    std::process::exit(1);
                }
                println!("Installed dependency: {} ({})", dep_name, dep_ver);
            }
            println!("All dependencies installed successfully.");
        }
        _ => {
            eprintln!("Unknown package command: {}", sub);
            std::process::exit(1);
        }
    }
}

fn find_wasi_sysroot() -> Option<String> {
    let paths = [
        "/opt/homebrew/Cellar/wasi-libc/32/share/wasi-sysroot",
        "/opt/homebrew/opt/wasi-libc/share/wasi-sysroot",
        "/usr/local/share/wasi-sysroot",
        "/usr/share/wasi-sysroot",
    ];
    for p in &paths {
        if Path::new(p).exists() {
            return Some(p.to_string());
        }
    }
    // Check if homebrew has wasi-libc dynamically
    if let Ok(output) = Command::new("brew").args(["--prefix", "wasi-libc"]).output() {
        if output.status.success() {
            let prefix = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let p = format!("{}/share/wasi-sysroot", prefix);
            if Path::new(&p).exists() {
                return Some(p);
            }
        }
    }
    None
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        std::process::exit(1);
    }

    // Handle package manager subcommand
    if args[1] == "package" {
        handle_package_command(&args);
        return;
    }

    // Handle doc subcommand
    if args[1] == "doc" || args[1] == "--doc" {
        if args.len() < 3 {
            eprintln!("Usage: ernos doc <filename.ep> [-o output_dir]");
            std::process::exit(1);
        }
        let entry_file = &args[2];
        
        let output_dir_str = if let Some(idx) = args.iter().position(|a| a == "-o") {
            args.get(idx + 1).cloned().unwrap_or_else(|| "docs".to_string())
        } else {
            "docs".to_string()
        };
        let output_dir = Path::new(&output_dir_str);
        if let Err(e) = fs::create_dir_all(output_dir) {
            eprintln!("Error creating output directory '{}': {}", output_dir.display(), e);
            std::process::exit(1);
        }

        let mut parsed_files = HashSet::new();
        if let Err(e) = doc_gen_module(Path::new(entry_file), &mut parsed_files, output_dir) {
            eprintln!("Documentation generation failed: {}", e);
            std::process::exit(1);
        }
        println!("Documentation generated successfully in '{}'.", output_dir.display());
        return;
    }

    // Handle LSP mode
    if args[1] == "lsp" || args[1] == "--lsp" {
        lsp::run_lsp();
        return;
    }

    // Handle REPL mode
    if args[1] == "--repl" || args[1] == "repl" {
        run_repl();
        return;
    }

    // Handle 'ernos bind header.h [-o output.ep]' subcommand
    if args[1] == "bind" {
        if args.len() < 3 {
            eprintln!("Usage: ernos bind <header.h> [-o output.ep]");
            std::process::exit(1);
        }
        let header_path = &args[2];
        let source = match fs::read_to_string(header_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error reading '{}': {}", header_path, e);
                std::process::exit(1);
            }
        };

        let bindings = bind_c::emit_ernos_bindings(header_path, &source);

        // Determine output path
        let output_path = if let Some(idx) = args.iter().position(|a| a == "-o") {
            args.get(idx + 1).cloned().unwrap_or_else(|| {
                let stem = Path::new(header_path).file_stem()
                    .and_then(|s| s.to_str()).unwrap_or("bindings");
                format!("bindings_{}.ep", stem)
            })
        } else {
            let stem = Path::new(header_path).file_stem()
                .and_then(|s| s.to_str()).unwrap_or("bindings");
            format!("bindings_{}.ep", stem)
        };

        if let Err(e) = fs::write(&output_path, &bindings) {
            eprintln!("Error writing '{}': {}", output_path, e);
            std::process::exit(1);
        }

        println!("Generated bindings: {}", output_path);
        println!("  Parsed: {}", header_path);
        // Count what was generated
        let extern_count = bindings.matches("external define").count();
        let struct_count = bindings.matches("define structure").count();
        let const_count = bindings.matches("set BIND_").count();
        println!("  Functions: {}", extern_count);
        println!("  Structures: {}", struct_count);
        println!("  Constants: {}", const_count);
        return;
    }

    // Handle 'ernos transpile file.py [-o output.ep]' subcommand
    if args[1] == "transpile" {
        if args.len() < 3 {
            eprintln!("Usage: ernos transpile <file.py> [-o output.ep]");
            eprintln!("Supported: .py .c .h .js .mjs .go .rb .rs .java .ts .tsx");
            std::process::exit(1);
        }
        let source_path = &args[2];
        let ext = Path::new(source_path).extension()
            .and_then(|e| e.to_str()).unwrap_or("");

        let source = match fs::read_to_string(source_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error reading '{}': {}", source_path, e);
                std::process::exit(1);
            }
        };

        let (output, lang) = match ext {
            "py" => (transpile_py::emit_ernos_from_python(source_path, &source), "Python"),
            "c" | "h" => (transpile_c::emit_ernos_from_c(source_path, &source), "C"),
            "js" | "mjs" => (transpile_js::emit_ernos_from_js(source_path, &source), "JavaScript"),
            "go" => (transpile_go::emit_ernos_from_go(source_path, &source), "Go"),
            "rb" => (transpile_rb::emit_ernos_from_ruby(source_path, &source), "Ruby"),
            "rs" => (transpile_rs::emit_ernos_from_rust(source_path, &source), "Rust"),
            "java" => (transpile_java::emit_ernos_from_java(source_path, &source), "Java"),
            "ts" | "tsx" => (transpile_ts::emit_ernos_from_typescript(source_path, &source), "TypeScript"),
            _ => {
                eprintln!("Unsupported source language: .{}", ext);
                eprintln!("Supported: .py .c .h .js .mjs .go .rb .rs .java .ts .tsx");
                std::process::exit(1);
            }
        };

        let output_path = if let Some(idx) = args.iter().position(|a| a == "-o") {
            args.get(idx + 1).cloned().unwrap_or_else(|| {
                let stem = Path::new(source_path).file_stem()
                    .and_then(|s| s.to_str()).unwrap_or("transpiled");
                format!("{}.ep", stem)
            })
        } else {
            let stem = Path::new(source_path).file_stem()
                .and_then(|s| s.to_str()).unwrap_or("transpiled");
            format!("{}.ep", stem)
        };

        if let Err(e) = fs::write(&output_path, &output) {
            eprintln!("Error writing '{}': {}", output_path, e);
            std::process::exit(1);
        }

        println!("Transpiled {} → ErnosPlain: {}", lang, output_path);
        println!("  Source: {}", source_path);
        let func_count = output.matches("define ").count();
        let line_count = output.lines().count();
        println!("  Functions: {}", func_count);
        println!("  Lines: {}", line_count);
        return;
    }

    // Handle 'ernos emit file.ep --python|--js|--c|--prose [-o output]' subcommand
    if args[1] == "emit" {
        if args.len() < 4 {
            eprintln!("Usage: ernos emit <file.ep> --python|--js|--c|--prose [-o output]");
            std::process::exit(1);
        }
        let source_path = &args[2];
        let target = &args[3];

        let source = match fs::read_to_string(source_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error reading '{}': {}", source_path, e);
                std::process::exit(1);
            }
        };

        // Parse the ErnosPlain source
        let mut lex = lexer::Lexer::new(&source);
        let tokens = match lex.tokenize() {
            Ok(toks) => toks,
            Err(e) => {
                eprintln!("Lexer error: {}", e.message);
                std::process::exit(1);
            }
        };
        let mut par = parser::Parser::new(tokens);
        let program = match par.parse_program() {
            Ok(prog) => prog,
            Err(errors) => {
                for e in &errors {
                    eprintln!("Parser error at line {}:{}: {}", e.span.line, e.span.col, e.message);
                }
                std::process::exit(1);
            }
        };

        let emit_lang_code: String = if let Some(idx) = args.iter().position(|a| a == "--lang") {
            let raw = args.get(idx + 1).cloned().unwrap_or_else(|| "en".to_string());
            match i18n::find_language(&raw) {
                Some(spec) => spec.code.to_string(),
                None => {
                    eprintln!("Unknown language '{}'. Run `ernos --list-languages` to see supported languages.", raw);
                    std::process::exit(1);
                }
            }
        } else {
            "en".to_string()
        };

        let (output, ext_out, lang) = match target.as_str() {
            "--python" | "--py" => (emit_python::emit_python_from_ep(&program), "py", "Python"),
            "--js" | "--javascript" => (emit_js::emit_js_from_ep(&program), "js", "JavaScript"),
            "--c" => (emit_c::emit_c_from_ep(&program), "c", "C"),
            "--prose" => (
                emit_prose::emit_prose_from_ep_lang(&program, Some(&source), &emit_lang_code),
                "prose.ep",
                "Fluid Prose",
            ),
            _ => {
                eprintln!("Unsupported emit target: {}", target);
                eprintln!("Supported: --python, --js, --c, --prose [--lang <code>]");
                std::process::exit(1);
            }
        };

        let output_path = if let Some(idx) = args.iter().position(|a| a == "-o") {
            args.get(idx + 1).cloned().unwrap_or_else(|| {
                let stem = Path::new(source_path).file_stem()
                    .and_then(|s| s.to_str()).unwrap_or("emitted");
                format!("{}.{}", stem, ext_out)
            })
        } else {
            let stem = Path::new(source_path).file_stem()
                .and_then(|s| s.to_str()).unwrap_or("emitted");
            format!("{}.{}", stem, ext_out)
        };

        if let Err(e) = fs::write(&output_path, &output) {
            eprintln!("Error writing '{}': {}", output_path, e);
            std::process::exit(1);
        }

        println!("Emitted ErnosPlain → {}: {}", lang, output_path);
        println!("  Source: {}", source_path);
        println!("  Lines: {}", output.lines().count());
        return;
    }

    // Handle 'ernos to-prose <file.ep|dir> [-o output] [--in-place] [--dry-run] [--verify]'
    if args[1] == "to-prose" {
        run_to_prose_command(&args[2..]);
        return;
    }

    // Handle 'ernos format <file.ep|dir> [--prose] [--lang <code>] [--check] [--stdout]'
    if args[1] == "format" || args[1] == "fmt" {
        run_format_command(&args[2..]);
        return;
    }

    // Handle global flags
    if args[1] == "--version" || args[1] == "-v" {
        println!("Ernos Compiler v1.0.0");
        println!("  Backend: C (Clang) / native assembly");
        println!("  Target:  {}", std::env::consts::ARCH);
        println!("  OS:      {}", std::env::consts::OS);
        return;
    }

    if args[1] == "--help" || args[1] == "-h" {
        print_usage();
        return;
    }

    if args[1] == "--list-languages" {
        println!("Supported ErnosPlain Languages ({}):", i18n::all_languages().len());
        println!();
        for l in i18n::all_languages() {
            let hdr = if l.default_header.is_empty() {
                "(default — no header needed)"
            } else {
                l.default_header
            };
            println!("  {:<4} {:<20} {:<12} {}", l.code, l.name, l.native_name, hdr);
        }
        println!();
        println!("Tip: Non-Latin scripts (zh, hi, ar, ja, ru) auto-detect with zero header.");
        println!("     Translate any file with: ernos to-prose <file.ep> --lang <code> --verify");
        return;
    }

    if args[1] == "--list-builtins" {
        println!("Ernos Built-in Functions:");
        println!();
        println!("  ── Strings ──");
        println!("  concat(a: Str, b: Str) -> Str              Concatenate two strings");
        println!("  string_length(s: Str) -> Int                Get string length");
        println!("  substring(s: Str, start: Int, len: Int) -> Str  Extract substring");
        println!("  int_to_string(n: Int) -> Str                Convert integer to string");
        println!("  get_character(s: Str, idx: Int) -> Int      Get character code at index");
        println!("  string_contains(s: Str, sub: Str) -> Int    Check if string contains substring");
        println!("  string_index_of(s: Str, sub: Str) -> Int    Find first index of substring (-1 if not found)");
        println!("  string_replace(s: Str, old: Str, new: Str) -> Str  Replace occurrences");
        println!("  string_from_list(list: List) -> Str         Build string from list of char codes");
        println!("  string_upper(s: Str) -> Str                  Convert to uppercase");
        println!("  string_lower(s: Str) -> Str                  Convert to lowercase");
        println!("  string_trim(s: Str) -> Str                   Strip leading/trailing whitespace");
        println!("  string_split(s: Str, delim: Str) -> List     Split string into list of parts");
        println!("  char_at(s: Str, index: Int) -> Int           Get character code at index");
        println!("  char_from_code(code: Int) -> Str             Create single-char string from code");
        println!("  utf8_length(s: Str) -> Int                   Count Unicode codepoints in UTF-8 text");
        println!("  byte_length(s: Str) -> Int                   Count raw UTF-8 bytes");
        println!("  utf8_substring(s: Str, start: Int, n: Int) -> Str  Codepoint-safe UTF-8 slice");
        println!("  utf8_char_at(s: Str, idx: Int) -> Str        Single UTF-8 character at codepoint index");
        println!("  utf8_codepoint_at(s: Str, idx: Int) -> Int   Unicode scalar value at codepoint index");
        println!("  utf8_from_codepoint(cp: Int) -> Str          Encode Unicode scalar value to UTF-8");
        println!("  f\"Hello {{name}}!\"                           F-string interpolation");
        println!();
        println!("  ── Lists ──");
        println!("  create_list() -> List                       Create empty list");
        println!("  append_list(list: List, item: Int) -> Int   Append item to list");
        println!("  get_list(list: List, index: Int) -> Int     Get item at index");
        println!("  set_list(list: List, index: Int, val: Int) -> Int  Set item at index");
        println!("  length_list(list: List) -> Int              Get list length");
        println!("  pop_list(list: List) -> Int                 Remove and return last element");
        println!("  free_list(list: List) -> Int                Manually free a list");
        println!();
        println!("  ── Maps (Key-Value) ──");
        println!("  create_map() -> Map                         Create empty hashmap");
        println!("  map_insert(map: Map, key, val) -> Int       Insert/update key-value pair (key: Str or Int)");
        println!("  map_get_val(map: Map, key: Str) -> Int      Get value by key (0 if not found)");
        println!("  map_contains(map: Map, key: Str) -> Int     Check if key exists (1/0)");
        println!("  map_delete(map: Map, key: Str) -> Int       Remove a key");
        println!("  map_keys(map: Map) -> List                  Get list of all keys");
        println!("  map_values(map: Map) -> List                Get list of all values");
        println!("  map_size(map: Map) -> Int                   Get number of entries");
        println!();
        println!("  ── I/O ──");
        println!("  read_line() -> Str                          Read line from stdin");
        println!("  read_int() -> Int                           Read integer from stdin");
        println!("  display <expr>                              Print value to stdout");
        println!();
        println!("  ── Math & Random ──");
        println!("  ep_random_int(min: Int, max: Int) -> Int    Random integer in range [min, max]");
        println!("  ep_abs(n: Int) -> Int                       Absolute value");
        println!();
        println!("  ── Concurrency ──");
        println!("  create_channel() -> Channel                 Create a message channel");
        println!("  send <value> to <channel>                   Send value to channel");
        println!("  receive from <channel> -> Int               Receive value from channel");
        println!("  spawn <function>(args...)                    Run function in new thread");
        println!("  ep_sleep_ms(ms: Int) -> Int                 Sleep for milliseconds");
        println!("  channel_select(chans: List, ms: Int) -> Int  Wait on multiple channels");
        println!("  channel_has_data(ch: Channel) -> Int         Check if channel has data");
        println!("  channel_try_recv(ch: Channel, out: Ptr) -> Int  Non-blocking receive");
        println!();
        println!("  ── File I/O ──");
        println!("  file_read(path: Str) -> Str                 Read entire file");
        println!("  file_write(path: Str, content: Str) -> Int  Write to file");
        println!("  file_append(path: Str, content: Str) -> Int Append to file");
        println!("  file_exists(path: Str) -> Int               Check if file exists");
        println!();
        println!("  ── Time ──");
        println!("  ep_time_now_ms() -> Int                     Current time in milliseconds");
        println!("  ep_time_now_sec() -> Int                    Current time in seconds (epoch)");
        println!();
        println!("  ── JSON ──");
        println!("  json_get_string(json: Str, key: Str) -> Str  Extract string value from JSON");
        println!("  json_get_int(json: Str, key: Str) -> Int     Extract integer value from JSON");
        println!("  json_get_bool(json: Str, key: Str) -> Int    Extract boolean value from JSON");
        println!();
        println!("  ── Hashing ──");
        println!("  ep_sha256(data: Str) -> Str                 SHA-256 hash (hex string)");
        println!("  ep_md5(data: Str) -> Str                    MD5 hash (hex string)");
        println!("  ep_sha1(data: Str) -> Str                   SHA-1 hash (hex string)");
        println!();
        println!("  ── Networking ──");
        println!("  ep_http_request(method: Str, url: Str, headers: Str, body: Str) -> Str");
        println!("  ep_net_connect(host: Str, port: Int) -> Int  TCP connect");
        println!("  ep_net_listen(port: Int) -> Int              TCP listen");
        println!("  ep_net_accept(fd: Int) -> Int                TCP accept");
        println!("  ep_net_send(fd: Int, data: Str) -> Int       Send data");
        println!("  ep_net_send_raw(fd: Int, ptr: Int, len: Int) -> Int  Send exact bytes");
        println!("  ep_net_recv(fd: Int, max: Int) -> Str        Receive data");
        println!("  ep_net_recv_bytes(fd: Int, len: Int) -> Str  Receive exact bytes");
        println!("  ep_net_close(fd: Int) -> Int                 Close connection");
        println!();
        return;
    }

    // Helper to locate the first positional source file regardless of flag order
    let find_input_file = |start_idx: usize| -> Option<String> {
        let mut i = start_idx;
        while i < args.len() {
            let a = args[i].as_str();
            if a == "--lang" || a == "--target" || a == "--diag-format" || a == "--smt" || a == "-o" || a == "--output" {
                i += 2;
                continue;
            }
            if a.starts_with('-') {
                i += 1;
                continue;
            }
            return Some(a.to_string());
        }
        None
    };

    // Handle --check (full static validation, no code generation)
    let is_check_mode = args[1] == "check" || args.iter().skip(1).any(|a| a == "--check");
    if is_check_mode {
        let check_file = match find_input_file(if args[1] == "check" { 2 } else { 1 }) {
            Some(f) => f,
            None => {
                eprintln!("Usage: ernos --check <filename.ep> [--verify] [--emit-mir] [--emit-mir-opt] [--emit-proofs] [--check-proofs] [--emit-smt] [--smt=off|auto|z3|cvc5] [--verify-report] [--no-verify-cache] [--diag-format=json]");
                std::process::exit(1);
            }
        };
        let input_path = Path::new(&check_file);
        if !input_path.exists() {
            eprintln!("Error: File '{}' does not exist.", check_file);
            std::process::exit(1);
        }
        let strict_verify = args.iter().any(|a| a == "--verify");
        let verify_native = args.iter().any(|a| a == "--verify-native");
        let nogc_mode = args.iter().any(|a| a == "--no-gc");
        let emit_mir = args.iter().any(|a| a == "--emit-mir");
        let emit_mir_opt = args.iter().any(|a| a == "--emit-mir-opt");
        let emit_proofs = args.iter().any(|a| a == "--emit-proofs");
        let check_proofs = args.iter().any(|a| a == "--check-proofs");
        let emit_smt = args.iter().any(|a| a == "--emit-smt");
        let check_overflow = args.iter().any(|a| a == "--check-overflow");
        let no_axioms = args.iter().any(|a| a == "--no-axioms");
        let smt_mode = parse_smt_mode(&args);
        let show_verify_report = args.iter().any(|a| a == "--verify-report");
        let no_verify_cache = args.iter().any(|a| a == "--no-verify-cache")
            || emit_proofs
            || check_proofs
            || emit_smt
            || check_overflow
            || no_axioms;
        let json_diags = is_json_diag_mode(&args);

        let mut all_functions = Vec::new();
        let mut all_externals = Vec::new();
        let mut all_struct_defs = Vec::new();
        let mut all_enum_defs = Vec::new();
        let mut all_method_defs = Vec::new();
        let mut all_trait_defs = Vec::new();
        let mut all_trait_impls = Vec::new();
        let mut all_constants = Vec::new();
        let mut parsed_files = HashSet::new();
        let mut private_symbols = std::collections::HashMap::new();
        let check_lang: Option<&str> = args
            .iter()
            .position(|a| a == "--lang")
            .and_then(|idx| args.get(idx + 1).map(|s| s.as_str()));
        match parse_all_modules(input_path, check_lang, &mut parsed_files, &mut all_functions, &mut all_externals, &mut all_struct_defs, &mut all_enum_defs, &mut all_method_defs, &mut all_trait_defs, &mut all_trait_impls, &mut all_constants, &mut private_symbols) {
            Ok(()) => {
                let program = ast::Program {
                    imports: Vec::new(),
                    externals: all_externals,
                    functions: all_functions.clone(),
                    struct_defs: all_struct_defs.clone(),
                    enum_defs: all_enum_defs.clone(),
                    method_defs: all_method_defs,
                    trait_defs: all_trait_defs,
                    trait_impls: all_trait_impls,
                    top_level_constants: all_constants,
                };

                if let Err(verr) = check_private_visibility(&program, &private_symbols) {
                    if json_diags {
                        let items = vec![diagnostics::JsonDiagItem {
                            severity: "error",
                            code: diagnostics::ErrorCode::SYNTAX_ERROR.to_string(),
                            phase: "visibility",
                            message: verr,
                            file: check_file.clone(),
                            line: 1,
                            col: 1,
                            hint: None,
                            fn_name: None,
                            obligation: None,
                        }];
                        print!("{}", diagnostics::render_json_diagnostics(&check_file, false, &items, &[], None));
                    } else {
                        eprintln!("Error: {}", verr);
                    }
                    std::process::exit(1);
                }

                let root_src = fs::read_to_string(input_path).unwrap_or_default();
                let root_lang = i18n::detect_language(&root_src, check_lang).0;
                let root_lines: Vec<&str> = root_src.lines().collect();

                let (type_errors, _type_warnings, holes) = type_check::TypeChecker::check_full_with_holes(&program);
                let borrow_errors = borrow_check::BorrowChecker::check(&program);
                let mut mir_mod = mir::MirModule::lower_program(&program);
                let ownership_rep = ownership::analyze_program(&program, &mut mir_mod, nogc_mode);

                if emit_mir && !json_diags {
                    print!("{}", mir_mod.dump());
                    return;
                }

                let cache_base = input_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let verifier = verifier::ContractVerifier::new(&program, strict_verify, cache_base, !no_verify_cache)
                    .with_options(smt_mode, emit_smt, emit_proofs || check_proofs)
                    .with_strict_options(check_overflow, no_axioms);
                let verify_res = verifier.verify_program(&program, &mir_mod);

                let mut safety_codegen = codegen::Codegen::new();
                let safety_err = safety_codegen.validate_safety(&program).err();

                let mut proof_audit_err: Option<String> = None;
                if check_proofs {
                    for cert in &verify_res.certificates {
                        if let Err(e) = proof_kernel::ProofKernel::audit_term(&cert.term) {
                            proof_audit_err = Some(format!(
                                "ProofKernel audit failed for '{}::{}': {}",
                                cert.fn_name, cert.obligation, e
                            ));
                            break;
                        }
                    }
                }

                let mir_opt_res = if emit_mir_opt || strict_verify {
                    Some(mir_opt::optimize_and_validate_mir(&mir_mod, &verify_res))
                } else {
                    None
                };
                let mir_opt_err = mir_opt_res
                    .as_ref()
                    .and_then(|r| r.validation_errors.first().cloned());

                let has_failures = !type_errors.is_empty()
                    || !borrow_errors.is_empty()
                    || !ownership_rep.errors.is_empty()
                    || !verify_res.errors.is_empty()
                    || !holes.is_empty()
                    || safety_err.is_some()
                    || proof_audit_err.is_some()
                    || mir_opt_err.is_some();

                if json_diags {
                    let items = collect_json_diag_items(
                        &check_file,
                        &type_errors,
                        &borrow_errors,
                        &verify_res.errors,
                        &holes,
                        safety_err.as_deref(),
                    );
                    print!("{}", diagnostics::render_json_diagnostics(&check_file, !has_failures, &items, &holes, Some(&verify_res)));
                    if has_failures {
                        std::process::exit(1);
                    }
                    return;
                }

                if !type_errors.is_empty() {
                    let hdr = i18n::localized_label(root_lang, "Type Errors");
                    eprintln!("\n\x1b[1;31m── {} ({}) ──\x1b[0m", hdr, type_errors.len());
                    for err in &type_errors {
                        if root_lang == "en" {
                            eprintln!("  \x1b[1;31merror\x1b[0m: {}", err);
                        } else {
                            let mut diag = diagnostics::Diagnostic::error(err.message.clone())
                                .at(&check_file, err.span.line, err.span.col);
                            if err.span.line > 0 {
                                if let Some(&src_ln) = root_lines.get(err.span.line - 1) {
                                    diag = diag.with_source(src_ln);
                                }
                            }
                            if let Some(hint) = &err.hint {
                                diag = diag.with_suggestion(hint.clone());
                            }
                            eprint!("{}", diag.render_in_lang(root_lang));
                        }
                    }
                    eprintln!();
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — {} ({})",
                        check_file, i18n::localized_label(root_lang, "Type Errors"), type_errors.len());
                    std::process::exit(1);
                }

                if !borrow_errors.is_empty() {
                    let hdr = i18n::localized_label(root_lang, "Ownership Errors");
                    eprintln!("\n\x1b[1;31m── {} ({}) ──\x1b[0m", hdr, borrow_errors.len());
                    for err in &borrow_errors {
                        if root_lang == "en" {
                            eprint!("{}", err);
                        } else {
                            eprint!("{}", i18n::localize_diagnostic(root_lang, &format!("{}", err)));
                        }
                    }
                    eprintln!();
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — {} ({})",
                        check_file, i18n::localized_label(root_lang, "Ownership Errors"), borrow_errors.len());
                    std::process::exit(1);
                }

                if !ownership_rep.errors.is_empty() {
                    eprintln!("\n\x1b[1;31m── Zero-GC Ownership Errors ({}) ──\x1b[0m", ownership_rep.errors.len());
                    for err in &ownership_rep.errors {
                        let mut diag = diagnostics::Diagnostic::error(err.message.clone())
                            .with_code(err.code)
                            .at(&check_file, err.span.line, err.span.col);
                        if err.span.line > 0 {
                            if let Some(&src_ln) = root_lines.get(err.span.line - 1) {
                                diag = diag.with_source(src_ln);
                            }
                        }
                        if let Some(ref hint) = err.hint {
                            diag = diag.with_suggestion(hint.clone());
                        }
                        eprint!("{}", diag.render());
                    }
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — Zero-GC Ownership Errors ({})", check_file, ownership_rep.errors.len());
                    std::process::exit(1);
                }

                if !verify_res.errors.is_empty() {
                    print_verify_errors_human(&check_file, &root_lines, &verify_res.errors);
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — Verification Errors ({})", check_file, verify_res.errors.len());
                    std::process::exit(1);
                }

                if !holes.is_empty() {
                    print_holes_human(&check_file, &root_lines, &holes);
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — {} unresolved typed hole(s)", check_file, holes.len());
                    std::process::exit(1);
                }

                if let Some(err) = safety_err {
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — safety error: {}", check_file, err);
                    std::process::exit(1);
                }

                if let Some(err) = proof_audit_err {
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — {}", check_file, err);
                    std::process::exit(1);
                }

                if let Some(err) = mir_opt_err {
                    eprintln!("\x1b[1;31m✗\x1b[0m {} — {}", check_file, err);
                    std::process::exit(1);
                }

                if emit_mir_opt {
                    if let Some(ref opt) = mir_opt_res {
                        print!("{}", opt.optimized.dump());
                        eprintln!(
                            "\x1b[1;36m  mir-opt:\x1b[0m {} fn(s) optimized & validated, {} check(s) elided, {} ghost item(s) erased, {} const(s) folded, {} dead block(s) removed",
                            opt.stats.functions_validated,
                            opt.stats.checks_elided,
                            opt.stats.ghost_items_erased,
                            opt.stats.constants_folded,
                            opt.stats.dead_blocks_removed,
                        );
                    }
                    return;
                }

                if emit_proofs {
                    print!("{}", proof_kernel::format_proofs_report(&verify_res.certificates));
                }

                if emit_smt {
                    print_smt_queries(&verify_res.smt_queries);
                }

                if show_verify_report {
                    print_verify_report(&verify_res);
                }

                if check_proofs {
                    println!(
                        "\x1b[1;32m✓\x1b[0m ProofKernel audited {} certificate(s) (0 failures)",
                        verify_res.certificates.len()
                    );
                }

                if verify_native {
                    let mut arm_cg = native_codegen::NativeCodegen::new(std::env::consts::OS == "macos");
                    arm_cg.proven_div_spans = verify_res.proven_div_spans.clone();
                    arm_cg.proven_contract_spans = verify_res.proven_contract_spans.clone();
                    arm_cg.proven_bounds_spans = verify_res.proven_bounds_spans.clone();
                    arm_cg.proven_overflow_spans = verify_res.proven_overflow_spans.clone();
                    arm_cg.check_overflow = check_overflow;
                    let arm_asm = match arm_cg.generate(&program) {
                        Ok(a) => a,
                        Err(e) => {
                            eprintln!("\x1b[1;31m✗\x1b[0m ARM64 native codegen error: {}", e);
                            std::process::exit(1);
                        }
                    };
                    let arm_rep = machine_model::verify_native_assembly(
                        machine_model::TargetArch::Arm64,
                        &arm_asm,
                        &mir_mod,
                        &verify_res,
                    );
                    if !arm_rep.errors.is_empty() {
                        for e in &arm_rep.errors {
                            eprintln!("\x1b[1;31m✗\x1b[0m {}", e);
                        }
                        std::process::exit(1);
                    }
                    let mut x86_cg = x86_64_codegen::X86_64Codegen::new(std::env::consts::OS == "macos");
                    x86_cg.proven_div_spans = verify_res.proven_div_spans.clone();
                    x86_cg.proven_contract_spans = verify_res.proven_contract_spans.clone();
                    x86_cg.proven_bounds_spans = verify_res.proven_bounds_spans.clone();
                    x86_cg.proven_overflow_spans = verify_res.proven_overflow_spans.clone();
                    x86_cg.check_overflow = check_overflow;
                    let x86_asm = match x86_cg.generate(&program) {
                        Ok(a) => a,
                        Err(e) => {
                            eprintln!("\x1b[1;31m✗\x1b[0m x86-64 native codegen error: {}", e);
                            std::process::exit(1);
                        }
                    };
                    let x86_rep = machine_model::verify_native_assembly(
                        machine_model::TargetArch::X86_64,
                        &x86_asm,
                        &mir_mod,
                        &verify_res,
                    );
                    if !x86_rep.errors.is_empty() {
                        for e in &x86_rep.errors {
                            eprintln!("\x1b[1;31m✗\x1b[0m {}", e);
                        }
                        std::process::exit(1);
                    }
                    println!(
                        "\x1b[1;32m✓\x1b[0m MachineModel verified ARM64 ({} insts, {} CFG blocks, {} bounds/ovf elisions, {} equiv vectors) & x86-64 ({} insts, {} CFG blocks, {} bounds/ovf elisions, {} equiv vectors)",
                        arm_rep.instructions_checked,
                        arm_rep.cfg_blocks_verified,
                        arm_rep.proven_bounds_elisions_verified + arm_rep.proven_overflow_elisions_verified,
                        arm_rep.equivalence_vectors_passed,
                        x86_rep.instructions_checked,
                        x86_rep.cfg_blocks_verified,
                        x86_rep.proven_bounds_elisions_verified + x86_rep.proven_overflow_elisions_verified,
                        x86_rep.equivalence_vectors_passed,
                    );
                }

                println!("\x1b[1;32m✓\x1b[0m {} — no errors ({} functions, {} structs, {} enums)", 
                    check_file, all_functions.len(), all_struct_defs.len(), all_enum_defs.len());
            }
            Err(e) => {
                if json_diags {
                    let items = vec![diagnostics::JsonDiagItem {
                        severity: "error",
                        code: diagnostics::ErrorCode::SYNTAX_ERROR.to_string(),
                        phase: "parse",
                        message: e,
                        file: check_file.clone(),
                        line: 1,
                        col: 1,
                        hint: None,
                        fn_name: None,
                        obligation: None,
                    }];
                    print!("{}", diagnostics::render_json_diagnostics(&check_file, false, &items, &[], None));
                } else {
                    eprintln!("{}", e);
                }
                std::process::exit(1);
            }
        }
        return;
    }

    // Handle --format (code formatter)
    if args[1] == "--format" || args[1] == "format" || args[1] == "fmt" {
        if args.len() < 3 {
            eprintln!("Usage: epc --format <filename.ep>");
            std::process::exit(1);
        }
        let input_path = Path::new(&args[2]);
        if !input_path.exists() {
            eprintln!("Error: File '{}' does not exist.", args[2]);
            std::process::exit(1);
        }
        format_file(input_path);
        return;
    }

    let is_test_mode = args.len() >= 3 && args[1] == "test";
    let input_path_owned = match find_input_file(if is_test_mode { 2 } else { 1 }) {
        Some(f) => f,
        None => {
            print_usage();
            std::process::exit(1);
        }
    };
    let input_path_str = input_path_owned.as_str();
    let input_path = Path::new(input_path_str);
    
    if !input_path.exists() {
        eprintln!("Error: File '{}' does not exist.", input_path_str);
        std::process::exit(1);
    }

    // Place output binary next to the source file, not in CWD
    let stem = {
        let parent = input_path.parent().unwrap_or(Path::new("."));
        let name = input_path.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
        if parent == Path::new("") || parent == Path::new(".") {
            name.to_string()
        } else {
            format!("{}/{}", parent.display(), name)
        }
    };
    
    let strict_verify = args.iter().any(|a| a == "--verify");
    let verify_native = args.iter().any(|a| a == "--verify-native");
    let nogc_mode = args.iter().any(|a| a == "--no-gc");
    let emit_mir = args.iter().any(|a| a == "--emit-mir");
    let emit_mir_opt = args.iter().any(|a| a == "--emit-mir-opt");
    let emit_proofs = args.iter().any(|a| a == "--emit-proofs");
    let check_proofs = args.iter().any(|a| a == "--check-proofs");
    let emit_smt = args.iter().any(|a| a == "--emit-smt");
    let check_overflow = args.iter().any(|a| a == "--check-overflow");
    let no_axioms = args.iter().any(|a| a == "--no-axioms");
    let smt_mode = parse_smt_mode(&args);
    let show_verify_report = args.iter().any(|a| a == "--verify-report");
    let no_verify_cache = args.iter().any(|a| a == "--no-verify-cache")
        || emit_proofs
        || check_proofs
        || emit_smt
        || check_overflow
        || no_axioms;
    let json_diags = is_json_diag_mode(&args);

    if !json_diags && !emit_mir && !emit_mir_opt {
        println!("[1/3] Tokenizing and Parsing '{}'...", input_path_str);
    }

    let mut all_functions = Vec::new();
    let mut all_externals = Vec::new();
    let mut all_struct_defs = Vec::new();
    let mut all_enum_defs = Vec::new();
    let mut all_method_defs = Vec::new();
    let mut all_trait_defs = Vec::new();
    let mut all_trait_impls = Vec::new();
    let mut all_top_level_constants = Vec::new();
    let mut parsed_files = HashSet::new();
    let cli_lang: Option<&str> = args
        .iter()
        .position(|a| a == "--lang")
        .and_then(|idx| args.get(idx + 1).map(|s| s.as_str()));
    let root_src = fs::read_to_string(input_path).unwrap_or_default();
    let root_lang = i18n::detect_language(&root_src, cli_lang).0;
    let root_lines: Vec<&str> = root_src.lines().collect();

    let mut private_symbols = std::collections::HashMap::new();
    if let Err(err_msg) = parse_all_modules(input_path, cli_lang, &mut parsed_files, &mut all_functions, &mut all_externals, &mut all_struct_defs, &mut all_enum_defs, &mut all_method_defs, &mut all_trait_defs, &mut all_trait_impls, &mut all_top_level_constants, &mut private_symbols) {
        if root_lang == "en" {
            eprintln!("Compiler Error: {}", err_msg);
        } else {
            eprintln!("{}: {}", i18n::localized_label(root_lang, "Syntax Error"), i18n::localize_diagnostic(root_lang, &err_msg));
        }
        std::process::exit(1);
    }

    // Deduplicate functions (aliased imports add both original and prefixed names)
    let mut function_names = HashSet::new();
    let mut deduped_functions = Vec::new();
    for func in all_functions {
        if function_names.insert(func.name.clone()) {
            deduped_functions.push(func);
        }
        // Silently skip duplicates — expected from aliased imports
    }
    let all_functions = deduped_functions;

    let mut program = ast::Program {
        imports: Vec::new(),
        externals: all_externals,
        functions: all_functions,
        struct_defs: all_struct_defs,
        enum_defs: all_enum_defs,
        method_defs: all_method_defs,
        trait_defs: all_trait_defs,
        trait_impls: all_trait_impls,
        top_level_constants: all_top_level_constants,
    };

    if let Err(verr) = check_private_visibility(&program, &private_symbols) {
        eprintln!("Error: {}", verr);
        std::process::exit(1);
    }

    // Validate that main function exists
    if !is_test_mode && !emit_mir && !emit_mir_opt {
        let has_main = program.functions.iter().any(|f| f.name == "main");
        if !has_main {
            if json_diags {
                let items = vec![diagnostics::JsonDiagItem {
                    severity: "error",
                    code: diagnostics::ErrorCode::SYNTAX_ERROR.to_string(),
                    phase: "entry",
                    message: "Every program must have a 'main' function.".to_string(),
                    file: input_path_str.to_string(),
                    line: 1,
                    col: 1,
                    hint: None,
                    fn_name: None,
                    obligation: None,
                }];
                print!("{}", diagnostics::render_json_diagnostics(input_path_str, false, &items, &[], None));
            } else {
                eprintln!("Compiler Error: Every program must have a 'main' function.");
            }
            std::process::exit(1);
        }
    }

    // Validate compile flags — reject unknown --flags instead of silently ignoring them
    let known_flags = [
        "--native", "--llvm", "--release", "--debug", "--asan", "--sanitize", "--wasm", "--lang",
        "--verify", "--emit-mir", "--emit-mir-opt", "--emit-proofs", "--check-proofs",
        "--emit-smt", "--smt", "--smt=off", "--smt=auto", "--smt=z3", "--smt=cvc5",
        "--verify-native", "--no-gc", "--verify-report", "--no-verify-cache",
        "--check-overflow", "--no-axioms",
        "--diag-format", "--diag-format=json", "--diag-format=human",
    ];
    let start_idx = if is_test_mode { 3 } else { 2 }; // skip binary name + source/test arg
    for arg in args.iter().skip(start_idx) {
        if arg.starts_with("--")
            && !known_flags.contains(&arg.as_str())
            && !arg.starts_with("--lang=")
            && !arg.starts_with("--diag-format=")
            && !arg.starts_with("--smt=")
        {
            eprintln!("Error: Unknown flag '{}'", arg);
            eprintln!("Valid flags: {}", known_flags.join(", "));
            std::process::exit(1);
        }
    }

    let use_wasm = args.iter().any(|a| a == "--wasm");
    if use_wasm && args.iter().any(|a| a == "--native") {
        eprintln!("Error: Cannot specify both --native and --wasm.");
        std::process::exit(1);
    }

    // Only invoke the --llvm path when explicitly requested (do not silently switch
    // backends just because `llc` happens to be installed on PATH).
    let use_llvm = !use_wasm && args.iter().any(|a| a == "--llvm");
    let use_native = !use_wasm && args.iter().any(|a| a == "--native");

    // Every backend must pass the same front-end validation. In particular,
    // native assembly must never become an escape hatch around type, ownership,
    // or contract verification checks.
    let (type_errors, _type_warnings, holes) = type_check::TypeChecker::check_full_with_holes(&program);
    let borrow_errors = borrow_check::BorrowChecker::check(&program);
    let mut mir_mod = mir::MirModule::lower_program(&program);
    let ownership_rep = ownership::analyze_program(&program, &mut mir_mod, nogc_mode);

    if emit_mir && !json_diags {
        print!("{}", mir_mod.dump());
        return;
    }

    let cache_base = input_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let verifier = verifier::ContractVerifier::new(&program, strict_verify, cache_base, !no_verify_cache)
        .with_options(smt_mode, emit_smt, emit_proofs || check_proofs)
        .with_strict_options(check_overflow, no_axioms);
    let verify_res = verifier.verify_program(&program, &mir_mod);

    let mut safety_codegen = codegen::Codegen::new();
    let safety_err = safety_codegen.validate_safety(&program).err();

    let mut proof_audit_err: Option<String> = None;
    if check_proofs {
        for cert in &verify_res.certificates {
            if let Err(e) = proof_kernel::ProofKernel::audit_term(&cert.term) {
                proof_audit_err = Some(format!(
                    "ProofKernel audit failed for '{}::{}': {}",
                    cert.fn_name, cert.obligation, e
                ));
                break;
            }
        }
    }

    let mir_opt_res = if emit_mir_opt || strict_verify {
        Some(mir_opt::optimize_and_validate_mir(&mir_mod, &verify_res))
    } else {
        None
    };
    let mir_opt_err = mir_opt_res
        .as_ref()
        .and_then(|r| r.validation_errors.first().cloned());

    let has_failures = !type_errors.is_empty()
        || !borrow_errors.is_empty()
        || !ownership_rep.errors.is_empty()
        || !verify_res.errors.is_empty()
        || !holes.is_empty()
        || safety_err.is_some()
        || proof_audit_err.is_some()
        || mir_opt_err.is_some();

    if json_diags && has_failures {
        let items = collect_json_diag_items(
            input_path_str,
            &type_errors,
            &borrow_errors,
            &verify_res.errors,
            &holes,
            safety_err.as_deref(),
        );
        print!("{}", diagnostics::render_json_diagnostics(input_path_str, false, &items, &holes, Some(&verify_res)));
        std::process::exit(1);
    }

    if !type_errors.is_empty() {
        let hdr = i18n::localized_label(root_lang, "Type Errors");
        eprintln!("\n\x1b[1;31m── {} ({}) ──\x1b[0m", hdr, type_errors.len());
        for err in &type_errors {
            if root_lang == "en" {
                eprintln!("  \x1b[1;31merror\x1b[0m: {}", err);
            } else {
                let mut diag = diagnostics::Diagnostic::error(err.message.clone())
                    .at(input_path_str, err.span.line, err.span.col);
                if err.span.line > 0 {
                    if let Some(&src_ln) = root_lines.get(err.span.line - 1) {
                        diag = diag.with_source(src_ln);
                    }
                }
                if let Some(hint) = &err.hint {
                    diag = diag.with_suggestion(hint.clone());
                }
                eprint!("{}", diag.render_in_lang(root_lang));
            }
        }
        eprintln!();
        if root_lang == "en" {
            eprintln!("\x1b[1;31mCompilation failed:\x1b[0m {} type error(s) found. Fix all type errors before compiling.", type_errors.len());
        } else {
            eprintln!("\x1b[1;31m{}:\x1b[0m {} ({})",
                i18n::localized_label(root_lang, "Compilation failed"), hdr, type_errors.len());
        }
        std::process::exit(1);
    }

    if !borrow_errors.is_empty() {
        let hdr = i18n::localized_label(root_lang, "Ownership Errors");
        eprintln!("\n\x1b[1;31m── {} ({}) ──\x1b[0m", hdr, borrow_errors.len());
        for err in &borrow_errors {
            if root_lang == "en" {
                eprint!("{}", err);
            } else {
                eprint!("{}", i18n::localize_diagnostic(root_lang, &format!("{}", err)));
            }
        }
        eprintln!();
        if root_lang == "en" {
            eprintln!("\x1b[1;31mCompilation failed:\x1b[0m {} ownership/borrowing error(s) found. Fix all safety violations before compiling.", borrow_errors.len());
        } else {
            eprintln!("\x1b[1;31m{}:\x1b[0m {} ({})",
                i18n::localized_label(root_lang, "Compilation failed"), hdr, borrow_errors.len());
        }
        std::process::exit(1);
    }

    if !ownership_rep.errors.is_empty() {
        eprintln!("\n\x1b[1;31m── Zero-GC Ownership Errors ({}) ──\x1b[0m", ownership_rep.errors.len());
        for err in &ownership_rep.errors {
            let mut diag = diagnostics::Diagnostic::error(err.message.clone())
                .with_code(err.code)
                .at(input_path_str, err.span.line, err.span.col);
            if err.span.line > 0 {
                if let Some(&src_ln) = root_lines.get(err.span.line - 1) {
                    diag = diag.with_source(src_ln);
                }
            }
            if let Some(ref hint) = err.hint {
                diag = diag.with_suggestion(hint.clone());
            }
            eprint!("{}", diag.render());
        }
        eprintln!("\x1b[1;31mCompilation failed:\x1b[0m {} zero-GC ownership error(s) found.", ownership_rep.errors.len());
        std::process::exit(1);
    }

    if !verify_res.errors.is_empty() {
        print_verify_errors_human(input_path_str, &root_lines, &verify_res.errors);
        eprintln!("\x1b[1;31mCompilation failed:\x1b[0m {} contract/verification error(s) found.", verify_res.errors.len());
        std::process::exit(1);
    }

    if !holes.is_empty() {
        print_holes_human(input_path_str, &root_lines, &holes);
        eprintln!("\x1b[1;31mCompilation failed:\x1b[0m {} unresolved typed hole(s). Fill all `?` / `todo` holes before compiling.", holes.len());
        std::process::exit(1);
    }

    if let Some(err) = safety_err {
        eprintln!("Code Generation Safety Error: {}", err);
        std::process::exit(1);
    }

    if let Some(err) = proof_audit_err {
        eprintln!("ProofKernel Audit Error: {}", err);
        std::process::exit(1);
    }

    if let Some(err) = mir_opt_err {
        eprintln!("MIR Translation Validation Error: {}", err);
        std::process::exit(1);
    }

    if emit_mir_opt && !json_diags {
        if let Some(ref opt) = mir_opt_res {
            print!("{}", opt.optimized.dump());
            eprintln!(
                "\x1b[1;36m  mir-opt:\x1b[0m {} fn(s) optimized & validated, {} check(s) elided, {} ghost item(s) erased, {} const(s) folded, {} dead block(s) removed",
                opt.stats.functions_validated,
                opt.stats.checks_elided,
                opt.stats.ghost_items_erased,
                opt.stats.constants_folded,
                opt.stats.dead_blocks_removed,
            );
        }
        return;
    }

    if emit_proofs && !json_diags {
        print!("{}", proof_kernel::format_proofs_report(&verify_res.certificates));
    }

    if emit_smt && !json_diags {
        print_smt_queries(&verify_res.smt_queries);
    }

    if show_verify_report && !json_diags {
        print_verify_report(&verify_res);
    }

    let opt_stats = optimizer::Optimizer::run(&mut program);
    if opt_stats.constants_folded > 0 || opt_stats.dead_stmts_eliminated > 0 {
        eprintln!("\x1b[2m  optimizer: {} constants folded, {} dead statements eliminated\x1b[0m",
            opt_stats.constants_folded, opt_stats.dead_stmts_eliminated);
    }

    if use_native {
        let arch = std::env::consts::ARCH;
        let os = std::env::consts::OS;
        
        let (asm, is_x86_64) = if arch == "x86_64" {
            println!("[2/3] Generating Native x86_64 Assembly...");
            let mut ncg = x86_64_codegen::X86_64Codegen::new(os == "macos");
            ncg.proven_div_spans = verify_res.proven_div_spans.clone();
            ncg.proven_contract_spans = verify_res.proven_contract_spans.clone();
            ncg.proven_bounds_spans = verify_res.proven_bounds_spans.clone();
            ncg.proven_overflow_spans = verify_res.proven_overflow_spans.clone();
            ncg.check_overflow = check_overflow;
            (ncg.generate(&program), true)
        } else {
            println!("[2/3] Generating Native ARM64 Assembly...");
            let mut ncg = native_codegen::NativeCodegen::new(os == "macos");
            ncg.proven_div_spans = verify_res.proven_div_spans.clone();
            ncg.proven_contract_spans = verify_res.proven_contract_spans.clone();
            ncg.proven_bounds_spans = verify_res.proven_bounds_spans.clone();
            ncg.proven_overflow_spans = verify_res.proven_overflow_spans.clone();
            ncg.check_overflow = check_overflow;
            (ncg.generate(&program), false)
        };

        let asm = match asm {
            Ok(a) => a,
            Err(e) => {
                eprintln!("Native Code Generation Error: {}", e);
                std::process::exit(1);
            }
        };

        if strict_verify || verify_native {
            let target_arch = if is_x86_64 {
                machine_model::TargetArch::X86_64
            } else {
                machine_model::TargetArch::Arm64
            };
            let rep = machine_model::verify_native_assembly(target_arch, &asm, &mir_mod, &verify_res);
            if !rep.errors.is_empty() {
                eprintln!("\x1b[1;31mNative Machine-Model Verification Failed ({}):\x1b[0m", target_arch);
                for err in &rep.errors {
                    eprintln!("  \x1b[1;31m✗\x1b[0m {}", err);
                }
                std::process::exit(1);
            }
            println!(
                "  \x1b[1;32m✓\x1b[0m MachineModel verified {}: {} fn(s), {} insts, {} CFG block(s), {} div guard(s), {} proven div / {} bounds / {} ovf elision(s), {} equiv vector(s)",
                rep.arch,
                rep.functions_verified,
                rep.instructions_checked,
                rep.cfg_blocks_verified,
                rep.div_guards_verified,
                rep.proven_div_elisions_verified,
                rep.proven_bounds_elisions_verified,
                rep.proven_overflow_elisions_verified,
                rep.equivalence_vectors_passed,
            );
        }

        // Write assembly to temp file
        let asm_path = format!("{}_native.s", stem);
        if let Err(e) = fs::write(&asm_path, &asm) {
            eprintln!("Error writing assembly: {}", e);
            std::process::exit(1);
        }

        println!("[3/4] Assembling Native Code...");

        // Assemble with system 'as'
        let obj_path = format!("{}_native.o", stem);
        let as_status = if os == "macos" {
            let target_arch = if is_x86_64 { "x86_64" } else { "arm64" };
            Command::new("as")
                .arg("-arch").arg(target_arch)
                .arg("-o").arg(&obj_path)
                .arg(&asm_path)
                .status()
        } else {
            Command::new("as")
                .arg("-o").arg(&obj_path)
                .arg(&asm_path)
                .status()
        };
        match as_status {
            Ok(s) if s.success() => {}
            Ok(s) => {
                eprintln!("Error: Assembler failed with exit code: {}", s);
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("Error invoking assembler: {}", e);
                std::process::exit(1);
            }
        }

        // Hybrid compilation: compile C runtime to .o, then link with native .o
        // This provides all the runtime functions (create_list, length_list, channels, GC, etc.)
        // that the native assembly references as external symbols.
        println!("[4/4] Compiling C Runtime and Linking...");

        let mut cg = codegen::Codegen::new();
        let runtime_c_src = cg.emit_runtime_c(&program);
        let runtime_c_path = format!("{}_runtime.c", stem);
        if let Err(e) = fs::write(&runtime_c_path, &runtime_c_src) {
            eprintln!("Error writing runtime C source: {}", e);
            std::process::exit(1);
        }

        // Compile runtime C to .o
        let runtime_obj_path = format!("{}_runtime.o", stem);
        let cc = if Command::new("clang").arg("--version").output().is_ok() { "clang" } else { "gcc" };
        let cc_status = Command::new(cc)
            .arg("-c")
            .arg("-O2")
            .arg("-o").arg(&runtime_obj_path)
            .arg(&runtime_c_path)
            .status();
        match cc_status {
            Ok(s) if s.success() => {}
            Ok(s) => {
                eprintln!("Error: C compiler failed on runtime with exit code: {}", s);
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("Error invoking C compiler for runtime: {}", e);
                std::process::exit(1);
            }
        }

        // Link native assembly .o + C runtime .o into final binary
        let ld_status = if os == "macos" {
            let target_arch = if is_x86_64 { "x86_64" } else { "arm64" };
            Command::new("ld")
                .arg("-o").arg(&stem)
                .arg(&obj_path)
                .arg(&runtime_obj_path)
                .arg("-lSystem")
                .arg("-syslibroot").arg("/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk")
                .arg("-arch").arg(target_arch)
                .status()
        } else {
            // Linux: use gcc to link, include pthread and math libs
            Command::new(cc)
                .arg("-no-pie")
                .arg("-o").arg(&stem)
                .arg(&obj_path)
                .arg(&runtime_obj_path)
                .arg("-lpthread")
                .arg("-lm")
                .arg("-ldl")
                .status()
        };

        match ld_status {
            Ok(s) if s.success() => {
                // Clean up temp files
                let _ = fs::remove_file(&asm_path);
                let _ = fs::remove_file(&obj_path);
                let _ = fs::remove_file(&runtime_c_path);
                let _ = fs::remove_file(&runtime_obj_path);
                println!("\nSuccessfully compiled into native binary: {}", stem);
            }
            Ok(s) => {
                eprintln!("Error: Linker failed with exit code: {}", s);
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("Error invoking linker: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    let output_executable = if use_wasm {
        if stem.ends_with(".wasm") {
            stem.clone()
        } else {
            format!("{}.wasm", stem)
        }
    } else if stem.contains('/') {
        stem.clone()
    } else {
        format!("./{}", stem)
    };

    let mut link_flags = Vec::new();
    if !use_wasm {
        link_flags.push("-lpthread");
        // dlopen/dlsym/dlclose require -ldl on Linux (macOS has it in libSystem)
        if std::env::consts::OS != "macos" {
            link_flags.push("-ldl");
        }
        for path in &parsed_files {
            let path_str = path.to_string_lossy();
            if path_str.ends_with("sql.ep") {
                link_flags.push("-DEP_HAS_SQLITE");
                link_flags.push("-lsqlite3");
            }
            if path_str.ends_with("gui.ep") {
                link_flags.push("-lraylib");
            }
        }
    }

    // Determine optimization level and sanitizer flags
    let use_asan = args.iter().any(|a| a == "--asan" || a == "--sanitize");
    let opt_level = if args.iter().any(|a| a == "--release") {
        vec!["-O3", "-DNDEBUG", "-flto"]
    } else if args.iter().any(|a| a == "--debug") {
        vec!["-O0", "-g"]
    } else {
        vec!["-O2"]
    };

    let sanitizer_flags: Vec<&str> = if use_asan {
        vec!["-fsanitize=address", "-fsanitize=undefined", "-fno-omit-frame-pointer", "-g"]
    } else {
        vec![]
    };

    if use_llvm {
        println!("[2/3] Generating LLVM IR...");
        println!("[3/3] Compiling and Linking via Clang (LLVM IR backend)...");
        match llvm_codegen::LLVMCodegen::compile(
            &program,
            &stem,
            is_test_mode,
            &opt_level,
            &sanitizer_flags,
            &link_flags,
        ) {
            Ok(ll_path) => {
                #[cfg(target_os = "macos")]
                {
                    let _ = Command::new("codesign")
                        .arg("--force")
                        .arg("-s")
                        .arg("-")
                        .arg(&stem)
                        .status();
                }
                println!("\nSuccessfully compiled into native binary: {}", output_executable);
                println!("  LLVM IR text file written to: {}", ll_path);
            }
            Err(e) => {
                eprintln!("LLVM IR Compilation Error: {}", e);
                std::process::exit(1);
            }
        }
    } else {
        if !json_diags {
            println!("[2/3] Generating C Code...");
        }

        // Code generation (C backend)
        let mut codegen = codegen::Codegen::new();
        codegen.is_test_mode = is_test_mode;
        codegen.proven_bounds_spans = verify_res.proven_bounds_spans.clone();
        codegen.proven_contract_spans = verify_res.proven_contract_spans.clone();
        codegen.proven_div_spans = verify_res.proven_div_spans.clone();
        codegen.proven_overflow_spans = verify_res.proven_overflow_spans.clone();
        codegen.check_overflow = check_overflow;
        codegen.nogc_mode = nogc_mode;
        codegen.check_nogc_leaks = nogc_mode;
        codegen.drop_plans = ownership_rep.plans.clone();
        let assembly = match codegen.generate(&program) {
            Ok(asm) => asm,
            Err(e) => {
                eprintln!("Code Generation Error: {}", e);
                std::process::exit(1);
            }
        };

        // Write temporary C source file
        let c_path_str = format!("{}_compiled.c", stem);
        let c_path = Path::new(&c_path_str);
        if let Err(e) = fs::write(c_path, &assembly) {
            eprintln!("Error writing compiled C file: {}", e);
            std::process::exit(1);
        }

        let c_compiler = if use_wasm || Command::new("clang").arg("--version").output().is_ok() {
            "clang"
        } else {
            "gcc"
        };
        if !json_diags {
            println!("[3/3] Compiling and Linking via {}...", c_compiler);
        }

        let mut clang_cmd = Command::new(c_compiler);
        clang_cmd.arg(&c_path_str)
                 .arg("-o")
                 .arg(&output_executable);
        if use_wasm {
            clang_cmd.arg("--target=wasm32-wasi");
            clang_cmd.arg("-D_WASI_EMULATED_SIGNAL");
            clang_cmd.arg("-lwasi-emulated-signal");
            clang_cmd.arg("-D_WASI_EMULATED_GETPID");
            clang_cmd.arg("-lwasi-emulated-getpid");
            if let Some(sysroot) = find_wasi_sysroot() {
                clang_cmd.arg(format!("--sysroot={}", sysroot));
            } else {
                eprintln!("Warning: wasi-sysroot not found. WebAssembly compilation might fail.");
                eprintln!("Please install it via: brew install wasi-libc");
            }
        }
        for flag in &opt_level {
            clang_cmd.arg(flag);
        }
        for flag in &sanitizer_flags {
            clang_cmd.arg(flag);
        }
        for flag in &link_flags {
            clang_cmd.arg(flag);
        }
        let clang_status = clang_cmd.status();

        match clang_status {
            Ok(status) if status.success() => {
                #[cfg(target_os = "macos")]
                {
                    if !use_wasm {
                        let _ = Command::new("codesign")
                            .arg("--force")
                            .arg("-s")
                            .arg("-")
                            .arg(&stem)
                            .status();
                    }
                }
                if use_wasm {
                    // Generate HTML and JS wrappers
                    let wasm_filename = Path::new(&output_executable)
                        .file_name()
                        .and_then(|f| f.to_str())
                        .unwrap_or("program.wasm");
                    
                    let html_content = format!(
                        r#"<!DOCTYPE html>
<html>
<head>
    <meta charset="utf-8">
    <title>ErnosPlain WebAssembly Runner</title>
    <style>
        body {{
            font-family: 'Outfit', 'Inter', sans-serif;
            background: #0f172a;
            color: #f8fafc;
            display: flex;
            flex-direction: column;
            align-items: center;
            padding: 2rem;
            margin: 0;
            min-height: 100vh;
        }}
        h1 {{
            color: #38bdf8;
            margin-bottom: 0.5rem;
        }}
        .container {{
            width: 100%;
            max-width: 800px;
            background: #1e293b;
            border-radius: 12px;
            padding: 1.5rem;
            box-shadow: 0 10px 15px -3px rgba(0, 0, 0, 0.5);
            border: 1px solid #334155;
        }}
        #console {{
            background: #020617;
            color: #10b981;
            font-family: 'Fira Code', 'Courier New', monospace;
            padding: 1rem;
            border-radius: 6px;
            height: 400px;
            overflow-y: auto;
            white-space: pre-wrap;
            border: 1px solid #1e293b;
        }}
        .status {{
            display: flex;
            justify-content: space-between;
            align-items: center;
            margin-bottom: 1rem;
            font-size: 0.9rem;
            color: #94a3b8;
        }}
        .badge {{
            background: #0369a1;
            color: #e0f2fe;
            padding: 0.25rem 0.75rem;
            border-radius: 9999px;
            font-weight: 600;
        }}
    </style>
</head>
<body>
    <h1>ErnosPlain WebAssembly</h1>
    <div class="container">
        <div class="status">
            <span>Status: <strong id="status-text" style="color: #34d399;">Loading...</strong></span>
            <span class="badge">WASM Target</span>
        </div>
        <div id="console"></div>
    </div>

    <script>
        const consoleEl = document.getElementById('console');
        const statusEl = document.getElementById('status-text');

        function print(text) {{
            consoleEl.textContent += text;
            consoleEl.scrollTop = consoleEl.scrollHeight;
        }}

        async function runWasm() {{
            try {{
                const response = await fetch('{wasm_file}');
                const bytes = await response.arrayBuffer();
                
                let memory;
                const wasiMock = {{
                    fd_write: (fd, iovs, iovs_len, nwritten) => {{
                        const view = new DataView(memory.buffer);
                        let total = 0;
                        let text = '';
                        for (let i = 0; i < iovs_len; i++) {{
                            const ptr = view.getUint32(iovs + i * 8, true);
                            const len = view.getUint32(iovs + i * 8 + 4, true);
                            const bytes = new Uint8Array(memory.buffer, ptr, len);
                            text += new TextDecoder('utf-8').decode(bytes);
                            total += len;
                        }}
                        view.setUint32(nwritten, total, true);
                        print(text);
                        return 0;
                    }},
                    proc_exit: (code) => {{
                        statusEl.textContent = `Exited with code ${{code}}`;
                        statusEl.style.color = code === 0 ? '#34d399' : '#f87171';
                        return 0;
                    }},
                    fd_close: () => 0,
                    fd_seek: () => 0,
                    environ_sizes_get: (environ_count, environ_buf_size) => {{
                        const view = new DataView(memory.buffer);
                        view.setUint32(environ_count, 0, true);
                        view.setUint32(environ_buf_size, 0, true);
                        return 0;
                    }},
                    environ_get: () => 0,
                    args_sizes_get: (argc_ptr, argv_buf_size) => {{
                        const view = new DataView(memory.buffer);
                        view.setUint32(argc_ptr, 0, true);
                        view.setUint32(argv_buf_size, 0, true);
                        return 0;
                    }},
                    args_get: () => 0,
                    clock_time_get: (id, precision, time_out) => {{
                        const view = new DataView(memory.buffer);
                        const ms = Date.now();
                        const ns = BigInt(ms) * 1000000n;
                        view.setBigUint64(time_out, ns, true);
                        return 0;
                    }},
                    sched_yield: () => 0,
                    fd_fdstat_get: (fd, stat) => 0,
                    fd_prestat_get: (fd, buf) => 8,
                    fd_prestat_dir_name: () => 8
                }};

                const importObject = {{
                    wasi_snapshot_preview1: wasiMock
                }};

                const {{ instance }} = await WebAssembly.instantiate(bytes, importObject);
                memory = instance.exports.memory;
                statusEl.textContent = 'Running...';
                
                if (instance.exports._start) {{
                    instance.exports._start();
                }} else if (instance.exports.main) {{
                    instance.exports.main();
                }}
                
                if (statusEl.textContent === 'Running...') {{
                    statusEl.textContent = 'Completed (0)';
                }}
            }} catch (err) {{
                statusEl.textContent = 'Error';
                statusEl.style.color = '#f87171';
                print(`\\nError: ${{err.message}}\\n${{err.stack}}`);
            }}
        }}

        runWasm();
    </script>
</body>
</html>"#,
                        wasm_file = wasm_filename
                    );

                    let js_content = format!(
                        r#"const fs = require('fs');
const path = require('path');

let WASI;
try {{
    WASI = require('wasi').WASI;
}} catch (e) {{
    try {{
        const {{ WASI: NodeWASI }} = require('wasi');
        WASI = NodeWASI;
    }} catch (err) {{
        console.error('WASI support not found. Please run with Node.js version >= 12.');
        process.exit(1);
    }}
}}

const wasmPath = path.join(__dirname, '{wasm_file}');
if (!fs.existsSync(wasmPath)) {{
    console.error(`Error: WebAssembly module not found at ${{wasmPath}}`);
    process.exit(1);
}}

const wasi = new WASI({{
    args: process.argv.slice(1),
    env: process.env,
    preopens: {{
        '.': '.'
    }}
}});

const importObject = {{
    wasi_snapshot_preview1: wasi.wasiImport
}};

(async () => {{
    const wasmBuffer = fs.readFileSync(wasmPath);
    const {{ instance }} = await WebAssembly.instantiate(wasmBuffer, importObject);
    wasi.start(instance);
}})();"#,
                        wasm_file = wasm_filename
                    );

                    let html_path = format!("{}.html", stem);
                    let js_path = format!("{}.js", stem);
                    let _ = fs::write(&html_path, html_content);
                    let _ = fs::write(&js_path, js_content);

                    println!("\nSuccessfully compiled into WebAssembly module: {}", output_executable);
                    println!("  HTML runner generated at: {}", html_path);
                    println!("  JS runner generated at: {}", js_path);
                } else if json_diags {
                    print!("{}", diagnostics::render_json_diagnostics(input_path_str, true, &[], &[], Some(&verify_res)));
                } else {
                    println!("\nSuccessfully compiled into native binary: {}", output_executable);
                }
            }
            Ok(status) => {
                eprintln!("Error: Clang compilation failed with exit code: {}", status);
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("Error invoking Clang: {}", e);
                std::process::exit(1);
            }
        }
    }
}

fn is_json_diag_mode(args: &[String]) -> bool {
    for (idx, a) in args.iter().enumerate() {
        if a == "--diag-format=json" {
            return true;
        }
        if a == "--diag-format" && args.get(idx + 1).is_some_and(|v| v == "json") {
            return true;
        }
    }
    false
}

fn parse_smt_mode(args: &[String]) -> smt::SmtMode {
    let mut val: Option<&str> = None;
    for (idx, a) in args.iter().enumerate() {
        if let Some(rest) = a.strip_prefix("--smt=") {
            val = Some(rest);
        } else if a == "--smt" {
            if let Some(next) = args.get(idx + 1) {
                val = Some(next.as_str());
            }
        }
    }
    match val {
        Some("auto") => smt::SmtMode::Auto,
        Some("z3") => smt::SmtMode::Z3,
        Some("cvc5") => smt::SmtMode::Cvc5,
        Some("off") | None => smt::SmtMode::Off,
        Some(other) => {
            eprintln!("Warning: unknown --smt value '{}'; defaulting to 'off' (valid: off, auto, z3, cvc5)", other);
            smt::SmtMode::Off
        }
    }
}

fn print_smt_queries(queries: &[smt::SmtQueryRecord]) {
    println!("; ErnosPlain SMT-LIB2 Verification Conditions ({} query/queries)", queries.len());
    for (idx, q) in queries.iter().enumerate() {
        println!("; --- Query #{} | fn: {} | obligation: {} | outcome: {} | sha256: {} ---",
            idx + 1, q.fn_name, q.obligation, q.outcome, &q.sha256[..q.sha256.len().min(16)]);
        println!("{}", q.smt2);
    }
}

fn collect_json_diag_items(
    file: &str,
    type_errors: &[type_check::TypeError],
    borrow_errors: &[diagnostics::Diagnostic],
    verify_errors: &[verifier::VerifyError],
    holes: &[type_check::HoleInfo],
    safety_err: Option<&str>,
) -> Vec<diagnostics::JsonDiagItem> {
    let mut items = Vec::new();
    for err in type_errors {
        items.push(diagnostics::JsonDiagItem {
            severity: "error",
            code: diagnostics::ErrorCode::TYPE_MISMATCH.to_string(),
            phase: "type_check",
            message: err.message.clone(),
            file: file.to_string(),
            line: err.span.line,
            col: err.span.col,
            hint: err.hint.clone(),
            fn_name: None,
            obligation: None,
        });
    }
    for err in borrow_errors {
        items.push(diagnostics::JsonDiagItem {
            severity: "error",
            code: err.code.clone().unwrap_or_else(|| diagnostics::ErrorCode::USE_AFTER_MOVE.to_string()),
            phase: "borrow_check",
            message: err.message.clone(),
            file: file.to_string(),
            line: err.line,
            col: err.col,
            hint: err.suggestion.clone(),
            fn_name: None,
            obligation: None,
        });
    }
    for err in verify_errors {
        items.push(diagnostics::JsonDiagItem {
            severity: "error",
            code: err.code.to_string(),
            phase: "verify",
            message: err.message.clone(),
            file: file.to_string(),
            line: err.span.line,
            col: err.span.col,
            hint: err.hint.clone(),
            fn_name: Some(err.fn_name.clone()),
            obligation: Some(err.obligation.clone()),
        });
    }
    for h in holes {
        let label = match &h.hint {
            Some(txt) => format!("unresolved hole `{}` (expected {})", txt, h.expected_type),
            None => format!("unresolved hole `?` (expected {})", h.expected_type),
        };
        items.push(diagnostics::JsonDiagItem {
            severity: "error",
            code: diagnostics::ErrorCode::TYPED_HOLE.to_string(),
            phase: "hole",
            message: label,
            file: file.to_string(),
            line: h.span.line,
            col: h.span.col,
            hint: Some(format!("Provide an expression of type {}.", h.expected_type)),
            fn_name: Some(h.fn_name.clone()),
            obligation: None,
        });
    }
    if let Some(se) = safety_err {
        items.push(diagnostics::JsonDiagItem {
            severity: "error",
            code: diagnostics::ErrorCode::SYNTAX_ERROR.to_string(),
            phase: "safety",
            message: se.to_string(),
            file: file.to_string(),
            line: 1,
            col: 1,
            hint: None,
            fn_name: None,
            obligation: None,
        });
    }
    items
}

fn print_verify_errors_human(file: &str, root_lines: &[&str], errors: &[verifier::VerifyError]) {
    eprintln!("\n\x1b[1;31m── Contract Verification Errors ({}) ──\x1b[0m", errors.len());
    for err in errors {
        let mut diag = diagnostics::Diagnostic::error(err.message.clone())
            .with_code(err.code)
            .at(file, err.span.line, err.span.col);
        if err.span.line > 0 {
            if let Some(&src_ln) = root_lines.get(err.span.line - 1) {
                diag = diag.with_source(src_ln);
            }
        }
        if let Some(ref hint) = err.hint {
            diag = diag.with_suggestion(hint.clone());
        }
        eprint!("{}", diag.render());
    }
    eprintln!();
}

fn print_holes_human(file: &str, root_lines: &[&str], holes: &[type_check::HoleInfo]) {
    eprintln!("\n\x1b[1;36m── Typed Holes ({}) ──\x1b[0m", holes.len());
    for h in holes {
        let title = match &h.hint {
            Some(txt) => format!("unresolved hole `{}` in '{}' — expected type: {}", txt, h.fn_name, h.expected_type),
            None => format!("unresolved hole `?` in '{}' — expected type: {}", h.fn_name, h.expected_type),
        };
        let mut diag = diagnostics::Diagnostic::error(title)
            .with_code(diagnostics::ErrorCode::TYPED_HOLE)
            .at(file, h.span.line, h.span.col);
        if h.span.line > 0 {
            if let Some(&src_ln) = root_lines.get(h.span.line - 1) {
                diag = diag.with_source(src_ln);
            }
        }
        let mut details = String::new();
        if !h.locals.is_empty() {
            let mut sorted = h.locals.clone();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            let pairs: Vec<String> = sorted.iter().map(|(k, v)| format!("{}: {}", k, v)).collect();
            details.push_str(&format!("in-scope locals: {}", pairs.join(", ")));
        }
        if !h.contracts.is_empty() {
            if !details.is_empty() {
                details.push_str(" | ");
            }
            details.push_str(&format!("contracts: {}", h.contracts.join("; ")));
        }
        if !details.is_empty() {
            diag = diag.with_suggestion(details);
        }
        eprint!("{}", diag.render());
    }
    eprintln!();
}

fn print_verify_report(res: &verifier::VerificationResult) {
    eprintln!(
        "\x1b[1;36m  verify:\x1b[0m {} fn(s) verified ({} cache hit(s)), {} obligation(s) proven statically ({} kernel-checked certs), {} runtime-checked, {} bounds elided, {} div elided, {} overflow elided, {} axiom(s)",
        res.functions_verified,
        res.cache_hits,
        res.obligations_proven,
        res.kernel_checked_count,
        res.obligations_runtime_checked,
        res.proven_bounds_spans.len(),
        res.proven_div_spans.len(),
        res.proven_overflow_spans.len(),
        res.axioms_used.len(),
    );
}

fn print_diagnostic(file_path: &str, source: &str, message: &str, line: usize, col: usize) {
    let lines: Vec<&str> = source.lines().collect();
    eprintln!("\x1b[1;31mError\x1b[0m: \x1b[1m{}\x1b[0m", message);
    eprintln!("  \x1b[1;34m-->\x1b[0m {}:{}:{}", file_path, line, col);
    eprintln!("   \x1b[1;34m|\x1b[0m");
    if line > 0 && line <= lines.len() {
        let line_content = lines[line - 1];
        eprintln!(" \x1b[1;34m{:3} |\x1b[0m {}", line, line_content);
        let padding = " ".repeat(if col > 0 { col - 1 } else { 0 });
        eprintln!("   \x1b[1;34m|\x1b[0m {}\x1b[1;31m^\x1b[0m", padding);
        if let Some(suggestion) = get_suggestion(message) {
            eprintln!("   \x1b[1;34m|\x1b[0m {}\x1b[1;33mHelp: {}\x1b[0m", padding, suggestion);
        }
    }
    eprintln!("   \x1b[1;34m|\x1b[0m");
}

fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (m, n) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in 0..=m { dp[i][0] = i; }
    for j in 0..=n { dp[0][j] = j; }
    for i in 1..=m {
        for j in 1..=n {
            let cost = if a[i-1] == b[j-1] { 0 } else { 1 };
            dp[i][j] = (dp[i-1][j] + 1).min(dp[i][j-1] + 1).min(dp[i-1][j-1] + cost);
        }
    }
    dp[m][n]
}

fn find_closest_match<'a>(target: &str, candidates: &[&'a str], max_distance: usize) -> Option<&'a str> {
    let mut best: Option<(&str, usize)> = None;
    for &candidate in candidates {
        let dist = levenshtein_distance(target, candidate);
        if dist <= max_distance && dist > 0 {
            if best.is_none() || dist < best.unwrap().1 {
                best = Some((candidate, dist));
            }
        }
    }
    best.map(|(s, _)| s)
}

fn get_suggestion(message: &str) -> Option<String> {
    // Targeted, plain-English hints for the most common mistakes first.
    if message.contains("character: ','") || message.contains("found Comma") {
        return Some("In Ernos, arguments and list items are joined with 'and', not commas — e.g. add(1 and 2).".to_string());
    }
    if message.contains("Unexpected statement start: Identifier") {
        return Some("Functions called as statements must be assigned to variables, e.g. 'set ok to func(...)'.".to_string());
    }
    if message.contains("Expected Colon") {
        return Some("Lines that start a block — 'define', 'if', 'repeat while', 'for each' — must end with ':'.".to_string());
    }
    if message.contains("Indentation error") {
        return Some("Every statement in the same block must be indented by the same amount (4 spaces per level is conventional).".to_string());
    }
    if message.contains("Unexpected statement start") {
        return Some("Statements begin with a keyword like 'set', 'display', 'if', 'repeat while', 'for each', or 'return'.".to_string());
    }

    // Fuzzy keyword matching — but ONLY against words the user actually wrote
    // (quoted in the message). Matching against the message's own prose
    // produced nonsense like `found` -> "Did you mean 'for'?".
    let keywords: &[&str] = &[
        "set", "to", "define", "with", "return", "display",
        "if", "else", "repeat", "while", "for", "each", "in",
        "is", "equals", "plus", "minus", "multiplied", "divided", "modulo",
        "greater", "less", "than", "not", "and", "also", "or",
        "true", "false", "create", "structure", "field", "choice", "variant",
        "check", "trait", "implement", "spawn", "channel", "send", "receive",
        "async", "await", "borrow", "given", "break", "continue",
        "import", "as", "returning", "of", "try", "from", "range",
    ];

    let quoted: Vec<&str> = message
        .split('\'')
        .skip(1)
        .step_by(2)
        .filter(|w| !w.is_empty() && w.len() >= 2 && w.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .collect();

    for word in &quoted {
        let lower = word.to_lowercase();
        let max_dist = if lower.len() <= 4 { 1 } else { 2 };
        if let Some(closest) = find_closest_match(&lower, keywords, max_dist) {
            // Don't suggest if the word is already a keyword
            if lower != closest {
                return Some(format!("Did you mean '{}'?", closest));
            }
        }
    }

    None
}

fn print_usage() {
    eprintln!("\x1b[1;36m┌──────────────────────────────────────────────────┐\x1b[0m");
    eprintln!("\x1b[1;36m│\x1b[0m  \x1b[1mErnos Compiler\x1b[0m — v1.0.0                       \x1b[1;36m│\x1b[0m");
    eprintln!("\x1b[1;36m└──────────────────────────────────────────────────┘\x1b[0m");
    eprintln!();
    eprintln!("\x1b[1mUSAGE:\x1b[0m");
    eprintln!("  epc <filename.ep>               Compile to native binary");
    eprintln!("  epc <filename.ep> --native      Native assembly frontend + C runtime (C compiler required)");
    eprintln!("  epc <filename.ep> --llvm        Compile via LLVM IR backend (.ll)");
    eprintln!("  epc <filename.ep> --release     Compile with optimizations (O3+LTO)");
    eprintln!("  epc test <filename.ep>          Run as test");
    eprintln!();
    eprintln!("\x1b[1mDEV TOOLS:\x1b[0m");
    eprintln!("  epc to-prose <file|dir> [opts]  Convert/translate .ep files to Fluid Prose (10 languages)");
    eprintln!("                                  Options: --lang <code>, -o <out>, --in-place, --dry-run, --verify");
    eprintln!("  epc emit <file.ep> --prose      Emit Fluid Prose (supports --lang <code>; also --python, --js, --c)");
    eprintln!("  epc --list-languages            List all 10 supported human languages");
    eprintln!("  epc doc <filename.ep> [-o dir]  Generate markdown documentation");
    eprintln!("  epc --check <filename.ep>       Full static validation (no code generation)");
    eprintln!("  epc --format <filename.ep>      Auto-format source file");
    eprintln!("  epc --list-builtins             List all built-in functions");
    eprintln!("  epc --version                   Show version info");
    eprintln!("  epc --help                      Show this message");
    eprintln!();
    eprintln!("\x1b[1mEDITOR SUPPORT:\x1b[0m");
    eprintln!("  epc lsp                         Start LSP server (for VS Code / editors)");
    eprintln!();
    eprintln!("\x1b[1mSAFETY & VERIFICATION:\x1b[0m");
    eprintln!("  epc <filename.ep> --verify       Strict static contract, totality & ProofKernel verification");
    eprintln!("  epc <filename.ep> --verify-native Verify native ARM64/x86-64 assembly via formal machine model");
    eprintln!("  epc <filename.ep> --no-gc        Zero-GC deterministic ownership mode with RAII drops");
    eprintln!("  epc <filename.ep> --emit-mir-opt Emit translation-validated optimized MIR");
    eprintln!("  epc <filename.ep> --emit-proofs  Emit & audit ErnosTT ProofKernel certificates (--check-proofs)");
    eprintln!("  epc <filename.ep> --emit-smt     Emit SMT-LIB2 VCs (optional --smt=auto|z3|cvc5|off)");
    eprintln!("  epc <filename.ep> --asan         Compile with AddressSanitizer");
    eprintln!("  epc <filename.ep> --debug        Compile with debug symbols");
}

fn format_file(path: &Path) {
    let source = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error reading file: {}", e);
            std::process::exit(1);
        }
    };

    let mut output = String::new();
    let mut prev_blank = false;

    for line in source.lines() {
        let trimmed = line.trim_end();

        // Normalize blank lines (max 1 consecutive)
        if trimmed.is_empty() {
            if !prev_blank {
                output.push('\n');
                prev_blank = true;
            }
            continue;
        }
        prev_blank = false;

        // Count leading spaces in original
        let leading_spaces = line.len() - line.trim_start().len();

        // Normalize indentation: each level = 4 spaces
        // Detect the current indent level (assuming original uses at least 1 space per level)
        let indent_level = if leading_spaces > 0 {
            // If the original uses tabs, convert to 4 spaces
            if line.starts_with('\t') {
                line.chars().take_while(|c| *c == '\t').count()
            } else {
                // Try to detect indent width: common values are 2 or 4
                // We'll just normalize to 4 spaces
                (leading_spaces + 1) / 4
            }
        } else {
            0
        };

        // Re-indent with 4 spaces per level
        for _ in 0..indent_level {
            output.push_str("    ");
        }
        output.push_str(trimmed.trim_start());
        output.push('\n');
    }

    // Remove trailing newline if needed
    while output.ends_with("\n\n") {
        output.pop();
    }
    if !output.ends_with('\n') {
        output.push('\n');
    }

    match fs::write(path, &output) {
        Ok(()) => {
            println!("\x1b[1;32m✓\x1b[0m Formatted: {}", path.display());
        }
        Err(e) => {
            eprintln!("Error writing file: {}", e);
            std::process::exit(1);
        }
    }
}

fn run_repl() {
    use std::io::{self, Write, BufRead};

    println!("\x1b[1;36m╔══════════════════════════════════════════╗\x1b[0m");
    println!("\x1b[1;36m║   ErnosPlain REPL v1.0                   ║\x1b[0m");
    println!("\x1b[1;36m║   Type ErnosPlain code and press Enter   ║\x1b[0m");
    println!("\x1b[1;36m║   Type 'exit' or 'quit' to leave         ║\x1b[0m");
    println!("\x1b[1;36m║   Type ':help' for commands               ║\x1b[0m");
    println!("\x1b[1;36m╚══════════════════════════════════════════╝\x1b[0m");
    println!();

    let stdin = io::stdin();
    let mut history: Vec<String> = Vec::new();
    let mut line_buffer = String::new();
    let mut _in_block = false;
    let mut accumulated_lines: Vec<String> = Vec::new();
    let mut user_functions: Vec<String> = Vec::new();
    let mut block_buffer: Vec<String> = Vec::new();

    loop {
        if _in_block {
            print!("\x1b[33m...  \x1b[0m");
        } else {
            print!("\x1b[1;32mep>\x1b[0m ");
        }
        io::stdout().flush().unwrap();

        line_buffer.clear();
        match stdin.lock().read_line(&mut line_buffer) {
            Ok(0) => break, // EOF
            Ok(_) => {}
            Err(e) => {
                eprintln!("Error reading input: {}", e);
                break;
            }
        }

        let trimmed = line_buffer.trim();

        // Handle multi-line block input
        if _in_block {
            if trimmed.is_empty() {
                // Empty line ends the block
                _in_block = false;
                let block_text = block_buffer.join("\n");
                block_buffer.clear();

                // Check if this is a function definition
                if block_text.starts_with("define ") && !block_text.starts_with("define main") {
                    user_functions.push(block_text.clone());
                    history.push(block_text);
                    println!("\x1b[2mFunction defined.\x1b[0m");
                } else {
                    accumulated_lines.push(block_text.clone());
                    history.push(block_text);
                }
                continue;
            } else {
                block_buffer.push(line_buffer.trim_end().to_string());
                continue;
            }
        }

        // Handle meta-commands
        if trimmed == "exit" || trimmed == "quit" {
            println!("\x1b[2mGoodbye!\x1b[0m");
            break;
        }

        if trimmed == ":help" {
            println!("\x1b[1mREPL Commands:\x1b[0m");
            println!("  \x1b[36m:help\x1b[0m      Show this help");
            println!("  \x1b[36m:history\x1b[0m   Show command history");
            println!("  \x1b[36m:clear\x1b[0m     Clear history");
            println!("  \x1b[36m:reset\x1b[0m     Clear all session state");
            println!("  \x1b[36mexit\x1b[0m       Exit the REPL");
            println!();
            println!("\x1b[1mSession State:\x1b[0m");
            println!("  Variables persist across lines (set x to 42, then display x)");
            println!("  Enter a block (define, if, etc.) and end with an empty line");
            println!();
            println!("\x1b[1mExamples:\x1b[0m");
            println!("  \x1b[2mset x to 42\x1b[0m");
            println!("  \x1b[2mdisplay x\x1b[0m");
            println!("  \x1b[2mdisplay concat(\"hello\" and \" world\")\x1b[0m");
            continue;
        }

        if trimmed == ":history" {
            for (i, cmd) in history.iter().enumerate() {
                println!("  \x1b[2m{}\x1b[0m  {}", i + 1, cmd);
            }
            continue;
        }

        if trimmed == ":clear" {
            history.clear();
            println!("History cleared.");
            continue;
        }

        if trimmed == ":reset" {
            accumulated_lines.clear();
            user_functions.clear();
            history.clear();
            println!("Session state and history cleared.");
            continue;
        }

        if trimmed.is_empty() {
            continue;
        }

        // Check if this starts a multi-line block (ends with ':')
        if trimmed.ends_with(':') && (trimmed.starts_with("define ")
            || trimmed.starts_with("if ")
            || trimmed.starts_with("repeat ")
            || trimmed.starts_with("for ")
            || trimmed.starts_with("while "))
        {
            _in_block = true;
            block_buffer.clear();
            block_buffer.push(trimmed.to_string());
            continue;
        }

        // Save to history
        history.push(trimmed.to_string());

        // Check if this is a function definition (single line with body)
        if trimmed.starts_with("define ") && !trimmed.starts_with("define main") {
            user_functions.push(trimmed.to_string());
            println!("\x1b[2mFunction defined.\x1b[0m");
            continue;
        }

        // Add to accumulated lines
        accumulated_lines.push(format!("    {}", trimmed));

        // Build the full source with all accumulated state
        let funcs = user_functions.join("\n\n");
        let body = accumulated_lines.join("\n");
        let source = if funcs.is_empty() {
            format!("define main:\n{}\n    return 0\n", body)
        } else {
            format!("{}\n\ndefine main:\n{}\n    return 0\n", funcs, body)
        };

        // Try to parse and evaluate
        let mut lexer_instance = lexer::Lexer::new(&source);
        let tokens = match lexer_instance.tokenize() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("\x1b[31mLexer error:\x1b[0m {:?}", e);
                // Remove the last line that caused the error
                accumulated_lines.pop();
                continue;
            }
        };

        let mut parser_instance = parser::Parser::new(tokens);
        let mut program = match parser_instance.parse_program() {
            Ok(p) => p,
            Err(errors) => {
                for e in &errors {
                    eprintln!("\x1b[31mParse error:\x1b[0m {}", e.message);
                }
                accumulated_lines.pop();
                continue;
            }
        };

        // Optimize
        optimizer::Optimizer::run(&mut program);

        // Generate C code
        let mut cg = codegen::Codegen::new();
        cg.is_test_mode = false;
        let c_code = match cg.generate(&program) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("\x1b[31mCodegen error:\x1b[0m {}", e);
                accumulated_lines.pop();
                continue;
            }
        };

        // Write temp C file
        let tmp_c = "/tmp/ep_repl.c";
        let tmp_bin = "/tmp/ep_repl";
        if let Err(e) = fs::write(tmp_c, &c_code) {
            eprintln!("\x1b[31mError writing temp file:\x1b[0m {}", e);
            accumulated_lines.pop();
            continue;
        }

        // Compile with cc
        let compile = Command::new("cc")
            .args(&[tmp_c, "-o", tmp_bin, "-lpthread", "-lm"])
            .output();

        match compile {
            Ok(output) => {
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    eprintln!("\x1b[31mCompile error:\x1b[0m {}", stderr);
                    accumulated_lines.pop();
                    continue;
                }
            }
            Err(e) => {
                eprintln!("\x1b[31mFailed to run compiler:\x1b[0m {}", e);
                accumulated_lines.pop();
                continue;
            }
        }

        // Execute
        let run = Command::new(tmp_bin).output();
        match run {
            Ok(output) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if !stdout.is_empty() {
                    print!("{}", stdout);
                }
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    if !stderr.is_empty() {
                        eprint!("\x1b[31m{}\x1b[0m", stderr);
                    }
                }
            }
            Err(e) => {
                eprintln!("\x1b[31mExecution error:\x1b[0m {}", e);
            }
        }

        // Cleanup temp files
        let _ = fs::remove_file(tmp_c);
        let _ = fs::remove_file(tmp_bin);
    }
}

fn print_to_prose_usage() {
    eprintln!("Usage: ernos to-prose <file.ep | directory> [options]");
    eprintln!();
    eprintln!("Convert or translate Ernos (.ep) source files into Fluid Prose in any of 10 major languages.");
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --lang <code> Target language: en (default), es, zh, hi, pt, fr, ar, de, ja, ru");
    eprintln!("  -o <path>     Write converted output to file (single-file) or output directory (dir mode)");
    eprintln!("  --in-place    Overwrite input file(s) in place (atomic: aborts if any file fails --verify)");
    eprintln!("  --dry-run     Convert and report status without writing any files");
    eprintln!("  --verify      Re-parse, prove deep AST parity, and check for zero type/borrow/safety regressions");
    eprintln!("  -h, --help    Show this help message");
    eprintln!();
    eprintln!("Examples:");
    eprintln!("  ernos to-prose examples/bakery.ep                      # Preview English prose on stdout");
    eprintln!("  ernos to-prose examples/bakery.ep --lang es --verify   # Translate to Spanish & verify AST");
    eprintln!("  ernos to-prose examples/bakery.ep --lang zh --verify   # Translate to Mandarin Chinese");
    eprintln!("  ernos to-prose examples/bakery.ep --lang hi --verify   # Translate to Hindi");
    eprintln!("  ernos to-prose ./my_project --in-place --verify        # Convert entire repo safely");
}

fn collect_ep_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read directory '{}': {}", dir.display(), e))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("Directory entry error: {}", e))?;
        paths.push(entry.path());
    }
    paths.sort();

    for path in paths {
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if path.is_dir() {
            if matches!(
                fname,
                ".git" | "target" | "node_modules" | "ernos_modules" | ".venv" | "venv" | "__pycache__"
            ) {
                continue;
            }
            collect_ep_files(&path, out)?;
        } else if !fname.starts_with("._")
            && path.extension().and_then(|s| s.to_str()) == Some("ep")
        {
            out.push(path);
        }
    }
    Ok(())
}

fn check_ast_parity(orig: &ast::Program, conv: &ast::Program) -> Result<(), String> {
    if orig.imports.len() != conv.imports.len() {
        return Err(format!(
            "AST import count mismatch (original {}, converted {})",
            orig.imports.len(),
            conv.imports.len()
        ));
    }
    if orig.externals.len() != conv.externals.len() {
        return Err(format!(
            "AST external count mismatch (original {}, converted {})",
            orig.externals.len(),
            conv.externals.len()
        ));
    }
    if orig.struct_defs.len() != conv.struct_defs.len() {
        return Err(format!(
            "AST struct count mismatch (original {}, converted {})",
            orig.struct_defs.len(),
            conv.struct_defs.len()
        ));
    }
    if orig.enum_defs.len() != conv.enum_defs.len() {
        return Err(format!(
            "AST enum count mismatch (original {}, converted {})",
            orig.enum_defs.len(),
            conv.enum_defs.len()
        ));
    }
    if orig.trait_defs.len() != conv.trait_defs.len() {
        return Err(format!(
            "AST trait count mismatch (original {}, converted {})",
            orig.trait_defs.len(),
            conv.trait_defs.len()
        ));
    }
    if orig.trait_impls.len() != conv.trait_impls.len() {
        return Err(format!(
            "AST trait impl count mismatch (original {}, converted {})",
            orig.trait_impls.len(),
            conv.trait_impls.len()
        ));
    }
    if orig.top_level_constants.len() != conv.top_level_constants.len() {
        return Err(format!(
            "AST top-level constant count mismatch (original {}, converted {})",
            orig.top_level_constants.len(),
            conv.top_level_constants.len()
        ));
    }
    if orig.method_defs.len() != conv.method_defs.len() {
        return Err(format!(
            "AST method count mismatch (original {}, converted {})",
            orig.method_defs.len(),
            conv.method_defs.len()
        ));
    }
    if orig.functions.len() != conv.functions.len() {
        return Err(format!(
            "AST function count mismatch (original {}, converted {})",
            orig.functions.len(),
            conv.functions.len()
        ));
    }

    let mut orig_fns: Vec<(&str, usize)> = orig
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f.params.len()))
        .collect();
    let mut conv_fns: Vec<(&str, usize)> = conv
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f.params.len()))
        .collect();
    orig_fns.sort();
    conv_fns.sort();
    if orig_fns != conv_fns {
        return Err(format!(
            "AST function signature mismatch (original {:?}, converted {:?})",
            orig_fns, conv_fns
        ));
    }

    let mut orig_methods: Vec<(&str, &str, usize)> = orig
        .method_defs
        .iter()
        .map(|m| (m.struct_name.as_str(), m.name.as_str(), m.params.len()))
        .collect();
    let mut conv_methods: Vec<(&str, &str, usize)> = conv
        .method_defs
        .iter()
        .map(|m| (m.struct_name.as_str(), m.name.as_str(), m.params.len()))
        .collect();
    orig_methods.sort();
    conv_methods.sort();
    if orig_methods != conv_methods {
        return Err(format!(
            "AST method signature mismatch (original {:?}, converted {:?})",
            orig_methods, conv_methods
        ));
    }

    let mut orig_structs: Vec<(&str, usize)> = orig
        .struct_defs
        .iter()
        .map(|s| (s.name.as_str(), s.fields.len()))
        .collect();
    let mut conv_structs: Vec<(&str, usize)> = conv
        .struct_defs
        .iter()
        .map(|s| (s.name.as_str(), s.fields.len()))
        .collect();
    orig_structs.sort();
    conv_structs.sort();
    if orig_structs != conv_structs {
        return Err(format!(
            "AST struct field mismatch (original {:?}, converted {:?})",
            orig_structs, conv_structs
        ));
    }

    let mut orig_enums: Vec<(&str, usize)> = orig
        .enum_defs
        .iter()
        .map(|e| (e.name.as_str(), e.variants.len()))
        .collect();
    let mut conv_enums: Vec<(&str, usize)> = conv
        .enum_defs
        .iter()
        .map(|e| (e.name.as_str(), e.variants.len()))
        .collect();
    orig_enums.sort();
    conv_enums.sort();
    if orig_enums != conv_enums {
        return Err(format!(
            "AST enum variant mismatch (original {:?}, converted {:?})",
            orig_enums, conv_enums
        ));
    }

    // Deep AST equivalence check across constants, structs, enums, methods, traits, and functions
    check_stmts_eq("top_level_constants", &orig.top_level_constants, &conv.top_level_constants)?;

    for (os, cs) in orig.struct_defs.iter().zip(conv.struct_defs.iter()) {
        if os.name != cs.name || os.type_params != cs.type_params || os.fields.len() != cs.fields.len() {
            return Err(format!("AST struct mismatch on '{}'", os.name));
        }
        for ((on, ot, od), (cn, ct, cd)) in os.fields.iter().zip(cs.fields.iter()) {
            if on != cn || !type_ann_eq(ot, ct) {
                return Err(format!("AST struct field mismatch on '{}.{}'", os.name, on));
            }
            match (od, cd) {
                (Some(oe), Some(ce)) => check_expr_eq(&format!("struct {}.{}", os.name, on), oe, ce)?,
                (None, None) => {}
                _ => return Err(format!("AST struct default mismatch on '{}.{}'", os.name, on)),
            }
        }
    }

    for (om, cm) in orig.method_defs.iter().zip(conv.method_defs.iter()) {
        if om.struct_name != cm.struct_name || om.name != cm.name {
            return Err(format!("AST method order/name mismatch ({}.{} vs {}.{})", om.struct_name, om.name, cm.struct_name, cm.name));
        }
        check_params_eq(&format!("method {}.{}", om.struct_name, om.name), &om.params, &cm.params)?;
        if !opt_type_ann_eq(&om.return_type, &cm.return_type) {
            return Err(format!("AST method return type mismatch on '{}.{}'", om.struct_name, om.name));
        }
        check_stmts_eq(&format!("method {}.{}", om.struct_name, om.name), &om.body, &cm.body)?;
    }

    for (ot, ct) in orig.trait_impls.iter().zip(conv.trait_impls.iter()) {
        if ot.trait_name != ct.trait_name || ot.for_type != ct.for_type || ot.methods.len() != ct.methods.len() {
            return Err(format!("AST trait impl mismatch ({} for {})", ot.trait_name, ot.for_type));
        }
        for (om, cm) in ot.methods.iter().zip(ct.methods.iter()) {
            check_func_eq(&format!("impl {} for {}::{}", ot.trait_name, ot.for_type, om.name), om, cm)?;
        }
    }

    // Match functions by name (emit_prose places `main` / `To start.` last)
    let mut conv_by_name: std::collections::HashMap<&str, Vec<&ast::Function>> = std::collections::HashMap::new();
    for f in &conv.functions {
        conv_by_name.entry(f.name.as_str()).or_default().push(f);
    }
    let mut seen_idx: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for of in &orig.functions {
        let idx = *seen_idx.get(of.name.as_str()).unwrap_or(&0);
        seen_idx.insert(of.name.as_str(), idx + 1);
        let cf = conv_by_name
            .get(of.name.as_str())
            .and_then(|v| v.get(idx))
            .ok_or_else(|| format!("AST missing converted function '{}'", of.name))?;
        check_func_eq(&format!("fn {}", of.name), of, cf)?;
    }

    Ok(())
}

fn type_ann_eq(a: &ast::TypeAnnotation, b: &ast::TypeAnnotation) -> bool {
    use ast::TypeAnnotation::*;
    match (a, b) {
        (Int, Int) | (Float, Float) | (Bool, Bool) | (List, List) => true,
        (Str | DynStr, Str | DynStr) => true,
        (UserDefined(x), UserDefined(y)) => x == y,
        (TraitObj(x), TraitObj(y)) => x == y,
        (Generic(n1, a1), Generic(n2, a2)) => {
            n1 == n2 && a1.len() == a2.len() && a1.iter().zip(a2.iter()).all(|(x, y)| type_ann_eq(x, y))
        }
        _ => false,
    }
}

fn opt_type_ann_eq(a: &Option<ast::TypeAnnotation>, b: &Option<ast::TypeAnnotation>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => type_ann_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

fn check_params_eq(
    ctx: &str,
    a: &[(String, bool, Option<ast::TypeAnnotation>)],
    b: &[(String, bool, Option<ast::TypeAnnotation>)],
) -> Result<(), String> {
    if a.len() != b.len() {
        return Err(format!("AST param count mismatch in {}", ctx));
    }
    for ((n1, b1, t1), (n2, b2, t2)) in a.iter().zip(b.iter()) {
        if n1 != n2 || b1 != b2 || !opt_type_ann_eq(t1, t2) {
            return Err(format!("AST param mismatch in {}: ({}, {}, {:?}) vs ({}, {}, {:?})", ctx, n1, b1, t1, n2, b2, t2));
        }
    }
    Ok(())
}

fn check_func_eq(ctx: &str, a: &ast::Function, b: &ast::Function) -> Result<(), String> {
    if a.name != b.name
        || a.is_async != b.is_async
        || a.is_total != b.is_total
        || a.is_ghost != b.is_ghost
        || a.is_nogc != b.is_nogc
    {
        return Err(format!("AST function header mismatch in {}", ctx));
    }
    check_params_eq(ctx, &a.params, &b.params)?;
    if !opt_type_ann_eq(&a.return_type, &b.return_type) {
        return Err(format!("AST return type mismatch in {}", ctx));
    }
    check_stmts_eq(ctx, &a.body, &b.body)
}

fn check_stmts_eq(ctx: &str, a: &[ast::Stmt], b: &[ast::Stmt]) -> Result<(), String> {
    if a.len() != b.len() {
        return Err(format!("AST stmt count mismatch in {} (orig {}, conv {})", ctx, a.len(), b.len()));
    }
    for (i, (sa, sb)) in a.iter().zip(b.iter()).enumerate() {
        check_stmt_eq(&format!("{}[{}]", ctx, i), sa, sb)?;
    }
    Ok(())
}

fn check_stmt_eq(ctx: &str, a: &ast::Stmt, b: &ast::Stmt) -> Result<(), String> {
    use ast::StmtNode::*;
    match (&a.node, &b.node) {
        (Set(n1, e1, t1), Set(n2, e2, t2)) => {
            if n1 != n2 || !opt_type_ann_eq(t1, t2) {
                return Err(format!("AST Set mismatch in {}: {} vs {}", ctx, n1, n2));
            }
            check_expr_eq(ctx, e1, e2)
        }
        (If(c1, t1, el1), If(c2, t2, el2)) => {
            check_expr_eq(ctx, c1, c2)?;
            check_stmts_eq(&format!("{}.then", ctx), t1, t2)?;
            let e1: &[ast::Stmt] = el1.as_deref().unwrap_or(&[]);
            let e2: &[ast::Stmt] = el2.as_deref().unwrap_or(&[]);
            check_stmts_eq(&format!("{}.else", ctx), e1, e2)
        }
        (RepeatWhile(c1, b1), RepeatWhile(c2, b2)) => {
            check_expr_eq(ctx, c1, c2)?;
            check_stmts_eq(&format!("{}.while", ctx), b1, b2)
        }
        (Return(e1), Return(e2)) | (Display(e1), Display(e2)) | (ExprStmt(e1), ExprStmt(e2)) => {
            check_expr_eq(ctx, e1, e2)
        }
        (Spawn(n1, args1), Spawn(n2, args2)) => {
            if n1 != n2 || args1.len() != args2.len() {
                return Err(format!("AST Spawn mismatch in {}", ctx));
            }
            for (x, y) in args1.iter().zip(args2.iter()) {
                check_expr_eq(ctx, x, y)?;
            }
            Ok(())
        }
        (Send(v1, c1), Send(v2, c2)) => {
            check_expr_eq(ctx, v1, v2)?;
            check_expr_eq(ctx, c1, c2)
        }
        (FieldSet(o1, f1, v1), FieldSet(o2, f2, v2)) => {
            if f1 != f2 {
                return Err(format!("AST FieldSet field mismatch in {}: {} vs {}", ctx, f1, f2));
            }
            check_expr_eq(ctx, o1, o2)?;
            check_expr_eq(ctx, v1, v2)
        }
        (Match(e1, arms1), Match(e2, arms2)) => {
            check_expr_eq(ctx, e1, e2)?;
            if arms1.len() != arms2.len() {
                return Err(format!("AST Match arm count mismatch in {}", ctx));
            }
            for ((v1, b1, s1), (v2, b2, s2)) in arms1.iter().zip(arms2.iter()) {
                if v1 != v2 || b1 != b2 {
                    return Err(format!("AST Match arm mismatch in {}: {} vs {}", ctx, v1, v2));
                }
                check_stmts_eq(&format!("{}.arm({})", ctx, v1), s1, s2)?;
            }
            Ok(())
        }
        (ForEach(v1, it1, b1), ForEach(v2, it2, b2)) => {
            if v1 != v2 {
                return Err(format!("AST ForEach var mismatch in {}: {} vs {}", ctx, v1, v2));
            }
            check_expr_eq(ctx, it1, it2)?;
            check_stmts_eq(&format!("{}.for", ctx), b1, b2)
        }
        (Break, Break) | (Continue, Continue) => Ok(()),
        (MatchGuard(g1), MatchGuard(g2))
        | (Requires(g1), Requires(g2))
        | (Ensures(g1), Ensures(g2))
        | (Invariant(g1), Invariant(g2))
        | (Decreases(g1), Decreases(g2))
        | (Assert(g1), Assert(g2)) => check_expr_eq(ctx, g1, g2),
        (GhostSet(n1, e1, t1), GhostSet(n2, e2, t2)) => {
            if n1 != n2 || !opt_type_ann_eq(t1, t2) {
                return Err(format!("AST GhostSet mismatch in {}: {} vs {}", ctx, n1, n2));
            }
            check_expr_eq(ctx, e1, e2)
        }
        (UseLemma(n1, args1), UseLemma(n2, args2)) => {
            if n1 != n2 || args1.len() != args2.len() {
                return Err(format!("AST UseLemma mismatch in {}", ctx));
            }
            for (x, y) in args1.iter().zip(args2.iter()) {
                check_expr_eq(ctx, x, y)?;
            }
            Ok(())
        }
        _ => Err(format!("AST stmt kind mismatch in {}: {:?} vs {:?}", ctx, a.node, b.node)),
    }
}

fn flatten_join<'a>(e: &'a ast::Expr, out: &mut Vec<&'a ast::Expr>) {
    if let ast::ExprNode::Call(name, args) = &e.node {
        if (name == "concat" || name == "ep_join_text") && args.len() == 2 {
            flatten_join(&args[0], out);
            flatten_join(&args[1], out);
            return;
        }
    }
    out.push(e);
}

fn norm_call_name(name: &str) -> &str {
    match name {
        "ep_len" | "length_list" | "utf8_length" => "__len__",
        "concat" | "ep_join_text" => "__join__",
        other => other,
    }
}

fn check_expr_eq(ctx: &str, a: &ast::Expr, b: &ast::Expr) -> Result<(), String> {
    use ast::ExprNode::*;
    // Normalize empty list literal <-> create_list()
    let is_empty_list = |e: &ast::Expr| match &e.node {
        ListLiteral(v) => v.is_empty(),
        Call(n, args) => n == "create_list" && args.is_empty(),
        _ => false,
    };
    if is_empty_list(a) && is_empty_list(b) {
        return Ok(());
    }
    let is_empty_map = |e: &ast::Expr| match &e.node {
        MapLiteral(v) => v.is_empty(),
        Call(n, args) => n == "create_map" && args.is_empty(),
        _ => false,
    };
    if is_empty_map(a) && is_empty_map(b) {
        return Ok(());
    }
    // Normalize UnaryNeg(Integer(n)) <-> Integer(-n) and FloatLiteral
    match (&a.node, &b.node) {
        (Integer(x), UnaryNeg(inner)) => {
            if let Integer(y) = inner.node {
                if *x == -y { return Ok(()); }
            }
        }
        (UnaryNeg(inner), Integer(y)) => {
            if let Integer(x) = inner.node {
                if -x == *y { return Ok(()); }
            }
        }
        (FloatLiteral(x), UnaryNeg(inner)) => {
            if let FloatLiteral(y) = inner.node {
                if *x == -y { return Ok(()); }
            }
        }
        (UnaryNeg(inner), FloatLiteral(y)) => {
            if let FloatLiteral(x) = inner.node {
                if -x == *y { return Ok(()); }
            }
        }
        _ => {}
    }
    // Normalize concat / ep_join_text associative trees (including f-string re-association)
    let is_join = |e: &ast::Expr| matches!(&e.node, Call(n, args) if (n == "concat" || n == "ep_join_text") && args.len() == 2);
    if is_join(a) || is_join(b) {
        let mut pa = Vec::new();
        let mut pb = Vec::new();
        flatten_join(a, &mut pa);
        flatten_join(b, &mut pb);
        // Drop redundant empty string pieces when joining multiple parts (f-string edge case)
        fn filter_join_parts<'a>(parts: Vec<&'a ast::Expr>) -> Vec<&'a ast::Expr> {
            if parts.len() > 1 {
                let f: Vec<&'a ast::Expr> = parts
                    .iter()
                    .copied()
                    .filter(|p| !matches!(&p.node, ast::ExprNode::StringLiteral(s) if s.is_empty()))
                    .collect();
                if !f.is_empty() { return f; }
            }
            parts
        }
        let fa = filter_join_parts(pa);
        let fb = filter_join_parts(pb);
        if fa.len() == fb.len() && (fa.len() > 1 || (is_join(a) && is_join(b))) {
            for (x, y) in fa.iter().zip(fb.iter()) {
                check_expr_eq(ctx, x, y)?;
            }
            return Ok(());
        }
    }

    match (&a.node, &b.node) {
        (Integer(x), Integer(y)) if x == y => Ok(()),
        (FloatLiteral(x), FloatLiteral(y)) if x == y || (x.is_nan() && y.is_nan()) => Ok(()),
        (BoolLiteral(x), BoolLiteral(y)) if x == y => Ok(()),
        (StringLiteral(x), StringLiteral(y)) if x == y => Ok(()),
        (Identifier(x), Identifier(y)) if x == y => Ok(()),
        (Channel, Channel) => Ok(()),
        (Binary(l1, op1, r1), Binary(l2, op2, r2)) if op1 == op2 => {
            check_expr_eq(ctx, l1, l2)?;
            check_expr_eq(ctx, r1, r2)
        }
        (Comparison(l1, op1, r1), Comparison(l2, op2, r2)) if op1 == op2 => {
            check_expr_eq(ctx, l1, l2)?;
            check_expr_eq(ctx, r1, r2)
        }
        (Logical(l1, op1, r1), Logical(l2, op2, r2)) if op1 == op2 => {
            check_expr_eq(ctx, l1, l2)?;
            check_expr_eq(ctx, r1, r2)
        }
        (Call(n1, a1), Call(n2, a2)) if norm_call_name(n1) == norm_call_name(n2) && a1.len() == a2.len() => {
            for (x, y) in a1.iter().zip(a2.iter()) {
                check_expr_eq(ctx, x, y)?;
            }
            Ok(())
        }
        (Receive(x), Receive(y))
        | (Borrow(x), Borrow(y))
        | (MutBorrow(x), MutBorrow(y))
        | (UnaryNot(x), UnaryNot(y))
        | (UnaryNeg(x), UnaryNeg(y))
        | (TryExpr(x), TryExpr(y))
        | (Await(x), Await(y))
        | (Old(x), Old(y)) => check_expr_eq(ctx, x, y),
        (Hole(h1), Hole(h2)) if h1 == h2 => Ok(()),
        (ForAll { var: v1, domain: d1, body: b1 }, ForAll { var: v2, domain: d2, body: b2 })
        | (Exists { var: v1, domain: d1, body: b1 }, Exists { var: v2, domain: d2, body: b2 })
            if v1 == v2 =>
        {
            match (d1, d2) {
                (ast::QuantDomain::Range(lo1, hi1), ast::QuantDomain::Range(lo2, hi2)) => {
                    check_expr_eq(ctx, lo1, lo2)?;
                    check_expr_eq(ctx, hi1, hi2)?;
                }
                (ast::QuantDomain::List(l1), ast::QuantDomain::List(l2)) => {
                    check_expr_eq(ctx, l1, l2)?;
                }
                _ => return Err(format!("AST QuantDomain mismatch in {}", ctx)),
            }
            check_expr_eq(ctx, b1, b2)
        }
        (FieldAccess(o1, f1), FieldAccess(o2, f2)) if f1 == f2 => check_expr_eq(ctx, o1, o2),
        (StructCreate(n1, fs1), StructCreate(n2, fs2)) if n1 == n2 && fs1.len() == fs2.len() => {
            for ((k1, v1), (k2, v2)) in fs1.iter().zip(fs2.iter()) {
                if k1 != k2 {
                    return Err(format!("AST StructCreate field mismatch in {}: {} vs {}", ctx, k1, k2));
                }
                check_expr_eq(ctx, v1, v2)?;
            }
            Ok(())
        }
        (EnumCreate(_, v1, a1), EnumCreate(_, v2, a2)) if v1 == v2 && a1.len() == a2.len() => {
            for (x, y) in a1.iter().zip(a2.iter()) {
                check_expr_eq(ctx, x, y)?;
            }
            Ok(())
        }
        (MethodCall(o1, m1, a1), MethodCall(o2, m2, a2)) if m1 == m2 && a1.len() == a2.len() => {
            check_expr_eq(ctx, o1, o2)?;
            for (x, y) in a1.iter().zip(a2.iter()) {
                check_expr_eq(ctx, x, y)?;
            }
            Ok(())
        }
        (Closure(p1, b1), Closure(p2, b2)) if p1 == p2 => {
            check_stmts_eq(&format!("{}.closure", ctx), b1, b2)
        }
        (ListLiteral(l1), ListLiteral(l2)) if l1.len() == l2.len() => {
            for (x, y) in l1.iter().zip(l2.iter()) {
                check_expr_eq(ctx, x, y)?;
            }
            Ok(())
        }
        (MapLiteral(m1), MapLiteral(m2)) if m1.len() == m2.len() => {
            for ((k1, v1), (k2, v2)) in m1.iter().zip(m2.iter()) {
                check_expr_eq(ctx, k1, k2)?;
                check_expr_eq(ctx, v1, v2)?;
            }
            Ok(())
        }
        _ => Err(format!("AST expr mismatch in {}: {:?} vs {:?}", ctx, a.node, b.node)),
    }
}

fn parse_cached_module(
    entry_path: &Path,
    cache: &mut std::collections::HashMap<PathBuf, ast::Program>,
    visited: &mut HashSet<PathBuf>,
    out_functions: &mut Vec<ast::Function>,
    out_externals: &mut Vec<ast::ExternalFunction>,
    out_struct_defs: &mut Vec<ast::StructDef>,
    out_enum_defs: &mut Vec<ast::EnumDef>,
    out_method_defs: &mut Vec<ast::MethodDef>,
    out_trait_defs: &mut Vec<ast::TraitDef>,
    out_trait_impls: &mut Vec<ast::TraitImpl>,
    out_constants: &mut Vec<ast::Stmt>,
) -> Result<(), String> {
    let canonical_path = entry_path
        .canonicalize()
        .map_err(|e| format!("Could not canonicalize path '{}': {}", entry_path.display(), e))?;
    if visited.contains(&canonical_path) {
        return Ok(());
    }
    visited.insert(canonical_path.clone());

    if !cache.contains_key(&canonical_path) {
        let source = fs::read_to_string(&canonical_path)
            .map_err(|e| format!("Error reading file '{}': {}", canonical_path.display(), e))?;
        let mut lex = lexer::Lexer::new(&source);
        let tokens = lex.tokenize().map_err(|e| {
            format!(
                "Lexer error in '{}' at {}:{}: {}",
                canonical_path.display(),
                e.span.line,
                e.span.col,
                e.message
            )
        })?;
        let mut par = parser::Parser::new(tokens);
        let prog = par.parse_program().map_err(|errs| {
            let msgs: Vec<String> = errs
                .iter()
                .map(|e| format!("line {}:{}: {}", e.span.line, e.span.col, e.message))
                .collect();
            format!("Parser error in '{}': {}", canonical_path.display(), msgs.join("; "))
        })?;
        cache.insert(canonical_path.clone(), prog);
    }

    let imports = cache[&canonical_path].imports.clone();
    for (imp_path, _) in &imports {
        let resolved = resolve_import_path_for_verify(&canonical_path, imp_path);
        if resolved.exists() {
            parse_cached_module(
                &resolved,
                cache,
                visited,
                out_functions,
                out_externals,
                out_struct_defs,
                out_enum_defs,
                out_method_defs,
                out_trait_defs,
                out_trait_impls,
                out_constants,
            )?;
        }
    }

    let prog = &cache[&canonical_path];
    out_externals.extend(prog.externals.clone());
    out_struct_defs.extend(prog.struct_defs.clone());
    out_enum_defs.extend(prog.enum_defs.clone());
    out_method_defs.extend(prog.method_defs.clone());
    out_trait_defs.extend(prog.trait_defs.clone());
    out_trait_impls.extend(prog.trait_impls.clone());
    out_constants.extend(prog.top_level_constants.clone());
    out_functions.extend(prog.functions.clone());
    Ok(())
}

fn resolve_import_path_for_verify(current_file: &Path, import_path: &str) -> PathBuf {
    let resolved = resolve_import_path(current_file, import_path);
    if resolved.exists() {
        return resolved;
    }
    if let Ok(exe_path) = env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            for candidate in [
                exe_dir.join("..").join("stdlib"),
                exe_dir.join("..").join("..").join("stdlib"),
            ] {
                let exe_stdlib = candidate.join(format!("{}.ep", import_path));
                if exe_stdlib.exists() {
                    return exe_stdlib;
                }
            }
        }
    }
    resolved
}

fn assemble_with_imports(
    file_path: &Path,
    root_prog: &ast::Program,
    cache: &mut std::collections::HashMap<PathBuf, ast::Program>,
) -> Result<ast::Program, String> {
    let mut all_functions = Vec::new();
    let mut all_externals = Vec::new();
    let mut all_struct_defs = Vec::new();
    let mut all_enum_defs = Vec::new();
    let mut all_method_defs = Vec::new();
    let mut all_trait_defs = Vec::new();
    let mut all_trait_impls = Vec::new();
    let mut all_constants = Vec::new();
    let mut visited = HashSet::new();

    if let Ok(canon) = file_path.canonicalize() {
        visited.insert(canon);
    }

    for (imp_path, _) in &root_prog.imports {
        let resolved = resolve_import_path_for_verify(file_path, imp_path);
        if resolved.exists() {
            parse_cached_module(
                &resolved,
                cache,
                &mut visited,
                &mut all_functions,
                &mut all_externals,
                &mut all_struct_defs,
                &mut all_enum_defs,
                &mut all_method_defs,
                &mut all_trait_defs,
                &mut all_trait_impls,
                &mut all_constants,
            )?;
        }
    }

    all_externals.extend(root_prog.externals.clone());
    all_struct_defs.extend(root_prog.struct_defs.clone());
    all_enum_defs.extend(root_prog.enum_defs.clone());
    all_method_defs.extend(root_prog.method_defs.clone());
    all_trait_defs.extend(root_prog.trait_defs.clone());
    all_trait_impls.extend(root_prog.trait_impls.clone());
    all_constants.extend(root_prog.top_level_constants.clone());
    all_functions.extend(root_prog.functions.clone());

    Ok(ast::Program {
        imports: Vec::new(),
        externals: all_externals,
        functions: all_functions,
        struct_defs: all_struct_defs,
        enum_defs: all_enum_defs,
        method_defs: all_method_defs,
        trait_defs: all_trait_defs,
        trait_impls: all_trait_impls,
        top_level_constants: all_constants,
    })
}

fn convert_one_ep_file(
    path: &Path,
    target_lang: &str,
    verify: bool,
    cache: &mut std::collections::HashMap<PathBuf, ast::Program>,
) -> Result<String, String> {
    let source = fs::read_to_string(path)
        .map_err(|e| format!("Error reading '{}': {}", path.display(), e))?;

    let mut lex = lexer::Lexer::new(&source);
    let tokens = lex
        .tokenize()
        .map_err(|e| format!("Lexer error in '{}' at {}:{}: {}", path.display(), e.span.line, e.span.col, e.message))?;
    let mut par = parser::Parser::new(tokens);
    let orig_prog = par.parse_program().map_err(|errs| {
        let msgs: Vec<String> = errs
            .iter()
            .map(|e| format!("line {}:{}: {}", e.span.line, e.span.col, e.message))
            .collect();
        format!("Parser error in '{}': {}", path.display(), msgs.join("; "))
    })?;

    if let Ok(canon) = path.canonicalize() {
        cache.entry(canon).or_insert_with(|| orig_prog.clone());
    }

    let prose = emit_prose::emit_prose_from_ep_lang(&orig_prog, Some(&source), target_lang);

    if verify {
        let mut lex2 = lexer::Lexer::new(&prose);
        let tokens2 = lex2.tokenize().map_err(|e| {
            format!(
                "Verification lexer error on converted '{}' at {}:{}: {}",
                path.display(),
                e.span.line,
                e.span.col,
                e.message
            )
        })?;
        let mut par2 = parser::Parser::new(tokens2);
        let conv_prog = par2.parse_program().map_err(|errs| {
            let msgs: Vec<String> = errs
                .iter()
                .map(|e| format!("line {}:{}: {}", e.span.line, e.span.col, e.message))
                .collect();
            format!(
                "Verification parser error on converted '{}': {}",
                path.display(),
                msgs.join("; ")
            )
        })?;

        check_ast_parity(&orig_prog, &conv_prog)
            .map_err(|e| format!("Verification failed on '{}': {}", path.display(), e))?;

        let orig_full = assemble_with_imports(path, &orig_prog, cache)?;
        let conv_full = assemble_with_imports(path, &conv_prog, cache)?;

        let (orig_type_errs, _) = type_check::TypeChecker::check_full(&orig_full);
        let (conv_type_errs, _) = type_check::TypeChecker::check_full(&conv_full);
        if conv_type_errs.len() > orig_type_errs.len() {
            let first = conv_type_errs
                .first()
                .map(|e| e.to_string())
                .unwrap_or_default();
            return Err(format!(
                "Verification type regression on '{}' ({} -> {} error(s)): {}",
                path.display(),
                orig_type_errs.len(),
                conv_type_errs.len(),
                first
            ));
        }

        let orig_borrow_errs = borrow_check::BorrowChecker::check(&orig_full);
        let conv_borrow_errs = borrow_check::BorrowChecker::check(&conv_full);
        if conv_borrow_errs.len() > orig_borrow_errs.len() {
            let first = conv_borrow_errs
                .first()
                .map(|e| e.to_string())
                .unwrap_or_default();
            return Err(format!(
                "Verification borrow regression on '{}' ({} -> {} error(s)): {}",
                path.display(),
                orig_borrow_errs.len(),
                conv_borrow_errs.len(),
                first
            ));
        }

        let mut orig_cg = codegen::Codegen::new();
        let orig_safe = orig_cg.validate_safety(&orig_full).is_ok();
        let mut conv_cg = codegen::Codegen::new();
        if let Err(err) = conv_cg.validate_safety(&conv_full) {
            if orig_safe {
                return Err(format!(
                    "Verification safety regression on '{}': {}",
                    path.display(),
                    err
                ));
            }
        }
    }

    Ok(prose)
}

fn run_to_prose_command(sub_args: &[String]) {
    if sub_args.is_empty() || sub_args.iter().any(|a| a == "-h" || a == "--help") {
        print_to_prose_usage();
        return;
    }

    let mut target: Option<String> = None;
    let mut output_opt: Option<String> = None;
    let mut target_lang: String = "en".to_string();
    let mut in_place = false;
    let mut dry_run = false;
    let mut verify = false;

    let mut i = 0;
    while i < sub_args.len() {
        match sub_args[i].as_str() {
            "--in-place" | "-i" => in_place = true,
            "--dry-run" => dry_run = true,
            "--verify" => verify = true,
            "--lang" | "-l" => {
                i += 1;
                if i >= sub_args.len() {
                    eprintln!("Error: --lang requires a language code (en, es, zh, hi, pt, fr, ar, de, ja, ru).");
                    std::process::exit(1);
                }
                match i18n::find_language(&sub_args[i]) {
                    Some(spec) => target_lang = spec.code.to_string(),
                    None => {
                        eprintln!("Error: unknown language '{}'. Run `ernos --list-languages` for supported languages.", sub_args[i]);
                        std::process::exit(1);
                    }
                }
            }
            "-o" | "--output" => {
                i += 1;
                if i >= sub_args.len() {
                    eprintln!("Error: -o requires an output path.");
                    std::process::exit(1);
                }
                output_opt = Some(sub_args[i].clone());
            }
            arg if arg.starts_with('-') => {
                eprintln!("Unknown option for to-prose: {}", arg);
                print_to_prose_usage();
                std::process::exit(1);
            }
            arg => {
                if target.is_some() {
                    eprintln!("Unexpected extra argument: {}", arg);
                    print_to_prose_usage();
                    std::process::exit(1);
                }
                target = Some(arg.to_string());
            }
        }
        i += 1;
    }

    let Some(target_str) = target else {
        eprintln!("Error: missing input <file.ep | directory>.");
        print_to_prose_usage();
        std::process::exit(1);
    };

    if in_place && output_opt.is_some() {
        eprintln!("Error: cannot combine --in-place with -o.");
        std::process::exit(1);
    }

    let target_path = Path::new(&target_str);
    if !target_path.exists() {
        eprintln!("Error: '{}' does not exist.", target_str);
        std::process::exit(1);
    }

    let mut parse_cache: std::collections::HashMap<PathBuf, ast::Program> =
        std::collections::HashMap::new();

    // Single-file mode
    if target_path.is_file() {
        let prose = match convert_one_ep_file(target_path, &target_lang, verify, &mut parse_cache) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("\x1b[1;31m✗\x1b[0m {}", e);
                std::process::exit(1);
            }
        };

        if dry_run {
            let vtag = if verify { " (verified)" } else { "" };
            println!(
                "\x1b[1;32m✓\x1b[0m {} → {} lines of Fluid Prose{} [dry-run]",
                target_path.display(),
                prose.lines().count(),
                vtag
            );
            return;
        }

        if in_place {
            if let Err(e) = fs::write(target_path, &prose) {
                eprintln!("Error writing '{}': {}", target_path.display(), e);
                std::process::exit(1);
            }
            let vtag = if verify { " (verified)" } else { "" };
            println!(
                "\x1b[1;32m✓\x1b[0m Converted {} in place ({} lines){}",
                target_path.display(),
                prose.lines().count(),
                vtag
            );
        } else if let Some(out_path) = output_opt {
            let out_p = Path::new(&out_path);
            if let Some(parent) = out_p.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            if let Err(e) = fs::write(out_p, &prose) {
                eprintln!("Error writing '{}': {}", out_path, e);
                std::process::exit(1);
            }
            let vtag = if verify { " (verified)" } else { "" };
            println!(
                "\x1b[1;32m✓\x1b[0m Converted {} → {} ({} lines){}",
                target_path.display(),
                out_path,
                prose.lines().count(),
                vtag
            );
        } else {
            // Print prose to stdout for direct preview/piping
            print!("{}", prose);
        }
        return;
    }

    // Directory mode
    if !dry_run && !in_place && output_opt.is_none() {
        eprintln!("Error: directory conversion requires one of: --dry-run, -o <out_dir>, or --in-place.");
        eprintln!("Tip: run with '--dry-run --verify' first to safely preview conversion across all files.");
        std::process::exit(1);
    }

    let mut files = Vec::new();
    if let Err(e) = collect_ep_files(target_path, &mut files) {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }

    if files.is_empty() {
        println!("No .ep files found under '{}'.", target_path.display());
        return;
    }

    // Convert (and verify) every file in memory BEFORE writing anything to disk
    // so --in-place never leaves a repository half-converted on error.
    let mut converted: Vec<(PathBuf, String)> = Vec::with_capacity(files.len());
    let mut failures: Vec<(PathBuf, String)> = Vec::new();

    for file in &files {
        match convert_one_ep_file(file, &target_lang, verify, &mut parse_cache) {
            Ok(prose) => {
                if dry_run {
                    let vtag = if verify { " (verified)" } else { "" };
                    println!(
                        "  \x1b[1;32m✓\x1b[0m {} ({} lines){}",
                        file.display(),
                        prose.lines().count(),
                        vtag
                    );
                }
                converted.push((file.clone(), prose));
            }
            Err(err) => {
                eprintln!("  \x1b[1;31m✗\x1b[0m {}", err);
                failures.push((file.clone(), err));
            }
        }
    }

    if !failures.is_empty() {
        eprintln!();
        eprintln!(
            "\x1b[1;31mConversion aborted:\x1b[0m {} of {} file(s) failed{}. Zero files were modified.",
            failures.len(),
            files.len(),
            if verify { " verification" } else { "" }
        );
        std::process::exit(1);
    }

    if dry_run {
        println!();
        println!(
            "\x1b[1;32m✓\x1b[0m Dry run complete: {}/{} file(s) converted cleanly{}. No files written.",
            converted.len(),
            files.len(),
            if verify { " and verified" } else { "" }
        );
        return;
    }

    if in_place {
        for (file, prose) in &converted {
            if let Err(e) = fs::write(file, prose) {
                eprintln!("Error writing '{}': {}", file.display(), e);
                std::process::exit(1);
            }
        }
        println!(
            "\x1b[1;32m✓\x1b[0m Converted {}/{} file(s) in place{}.",
            converted.len(),
            files.len(),
            if verify { " (all verified)" } else { "" }
        );
    } else if let Some(out_dir_str) = output_opt {
        let out_dir = Path::new(&out_dir_str);
        for (file, prose) in &converted {
            let rel = file.strip_prefix(target_path).unwrap_or(file.as_path());
            let dest = out_dir.join(rel);
            if let Some(parent) = dest.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    eprintln!("Error creating directory '{}': {}", parent.display(), e);
                    std::process::exit(1);
                }
            }
            if let Err(e) = fs::write(&dest, prose) {
                eprintln!("Error writing '{}': {}", dest.display(), e);
                std::process::exit(1);
            }
        }
        println!(
            "\x1b[1;32m✓\x1b[0m Converted {}/{} file(s) into '{}'{}",
            converted.len(),
            files.len(),
            out_dir_str,
            if verify { " (all verified)" } else { "" }
        );
    }
}

fn print_format_usage() {
    eprintln!("Usage: ernos format <file.ep | directory> [options]");
    eprintln!();
    eprintln!("Format ErnosPlain (.ep) files in Classic or Fluid Prose across all 10 languages.");
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --prose        Format as canonical Fluid Prose (even if input is Classic syntax)");
    eprintln!("  --lang <code>  Format/translate into target language (en, es, zh, hi, pt, fr, ar, de, ja, ru)");
    eprintln!("  --check        Exit 1 if any file would be reformatted (CI mode; writes nothing)");
    eprintln!("  --stdout       Print formatted output to stdout (single-file mode; writes nothing)");
    eprintln!("  -h, --help     Show this help message");
}

fn is_fluid_prose_source(source: &str) -> bool {
    let mut prose_score: i32 = 0;
    let mut classic_score: i32 = 0;
    for raw_line in source.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.ends_with('.') || trimmed.ends_with('。') || trimmed.ends_with('।') {
            prose_score += 1;
        }
        if trimmed.starts_with("define ") || trimmed.starts_with("set ") || trimmed.starts_with("display ") {
            classic_score += 2;
        }
        if trimmed.starts_with("To ") || trimmed.starts_with("Let ") || trimmed.starts_with("Say ")
            || trimmed.starts_with("Give back ") || trimmed == "Done."
        {
            prose_score += 2;
        }
    }
    prose_score > classic_score
}

fn format_classic_source(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut blank_run = 0usize;
    for raw_line in source.lines() {
        // Normalize leading tabs to 4 spaces and strip trailing horizontal whitespace
        let mut leading_spaces = 0usize;
        let mut rest_idx = 0usize;
        for (idx, ch) in raw_line.char_indices() {
            match ch {
                ' ' => leading_spaces += 1,
                '\t' => leading_spaces += 4,
                _ => {
                    rest_idx = idx;
                    break;
                }
            }
            rest_idx = idx + ch.len_utf8();
        }
        let body = raw_line[rest_idx..].trim_end_matches(|c| c == ' ' || c == '\t' || c == '\r');
        if body.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            for _ in 0..leading_spaces {
                out.push(' ');
            }
            out.push_str(body);
            out.push('\n');
        }
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn format_one_ep_file(
    path: &Path,
    force_prose: bool,
    lang_override: Option<&str>,
) -> Result<String, String> {
    let source = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read '{}': {}", path.display(), e))?;
    let (detected_lang, _) = i18n::detect_language(&source, None);
    let target_lang = lang_override.unwrap_or(detected_lang);
    let use_prose = force_prose || lang_override.is_some() || is_fluid_prose_source(&source);

    if use_prose {
        let mut lexer = lexer::Lexer::new(&source);
        let tokens = lexer
            .tokenize()
            .map_err(|e| format!("Lexer error in '{}': {}", path.display(), e.message))?;
        let mut parser = parser::Parser::new(tokens);
        let program = parser
            .parse_program()
            .map_err(|errs| format!("Parse error in '{}': {} error(s)", path.display(), errs.len()))?;
        let formatted = emit_prose::emit_prose_from_ep_lang(&program, Some(&source), target_lang);
        // Verify AST parity before accepting formatted output
        let mut vlex = lexer::Lexer::new_with_lang(&formatted, Some(target_lang));
        let vtoks = vlex
            .tokenize()
            .map_err(|e| format!("Formatted output lex error in '{}': {}", path.display(), e.message))?;
        let mut vparser = parser::Parser::new(vtoks);
        let vprog = vparser
            .parse_program()
            .map_err(|errs| format!("Formatted output parse error in '{}': {} error(s)", path.display(), errs.len()))?;
        check_ast_parity(&program, &vprog)
            .map_err(|e| format!("Format AST parity failure in '{}': {}", path.display(), e))?;
        Ok(formatted)
    } else {
        let formatted = format_classic_source(&source);
        // Verify formatted classic file still parses cleanly
        let mut vlex = lexer::Lexer::new(&formatted);
        let vtoks = vlex
            .tokenize()
            .map_err(|e| format!("Formatted classic lex error in '{}': {}", path.display(), e.message))?;
        let mut vparser = parser::Parser::new(vtoks);
        vparser
            .parse_program()
            .map_err(|errs| format!("Formatted classic parse error in '{}': {} error(s)", path.display(), errs.len()))?;
        Ok(formatted)
    }
}

fn run_format_command(sub_args: &[String]) {
    let mut target: Option<String> = None;
    let mut force_prose = false;
    let mut check_only = false;
    let mut to_stdout = false;
    let mut lang_override: Option<String> = None;

    let mut i = 0;
    while i < sub_args.len() {
        match sub_args[i].as_str() {
            "-h" | "--help" => {
                print_format_usage();
                return;
            }
            "--prose" => force_prose = true,
            "--check" => check_only = true,
            "--stdout" => to_stdout = true,
            "--lang" => {
                i += 1;
                if i >= sub_args.len() {
                    eprintln!("Error: --lang requires a language code.");
                    std::process::exit(1);
                }
                match i18n::find_language(&sub_args[i]) {
                    Some(spec) => lang_override = Some(spec.code.to_string()),
                    None => {
                        eprintln!("Error: unsupported language '{}'.", sub_args[i]);
                        std::process::exit(1);
                    }
                }
            }
            arg if arg.starts_with('-') => {
                eprintln!("Unknown option for format: {}", arg);
                print_format_usage();
                std::process::exit(1);
            }
            arg => {
                if target.is_some() {
                    eprintln!("Unexpected extra argument: {}", arg);
                    std::process::exit(1);
                }
                target = Some(arg.to_string());
            }
        }
        i += 1;
    }

    let Some(target_str) = target else {
        eprintln!("Error: missing input <file.ep | directory>.");
        print_format_usage();
        std::process::exit(1);
    };

    let target_path = Path::new(&target_str);
    if !target_path.exists() {
        eprintln!("Error: '{}' does not exist.", target_str);
        std::process::exit(1);
    }

    let mut files = Vec::new();
    if target_path.is_file() {
        files.push(target_path.to_path_buf());
    } else if let Err(e) = collect_ep_files(target_path, &mut files) {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }

    let mut changed = 0usize;
    for file in &files {
        let orig = fs::read_to_string(file).unwrap_or_default();
        let formatted = match format_one_ep_file(file, force_prose, lang_override.as_deref()) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("\x1b[1;31m✗\x1b[0m {}", e);
                std::process::exit(1);
            }
        };
        if to_stdout {
            print!("{}", formatted);
            continue;
        }
        if formatted != orig {
            changed += 1;
            if check_only {
                println!("Would reformat: {}", file.display());
            } else {
                if let Err(e) = fs::write(file, &formatted) {
                    eprintln!("Error writing '{}': {}", file.display(), e);
                    std::process::exit(1);
                }
                println!("\x1b[1;32m✓\x1b[0m Formatted {}", file.display());
            }
        }
    }

    if check_only {
        if changed > 0 {
            eprintln!("{} file(s) need formatting.", changed);
            std::process::exit(1);
        }
        println!("\x1b[1;32m✓\x1b[0m All {} file(s) properly formatted.", files.len());
    }
}
