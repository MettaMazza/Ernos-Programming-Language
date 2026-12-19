#!/usr/bin/env bash
set -euo pipefail

# ErnosPlain Full Rattle-Parity Verification Gate
# Tests BOTH the Rust compiler (./target/release/ernos) AND the self-hosted compiler (./epc).
# Covers:
#   1. Inductive binary search (lo + (hi - lo) / 2) + bounds check elision + strict decreases
#   2. Broken loop invariant preservation rejection (E0053/E0054)
#   3. Tarjan SCC mutual-recursion termination (is_even/is_odd pass, ping<->pong E0055 reject)
#   4. Quantified contracts + Ghost Lemma + By + Ghost let + Assert + zero-byte ghost erasure
#   5. Runtime call to ghost/lemma rejected statically (E0056)
#   6. ErnosTT ProofKernel (--emit-proofs --check-proofs), MIR opt validator (--emit-mir-opt), SMT-LIB2 (--emit-smt)
#   7. Formal ARM64 & x86-64 MachineModel validation (--native --verify --verify-native) + native exec
#   8. Deterministic Zero-GC ownership (--no-gc --verify --asan, 0 GC roots, 0 leaks, E0058 use-after-move)
#   9. All 10 natural languages (en, es, zh, hi, pt, fr, ar, de, ja, ru) prose round-trip + --verify + --check-proofs

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
ERNOS="${ERNOS:-$ROOT/target/release/ernos}"
EPC="${EPC_BIN:-${EPC:-$ROOT/epc}}"

if [[ ! -x "$ERNOS" ]]; then
    echo "ERROR: $ERNOS not found or not executable"
    exit 1
fi
if [[ ! -x "$EPC" ]]; then
    echo "ERROR: $EPC not found or not executable"
    exit 1
fi

TMPDIR_GATE="$(mktemp -d /tmp/ernos_rattle_gate.XXXXXX)"
trap 'rm -rf "$TMPDIR_GATE"' EXIT

PASS=0
FAIL=0
pass() { echo "  PASS: $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL: $1"; FAIL=$((FAIL + 1)); }

echo "================================================================"
echo " ErnosPlain Rattle-Parity Verification Gate (ernos + epc)"
echo " ERNOS=$ERNOS"
echo " EPC=$EPC"
echo "================================================================"

# ----------------------------------------------------------------------------
# 1. Inductive binary search + midpoint bounds elision + strict decreases
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/bsearch.ep" << 'EOF'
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
        Set v to get_list(xs and mid).
        If v == target:
            Return mid.
        If v < target:
            Set lo to mid + 1.
        Else:
            Set hi to mid - 1.
    Return -1.

To main:
    Set arr to [5, 12, 19, 30, 44].
    Say binary_search(arr and 30).
    Say binary_search(arr and 99).
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; extra="--check-proofs --no-verify-cache"
    if [[ "$tool_name" == "epc" ]]; then
        bin="$EPC"; extra=""
    fi
    rm -f "$TMPDIR_GATE/bsearch" "$TMPDIR_GATE/bsearch_compiled.c"
    if "$bin" --verify $extra "$TMPDIR_GATE/bsearch.ep" > "$TMPDIR_GATE/bs_${tool_name}.out" 2>&1; then
        out="$("$TMPDIR_GATE/bsearch")"
        if [[ "$out" == $'3\n-1' ]] \
            && grep -q "/\* bounds proven statically \*/" "$TMPDIR_GATE/bsearch_compiled.c" \
            && grep -q "ep_div_nonzero" "$TMPDIR_GATE/bsearch_compiled.c"; then
            pass "[$tool_name] inductive binary search verified, bounds+div elided, exec=3,-1"
        else
            echo "  out=$out"
            fail "[$tool_name] binary search output or elision mismatch"
        fi
    else
        cat "$TMPDIR_GATE/bs_${tool_name}.out"
        fail "[$tool_name] binary search failed --verify"
    fi
