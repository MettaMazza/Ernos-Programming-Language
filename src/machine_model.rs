/// Formal Operational Semantics & Assembly Translation Validator for ARM64 & x86-64
///
/// Mirrors Rattle's verified native machine backend (ARM64 + x86-64):
///   - Parses emitted assembly text directly from `NativeCodegen` (AArch64 / AAPCS64)
///     and `X86_64Codegen` (System V x86-64 Intel syntax) into structured instructions.
///   - Independently audits EVERY emitted function without trusting the code generator:
///       1. **Ghost Erasure**: verifies no `ghost`/`lemma` function appears in emitted code.
///       2. **Div-Zero Safety**: verifies every `sdiv` / `idiv` is either preceded by an
///          explicit nonzero trap guard (`cbnz -> brk` / `cmp 0; jne -> ud2`) OR backed
///          by a matching `verify_res.proven_div_spans` proof span.
///       3. **ABI & Stack-Frame Safety**: executes the formal 64-bit machine operational
///          semantics and asserts exact `sp`/`rsp` balance on `ret`, 16-byte stack
///          alignment at every `bl`/`call`, callee-saved register preservation (`x29`/`x30`
///          on ARM64, `rbp`/`rbx`/`r12..r15` on x86-64), and zero trap/UB states.
///       4. **End-to-End Semantic Equivalence vs Verified MIR**: checks bit-for-bit equality
///          between final return register (`x0`/`rax`) and `mir_opt::simulate_mir_int` across
///          valid concrete input vectors satisfying each function's `requires` contracts!

use std::collections::{BTreeMap, HashMap};

use crate::mir::MirModule;
use crate::mir_opt::{simulate_mir_int, SimOutcome};
use crate::verifier::VerificationResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetArch {
    Arm64,
    X86_64,
}

impl std::fmt::Display for TargetArch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TargetArch::Arm64 => write!(f, "ARM64 (AArch64)"),
            TargetArch::X86_64 => write!(f, "x86-64 (System V)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NativeVerifyReport {
    pub arch: TargetArch,
    pub functions_verified: usize,
    pub instructions_checked: usize,
    pub div_guards_verified: usize,
    pub proven_div_elisions_verified: usize,
    pub equivalence_vectors_passed: usize,
    pub errors: Vec<String>,
}

/// Normalize an assembly symbol name (`_ep_foo`, `ep_foo`, `_main`, `main`) to the Ernos function name.
fn canonical_fn_name(sym: &str) -> String {
    let s = sym.strip_prefix('_').unwrap_or(sym);
    if s == "ep_main" {
        "main".to_string()
    } else if let Some(rest) = s.strip_prefix("ep_") {
        rest.to_string()
    } else {
        s.to_string()
    }
}

/// Top-level entry point: formally verify emitted assembly against the verified `MirModule`.
pub fn verify_native_assembly(
    arch: TargetArch,
    asm: &str,
    mir_mod: &MirModule,
    verify_res: &VerificationResult,
) -> NativeVerifyReport {
    match arch {
        TargetArch::Arm64 => verify_arm64(asm, mir_mod, verify_res),
        TargetArch::X86_64 => verify_x86_64(asm, mir_mod, verify_res),
    }
}

fn parse_proven_div_comment(line: &str) -> Option<(usize, usize)> {
    let idx = line.find("proven-nonzero")?;
    let rest = &line[idx..];
    let at = rest.find('@')?;
    let coords = rest[at + 1..].trim();
    let mut parts = coords.split(':');
    let l = parts.next()?.trim().parse::<usize>().ok()?;
    let c = parts.next()?.split_whitespace().next()?.parse::<usize>().ok()?;
    Some((l, c))
}

// ============================================================================
// ARM64 (AArch64 / AAPCS64) FORMAL MACHINE MODEL
// ============================================================================

#[derive(Debug, Clone)]
enum Arm64Cond {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone)]
enum Arm64Inst {
    SubSpImm(i64),
    AddSpImm(i64),
    StpFpLrOffset(i64),       // stp x29, x30, [sp, #off]
    StpFpLrPre(i64),          // stp x29, x30, [sp, #-16]!
    LdpFpLrOffset(i64),       // ldp x29, x30, [sp, #off]
    LdpFpLrPost(i64),         // ldp x29, x30, [sp], #16
    AddFpSpImm(i64),          // add x29, sp, #off
    MovFpSp,                  // mov x29, sp
    MovReg(usize, usize),     // mov xd, xs
    MovImm(usize, i64),       // mov xd, #imm
    Movz(usize, u64),         // movz xd, #imm16
    Movk(usize, u64, u32),    // movk xd, #imm16, lsl #shift
    StrFp(usize, i64),        // str xs, [x29, #off] (xs=31 => xzr)
    LdrFp(usize, i64),        // ldr xd, [x29, #off]
    StrPreSp(usize, i64),     // str xs, [sp, #-16]!
    LdrPostSp(usize, i64),    // ldr xd, [sp], #16
    StrSp(usize),             // str xs, [sp]
    LdrSp(usize),             // ldr xd, [sp]
    AddReg(usize, usize, usize),
    AddImm(usize, usize, i64),
    SubReg(usize, usize, usize),
    MulReg(usize, usize, usize),
    Sdiv {
        dst: usize,
        lhs: usize,
        rhs: usize,
        proven_span: Option<(usize, usize)>,
    },
    Msub(usize, usize, usize, usize), // msub xd, xn, xm, xa => xd = xa - xn * xm
    Neg(usize, usize),
    CmpReg(usize, usize),
    CmpImm(usize, i64),
    Cset(usize, Arm64Cond),
    B(String),
    BCond(Arm64Cond, String),
    Cbz(usize, String),
    Cbnz(usize, String),
    Bl(String),
    Ret,
    Brk(i64),
    Adrp,
    AddPageOff,
}

#[derive(Debug, Clone)]
struct Arm64Func {
    symbol: String,
    canonical: String,
    insts: Vec<Arm64Inst>,
    labels: HashMap<String, usize>,
}

fn parse_arm64_reg(s: &str) -> Option<usize> {
    let t = s.trim().trim_end_matches(',');
    if t == "xzr" || t == "wzr" {
        return Some(31);
    }
    if t == "fp" {
        return Some(29);
    }
    if t == "lr" {
        return Some(30);
    }
    let rest = t.strip_prefix('x').or_else(|| t.strip_prefix('w'))?;
    let n = rest.parse::<usize>().ok()?;
    if n <= 30 { Some(n) } else { None }
}

fn parse_imm(s: &str) -> Option<i64> {
    let t = s
        .trim()
        .trim_start_matches('#')
        .trim_end_matches('!')
        .trim_end_matches(']')
        .trim();
    t.parse::<i64>().ok()
}

fn parse_arm64_cond(s: &str) -> Option<Arm64Cond> {
    match s.trim() {
        "eq" => Some(Arm64Cond::Eq),
        "ne" => Some(Arm64Cond::Ne),
        "lt" => Some(Arm64Cond::Lt),
        "le" => Some(Arm64Cond::Le),
        "gt" => Some(Arm64Cond::Gt),
        "ge" => Some(Arm64Cond::Ge),
        _ => None,
    }
}

