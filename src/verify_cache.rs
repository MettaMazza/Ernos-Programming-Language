/// Content-Hashed Declaration-Level Verification Cache (Zero External Dependencies)
///
/// Implements Rattle/AnTT's opaque-by-default modular caching while specifically
/// preventing Rattle's documented stale-cache soundness hole:
///
///   1. Every function `F` exposes an *opaque contract fingerprint* computed ONLY
///      from its signature, totality flag, and `requires`/`ensures`/`decreases`
///      clauses (NOT its body). Editing a callee's body without changing its
///      contract leaves its opaque contract fingerprint unchanged, so callers
///      get an instant cache hit.
///   2. `F`'s verification cache key hashes:
///        (CACHE_FORMAT_VERSION, strict_mode, canonical_body(F),
///         opaque_contract_hash(F), sorted_callee_opaque_contract_hashes(F),
///         all_external_ffi_axioms_hash)
///      Any change to a callee's contract, totality, or ANY FFI axiom changes the
///      SHA-256 cache key deterministically — stale proofs can never be reused.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::{ExternalFunction, Function, Program, Stmt, StmtNode};
use crate::mir::fmt_expr;

const CACHE_FORMAT_VERSION: &str = "ernos-verify-cache-v1";

#[derive(Debug, Clone)]
pub struct CachedFunctionProof {
    pub proven_bounds_spans: HashSet<(usize, usize)>,
    pub proven_contract_spans: HashSet<(usize, usize)>,
    pub proven_div_spans: HashSet<(usize, usize)>,
}

/// Pure-Rust SHA-256 (FIPS 180-4) with zero external crates.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{:08x}", word));
    }
    hex
}

fn canonical_stmts(stmts: &[Stmt], out: &mut String) {
    for s in stmts {
        out.push_str(&format!("@{}:{}:", s.span.line, s.span.col));
        match &s.node {
            StmtNode::Set(n, e, ta) => out.push_str(&format!("set({},{:?},{});", n, ta, fmt_expr(e))),
            StmtNode::FieldSet(o, f, v) => out.push_str(&format!("fset({}.{},{});", fmt_expr(o), f, fmt_expr(v))),
            StmtNode::Return(e) => out.push_str(&format!("ret({});", fmt_expr(e))),
            StmtNode::Display(e) => out.push_str(&format!("disp({});", fmt_expr(e))),
            StmtNode::ExprStmt(e) => out.push_str(&format!("expr({});", fmt_expr(e))),
            StmtNode::MatchGuard(e) => out.push_str(&format!("guard({});", fmt_expr(e))),
            StmtNode::Requires(e) => out.push_str(&format!("req({});", fmt_expr(e))),
            StmtNode::Ensures(e) => out.push_str(&format!("ens({});", fmt_expr(e))),
            StmtNode::Invariant(e) => out.push_str(&format!("inv({});", fmt_expr(e))),
            StmtNode::Decreases(e) => out.push_str(&format!("dec({});", fmt_expr(e))),
            StmtNode::Assert(e) => out.push_str(&format!("assert({});", fmt_expr(e))),
            StmtNode::GhostSet(n, e, t) => out.push_str(&format!("gset({}:{:?}={});", n, t, fmt_expr(e))),
            StmtNode::UseLemma(l, args) => {
                let a: Vec<String> = args.iter().map(fmt_expr).collect();
                out.push_str(&format!("by({}({}));", l, a.join(",")));
            }
            StmtNode::Spawn(f, args) => {
                let a: Vec<String> = args.iter().map(fmt_expr).collect();
                out.push_str(&format!("spawn({}({}));", f, a.join(",")));
            }
            StmtNode::Send(v, c) => out.push_str(&format!("send({},{});", fmt_expr(v), fmt_expr(c))),
            StmtNode::Break => out.push_str("break;"),
            StmtNode::Continue => out.push_str("cont;"),
            StmtNode::If(c, tb, eb) => {
                out.push_str(&format!("if({}){{", fmt_expr(c)));
                canonical_stmts(tb, out);
                out.push_str("}else{");
                if let Some(e) = eb { canonical_stmts(e, out); }
                out.push_str("};");
            }
            StmtNode::RepeatWhile(c, b) => {
                out.push_str(&format!("while({}){{", fmt_expr(c)));
                canonical_stmts(b, out);
                out.push_str("};");
            }
            StmtNode::ForEach(v, it, b) => {
                out.push_str(&format!("for({}:{}){{", v, fmt_expr(it)));
                canonical_stmts(b, out);
                out.push_str("};");
            }
            StmtNode::Match(sc, arms) => {
                out.push_str(&format!("match({}){{", fmt_expr(sc)));
                for (p, bs, b) in arms {
                    out.push_str(&format!("arm({}:{:?}){{", p, bs));
                    canonical_stmts(b, out);
                    out.push('}');
                }
                out.push_str("};");
            }
        }
    }
}

/// Opaque contract hash for a function: depends ONLY on signature, totality, and
/// contract clauses (`requires`, `ensures`, `decreases`), NEVER on the implementation body.
pub fn opaque_function_contract_hash(func: &Function) -> String {
    let mut s = String::new();
    s.push_str(&format!("fn:{}:{}:{}:{}:{:?}:{:?}", func.name, func.is_total, func.is_ghost, func.is_nogc, func.params, func.return_type));
    for st in &func.body {
        match &st.node {
            StmtNode::Requires(e) => s.push_str(&format!("|req:{}", fmt_expr(e))),
            StmtNode::Ensures(e) => s.push_str(&format!("|ens:{}", fmt_expr(e))),
            StmtNode::Decreases(e) => s.push_str(&format!("|dec:{}", fmt_expr(e))),
            _ => {}
        }
    }
    sha256_hex(s.as_bytes())
}