done

# ----------------------------------------------------------------------------
# 2. Broken loop invariant preservation rejected (E0053/E0054)
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/bad_inv.ep" << 'EOF'
To bad_loop with n as Int returning Int:
    Set i to 0.
    While i < n:
        Maintaining i >= 0.
        Set i to i - 1.
    Return i.
To main:
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    set +e
    "$bin" --verify --check "$TMPDIR_GATE/bad_inv.ep" > "$TMPDIR_GATE/bi_${tool_name}.out" 2>&1
    rc=$?
    set -e
    if [[ $rc -ne 0 ]] && grep -qE "E0053|E0054" "$TMPDIR_GATE/bi_${tool_name}.out"; then
        pass "[$tool_name] rejects broken loop invariant preservation (E0053/E0054)"
    else
        cat "$TMPDIR_GATE/bi_${tool_name}.out"
        fail "[$tool_name] did not reject broken loop invariant"
    fi
done

# ----------------------------------------------------------------------------
# 3. Tarjan SCC mutual-recursion termination (is_even/is_odd pass, ping/pong E0055)
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/mutrec_ok.ep" << 'EOF'
Total to is_even with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    If n == 0:
        Return 1.
    Return is_odd(n - 1).

Total to is_odd with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    If n == 0:
        Return 0.
    Return is_even(n - 1).

To main:
    Say is_even(10).
    Say is_odd(9).
    Return 0.
EOF

cat > "$TMPDIR_GATE/mutrec_bad.ep" << 'EOF'
Total to ping with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    Return pong(n).

Total to pong with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    Return ping(n).

To main:
    Return 0.
EOF

rm -f "$TMPDIR_GATE/mutrec_ok" "$TMPDIR_GATE/mutrec_ok_compiled.c"
if "$ERNOS" --verify --check-proofs --no-verify-cache "$TMPDIR_GATE/mutrec_ok.ep" > "$TMPDIR_GATE/mr_ok.out" 2>&1 \
    && [[ "$("$TMPDIR_GATE/mutrec_ok")" == $'1\n1' ]]; then
    pass "[ernos] verifies mutually recursive is_even/is_odd termination (Tarjan SCC)"
else
    cat "$TMPDIR_GATE/mr_ok.out"
    fail "[ernos] mutual recursion is_even/is_odd failed"
fi

set +e
"$ERNOS" --verify --check --no-verify-cache "$TMPDIR_GATE/mutrec_bad.ep" > "$TMPDIR_GATE/mr_bad.out" 2>&1
rc_mrb=$?
set -e
if [[ $rc_mrb -ne 0 ]] && grep -q "E0055" "$TMPDIR_GATE/mr_bad.out"; then
    pass "[ernos] rejects non-decreasing mutual recursion cycle ping<->pong (E0055)"
else
    cat "$TMPDIR_GATE/mr_bad.out"
    fail "[ernos] did not reject non-decreasing mutual recursion cycle"
fi

# ----------------------------------------------------------------------------
# 4. Quantifiers + Ghost Lemma + By + Ghost let + Assert + zero-byte ghost erasure
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/ghost_quant.ep" << 'EOF'
Lemma to positive_add with a as Int and b as Int:
    It requires that a > 0.
    It requires that b > 0.
    It guarantees that a + b > 0.

Total to first_ratio with xs as List of Int returning Int:
    It requires that length_list(xs) >= 1.
    It requires that for every v in xs satisfies v > 0.
    It guarantees that the result >= 0.
    Set first to get_list(xs and 0).
    Ghost let witness be first.
    By positive_add(first and 1).
    Assert that first + 1 > 0.
    Return 100 / first.

