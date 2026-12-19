---
name: ernos-contracts
description: Author statically verified ErnosPlain code with contracts (`requires`, `ensures`, `old`, `invariant`, `decreases`), totality (`total` / `It always finishes.`), `trusted external define` FFI axioms, bounds-check elision, and typed-hole agent synthesis.
---

# ErnosPlain Contracts, Totality & Verification Skill

Use this skill whenever writing, auditing, or repairing verified ErnosPlain programs (`--verify`) or diagnosing `E0050`–`E0056` errors.

## 1. Contract & Totality Syntax (Classic & Fluid Prose)

| Concept | Classic Syntax | Fluid English Prose |
|---|---|---|
| Precondition | `requires b > 0` | `It requires that b > 0.` / `Given that b > 0.` |
| Postcondition | `ensures result >= old(x)` | `It guarantees that the result >= the old x.` / `It ensures that ...` |
| Loop invariant | `invariant i >= 0` | `Maintaining i >= 0.` |
| Termination measure | `decreases n - i` | `Decreasing n - i.` |
| Total function | `total define f with x:` | `Total to f with x:` or body statement `It always finishes.` / `always finishes` / `never crashes` |
| Trusted FFI axiom | `trusted external define c_fn with x as Int returning Int:` followed by `requires`/`ensures` | Same (`trusted` prefix before `external define`) |
| Typed hole | `?`, `???`, `todo`, `todo("hint")` | `to be decided` |

> **Localized Contracts**: `It requires`, `It guarantees`, `Maintaining`, `Decreasing`, `It always finishes.`, and `trusted` are localized across all 10 languages in `i18n/languages.json`. Use `ernos to-prose file.ep --lang <code>` to inspect the exact phrases for any target language.

## 2. Error Code Playbook (`E0050`–`E0056`)

| Code | Meaning | How to Fix |
|---|---|---|
| `E0050` | Unresolved typed hole (`?`, `todo`, `to be decided`) | Read `holes[]` in `--diag-format=json` (`expected_type`, `locals`, `contracts`, `hint`) and replace the hole with an expression matching the type and contracts. |
| `E0051` | Call site statically violates callee `requires` | Fix the caller's argument or guard the call with an `if` matching the callee's precondition. |
| `E0052` | Return path statically violates `ensures` (including `old(x)` relations) | Fix the function body or adjust the postcondition to reflect the true invariant. |
| `E0053` | Loop invariant statically violated on entry or iteration | Establish the invariant before entering `repeat while` and preserve it in the loop body. |
| `E0054` | Strict `--verify` mode: obligation is neither proven nor refuted | Add an explicit `requires` precondition, branch guard (`if b > 0:`), or loop `invariant` (`Maintaining i >= 0.`), or compile without `--verify` to rely on runtime `ep_contract_fail` checks. |
| `E0055` | Loop inside a `total` function lacks a `decreases` measure | Add `decreases <expr>` / `Decreasing <expr>.` inside the `repeat while` loop body where `<expr>` stays `>= 0` and strictly drops every iteration. |
| `E0056` | Totality violation (hole in total fn, unproven `/`/`%` divisor, calling non-total fn, untrusted FFI, or impure builtin) | Prove divisor `!= 0` (e.g. `requires b > 0` or `if b != 0:`), mark helpers `total`, wrap pure C FFI as `trusted external define` with audited contracts, or remove `total` if I/O is intentional. |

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
- Callers only see a callee's `requires` / `ensures` / `total` / `trusted` interface — **never** its body.
- If a caller depends on a helper returning a positive number, declare `It guarantees that the result >= 1.` on the helper!
- Editing the helper's body without changing its contracts hits the `.ernos_cache/verify/` cache on callers (`cache_hits` in `--verify-report`).
- Weakening a helper's `ensures` automatically invalidates every caller's cache key and re-checks them. Pass `--no-verify-cache` to force cold verification.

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
4. Fill in each hole and run `ernos --verify --verify-report --diag-format=json file.ep`.
5. Iterate until `"ok": true`, zero diagnostics, and expected `bounds_checks_elided` / `div_checks_elided` counts.
6. Confirm parity with the self-hosted compiler: `epc --verify --check file.ep`.