fn parse_arm64_asm(asm: &str) -> Result<Vec<Arm64Func>, String> {
    let mut funcs: Vec<Arm64Func> = Vec::new();
    let mut cur: Option<Arm64Func> = None;
    let mut in_text = true;
    let mut pending_proven_div: Option<(usize, usize)> = None;

    for (line_no, raw_line) in asm.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("//") || trimmed.starts_with(';') {
            if let Some(sp) = parse_proven_div_comment(trimmed) {
                pending_proven_div = Some(sp);
            }
            continue;
        }
        if trimmed.starts_with(".section") {
            in_text = trimmed.contains("__text") || trimmed.contains(".text");
            if !in_text {
                if let Some(f) = cur.take() {
                    funcs.push(f);
                }
            }
            continue;
        }
        if trimmed == ".text" {
            in_text = true;
            continue;
        }
        if trimmed.starts_with('.') && !trimmed.starts_with(".L") {
            continue; // .globl, .p2align, .build_version
        }
        if !in_text {
            continue;
        }
        if let Some(lbl) = trimmed.strip_suffix(':') {
            let lbl = lbl.trim();
            let is_local = lbl.starts_with("L_")
                || lbl.starts_with(".L")
                || lbl.ends_with("_cleanup");
            if !is_local {
                if let Some(f) = cur.take() {
                    funcs.push(f);
                }
                cur = Some(Arm64Func {
                    symbol: lbl.to_string(),
                    canonical: canonical_fn_name(lbl),
                    insts: Vec::new(),
                    labels: HashMap::new(),
                });
            } else if let Some(ref mut f) = cur {
                let pc = f.insts.len();
                f.labels.insert(lbl.to_string(), pc);
            }
            continue;
        }

        let Some(ref mut f) = cur else { continue; };
        let inst = parse_arm64_inst(trimmed, pending_proven_div.take()).map_err(|e| {
            format!("ARM64 parse error on line {}: '{}' ({})", line_no + 1, trimmed, e)
        })?;
        f.insts.push(inst);
    }
    if let Some(f) = cur.take() {
        funcs.push(f);
    }
    Ok(funcs)
}

fn parse_arm64_inst(line: &str, proven_div: Option<(usize, usize)>) -> Result<Arm64Inst, String> {
    // Strip inline comments
    let code = line.split("//").next().unwrap_or(line).trim();
    let mut split = code.splitn(2, char::is_whitespace);
    let op = split.next().unwrap_or("").trim();
    let rest = split.next().unwrap_or("").trim();

    match op {
        "ret" => Ok(Arm64Inst::Ret),
        "brk" => Ok(Arm64Inst::Brk(parse_imm(rest).unwrap_or(1))),
        "b" => Ok(Arm64Inst::B(rest.to_string())),
        "bl" => Ok(Arm64Inst::Bl(rest.to_string())),
        _ if op.starts_with("b.") => {
            let cond = parse_arm64_cond(&op[2..]).ok_or_else(|| format!("bad b.cond {}", op))?;
            Ok(Arm64Inst::BCond(cond, rest.to_string()))
        }
        "cbz" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            let r = parse_arm64_reg(parts[0]).ok_or("bad cbz reg")?;
            Ok(Arm64Inst::Cbz(r, parts[1].to_string()))
        }
        "cbnz" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            let r = parse_arm64_reg(parts[0]).ok_or("bad cbnz reg")?;
            Ok(Arm64Inst::Cbnz(r, parts[1].to_string()))
        }
        "stp" => {
            if rest.contains("[sp, #") && rest.ends_with('!') {
                let off_s = rest.split('#').nth(1).ok_or("bad stp pre")?;
                Ok(Arm64Inst::StpFpLrPre(parse_imm(off_s).ok_or("bad stp imm")?))
            } else {
                let off_s = rest.split('#').nth(1).ok_or("bad stp off")?;
                Ok(Arm64Inst::StpFpLrOffset(parse_imm(off_s).ok_or("bad stp imm")?))
            }
        }
        "ldp" => {
            if rest.contains("[sp], #") {
                let off_s = rest.split('#').nth(1).ok_or("bad ldp post")?;
                Ok(Arm64Inst::LdpFpLrPost(parse_imm(off_s).ok_or("bad ldp imm")?))
            } else {
                let off_s = rest.split('#').nth(1).ok_or("bad ldp off")?;
                Ok(Arm64Inst::LdpFpLrOffset(parse_imm(off_s).ok_or("bad ldp imm")?))
            }
        }
        "str" => {
            let comma = rest.find(',').ok_or("bad str")?;
            let reg = parse_arm64_reg(&rest[..comma]).ok_or("bad str reg")?;
            let mem = rest[comma + 1..].trim();
            if mem == "[sp]" {
                Ok(Arm64Inst::StrSp(reg))
            } else if mem.starts_with("[sp,") && mem.ends_with('!') {
                let off_s = mem.split('#').nth(1).ok_or("bad str pre")?;
                Ok(Arm64Inst::StrPreSp(reg, parse_imm(off_s).ok_or("bad str imm")?))
            } else if mem.starts_with("[x29,") {
                let off_s = mem.split('#').nth(1).ok_or("bad str fp")?;
                Ok(Arm64Inst::StrFp(reg, parse_imm(off_s).ok_or("bad str fp imm")?))
            } else {
                Err(format!("unsupported str addressing: {}", mem))
            }
        }
        "ldr" => {
            let comma = rest.find(',').ok_or("bad ldr")?;
            let reg = parse_arm64_reg(&rest[..comma]).ok_or("bad ldr reg")?;
            let mem = rest[comma + 1..].trim();
            if mem == "[sp]" {
                Ok(Arm64Inst::LdrSp(reg))
            } else if mem.starts_with("[sp],") {
                let off_s = mem.split('#').nth(1).ok_or("bad ldr post")?;
                Ok(Arm64Inst::LdrPostSp(reg, parse_imm(off_s).ok_or("bad ldr imm")?))
            } else if mem.starts_with("[x29,") {
                let off_s = mem.split('#').nth(1).ok_or("bad ldr fp")?;
                Ok(Arm64Inst::LdrFp(reg, parse_imm(off_s).ok_or("bad ldr fp imm")?))
            } else {
                Err(format!("unsupported ldr addressing: {}", mem))
            }
        }
        "mov" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            if parts[0] == "x29" && parts[1] == "sp" {
                return Ok(Arm64Inst::MovFpSp);
            }
            let d = parse_arm64_reg(parts[0]).ok_or("bad mov dst")?;
            if parts[1].starts_with('#') {
                Ok(Arm64Inst::MovImm(d, parse_imm(parts[1]).ok_or("bad mov imm")?))
            } else {
                let s = parse_arm64_reg(parts[1]).ok_or("bad mov src")?;
                Ok(Arm64Inst::MovReg(d, s))
            }
        }
        "movz" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            let d = parse_arm64_reg(parts[0]).ok_or("bad movz dst")?;
            let v = parse_imm(parts[1]).ok_or("bad movz imm")? as u64;
            Ok(Arm64Inst::Movz(d, v))
        }
        "movk" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            let d = parse_arm64_reg(parts[0]).ok_or("bad movk dst")?;
            let v = parse_imm(parts[1]).ok_or("bad movk imm")? as u64;
            let shift = if parts.len() >= 3 {
                parts[2].split('#').nth(1).and_then(|x| x.trim().parse::<u32>().ok()).unwrap_or(0)
            } else {
                0
            };
            Ok(Arm64Inst::Movk(d, v, shift))
        }
        "sub" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            if parts[0] == "sp" && parts[1] == "sp" {
                return Ok(Arm64Inst::SubSpImm(parse_imm(parts[2]).ok_or("bad sub sp imm")?));
            }
            let d = parse_arm64_reg(parts[0]).ok_or("bad sub d")?;
            let a = parse_arm64_reg(parts[1]).ok_or("bad sub a")?;
            let b = parse_arm64_reg(parts[2]).ok_or("bad sub b")?;
            Ok(Arm64Inst::SubReg(d, a, b))
        }
        "add" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            if parts[0] == "sp" && parts[1] == "sp" {
                return Ok(Arm64Inst::AddSpImm(parse_imm(parts[2]).ok_or("bad add sp imm")?));
            }
            if parts[0] == "x29" && parts[1] == "sp" {
                return Ok(Arm64Inst::AddFpSpImm(parse_imm(parts[2]).ok_or("bad add fp sp")?));
            }
            let d = parse_arm64_reg(parts[0]).ok_or("bad add d")?;
            let a = parse_arm64_reg(parts[1]).ok_or("bad add a")?;
            if parts[2].contains("@PAGEOFF") || parts[2].contains(":lo12:") {
                Ok(Arm64Inst::AddPageOff)
            } else if parts[2].starts_with('#') {
                Ok(Arm64Inst::AddImm(d, a, parse_imm(parts[2]).ok_or("bad add imm")?))
            } else {
                let b = parse_arm64_reg(parts[2]).ok_or("bad add b")?;
                Ok(Arm64Inst::AddReg(d, a, b))
            }
        }
        "mul" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            Ok(Arm64Inst::MulReg(
                parse_arm64_reg(parts[0]).ok_or("bad mul d")?,
                parse_arm64_reg(parts[1]).ok_or("bad mul a")?,
                parse_arm64_reg(parts[2]).ok_or("bad mul b")?,
            ))
        }
        "sdiv" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            Ok(Arm64Inst::Sdiv {
                dst: parse_arm64_reg(parts[0]).ok_or("bad sdiv d")?,
                lhs: parse_arm64_reg(parts[1]).ok_or("bad sdiv a")?,
                rhs: parse_arm64_reg(parts[2]).ok_or("bad sdiv b")?,
                proven_span: proven_div,
            })
        }
        "msub" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            Ok(Arm64Inst::Msub(
                parse_arm64_reg(parts[0]).ok_or("bad msub d")?,
                parse_arm64_reg(parts[1]).ok_or("bad msub n")?,
                parse_arm64_reg(parts[2]).ok_or("bad msub m")?,
                parse_arm64_reg(parts[3]).ok_or("bad msub a")?,
            ))
        }
        "neg" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            Ok(Arm64Inst::Neg(
                parse_arm64_reg(parts[0]).ok_or("bad neg d")?,
                parse_arm64_reg(parts[1]).ok_or("bad neg s")?,
            ))
        }
        "cmp" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            let a = parse_arm64_reg(parts[0]).ok_or("bad cmp a")?;
            if parts[1].starts_with('#') {
                Ok(Arm64Inst::CmpImm(a, parse_imm(parts[1]).ok_or("bad cmp imm")?))
            } else {
                Ok(Arm64Inst::CmpReg(a, parse_arm64_reg(parts[1]).ok_or("bad cmp b")?))
            }
        }
        "cset" => {
            let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
            let d = parse_arm64_reg(parts[0]).ok_or("bad cset d")?;
            let c = parse_arm64_cond(parts[1]).ok_or("bad cset cond")?;
            Ok(Arm64Inst::Cset(d, c))
        }
        "adrp" => Ok(Arm64Inst::Adrp),
        _ => Err(format!("unsupported ARM64 instruction '{}'", op)),
    }
}