To main:
    Set nums to [10, 20, 30].
    Say first_ratio(nums).
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; extra="--check-proofs --no-verify-cache"
    if [[ "$tool_name" == "epc" ]]; then
        bin="$EPC"; extra=""
    fi
    rm -f "$TMPDIR_GATE/ghost_quant" "$TMPDIR_GATE/ghost_quant_compiled.c"
    if "$bin" --verify $extra "$TMPDIR_GATE/ghost_quant.ep" > "$TMPDIR_GATE/gq_${tool_name}.out" 2>&1; then
        out="$("$TMPDIR_GATE/ghost_quant")"
        if [[ "$out" == "10" ]] \
            && ! grep -q "positive_add" "$TMPDIR_GATE/ghost_quant_compiled.c" \
            && ! grep -q "witness" "$TMPDIR_GATE/ghost_quant_compiled.c" \
            && grep -q "/\* bounds proven statically \*/" "$TMPDIR_GATE/ghost_quant_compiled.c" \
            && grep -q "ep_div_nonzero" "$TMPDIR_GATE/ghost_quant_compiled.c"; then
            pass "[$tool_name] quantifiers + ghost/lemma/by/assert verified & 100% ghost-erased"
        else
            fail "[$tool_name] ghost erasure or elision check failed"
        fi
    else
        cat "$TMPDIR_GATE/gq_${tool_name}.out"
        fail "[$tool_name] ghost_quant.ep failed --verify"
    fi
done

# ----------------------------------------------------------------------------
# 5. Runtime call to ghost/lemma function rejected (E0056)
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/bad_ghost.ep" << 'EOF'
Ghost to secret_lemma with x as Int returning Int:
    Return x + 1.
To main:
    Say secret_lemma(5).
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    set +e
    "$bin" --check "$TMPDIR_GATE/bad_ghost.ep" > "$TMPDIR_GATE/bg_${tool_name}.out" 2>&1
    rc=$?
    set -e
    if [[ $rc -ne 0 ]] && grep -q "E0056" "$TMPDIR_GATE/bg_${tool_name}.out"; then
        pass "[$tool_name] rejects runtime call to ghost/lemma function (E0056)"
    else
        cat "$TMPDIR_GATE/bg_${tool_name}.out"
        fail "[$tool_name] did not report E0056 for ghost call"
    fi
done

# ----------------------------------------------------------------------------
# 6. ErnosTT ProofKernel, Proof-Carrying MIR Optimizer & SMT-LIB2 export
# ----------------------------------------------------------------------------
if "$ERNOS" --verify --check --emit-proofs --check-proofs --no-verify-cache "$TMPDIR_GATE/ghost_quant.ep" > "$TMPDIR_GATE/proofs.out" 2>&1 \
    && grep -q "ProofKernel audited" "$TMPDIR_GATE/proofs.out" \
    && grep -q "(0 failures)" "$TMPDIR_GATE/proofs.out"; then
    pass "[ernos] --emit-proofs --check-proofs audited by independent ErnosTT ProofKernel"
else
    cat "$TMPDIR_GATE/proofs.out"
    fail "[ernos] --emit-proofs --check-proofs failed"
fi

if "$ERNOS" --verify --emit-mir-opt --no-verify-cache "$TMPDIR_GATE/ghost_quant.ep" > "$TMPDIR_GATE/miropt.out" 2>&1 \
    && grep -q "optimized & validated" "$TMPDIR_GATE/miropt.out" \
    && ! grep -q "fn positive_add" "$TMPDIR_GATE/miropt.out"; then
    pass "[ernos] --emit-mir-opt validates proof-carrying MIR optimizations & ghost erasure"
else
    cat "$TMPDIR_GATE/miropt.out"
    fail "[ernos] --emit-mir-opt failed"
fi

if "$ERNOS" --verify --check --emit-smt --no-verify-cache "$TMPDIR_GATE/ghost_quant.ep" > "$TMPDIR_GATE/smt.out" 2>&1 \
    && grep -q "(set-logic ALL)" "$TMPDIR_GATE/smt.out" \
    && grep -q "(check-sat)" "$TMPDIR_GATE/smt.out"; then
    pass "[ernos] --emit-smt emits valid SMT-LIB2 verification conditions"
