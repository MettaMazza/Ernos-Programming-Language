---
name: ernos-contracts
description: Author statically verified ErnosPlain code with contracts (`requires`, `ensures`, `old`, `invariant`, `decreases`, `assert`), ghost lemmas (`ghost`, `lemma`, `by`), quantifiers (`forall`/`exists`), totality (`total` / `It always finishes.`), zero-GC ownership (`nogc` / `Without GC.`), proof-kernel auditing (`--check-proofs`), native machine-model verification (`--verify-native`), and typed-hole agent synthesis.
---

# ErnosPlain Contracts, Proof Kernel, Ownership & Verification Skill

Use this skill whenever writing, auditing, or repairing verified ErnosPlain programs (`--verify`, `--check-proofs`, `--check-overflow`, `--no-axioms`, `--verify-native`, `--no-gc`) or diagnosing `E0037`, `E0050`–`E0059` errors.

## 1. Verification, Proof & Ownership Syntax (Classic & Fluid Prose)

| Concept | Classic Syntax | Fluid English Prose |
|---|---|---|
| Precondition | `requires b > 0` | `It requires that b > 0.` / `Given that b > 0.` |
| Postcondition | `ensures result >= old(x)` | `It guarantees that the result >= the old x.` / `It ensures that ...` |
| Inline assertion | `assert x > 0` / `prove x > 0` | `Assert that x > 0.` / `Prove that x > 0.` |
| Loop invariant | `invariant i >= 0` | `Maintaining i >= 0.` |
| Termination measure | `decreases n - i` | `Decreasing n - i.` |
| Ghost / Lemma | `ghost define ...` / `lemma define pos_sum with ...:` | `Ghost to ...` / `Lemma to pos_sum with ...:` |
| Apply lemma | `by pos_sum(x and y)` | `By pos_sum(x and y).` |
| Ghost local | `ghost set m to hi - lo` | `Ghost let m be hi - lo.` / `Ghost set m to hi - lo.` |
| Universal quantifier | `forall v in xs: v > 0` / `forall i in 0..n: i >= 0` | `for every v in xs satisfies v > 0` |
| Existential quantifier | `exists v in xs: v == target` | `there exists v in xs satisfies v == target` |
| Total function | `total define f with x:` | `Total to f with x:` or body statement `It always finishes.` / `always finishes` / `never crashes` |
| Zero-GC function | `nogc define f with x:` | `Without GC.` inside function body (or CLI `--no-gc`) |
| Trusted FFI axiom | `trusted external define c_fn with x as Int returning Int:` followed by `requires`/`ensures` | Same (`trusted` prefix before `external define`) |
| Typed hole | `?`, `???`, `todo`, `todo("hint")` | `to be decided` |

> **Localized Verification Prose**: `It requires`, `It guarantees`, `Maintaining`, `Decreasing`, `It always finishes.`, `Ghost`, `Lemma`, `Assert that`, `By`, `Without GC.`, `for every`, `there exists`, `satisfies`, and `trusted` are localized across all 10 languages in `i18n/languages.json`. Use `ernos to-prose file.ep --lang <code> --verify` to inspect the exact phrases for any target language.

## 2. Error Code Playbook (`E0037`, `E0050`–`E0059`)