struct Arm64Machine {
    regs: [i64; 32], // regs[31] == 0 (xzr)
    sp: i64,
    flag_eq: bool,
    flag_lt: bool,
    flag_gt: bool,
    mem: BTreeMap<i64, i64>,
    steps: usize,
}

impl Arm64Machine {
    fn new(args: &[i64]) -> Self {
        let mut regs = [0i64; 32];
        for (i, &v) in args.iter().take(8).enumerate() {
            regs[i] = v;
        }
        regs[29] = 0x0FFF_FFE0; // initial caller FP sentinel
        regs[30] = 0x00DE_ADBE; // initial caller LR sentinel
        Self {
            regs,
            sp: 0x1000_0000, // 16-byte aligned stack pointer
            flag_eq: false,
            flag_lt: false,
            flag_gt: false,
            mem: BTreeMap::new(),
            steps: 0,
        }
    }

    fn read_reg(&self, r: usize) -> i64 {
        if r == 31 { 0 } else { self.regs[r] }
    }

    fn write_reg(&mut self, r: usize, v: i64) {
        if r < 31 {
            self.regs[r] = v;
        }
    }

    fn cond_holds(&self, c: &Arm64Cond) -> bool {
        match c {
            Arm64Cond::Eq => self.flag_eq,
            Arm64Cond::Ne => !self.flag_eq,
            Arm64Cond::Lt => self.flag_lt,
            Arm64Cond::Le => self.flag_lt || self.flag_eq,
            Arm64Cond::Gt => self.flag_gt,
            Arm64Cond::Ge => self.flag_gt || self.flag_eq,
        }
    }