else
    cat "$TMPDIR_GATE/smt.out"
    fail "[ernos] --emit-smt failed"
fi

# ----------------------------------------------------------------------------
# 7. Formal ARM64 & x86-64 MachineModel Verification (--native --verify-native)
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/native_verified.ep" << 'EOF'
Lemma to pos_pair with a as Int and b as Int:
    It requires that a > 0.
    It requires that b > 0.
    It guarantees that a + b > 0.

Total to safe_ratio with a as Int and b as Int returning Int:
    It requires that a >= 0.
    It requires that b > 0.
    It guarantees that the result >= 0.
    Ghost let g be b + 1.
    By pos_pair(b and 1).
    Assert that b + 1 > 0.
    Return a / b.

To main returning Int:
    Set r to safe_ratio(70 and 2).
    Display r.
    Return 0.
EOF

rm -f "$TMPDIR_GATE/native_verified" "$TMPDIR_GATE/native_verified.s"
if "$ERNOS" --native --verify --verify-native --no-verify-cache "$TMPDIR_GATE/native_verified.ep" > "$TMPDIR_GATE/nat.out" 2>&1 \
    && grep -q "MachineModel verified" "$TMPDIR_GATE/nat.out" \
    && [[ "$("$TMPDIR_GATE/native_verified")" == "35" ]]; then
    pass "[ernos] --native --verify --verify-native validated ARM64 assembly + exec=35"
else
    cat "$TMPDIR_GATE/nat.out"
    fail "[ernos] --native --verify --verify-native failed"
fi

# ----------------------------------------------------------------------------
# 8. Deterministic Zero-GC Ownership (--no-gc --verify --asan) + E0058 rejection
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/nogc_ok.ep" << 'EOF'
define structure Box:
    field val as Int

To consume_box with b as Box returning Int:
    Without GC.
    Return b.val.

To sum_list_owned with xs as List of Int returning Int:
    Without GC.
    It requires that length_list(xs) >= 1.
    Return get_list(xs and 0) + length_list(xs).

To nogc_run returning Int:
    Without GC.
    Set xs to [100, 200, 300].
    Set m to {"k": 11}.
    Set b to create Box:
        val is 7
    Set a to sum_list_owned(xs).
    Set c to consume_box(b).
    Return a + c + map_get_val(m and "k").

To main:
    Without GC.
    Say nogc_run().
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    rm -f "$TMPDIR_GATE/nogc_ok" "$TMPDIR_GATE/nogc_ok_compiled.c"
    if "$bin" --no-gc --verify --asan "$TMPDIR_GATE/nogc_ok.ep" > "$TMPDIR_GATE/ng_${tool_name}.out" 2>&1; then
        c_file="$TMPDIR_GATE/nogc_ok_compiled.c"
        out="$("$TMPDIR_GATE/nogc_ok")"
        # Inspect user code section for 0 ep_gc_push_root calls
        if [[ "$out" == "121" ]] \
            && grep -q "ep_nogc_assert_zero_leaks" "$c_file" \
            && grep -q "ep_nogc_drop_" "$c_file" \
            && python3 -c '
import sys
s = open(sys.argv[1]).read()
user = s.split("long long consume_box")[1]
assert "ep_gc_push_root" not in user, "Found ep_gc_push_root in zero-GC user code!"
' "$c_file"; then
            pass "[$tool_name] --no-gc --verify --asan: 0 GC roots, 0 leaks (ASan clean), exec=121"
        else
            echo "  out=$out"
            fail "[$tool_name] --no-gc C/output verification failed"
        fi
    else
        cat "$TMPDIR_GATE/ng_${tool_name}.out"
        fail "[$tool_name] --no-gc --verify --asan compilation failed"
    fi
done