| Code | Meaning | How to Fix |
|---|---|---|
| `E0037` | Exclusive `mut borrow` aliasing conflict or mutation through immutable `borrow` | Ensure at most one `mut borrow` is live at a time (no simultaneous `borrow` + `mut borrow` or double `mut borrow` of the same owner), and change immutable `borrow` parameters to `mut borrow` before mutating. |
| `E0050` | Unresolved typed hole (`?`, `todo`, `to be decided`) | Read `holes[]` in `--diag-format=json` (`expected_type`, `locals`, `contracts`, `hint`) and replace the hole with an expression matching the type and contracts. |
| `E0051` | Call site statically violates callee `requires` | Fix the caller's argument or guard the call with an `if` matching the callee's precondition. |
| `E0052` | Return path statically violates `ensures` (including `old(x)` relations) | Fix the function body or adjust the postcondition to reflect the true invariant. |
| `E0053` | Loop invariant statically violated on entry or inductive iteration step | Establish the invariant before entering `repeat while` and ensure every branch of the loop body preserves it. |
| `E0054` | Strict `--verify` mode: obligation (contract, `assert`, quantifier, or inductive loop step) is neither proven nor refuted | Add an explicit `requires` precondition, `lemma` + `By <lemma>(...)`, branch guard (`if b > 0:`), or loop `invariant` (`Maintaining ...`), enable `--smt=auto`, or compile without `--verify` to rely on runtime checks. |
| `E0055` | Missing or non-decreasing `decreases` measure in a `total` loop or direct/mutually recursive SCC cycle | Add `decreases <expr>` / `Decreasing <expr>.` inside every loop (and decreasing parameters across direct or mutual recursion cycles) where `<expr>` stays `>= 0` and strictly drops each step. |
| `E0056` | Totality, ghost-separation, or `--no-axioms` violation (hole in total fn, unproven `/`/`%` divisor, calling non-total fn, untrusted FFI, impure builtin, calling a `ghost`/`lemma` function from runtime code, or body-less lemma / `trusted external` under `--no-axioms`) | Prove divisor `!= 0`, mark helpers `total`, wrap pure C FFI as `trusted external define`, provide a proof body for lemmas under `--no-axioms`, or invoke `ghost`/`lemma` helpers only via `By <lemma>(...).` or inside another `ghost`/`lemma`. |
| `E0057` | Signed 64-bit integer overflow (`--check-overflow`) statically refuted or unproven under `--verify --check-overflow` | Bound operands with `requires` / `invariant` / branch guards so the result provably fits within `[i64::MIN, i64::MAX]`, or compile without `--verify` to trap at runtime via `ep_checked_*` / hardware `brk #3` / `ud2`. |
| `E0058` | Zero-GC linear/affine ownership violation (use-after-move, double-move, returning local borrow, or async/spawn/channel in `nogc` / `--no-gc` mode) | Pass owned `List`/`Map`/struct/enum values by `borrow` / `mut borrow`, avoid reusing moved variables, and never return a local borrow. |
| `E0059` | Zero-GC static leak-freedom violation (discarded fresh heap allocation or temporary allocation passed directly to a non-consuming builtin) | Bind fresh heap allocations (`create_list()`, `create_map()`, `create Struct`, `concat(...)`, etc.) to an owned local variable so deterministic RAII drops them at scope exit. |

## 3. Patterns That Trigger Static Proofs & Check Elision

### Bounds-Check Elision (`get_list` / `set_list`)
The verifier elides runtime bounds checks (`/* bounds proven statically */`) whenever it can prove both `i >= 0` and `i < length_list(xs)`:
```ernos
Total to sum_all with xs as List of Int returning Int:
    It guarantees that the result >= 0.
    Set total to 0.
    Set i to 0.
    While i < length_list(xs):
        Maintaining i >= 0.
        Maintaining total >= 0.
        Decreasing length_list(xs) - i.
        Set v to get_list(xs and i).   # bounds check elided!
        If v > 0:
            Set total to total + v.
        Set i to i + 1.
    Return total.
```

### Non-Zero Division Elision (`ep_div_nonzero` / `ep_mod_nonzero`)
Prove the divisor is non-zero via `requires` or an enclosing `if`:
```ernos
Total to safe_div with a as Int and b as Int returning Int:
    It requires that b > 0.
    It guarantees that the result >= 0.
    If a >= 0:
        Return a / b.   # uses ep_div_nonzero!
    Return 0.
```

### Entry-State Postconditions (`old(...)` / `the old ...`)
```ernos
Total to deposit with balance as Int and amount as Int returning Int:
    It requires that balance >= 0.
    It requires that amount > 0.
    It guarantees that the result > the old balance.
    Return balance + amount.
```

### Opaque Modular Contracts & Cache Soundness
- Callers only see a callee's `requires` / `ensures` / `total` / `ghost` / `nogc` / `trusted` interface — **never** its body.
- If a caller depends on a helper returning a positive number, declare `It guarantees that the result >= 1.` on the helper!
- Editing the helper's body without changing its contracts hits the `.ernos_cache/verify/` cache on callers (`cache_hits` in `--verify-report`).
- Weakening a helper's `ensures` automatically invalidates every caller's cache key and re-checks them. Pass `--no-verify-cache` to force cold verification.