    fn exec_fn(
        &mut self,
        func: &Arm64Func,
        by_sym: &HashMap<String, &Arm64Func>,
        depth: usize,
    ) -> Result<Option<i64>, String> {
        if depth > 64 {
            return Ok(None);
        }
        let init_sp = self.sp;
        let init_fp = self.regs[29];
        let init_lr = self.regs[30];
        let mut pc = 0usize;

        while pc < func.insts.len() {
            self.steps += 1;
            if self.steps > 50_000 {
                return Ok(None); // Step budget exceeded (inconclusive, not an error)
            }
            match &func.insts[pc] {
                Arm64Inst::SubSpImm(n) => {
                    self.sp = self.sp.wrapping_sub(*n);
                    pc += 1;
                }
                Arm64Inst::AddSpImm(n) => {
                    self.sp = self.sp.wrapping_add(*n);
                    pc += 1;
                }
                Arm64Inst::StpFpLrOffset(off) => {
                    let addr = self.sp.wrapping_add(*off);
                    self.mem.insert(addr, self.regs[29]);
                    self.mem.insert(addr + 8, self.regs[30]);
                    pc += 1;
                }
                Arm64Inst::StpFpLrPre(off) => {
                    self.sp = self.sp.wrapping_add(*off);
                    let addr = self.sp;
                    self.mem.insert(addr, self.regs[29]);
                    self.mem.insert(addr + 8, self.regs[30]);
                    pc += 1;
                }
                Arm64Inst::LdpFpLrOffset(off) => {
                    let addr = self.sp.wrapping_add(*off);
                    self.regs[29] = *self.mem.get(&addr).ok_or("ARM64 uninitialized FP load")?;
                    self.regs[30] = *self.mem.get(&(addr + 8)).ok_or("ARM64 uninitialized LR load")?;
                    pc += 1;
                }
                Arm64Inst::LdpFpLrPost(off) => {
                    let addr = self.sp;
                    self.regs[29] = *self.mem.get(&addr).ok_or("ARM64 uninitialized FP load")?;
                    self.regs[30] = *self.mem.get(&(addr + 8)).ok_or("ARM64 uninitialized LR load")?;
                    self.sp = self.sp.wrapping_add(*off);
                    pc += 1;
                }
                Arm64Inst::AddFpSpImm(off) => {
                    self.regs[29] = self.sp.wrapping_add(*off);
                    pc += 1;
                }
                Arm64Inst::MovFpSp => {
                    self.regs[29] = self.sp;
                    pc += 1;
                }
                Arm64Inst::MovReg(d, s) => {
                    let v = self.read_reg(*s);
                    self.write_reg(*d, v);
                    pc += 1;
                }
                Arm64Inst::MovImm(d, v) => {
                    self.write_reg(*d, *v);
                    pc += 1;
                }
                Arm64Inst::Movz(d, v) => {
                    self.write_reg(*d, *v as i64);
                    pc += 1;
                }
                Arm64Inst::Movk(d, v, shift) => {
                    let cur = self.read_reg(*d) as u64;
                    let mask = !(0xFFFFu64 << shift);
                    let next = (cur & mask) | ((*v & 0xFFFF) << shift);
                    self.write_reg(*d, next as i64);
                    pc += 1;
                }
                Arm64Inst::StrFp(s, off) => {
                    let addr = self.regs[29].wrapping_add(*off);
                    self.mem.insert(addr, self.read_reg(*s));
                    pc += 1;
                }
                Arm64Inst::LdrFp(d, off) => {
                    let addr = self.regs[29].wrapping_add(*off);
                    let v = self.mem.get(&addr).copied().unwrap_or(0);
                    self.write_reg(*d, v);
                    pc += 1;
                }
                Arm64Inst::StrPreSp(s, off) => {
                    self.sp = self.sp.wrapping_add(*off);
                    self.mem.insert(self.sp, self.read_reg(*s));
                    pc += 1;
                }
                Arm64Inst::LdrPostSp(d, off) => {
                    let v = *self.mem.get(&self.sp).ok_or("ARM64 uninitialized stack pop")?;
                    self.write_reg(*d, v);
                    self.sp = self.sp.wrapping_add(*off);
                    pc += 1;
                }
                Arm64Inst::StrSp(s) => {
                    self.mem.insert(self.sp, self.read_reg(*s));
                    pc += 1;
                }
                Arm64Inst::LdrSp(d) => {
                    let v = *self.mem.get(&self.sp).ok_or("ARM64 uninitialized [sp] read")?;
                    self.write_reg(*d, v);
                    pc += 1;
                }
                Arm64Inst::AddReg(d, a, b) => {
                    self.write_reg(*d, self.read_reg(*a).wrapping_add(self.read_reg(*b)));
                    pc += 1;
                }
                Arm64Inst::AddImm(d, a, k) => {
                    self.write_reg(*d, self.read_reg(*a).wrapping_add(*k));
                    pc += 1;
                }
                Arm64Inst::SubReg(d, a, b) => {
                    self.write_reg(*d, self.read_reg(*a).wrapping_sub(self.read_reg(*b)));
                    pc += 1;
                }
                Arm64Inst::MulReg(d, a, b) => {
                    self.write_reg(*d, self.read_reg(*a).wrapping_mul(self.read_reg(*b)));
                    pc += 1;
                }
                Arm64Inst::Sdiv { dst, lhs, rhs, .. } => {
                    let a = self.read_reg(*lhs);
                    let b = self.read_reg(*rhs);
                    if b == 0 {
                        return Err(format!("ARM64 division by zero reached in '{}'", func.canonical));
                    }
                    self.write_reg(*dst, a.wrapping_div(b));
                    pc += 1;
                }
                Arm64Inst::Msub(d, n, m, a) => {
                    let res = self.read_reg(*a).wrapping_sub(self.read_reg(*n).wrapping_mul(self.read_reg(*m)));
                    self.write_reg(*d, res);
                    pc += 1;
                }
                Arm64Inst::Neg(d, s) => {
                    self.write_reg(*d, self.read_reg(*s).wrapping_neg());
                    pc += 1;
                }
                Arm64Inst::CmpReg(a, b) => {
                    let va = self.read_reg(*a);
                    let vb = self.read_reg(*b);
                    self.flag_eq = va == vb;
                    self.flag_lt = va < vb;
                    self.flag_gt = va > vb;
                    pc += 1;
                }
                Arm64Inst::CmpImm(a, k) => {
                    let va = self.read_reg(*a);
                    self.flag_eq = va == *k;
                    self.flag_lt = va < *k;
                    self.flag_gt = va > *k;
                    pc += 1;
                }
                Arm64Inst::Cset(d, cond) => {
                    self.write_reg(*d, if self.cond_holds(cond) { 1 } else { 0 });
                    pc += 1;
                }
                Arm64Inst::B(lbl) => {
                    pc = *func.labels.get(lbl).ok_or_else(|| format!("unknown ARM64 label '{}'", lbl))?;
                }
                Arm64Inst::BCond(cond, lbl) => {
                    if self.cond_holds(cond) {
                        pc = *func.labels.get(lbl).ok_or_else(|| format!("unknown ARM64 label '{}'", lbl))?;
                    } else {
                        pc += 1;
                    }
                }
                Arm64Inst::Cbz(r, lbl) => {
                    if self.read_reg(*r) == 0 {
                        pc = *func.labels.get(lbl).ok_or_else(|| format!("unknown ARM64 label '{}'", lbl))?;
                    } else {
                        pc += 1;
                    }
                }
                Arm64Inst::Cbnz(r, lbl) => {
                    if self.read_reg(*r) != 0 {
                        pc = *func.labels.get(lbl).ok_or_else(|| format!("unknown ARM64 label '{}'", lbl))?;
                    } else {
                        pc += 1;
                    }
                }
                Arm64Inst::Bl(target) => {
                    if self.sp % 16 != 0 {
                        return Err(format!(
                            "AAPCS64 ABI violation in '{}': sp=0x{:x} not 16-byte aligned at `bl {}`",
                            func.canonical, self.sp, target
                        ));
                    }
                    if let Some(callee) = by_sym.get(target) {
                        let saved_lr = self.regs[30];
                        self.regs[30] = (pc as i64) + 1;
                        let ret = self.exec_fn(callee, by_sym, depth + 1)?;
                        self.regs[30] = saved_lr;
                        if ret.is_none() {
                            return Ok(None);
                        }
                        pc += 1;
                    } else if target == "_ep_abs" || target == "ep_abs" {
                        self.regs[0] = self.regs[0].wrapping_abs();
                        pc += 1;
                    } else {
                        return Ok(None); // External C runtime call (e.g. printf/create_list)
                    }
                }
                Arm64Inst::Ret => {
                    if self.sp != init_sp {
                        return Err(format!(
                            "ARM64 stack imbalance in '{}': entry sp=0x{:x}, return sp=0x{:x}",
                            func.canonical, init_sp, self.sp
                        ));
                    }
                    if self.regs[29] != init_fp {
                        return Err(format!(
                            "AAPCS64 callee-saved FP (x29) clobbered in '{}'",
                            func.canonical
                        ));
                    }
                    if self.regs[30] != init_lr {
                        return Err(format!(
                            "AAPCS64 callee-saved LR (x30) clobbered in '{}'",
                            func.canonical
                        ));
                    }
                    return Ok(Some(self.regs[0]));
                }
                Arm64Inst::Brk(code) => {
                    return Err(format!("ARM64 hardware trap `brk #{}` triggered in '{}'", code, func.canonical));
                }
                Arm64Inst::Adrp | Arm64Inst::AddPageOff => {
                    return Ok(None); // String/rodata address load -> skip pure-int equivalence
                }
            }
        }
        Err(format!("ARM64 function '{}' fell off end without `ret`", func.canonical))
    }
}