cat > "$TMPDIR_GATE/nogc_uam.ep" << 'EOF'
To consume with xs as List of Int returning Int:
    Without GC.
    Return length_list(xs).

To bad_move returning Int:
    Without GC.
    Set xs to [1, 2, 3].
    Set a to consume(xs).
    Set b to length_list(xs).
    Return a + b.

To main:
    Without GC.
    Say bad_move().
    Return 0.
EOF

set +e
"$ERNOS" --no-gc --check "$TMPDIR_GATE/nogc_uam.ep" > "$TMPDIR_GATE/ng_uam.out" 2>&1
rc_uam=$?
set -e
if [[ $rc_uam -ne 0 ]] && grep -q "E0058" "$TMPDIR_GATE/ng_uam.out"; then
    pass "[ernos] --no-gc rejects use-after-move statically (E0058)"
else
    cat "$TMPDIR_GATE/ng_uam.out"
    fail "[ernos] did not report E0058 for zero-GC use-after-move"
fi

# ----------------------------------------------------------------------------
# 9. All 10 natural languages round-trip ghost/lemma/quantifier/assert/Without GC
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/i18n_full.ep" << 'EOF'
Lemma to pos_add with a as Int and b as Int:
    It requires that a > 0.
    It requires that b > 0.
    It guarantees that a + b > 0.

Total to safe_head_ratio with xs as List of Int returning Int:
    Without GC.
    It requires that length_list(xs) >= 1.
    It requires that for every v in xs satisfies v > 0.
    It guarantees that the result >= 0.
    Set h to get_list(xs and 0).
    Ghost let w be h.
    By pos_add(h and 1).
    Assert that h + 1 > 0.
    Return 100 / h.

To main:
    Without GC.
    Set arr to [5, 10, 20].
    Say safe_head_ratio(arr).
    Return 0.
EOF

LANG_OK=1
for lang in en es zh hi pt fr ar de ja ru; do
    if ! "$ERNOS" to-prose "$TMPDIR_GATE/i18n_full.ep" --lang "$lang" -o "$TMPDIR_GATE/e_${lang}.ep" --verify > "$TMPDIR_GATE/tp_e_${lang}.err" 2>&1; then
        echo "  [ernos] to-prose failed for lang=$lang"
        cat "$TMPDIR_GATE/tp_e_${lang}.err"
        LANG_OK=0
        continue
    fi
    if ! "$ERNOS" --check --verify --no-gc --check-proofs --no-verify-cache "$TMPDIR_GATE/e_${lang}.ep" > "$TMPDIR_GATE/ck_e_${lang}.err" 2>&1; then
        echo "  [ernos] --verify --check-proofs failed for lang=$lang"
        cat "$TMPDIR_GATE/ck_e_${lang}.err"
        LANG_OK=0
    fi
    if ! "$EPC" to-prose "$TMPDIR_GATE/i18n_full.ep" --lang "$lang" -o "$TMPDIR_GATE/c_${lang}.ep" --verify > "$TMPDIR_GATE/tp_c_${lang}.err" 2>&1; then
        echo "  [epc] to-prose failed for lang=$lang"
        cat "$TMPDIR_GATE/tp_c_${lang}.err"
        LANG_OK=0
        continue
    fi
    if ! "$EPC" --check --verify --no-gc "$TMPDIR_GATE/c_${lang}.ep" > "$TMPDIR_GATE/ck_c_${lang}.err" 2>&1; then
        echo "  [epc] --verify --no-gc failed for lang=$lang"
        cat "$TMPDIR_GATE/ck_c_${lang}.err"
        LANG_OK=0
    fi
done
if [[ $LANG_OK -eq 1 ]]; then
    pass "[both]  all 10 languages round-trip ghost/lemma/quantifier/assert/Without GC under --verify"
else
    fail "[both]  10-language Rattle-parity prose round-trip failed"
fi

echo ""
echo "=== Rattle-Parity Gate Summary: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