pub fn external_axioms_hash(externals: &[ExternalFunction]) -> String {
    let mut sorted: BTreeMap<String, String> = BTreeMap::new();
    for ext in externals {
        let mut s = format!("ext:{}:{}:{:?}:{:?}", ext.name, ext.is_trusted, ext.params, ext.return_type);
        for c in &ext.contracts {
            match &c.node {
                StmtNode::Requires(e) => s.push_str(&format!("|req:{}", fmt_expr(e))),
                StmtNode::Ensures(e) => s.push_str(&format!("|ens:{}", fmt_expr(e))),
                _ => {}
            }
        }
        sorted.insert(ext.name.clone(), s);
    }
    let mut all = String::new();
    for (_, v) in sorted {
        all.push_str(&v);
        all.push('\n');
    }
    sha256_hex(all.as_bytes())
}

pub fn compute_function_cache_key(
    func: &Function,
    strict_verify: bool,
    callee_names: &std::collections::BTreeSet<String>,
    opaque_hashes: &BTreeMap<String, String>,
    axioms_hash: &str,
) -> String {
    let mut payload = String::new();
    payload.push_str(CACHE_FORMAT_VERSION);
    payload.push_str(if strict_verify { "|strict|" } else { "|default|" });
    payload.push_str(&opaque_function_contract_hash(func));
    payload.push('|');
    payload.push_str(axioms_hash);
    payload.push('|');
    for callee in callee_names {
        if let Some(ch) = opaque_hashes.get(callee) {
            payload.push_str(callee);
            payload.push('=');
            payload.push_str(ch);
            payload.push(';');
        }
    }
    payload.push_str("|body:");
    canonical_stmts(&func.body, &mut payload);
    sha256_hex(payload.as_bytes())
}

pub fn collect_opaque_hashes(program: &Program) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for f in &program.functions {
        map.insert(f.name.clone(), opaque_function_contract_hash(f));
    }
    for md in &program.method_defs {
        let synth = Function {
            name: format!("{}_{}", md.struct_name, md.name),
            type_params: Vec::new(),
            params: md.params.clone(),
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
        map.insert(synth.name.clone(), opaque_function_contract_hash(&synth));
    }
    map
}

pub struct VerificationCache {
    dir: PathBuf,
    enabled: bool,
}

impl VerificationCache {
    pub fn new(base_dir: &Path, enabled: bool) -> Self {
        Self {
            dir: base_dir.join(".ernos_cache").join("verify_v1"),
            enabled,
        }
    }

    pub fn lookup(&self, key: &str) -> Option<CachedFunctionProof> {
        if !self.enabled {
            return None;
        }
        let path = self.dir.join(format!("{}.cache", key));
        let content = fs::read_to_string(&path).ok()?;
        let mut lines = content.lines();
        if lines.next()? != CACHE_FORMAT_VERSION {
            return None;
        }
        if lines.next()? != key {
            return None;
        }
        let mut proof = CachedFunctionProof {
            proven_bounds_spans: HashSet::new(),
            proven_contract_spans: HashSet::new(),
            proven_div_spans: HashSet::new(),
        };
        for line in lines {
            let mut parts = line.split(':');
            let kind = parts.next()?;
            let ln: usize = parts.next()?.parse().ok()?;
            let col: usize = parts.next()?.parse().ok()?;
            match kind {
                "B" => { proof.proven_bounds_spans.insert((ln, col)); }
                "C" => { proof.proven_contract_spans.insert((ln, col)); }
                "D" => { proof.proven_div_spans.insert((ln, col)); }
                _ => return None,
            }
        }
        Some(proof)
    }

    pub fn store(&self, key: &str, proof: &CachedFunctionProof) {
        if !self.enabled {
            return;
        }
        if fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let mut body = String::new();
        body.push_str(CACHE_FORMAT_VERSION);
        body.push('\n');
        body.push_str(key);
        body.push('\n');
        for &(ln, col) in &proof.proven_bounds_spans {
            body.push_str(&format!("B:{}:{}\n", ln, col));
        }
        for &(ln, col) in &proof.proven_contract_spans {
            body.push_str(&format!("C:{}:{}\n", ln, col));
        }
        for &(ln, col) in &proof.proven_div_spans {
            body.push_str(&format!("D:{}:{}\n", ln, col));
        }
        let final_path = self.dir.join(format!("{}.cache", key));
        let tmp_path = self.dir.join(format!("{}.{}.tmp", key, std::process::id()));
        if fs::write(&tmp_path, body).is_ok() {
            let _ = fs::rename(&tmp_path, &final_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sha256_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn test_verification_cache_roundtrip() {
        let base = std::env::temp_dir().join(format!("ep_vcache_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cache = VerificationCache::new(&base, true);
        let key = sha256_hex(b"test-fn-key");
        assert!(cache.lookup(&key).is_none());

        let mut proof = CachedFunctionProof {
            proven_bounds_spans: HashSet::new(),
            proven_contract_spans: HashSet::new(),
            proven_div_spans: HashSet::new(),
        };
        proof.proven_bounds_spans.insert((10, 14));
        proof.proven_contract_spans.insert((3, 5));
        proof.proven_div_spans.insert((18, 12));
        cache.store(&key, &proof);

        let loaded = cache.lookup(&key).expect("cached proof must be found");
        assert!(loaded.proven_bounds_spans.contains(&(10, 14)));
        assert!(loaded.proven_contract_spans.contains(&(3, 5)));
        assert!(loaded.proven_div_spans.contains(&(18, 12)));

        let disabled = VerificationCache::new(&base, false);
        assert!(disabled.lookup(&key).is_none());
        let _ = fs::remove_dir_all(&base);
    }
}