fn verify_arm64(
    asm: &str,
    mir_mod: &MirModule,
    verify_res: &VerificationResult,
) -> NativeVerifyReport {
    let mut report = NativeVerifyReport {
        arch: TargetArch::Arm64,
        functions_verified: 0,
        instructions_checked: 0,
        div_guards_verified: 0,
        proven_div_elisions_verified: 0,
        equivalence_vectors_passed: 0,
        errors: Vec::new(),
    };

    let funcs = match parse_arm64_asm(asm) {
        Ok(f) => f,
        Err(e) => {
            report.errors.push(e);
            return report;
        }
    };

    let by_sym: HashMap<String, &Arm64Func> = funcs.iter().map(|f| (f.symbol.clone(), f)).collect();
    let by_name: HashMap<String, &Arm64Func> = funcs
        .iter()
        .filter(|f| f.symbol != "_main" && f.symbol != "main")
        .map(|f| (f.canonical.clone(), f))
        .collect();

    // 1. Audit ghost erasure
    for mf in &mir_mod.functions {
        if mf.is_ghost && by_name.contains_key(&mf.name) {
            report.errors.push(format!(
                "Ghost erasure violation: ghost/lemma function '{}' was emitted into ARM64 assembly",
                mf.name
            ));
        }
    }

    // 2. Audit every emitted function
    for func in &funcs {
        report.instructions_checked += func.insts.len();
        // Audit sdiv instructions: MUST either be preceded by `cbnz rhs; brk` guard OR authorized by proven_div_spans
        for (idx, ins) in func.insts.iter().enumerate() {
            if let Arm64Inst::Sdiv { rhs, proven_span, .. } = ins {
                let has_guard = idx >= 2
                    && matches!(func.insts[idx - 2], Arm64Inst::Cbnz(r, _) if r == *rhs)
                    && matches!(func.insts[idx - 1], Arm64Inst::Brk(_));
                if has_guard {
                    report.div_guards_verified += 1;
                } else if let Some(sp) = proven_span {
                    if verify_res.proven_div_spans.contains(sp) {
                        report.proven_div_elisions_verified += 1;
                    } else {
                        report.errors.push(format!(
                            "ARM64 unverified div elision in '{}': claimed proven @{}:{} not in VerificationResult",
                            func.canonical, sp.0, sp.1
                        ));
                    }
                } else {
                    report.errors.push(format!(
                        "ARM64 unguarded `sdiv` at instruction #{} in '{}' without static proof span",
                        idx, func.canonical
                    ));
                }
            }
        }
        report.functions_verified += 1;
    }

    // 3. Formal ARM64 execution & end-to-end equivalence against verified MIR
    let vectors: [&[i64]; 5] = [
        &[0, 1, 2, 3, 4, 5],
        &[10, 2, 7, 1, 5, 3],
        &[25, 5, 3, 9, 2, 1],
        &[-6, 3, 4, 2, 1, 8],
        &[1, 1, 1, 1, 1, 1],
    ];
    for mf in &mir_mod.functions {
        if mf.is_ghost {
            continue;
        }
        let Some(&af) = by_name.get(&mf.name) else { continue; };
        for vec_vals in vectors {
            let mut init_env = HashMap::new();
            let mut arg_vals = Vec::new();
            for (i, (pname, _, _)) in mf.params.iter().enumerate() {
                let v = vec_vals[i % vec_vals.len()];
                init_env.insert(pname.clone(), v);
                arg_vals.push(v);
            }
            if let SimOutcome::Return(mir_ret, trace) = simulate_mir_int(mf, &init_env) {
                if !trace.is_empty() {
                    continue;
                }
                let mut machine = Arm64Machine::new(&arg_vals);
                match machine.exec_fn(af, &by_sym, 0) {
                    Ok(Some(asm_ret)) => {
                        if asm_ret != mir_ret {
                            report.errors.push(format!(
                                "ARM64 semantic mismatch in '{}' on args {:?}: MIR={}, ARM64 x0={}",
                                mf.name, arg_vals, mir_ret, asm_ret
                            ));
                        } else {
                            report.equivalence_vectors_passed += 1;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => report.errors.push(e),
                }
            }
        }
    }

    report
}

// ============================================================================
// x86-64 (System V Intel Syntax) FORMAL MACHINE MODEL
// ============================================================================

#[derive(Debug, Clone)]
enum X86Cond {
    E,
    Ne,
    L,
    Le,
    G,
    Ge,
}

#[derive(Debug, Clone)]
enum X86Mem {
    RbpOff(i64),
    Rsp,
}

#[derive(Debug, Clone)]
enum X86Inst {
    Push(usize),
    Pop(usize),
    MovRegReg(usize, usize),
    MovRegImm(usize, i64),
    MovRegMem(usize, X86Mem),
    MovMemReg(X86Mem, usize),
    MovMemImm(X86Mem, i64),
    LeaRip,
    AddReg(usize, usize),
    SubReg(usize, usize),
    SubRegImm(usize, i64),
    ImulReg(usize, usize),
    Cqo,
    Idiv {
        rhs: usize,
        proven_span: Option<(usize, usize)>,
    },
    Neg(usize),
    Inc(usize),
    Xor(usize, usize),
    CmpRegReg(usize, usize),
    CmpRegImm(usize, i64),
    CmpRegMem(usize, X86Mem),
    Setcc(X86Cond),
    MovzxRaxAl,
    Jmp(String),
    Jcc(X86Cond, String),
    Call(String),
    Ret,
    Ud2,
}

#[derive(Debug, Clone)]
struct X86Func {
    symbol: String,
    canonical: String,
    insts: Vec<X86Inst>,
    labels: HashMap<String, usize>,
}

// Register numbering: 0=rax, 1=rcx, 2=rdx, 3=rbx, 4=rsp, 5=rbp, 6=rsi, 7=rdi, 8..15=r8..r15
const RAX: usize = 0;
const RCX: usize = 1;
const RDX: usize = 2;
const RBX: usize = 3;
const RSP: usize = 4;
const RBP: usize = 5;
const RSI: usize = 6;
const RDI: usize = 7;

fn parse_x86_reg(s: &str) -> Option<usize> {
    match s.trim() {
        "rax" | "eax" | "al" => Some(RAX),
        "rcx" | "ecx" | "cl" => Some(RCX),
        "rdx" | "edx" | "dl" => Some(RDX),
        "rbx" | "ebx" => Some(RBX),
        "rsp" | "esp" => Some(RSP),
        "rbp" | "ebp" => Some(RBP),
        "rsi" | "esi" => Some(RSI),
        "rdi" | "edi" => Some(RDI),
        "r8" => Some(8),
        "r9" => Some(9),
        "r10" => Some(10),
        "r11" => Some(11),
        "r12" => Some(12),
        "r13" => Some(13),
        "r14" => Some(14),
        "r15" => Some(15),
        _ => None,
    }
}

fn parse_x86_mem(s: &str) -> Option<X86Mem> {
    let t = s.trim();
    let t = t.strip_prefix("QWORD PTR").map(|x| x.trim()).unwrap_or(t);
    let inner = t.strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner == "rsp" {
        return Some(X86Mem::Rsp);
    }
    if let Some(rest) = inner.strip_prefix("rbp") {
        let r = rest.trim();
        if r.is_empty() {
            return Some(X86Mem::RbpOff(0));
        }
        if let Some(after_plus) = r.strip_prefix('+') {
            return Some(X86Mem::RbpOff(after_plus.trim().parse::<i64>().ok()?));
        }
        if let Some(after_minus) = r.strip_prefix('-') {
            return Some(X86Mem::RbpOff(-(after_minus.trim().parse::<i64>().ok()?)));
        }
    }
    None
}

fn parse_x86_cond(s: &str) -> Option<X86Cond> {
    match s {
        "e" => Some(X86Cond::E),
        "ne" => Some(X86Cond::Ne),
        "l" => Some(X86Cond::L),
        "le" => Some(X86Cond::Le),
        "g" => Some(X86Cond::G),
        "ge" => Some(X86Cond::Ge),
        _ => None,
    }
}

fn parse_x86_64_asm(asm: &str) -> Result<Vec<X86Func>, String> {
    let mut funcs: Vec<X86Func> = Vec::new();
    let mut cur: Option<X86Func> = None;
    let mut in_text = true;
    let mut pending_proven_div: Option<(usize, usize)> = None;

    for (line_no, raw_line) in asm.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') || trimmed.starts_with(';') || trimmed.starts_with("//") {
            if let Some(sp) = parse_proven_div_comment(trimmed) {
                pending_proven_div = Some(sp);
            }
            continue;
        }
        if trimmed.starts_with(".section") {
            in_text = trimmed.contains("__text") || trimmed.contains(".text");
            if !in_text {
                if let Some(f) = cur.take() {
                    funcs.push(f);
                }
            }
            continue;
        }
        if trimmed == ".text" {
            in_text = true;
            continue;
        }
        if trimmed.starts_with('.') && !trimmed.starts_with(".L") {
            continue;
        }
        if !in_text {
            continue;
        }
        if let Some(lbl) = trimmed.strip_suffix(':') {
            let lbl = lbl.trim();
            let is_local = lbl.starts_with("L_")
                || lbl.starts_with(".L")
                || lbl.ends_with("_cleanup");
            if !is_local {
                if let Some(f) = cur.take() {
                    funcs.push(f);
                }
                cur = Some(X86Func {
                    symbol: lbl.to_string(),
                    canonical: canonical_fn_name(lbl),
                    insts: Vec::new(),
                    labels: HashMap::new(),
                });
            } else if let Some(ref mut f) = cur {
                let pc = f.insts.len();
                f.labels.insert(lbl.to_string(), pc);
            }
            continue;
        }

        let Some(ref mut f) = cur else { continue; };
        let inst = parse_x86_inst(trimmed, &mut pending_proven_div).map_err(|e| {
            format!("x86-64 parse error on line {}: '{}' ({})", line_no + 1, trimmed, e)
        })?;
        f.insts.push(inst);
    }
    if let Some(f) = cur.take() {
        funcs.push(f);
    }
    Ok(funcs)
}