### Ghost Lemmas, Quantifiers & Inductive Binary Search
```ernos
Lemma to positive_add with a as Int and b as Int:
    It requires that a > 0.
    It requires that b > 0.
    It guarantees that a + b > 0.

Total to binary_search with xs as List of Int and target as Int returning Int:
    It requires that length_list(xs) >= 1.
    It guarantees that the result >= -1.
    Set lo to 0.
    Set hi to length_list(xs) - 1.
    While lo <= hi:
        Maintaining lo >= 0.
        Maintaining hi < length_list(xs).
        Decreasing hi - lo.
        Set mid to lo + (hi - lo) / 2.
        Set v to get_list(xs and mid).   # bounds check elided!
        If v == target:
            Return mid.
        If v < target:
            Set lo to mid + 1.
        Else:
            Set hi to mid - 1.
    Return -1.

Total to first_ratio with xs as List of Int returning Int:
    It requires that length_list(xs) >= 1.
    It requires that for every v in xs satisfies v > 0.
    It guarantees that the result >= 0.
    Set first to get_list(xs and 0).
    Ghost let witness be first.          # erased in compiled output
    By positive_add(first and 1).        # erased; discharges proof obligation
    Assert that first + 1 > 0.           # proven statically & elided
    Return 100 / first.                  # proven non-zero -> ep_div_nonzero
```

### Zero-GC Deterministic Ownership (`--no-gc` / `Without GC.`)
```ernos
To sum_deterministic returning Int:
    Without GC.
    Set xs to [10, 20, 30].
    Set m to {"k": 5}.
    Return get_list(xs and 0) + map_get_val(m and "k").
    # 0 GC roots; xs and m are deterministically freed via ep_nogc_drop_*!
```
- Compile with `ernos --no-gc --verify --asan file.ep` (or `epc --no-gc --verify --asan file.ep`) to verify zero GC roots, exclusive `mut borrow` (`E0037`), linear/affine ownership (`E0058`), static leak-freedom (`E0059`), deep recursive RAII destructors (`ep_nogc_drop_struct_*`, `ep_nogc_drop_enum_*`, `ep_nogc_drop_list_deep`, `ep_nogc_drop_map_deep`, `ep_nogc_drop_str`, `ep_nogc_drop_closure`, `ep_nogc_drop_cell`), and exit-time `ep_nogc_assert_zero_leaks()`.

### Proof Kernel, MIR Validation, Overflow Auditing & Formal Native Verification (Both `ernos` & `epc`)
```bash
ernos --verify --check-proofs --emit-proofs --check-overflow --no-axioms app.ep
epc   --verify --check-proofs --emit-proofs --check-overflow --no-axioms app.ep
ernos --verify --emit-mir-opt app.ep                      # validate proof-carrying MIR opts (also epc)
ernos --verify --emit-smt --smt=auto app.ep               # SMT-LIB2 export + optional z3/cvc5 (also epc)
ernos --native --verify --verify-native --check-overflow app.ep  # ARM64/x86-64 MachineModel (also epc)
```

### Trusted FFI Boundary
```ernos
trusted external define c_clamp with x as Int and hi as Int returning Int:
    requires hi > 0
    ensures result >= 0
```
Only mark an `external define` as `trusted` after verifying that the underlying C function terminates and honors its `ensures` whenever `requires` holds.

## 4. Recommended Agent Synthesis Loop

1. Stub complex functions with `requires` / `ensures` contracts and `todo("...")` holes.
2. Run `ernos --check --diag-format=json file.ep`.
3. Parse `holes[]` to get exact `expected_type`, `locals`, and `contracts`.
4. Fill in each hole and run `ernos --verify --check-proofs --verify-report --diag-format=json file.ep`.
5. Iterate until `"ok": true`, zero diagnostics, `ProofKernel` passes 100% of certificates, and expected `bounds_checks_elided` / `div_checks_elided` counts match.
6. Confirm parity with the self-hosted compiler: `epc --verify --check file.ep` (and `--no-gc --asan` for zero-GC programs).