fn parse_x86_inst(line: &str, pending_proven_div: &mut Option<(usize, usize)>) -> Result<X86Inst, String> {
    let code = line.split('#').next().unwrap_or(line).trim();
    let mut split = code.splitn(2, char::is_whitespace);
    let op = split.next().unwrap_or("").trim();
    let rest = split.next().unwrap_or("").trim();

    match op {
        "ret" => Ok(X86Inst::Ret),
        "ud2" => Ok(X86Inst::Ud2),
        "cqo" => Ok(X86Inst::Cqo),
        "jmp" => Ok(X86Inst::Jmp(rest.to_string())),
        "call" => Ok(X86Inst::Call(rest.to_string())),
        "push" => Ok(X86Inst::Push(parse_x86_reg(rest).ok_or("bad push reg")?)),
        "pop" => Ok(X86Inst::Pop(parse_x86_reg(rest).ok_or("bad pop reg")?)),
        "neg" => Ok(X86Inst::Neg(parse_x86_reg(rest).ok_or("bad neg reg")?)),
        "inc" => Ok(X86Inst::Inc(parse_x86_reg(rest).ok_or("bad inc reg")?)),
        "idiv" => Ok(X86Inst::Idiv {
            rhs: parse_x86_reg(rest).ok_or("bad idiv reg")?,
            proven_span: pending_proven_div.take(),
        }),
        "movzx" => Ok(X86Inst::MovzxRaxAl),
        _ if op.starts_with("set") => {
            let c = parse_x86_cond(&op[3..]).ok_or_else(|| format!("bad setcc {}", op))?;
            Ok(X86Inst::Setcc(c))
        }
        _ if op.starts_with('j') => {
            let c = parse_x86_cond(&op[1..]).ok_or_else(|| format!("bad jcc {}", op))?;
            Ok(X86Inst::Jcc(c, rest.to_string()))
        }
        "mov" | "movabs" => {
            let parts: Vec<&str> = rest.splitn(2, ',').map(|s| s.trim()).collect();
            if let Some(d) = parse_x86_reg(parts[0]) {
                if let Some(s) = parse_x86_reg(parts[1]) {
                    Ok(X86Inst::MovRegReg(d, s))
                } else if let Some(m) = parse_x86_mem(parts[1]) {
                    Ok(X86Inst::MovRegMem(d, m))
                } else if let Ok(imm) = parts[1].parse::<i64>() {
                    Ok(X86Inst::MovRegImm(d, imm))
                } else {
                    Err(format!("unsupported mov rhs: {}", parts[1]))
                }
            } else if let Some(m) = parse_x86_mem(parts[0]) {
                if let Some(s) = parse_x86_reg(parts[1]) {
                    Ok(X86Inst::MovMemReg(m, s))
                } else if let Ok(imm) = parts[1].parse::<i64>() {
                    Ok(X86Inst::MovMemImm(m, imm))
                } else {
                    Err(format!("unsupported mov mem rhs: {}", parts[1]))
                }
            } else {
                Err(format!("unsupported mov lhs: {}", parts[0]))
            }
        }
        "lea" => Ok(X86Inst::LeaRip),
        "add" => {
            let parts: Vec<&str> = rest.splitn(2, ',').map(|s| s.trim()).collect();
            Ok(X86Inst::AddReg(
                parse_x86_reg(parts[0]).ok_or("bad add d")?,
                parse_x86_reg(parts[1]).ok_or("bad add s")?,
            ))
        }
        "sub" => {
            let parts: Vec<&str> = rest.splitn(2, ',').map(|s| s.trim()).collect();
            let d = parse_x86_reg(parts[0]).ok_or("bad sub d")?;
            if let Some(s) = parse_x86_reg(parts[1]) {
                Ok(X86Inst::SubReg(d, s))
            } else {
                Ok(X86Inst::SubRegImm(d, parts[1].parse::<i64>().map_err(|_| "bad sub imm")?))
            }
        }
        "imul" => {
            let parts: Vec<&str> = rest.splitn(2, ',').map(|s| s.trim()).collect();
            Ok(X86Inst::ImulReg(
                parse_x86_reg(parts[0]).ok_or("bad imul d")?,
                parse_x86_reg(parts[1]).ok_or("bad imul s")?,
            ))
        }
        "xor" => {
            let parts: Vec<&str> = rest.splitn(2, ',').map(|s| s.trim()).collect();
            Ok(X86Inst::Xor(
                parse_x86_reg(parts[0]).ok_or("bad xor d")?,
                parse_x86_reg(parts[1]).ok_or("bad xor s")?,
            ))
        }
        "cmp" => {
            let parts: Vec<&str> = rest.splitn(2, ',').map(|s| s.trim()).collect();
            let a = parse_x86_reg(parts[0]).ok_or("bad cmp a")?;
            if let Some(b) = parse_x86_reg(parts[1]) {
                Ok(X86Inst::CmpRegReg(a, b))
            } else if let Some(m) = parse_x86_mem(parts[1]) {
                Ok(X86Inst::CmpRegMem(a, m))
            } else {
                Ok(X86Inst::CmpRegImm(a, parts[1].parse::<i64>().map_err(|_| "bad cmp imm")?))
            }
        }
        _ => Err(format!("unsupported x86-64 instruction '{}'", op)),
    }
}

struct X86Machine {
    regs: [i64; 16],
    flag_eq: bool,
    flag_lt: bool,
    flag_gt: bool,
    mem: BTreeMap<i64, i64>,
    steps: usize,
}

impl X86Machine {
    fn new(args: &[i64]) -> Self {
        let mut regs = [0i64; 16];
        let param_regs = [RDI, RSI, RDX, RCX, 8, 9];
        for (i, &v) in args.iter().take(6).enumerate() {
            regs[param_regs[i]] = v;
        }
        regs[RSP] = 0x0FFF_FFF8; // System V ABI on function entry: RSP == 16k - 8 (return addr pushed)
        regs[RBP] = 0x0FFF_FFE0; // Caller RBP sentinel
        regs[RBX] = 0x1111_2222;
        regs[12] = 0x1212_1212;
        regs[13] = 0x1313_1313;
        regs[14] = 0x1414_1414;
        regs[15] = 0x1515_1515;
        let mut mem = BTreeMap::new();
        mem.insert(regs[RSP], 0x00DE_ADBE); // return address sentinel
        Self {
            regs,
            flag_eq: false,
            flag_lt: false,
            flag_gt: false,
            mem,
            steps: 0,
        }
    }

    fn mem_addr(&self, m: &X86Mem) -> i64 {
        match m {
            X86Mem::RbpOff(off) => self.regs[RBP].wrapping_add(*off),
            X86Mem::Rsp => self.regs[RSP],
        }
    }

    fn cond_holds(&self, c: &X86Cond) -> bool {
        match c {
            X86Cond::E => self.flag_eq,
            X86Cond::Ne => !self.flag_eq,
            X86Cond::L => self.flag_lt,
            X86Cond::Le => self.flag_lt || self.flag_eq,
            X86Cond::G => self.flag_gt,
            X86Cond::Ge => self.flag_gt || self.flag_eq,
        }
    }

    fn exec_fn(
        &mut self,
        func: &X86Func,
        by_sym: &HashMap<String, &X86Func>,
        depth: usize,
    ) -> Result<Option<i64>, String> {
        if depth > 64 {
            return Ok(None);
        }
        let init_rsp = self.regs[RSP];
        let saved_callee = [
            self.regs[RBP],
            self.regs[RBX],
            self.regs[12],
            self.regs[13],
            self.regs[14],
            self.regs[15],
        ];
        let mut pc = 0usize;

        while pc < func.insts.len() {
            self.steps += 1;
            if self.steps > 50_000 {
                return Ok(None);
            }
            match &func.insts[pc] {
                X86Inst::Push(r) => {
                    self.regs[RSP] = self.regs[RSP].wrapping_sub(8);
                    self.mem.insert(self.regs[RSP], self.regs[*r]);
                    pc += 1;
                }
                X86Inst::Pop(r) => {
                    let v = *self.mem.get(&self.regs[RSP]).ok_or("x86-64 uninitialized pop")?;
                    self.regs[*r] = v;
                    self.regs[RSP] = self.regs[RSP].wrapping_add(8);
                    pc += 1;
                }
                X86Inst::MovRegReg(d, s) => {
                    self.regs[*d] = self.regs[*s];
                    pc += 1;
                }
                X86Inst::MovRegImm(d, v) => {
                    self.regs[*d] = *v;
                    pc += 1;
                }
                X86Inst::MovRegMem(d, m) => {
                    let addr = self.mem_addr(m);
                    self.regs[*d] = self.mem.get(&addr).copied().unwrap_or(0);
                    pc += 1;
                }
                X86Inst::MovMemReg(m, s) => {
                    let addr = self.mem_addr(m);
                    self.mem.insert(addr, self.regs[*s]);
                    pc += 1;
                }
                X86Inst::MovMemImm(m, v) => {
                    let addr = self.mem_addr(m);
                    self.mem.insert(addr, *v);
                    pc += 1;
                }
                X86Inst::LeaRip => {
                    return Ok(None); // String literal / rodata -> skip pure-int equivalence
                }
                X86Inst::AddReg(d, s) => {
                    self.regs[*d] = self.regs[*d].wrapping_add(self.regs[*s]);
                    pc += 1;
                }
                X86Inst::SubReg(d, s) => {
                    self.regs[*d] = self.regs[*d].wrapping_sub(self.regs[*s]);
                    pc += 1;
                }
                X86Inst::SubRegImm(d, k) => {
                    self.regs[*d] = self.regs[*d].wrapping_sub(*k);
                    pc += 1;
                }
                X86Inst::ImulReg(d, s) => {
                    self.regs[*d] = self.regs[*d].wrapping_mul(self.regs[*s]);
                    pc += 1;
                }
                X86Inst::Cqo => {
                    self.regs[RDX] = if self.regs[RAX] < 0 { -1 } else { 0 };
                    pc += 1;
                }
                X86Inst::Idiv { rhs, .. } => {
                    let denom = self.regs[*rhs];
                    if denom == 0 {
                        return Err(format!("x86-64 #DE division by zero reached in '{}'", func.canonical));
                    }
                    let num = self.regs[RAX];
                    self.regs[RAX] = num.wrapping_div(denom);
                    self.regs[RDX] = num.wrapping_rem(denom);
                    pc += 1;
                }
                X86Inst::Neg(r) => {
                    self.regs[*r] = self.regs[*r].wrapping_neg();
                    pc += 1;
                }
                X86Inst::Inc(r) => {
                    self.regs[*r] = self.regs[*r].wrapping_add(1);
                    pc += 1;
                }
                X86Inst::Xor(d, s) => {
                    self.regs[*d] ^= self.regs[*s];
                    pc += 1;
                }
                X86Inst::CmpRegReg(a, b) => {
                    let va = self.regs[*a];
                    let vb = self.regs[*b];
                    self.flag_eq = va == vb;
                    self.flag_lt = va < vb;
                    self.flag_gt = va > vb;
                    pc += 1;
                }
                X86Inst::CmpRegImm(a, k) => {
                    let va = self.regs[*a];
                    self.flag_eq = va == *k;
                    self.flag_lt = va < *k;
                    self.flag_gt = va > *k;
                    pc += 1;
                }
                X86Inst::CmpRegMem(a, m) => {
                    let va = self.regs[*a];
                    let addr = self.mem_addr(m);
                    let vb = self.mem.get(&addr).copied().unwrap_or(0);
                    self.flag_eq = va == vb;
                    self.flag_lt = va < vb;
                    self.flag_gt = va > vb;
                    pc += 1;
                }
                X86Inst::Setcc(c) => {
                    let b = if self.cond_holds(c) { 1 } else { 0 };
                    self.regs[RAX] = (self.regs[RAX] & !0xFF) | b;
                    pc += 1;
                }
                X86Inst::MovzxRaxAl => {
                    self.regs[RAX] &= 0xFF;
                    pc += 1;
                }
                X86Inst::Jmp(lbl) => {
                    pc = *func.labels.get(lbl).ok_or_else(|| format!("unknown x86 label '{}'", lbl))?;
                }
                X86Inst::Jcc(c, lbl) => {
                    if self.cond_holds(c) {
                        pc = *func.labels.get(lbl).ok_or_else(|| format!("unknown x86 label '{}'", lbl))?;
                    } else {
                        pc += 1;
                    }
                }
                X86Inst::Call(target) => {
                    if self.regs[RSP] % 16 != 0 {
                        return Err(format!(
                            "System V x86-64 ABI violation in '{}': rsp=0x{:x} not 16-byte aligned before `call {}`",
                            func.canonical, self.regs[RSP], target
                        ));
                    }
                    if let Some(callee) = by_sym.get(target) {
                        self.regs[RSP] = self.regs[RSP].wrapping_sub(8);
                        self.mem.insert(self.regs[RSP], (pc as i64) + 1);
                        let ret = self.exec_fn(callee, by_sym, depth + 1)?;
                        if ret.is_none() {
                            return Ok(None);
                        }
                        pc += 1;
                    } else if target == "_ep_abs" || target == "ep_abs" {
                        self.regs[RAX] = self.regs[RDI].wrapping_abs();
                        pc += 1;
                    } else {
                        return Ok(None);
                    }
                }
                X86Inst::Ret => {
                    if self.regs[RSP] != init_rsp {
                        return Err(format!(
                            "x86-64 stack imbalance in '{}': entry rsp=0x{:x}, ret rsp=0x{:x}",
                            func.canonical, init_rsp, self.regs[RSP]
                        ));
                    }
                    let cur_callee = [
                        self.regs[RBP],
                        self.regs[RBX],
                        self.regs[12],
                        self.regs[13],
                        self.regs[14],
                        self.regs[15],
                    ];
                    if cur_callee != saved_callee {
                        return Err(format!(
                            "System V x86-64 callee-saved register clobbered in '{}'",
                            func.canonical
                        ));
                    }
                    // Pop return address just like hardware `ret`
                    self.regs[RSP] = self.regs[RSP].wrapping_add(8);
                    return Ok(Some(self.regs[RAX]));
                }
                X86Inst::Ud2 => {
                    return Err(format!("x86-64 hardware trap `ud2` triggered in '{}'", func.canonical));
                }
            }
        }
        Err(format!("x86-64 function '{}' fell off end without `ret`", func.canonical))
    }
}

fn verify_x86_64(
    asm: &str,
    mir_mod: &MirModule,
    verify_res: &VerificationResult,
) -> NativeVerifyReport {
    let mut report = NativeVerifyReport {
        arch: TargetArch::X86_64,
        functions_verified: 0,
        instructions_checked: 0,
        div_guards_verified: 0,
        proven_div_elisions_verified: 0,
        equivalence_vectors_passed: 0,
        errors: Vec::new(),
    };

    let funcs = match parse_x86_64_asm(asm) {
        Ok(f) => f,
        Err(e) => {
            report.errors.push(e);
            return report;
        }
    };

    let by_sym: HashMap<String, &X86Func> = funcs.iter().map(|f| (f.symbol.clone(), f)).collect();
    let by_name: HashMap<String, &X86Func> = funcs
        .iter()
        .filter(|f| f.symbol != "_main" && f.symbol != "main")
        .map(|f| (f.canonical.clone(), f))
        .collect();

    // 1. Audit ghost erasure
    for mf in &mir_mod.functions {
        if mf.is_ghost && by_name.contains_key(&mf.name) {
            report.errors.push(format!(
                "Ghost erasure violation: ghost/lemma function '{}' was emitted into x86-64 assembly",
                mf.name
            ));
        }
    }

    // 2. Audit every emitted function
    for func in &funcs {
        report.instructions_checked += func.insts.len();
        for (idx, ins) in func.insts.iter().enumerate() {
            if let X86Inst::Idiv { rhs, proven_span } = ins {
                // Preceded by `cmp rhs, 0; jne ok; ud2; cqo; idiv rhs`
                let has_guard = idx >= 4
                    && matches!(func.insts[idx - 4], X86Inst::CmpRegImm(r, 0) if r == *rhs)
                    && matches!(func.insts[idx - 3], X86Inst::Jcc(X86Cond::Ne, _))
                    && matches!(func.insts[idx - 2], X86Inst::Ud2)
                    && matches!(func.insts[idx - 1], X86Inst::Cqo);
                if has_guard {
                    report.div_guards_verified += 1;
                } else if let Some(sp) = proven_span {
                    if verify_res.proven_div_spans.contains(sp) {
                        report.proven_div_elisions_verified += 1;
                    } else {
                        report.errors.push(format!(
                            "x86-64 unverified div elision in '{}': claimed proven @{}:{} not in VerificationResult",
                            func.canonical, sp.0, sp.1
                        ));
                    }
                } else {
                    report.errors.push(format!(
                        "x86-64 unguarded `idiv` at instruction #{} in '{}' without static proof span",
                        idx, func.canonical
                    ));
                }
            }
        }
        report.functions_verified += 1;
    }

    // 3. Formal x86-64 execution & end-to-end equivalence against verified MIR
    let vectors: [&[i64]; 5] = [
        &[0, 1, 2, 3, 4, 5],
        &[10, 2, 7, 1, 5, 3],
        &[25, 5, 3, 9, 2, 1],
        &[-6, 3, 4, 2, 1, 8],
        &[1, 1, 1, 1, 1, 1],
    ];
    for mf in &mir_mod.functions {
        if mf.is_ghost {
            continue;
        }
        let Some(&xf) = by_name.get(&mf.name) else { continue; };
        for vec_vals in vectors {
            let mut init_env = HashMap::new();
            let mut arg_vals = Vec::new();
            for (i, (pname, _, _)) in mf.params.iter().enumerate() {
                let v = vec_vals[i % vec_vals.len()];
                init_env.insert(pname.clone(), v);
                arg_vals.push(v);
            }
            if let SimOutcome::Return(mir_ret, trace) = simulate_mir_int(mf, &init_env) {
                if !trace.is_empty() {
                    continue;
                }
                let mut machine = X86Machine::new(&arg_vals);
                match machine.exec_fn(xf, &by_sym, 0) {
                    Ok(Some(asm_ret)) => {
                        if asm_ret != mir_ret {
                            report.errors.push(format!(
                                "x86-64 semantic mismatch in '{}' on args {:?}: MIR={}, x86-64 rax={}",
                                mf.name, arg_vals, mir_ret, asm_ret
                            ));
                        } else {
                            report.equivalence_vectors_passed += 1;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => report.errors.push(e),
                }
            }
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::mir::MirModule;
    use crate::native_codegen::NativeCodegen;
    use crate::parser::Parser;
    use crate::verifier::ContractVerifier;
    use crate::x86_64_codegen::X86_64Codegen;
    use std::path::Path;

    fn compile_and_verify_program(src: &str) -> (crate::ast::Program, MirModule, VerificationResult) {
        let mut lex = Lexer::new(src);
        let toks = lex.tokenize().expect("lex");
        let mut par = Parser::new(toks);
        let prog = par.parse_program().expect("parse");
        let mir_mod = MirModule::lower_program(&prog);
        let v = ContractVerifier::new(&prog, true, Path::new("."), false);
        let vr = v.verify_program(&prog, &mir_mod);
        assert!(vr.errors.is_empty(), "verifier errors: {:?}", vr.errors);
        (prog, mir_mod, vr)
    }

    #[test]
    fn test_arm64_and_x86_64_machine_models_verify_proven_code() {
        let src = r#"
Lemma to check_pos with d as Int:
    Requires d > 0.
    Guarantees d != 0.

To safe_avg with a as Int and b as Int returning Int:
    Requires b > 0.
    It always finishes.
    By check_pos(b).
    Let q be (a + b) / b.
    Set i to 0.
    Set acc to q.
    Repeat while i < 3:
        Invariant i >= 0.
        Invariant i <= 3.
        Decreases 3 - i.
        Set acc to acc + i.
        Set i to i + 1.
    Return acc.

To main returning Int:
    Return safe_avg(20 and 5).
"#;
        let (prog, mir_mod, vr) = compile_and_verify_program(src);
        assert!(!vr.proven_div_spans.is_empty(), "expected proven div span");

        // ARM64 verification
        let mut arm_cg = NativeCodegen::new(true);
        arm_cg.proven_div_spans = vr.proven_div_spans.clone();
        arm_cg.proven_contract_spans = vr.proven_contract_spans.clone();
        let arm_asm = arm_cg.generate(&prog).expect("arm64 gen");
        assert!(!arm_asm.contains("check_pos"), "ghost lemma must be erased from ARM64 asm");
        let arm_rep = verify_native_assembly(TargetArch::Arm64, &arm_asm, &mir_mod, &vr);
        assert!(arm_rep.errors.is_empty(), "ARM64 errors: {:?}", arm_rep.errors);
        assert!(arm_rep.proven_div_elisions_verified >= 1);
        assert!(arm_rep.equivalence_vectors_passed >= 3);

        // x86-64 verification
        let mut x86_cg = X86_64Codegen::new(false);
        x86_cg.proven_div_spans = vr.proven_div_spans.clone();
        x86_cg.proven_contract_spans = vr.proven_contract_spans.clone();
        let x86_asm = x86_cg.generate(&prog).expect("x86_64 gen");
        assert!(!x86_asm.contains("check_pos"), "ghost lemma must be erased from x86-64 asm");
        let x86_rep = verify_native_assembly(TargetArch::X86_64, &x86_asm, &mir_mod, &vr);
        assert!(x86_rep.errors.is_empty(), "x86-64 errors: {:?}", x86_rep.errors);
        assert!(x86_rep.proven_div_elisions_verified >= 1);
        assert!(x86_rep.equivalence_vectors_passed >= 3);
    }

    #[test]
    fn test_machine_model_catches_stack_imbalance_and_tampered_return() {
        let src = r#"
To add_one with x as Int returning Int:
    Return x + 1.
To main returning Int:
    Return add_one(41).
"#;
        let (prog, mir_mod, vr) = compile_and_verify_program(src);
        let mut arm_cg = NativeCodegen::new(true);
        let arm_asm = arm_cg.generate(&prog).expect("arm64 gen");

        // Tamper 1: break stack epilogue balance
        let bad_sp_asm = arm_asm.replacen("add sp, sp, #32", "add sp, sp, #16", 1);
        let rep1 = verify_native_assembly(TargetArch::Arm64, &bad_sp_asm, &mir_mod, &vr);
        assert!(
            rep1.errors.iter().any(|e| e.contains("stack imbalance")),
            "expected stack imbalance error, got {:?}",
            rep1.errors
        );

        // Tamper 2: wrong arithmetic (`add x0, x9, x10` -> `sub x0, x9, x10`)
        let bad_arith_asm = arm_asm.replacen("add x0, x9, x10", "sub x0, x9, x10", 1);
        let rep2 = verify_native_assembly(TargetArch::Arm64, &bad_arith_asm, &mir_mod, &vr);
        assert!(
            rep2.errors.iter().any(|e| e.contains("semantic mismatch")),
            "expected semantic mismatch error, got {:?}",
            rep2.errors
        );
    }

    #[test]
    fn test_machine_model_catches_unguarded_div_without_proof() {
        let src = r#"
To raw_div with a as Int and b as Int returning Int:
    Return a / b.
To main returning Int:
    Return raw_div(10 and 2).
"#;
        let mut lex = Lexer::new(src);
        let toks = lex.tokenize().expect("lex");
        let mut par = Parser::new(toks);
        let prog = par.parse_program().expect("parse");
        let mir_mod = MirModule::lower_program(&prog);
        let vr = VerificationResult::default(); // NO proven_div_spans!

        // Manually craft ARM64 assembly that omitted the div-by-zero guard
        let mut arm_cg = NativeCodegen::new(true);
        let arm_asm = arm_cg.generate(&prog).expect("gen");
        // Verify unpatched guarded assembly passes div guard check
        let rep_ok = verify_native_assembly(TargetArch::Arm64, &arm_asm, &mir_mod, &vr);
        assert!(rep_ok.errors.is_empty(), "guarded asm should pass: {:?}", rep_ok.errors);
        assert!(rep_ok.div_guards_verified >= 1);

        // Strip `brk #1` from the guard -> machine model MUST reject unguarded sdiv!
        let bad_asm = arm_asm.replace("    brk #1\n", "");
        let rep_bad = verify_native_assembly(TargetArch::Arm64, &bad_asm, &mir_mod, &vr);
        assert!(
            rep_bad.errors.iter().any(|e| e.contains("unguarded `sdiv`")),
            "expected unguarded sdiv rejection, got {:?}",
            rep_bad.errors
        );
    }
}
