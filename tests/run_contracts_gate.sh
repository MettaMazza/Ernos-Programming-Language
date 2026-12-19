#!/usr/bin/env bash
set -euo pipefail

# ErnosPlain Contracts, Totality, MIR, Typed Holes, Bounds Elision & Verification Gate
# Tests BOTH the Rust compiler (./target/release/ernos) AND the self-hosted compiler (./epc).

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

TMPDIR_GATE="$(mktemp -d)"
trap 'rm -rf "$TMPDIR_GATE"' EXIT

PASS=0
FAIL=0
pass() { echo "  PASS: $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL: $1"; FAIL=$((FAIL + 1)); }

echo "=== ErnosPlain Contracts, Totality, MIR & Verification Gate ==="

# ----------------------------------------------------------------------------
# 1. Plain-English prose contracts + bounds/div/ensures elision (ernos & epc)
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/prose_ok.ep" << 'EOF'
Total to sum_list with xs as List of Int returning Int:
    It requires that length_list(xs) >= 1.
    It guarantees that the result >= 0.
    Set total to 0.
    Set i to 0.
    While i < length_list(xs):
        Maintaining i >= 0.
        Maintaining total >= 0.
        Decreasing length_list(xs) - i.
        Set v to get_list(xs and i).
        If v > 0:
            Set total to total + v.
        Set i to i + 1.
    Return total.

To safe_div with a as Int and b as Int returning Int:
    It requires that b > 0.
    It guarantees that the result >= 0.
    If a >= 0:
        Return a / b.
    Return 0.

To inc_pos with x as Int returning Int:
    It requires that x >= 0.
    It guarantees that the result >= the old x.
    Return x + 1.

To main:
    Set nums to [10, 20, 30].
    Say sum_list(nums).
    Say safe_div(42 and 7).
    Say inc_pos(5).
    Return 0.
EOF

if "$ERNOS" --verify --verify-report --no-verify-cache "$TMPDIR_GATE/prose_ok.ep" > "$TMPDIR_GATE/ernos_ok.out" 2>&1; then
    out="$("$TMPDIR_GATE/prose_ok")"
    if [[ "$out" == $'60\n6\n6' ]] \
        && grep -q "/\* bounds proven statically \*/" "$TMPDIR_GATE/prose_ok_compiled.c" \
        && grep -q "ep_div_nonzero" "$TMPDIR_GATE/prose_ok_compiled.c" \
        && grep -q "/\* ensures proven statically" "$TMPDIR_GATE/prose_ok_compiled.c"; then
        pass "[ernos] plain-English prose contracts + bounds/div/ensures elision + exec"
    else
        fail "[ernos] missing expected output or check elision markers"
    fi
else
    cat "$TMPDIR_GATE/ernos_ok.out"
    fail "[ernos] prose_ok.ep failed --verify"
fi

rm -f "$TMPDIR_GATE/prose_ok" "$TMPDIR_GATE/prose_ok_compiled.c"
if "$EPC" --verify --verify-report "$TMPDIR_GATE/prose_ok.ep" > "$TMPDIR_GATE/epc_ok.out" 2>&1; then
    out="$("$TMPDIR_GATE/prose_ok")"
    if [[ "$out" == $'60\n6\n6' ]] \
        && grep -q "/\* bounds proven statically \*/" "$TMPDIR_GATE/prose_ok_compiled.c" \
        && grep -q "ep_div_nonzero" "$TMPDIR_GATE/prose_ok_compiled.c" \
        && grep -q "/\* ensures proven statically" "$TMPDIR_GATE/prose_ok_compiled.c"; then
        pass "[epc]   plain-English prose contracts + bounds/div/ensures elision + exec"
    else
        fail "[epc]   missing expected output or check elision markers"
    fi
else
    cat "$TMPDIR_GATE/epc_ok.out"
    fail "[epc]   prose_ok.ep failed --verify"
fi

# ----------------------------------------------------------------------------
# 2. --emit-mir CFG lowering
# ----------------------------------------------------------------------------
if "$ERNOS" --emit-mir "$TMPDIR_GATE/prose_ok.ep" > "$TMPDIR_GATE/mir.out" 2>&1 \
    && grep -q "total fn sum_list" "$TMPDIR_GATE/mir.out" \
    && grep -q "check_bounds(xs, i)" "$TMPDIR_GATE/mir.out" \
    && grep -q "check_nonzero(b)" "$TMPDIR_GATE/mir.out"; then
    pass "[ernos] --emit-mir outputs typed CFG with obligations"
else
    fail "[ernos] --emit-mir missing expected MIR output"
fi

# ----------------------------------------------------------------------------
# 3. Statically violated requires (E0051) & ensures with old(x) (E0052)
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/bad_req.ep" << 'EOF'
To need_pos with x as Int returning Int:
    It requires that x > 0.
    Return x.
To main:
    Say need_pos(0).
    Return 0.
EOF

cat > "$TMPDIR_GATE/bad_ens.ep" << 'EOF'
To shrink with x as Int returning Int:
    It requires that x >= 10.
    It guarantees that the result >= the old x.
    Set x to x - 5.
    Return x.
To main:
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    if ! "$bin" --check "$TMPDIR_GATE/bad_req.ep" > "$TMPDIR_GATE/br.out" 2>&1 && grep -q "E0051" "$TMPDIR_GATE/br.out"; then
        pass "[$tool_name] statically refutes bad requires (E0051)"
    else
        fail "[$tool_name] did not report E0051 for bad_req.ep"
    fi
    if ! "$bin" --check "$TMPDIR_GATE/bad_ens.ep" > "$TMPDIR_GATE/be.out" 2>&1 && grep -q "E0052" "$TMPDIR_GATE/be.out"; then
        pass "[$tool_name] statically refutes bad ensures with old(x) (E0052)"
    else
        fail "[$tool_name] did not report E0052 for bad_ens.ep"
    fi
done

# ----------------------------------------------------------------------------
# 4. Strict --verify rejects unproven obligations (E0054)
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/unproven.ep" << 'EOF'
To need_pos with x as Int returning Int:
    It requires that x > 0.
    Return x.
To forward with y as Int returning Int:
    Return need_pos(y).
To main:
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    if ! "$bin" --verify --check "$TMPDIR_GATE/unproven.ep" > "$TMPDIR_GATE/unp.out" 2>&1 && grep -q "E0054" "$TMPDIR_GATE/unp.out"; then
        pass "[$tool_name] strict --verify rejects unproven call obligation (E0054)"
    else
        fail "[$tool_name] did not report E0054 for unproven.ep"
    fi
done

# ----------------------------------------------------------------------------
# 5. Totality rules (E0055 missing decreases, E0056 untrusted FFI / div0) + trusted FFI
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/bad_tot_loop.ep" << 'EOF'
Total to spin with n as Int returning Int:
    While n > 0:
        Set n to n - 1.
    Return n.
To main:
    Return 0.
EOF

cat > "$TMPDIR_GATE/bad_tot_ffi.ep" << 'EOF'
external define c_untrusted with x as Int returning Int
Total to call_it with x as Int returning Int:
    Return c_untrusted(x).
To main:
    Return 0.
EOF

cat > "$TMPDIR_GATE/good_trusted_ffi.ep" << 'EOF'
trusted external define c_nonzero with x as Int returning Int:
    requires x >= 0
    ensures result >= 1
Total to use_it with x as Int returning Int:
    It requires that x >= 0.
    Set d to c_nonzero(x).
    Return 100 / d.
To main:
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    if ! "$bin" --check "$TMPDIR_GATE/bad_tot_loop.ep" > "$TMPDIR_GATE/btl.out" 2>&1 && grep -q "E0055" "$TMPDIR_GATE/btl.out"; then
        pass "[$tool_name] rejects total loop without decreases (E0055)"
    else
        fail "[$tool_name] did not report E0055"
    fi
    if ! "$bin" --check "$TMPDIR_GATE/bad_tot_ffi.ep" > "$TMPDIR_GATE/btf.out" 2>&1 && grep -q "E0056" "$TMPDIR_GATE/btf.out"; then
        pass "[$tool_name] rejects total call to untrusted FFI (E0056)"
    else
        fail "[$tool_name] did not report E0056 for untrusted FFI"
    fi
    if "$bin" --verify --check "$TMPDIR_GATE/good_trusted_ffi.ep" > "$TMPDIR_GATE/gtf.out" 2>&1; then
        pass "[$tool_name] accepts trusted external define with contracts in total fn"
    else
        cat "$TMPDIR_GATE/gtf.out"
        fail "[$tool_name] rejected good_trusted_ffi.ep"
    fi
done

# ----------------------------------------------------------------------------
# 6. Typed holes (E0050) + machine-readable JSON diagnostics
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/hole.ep" << 'EOF'
To compute with n as Int returning Int:
    It requires that n > 0.
    It guarantees that the result > 0.
    Set x to todo("implement formula").
    Return x.
To main:
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    set +e
    "$bin" --check --diag-format=json "$TMPDIR_GATE/hole.ep" > "$TMPDIR_GATE/hole_${tool_name}.json" 2>&1
    rc=$?
    set -e
    if [[ $rc -ne 0 ]] && python3 -c '
import json, sys
d = json.load(open(sys.argv[1]))
assert d["schema_version"] == 1
assert d["ok"] is False
assert len(d["holes"]) == 1
assert d["holes"][0]["hint"] == "implement formula"
assert any(x["code"] == "E0050" for x in d["diagnostics"])
' "$TMPDIR_GATE/hole_${tool_name}.json"; then
        pass "[$tool_name] typed hole emits valid E0050 JSON diagnostics"
    else
        cat "$TMPDIR_GATE/hole_${tool_name}.json"
        fail "[$tool_name] typed hole JSON failed"
    fi
done

# ----------------------------------------------------------------------------
# 7. Runtime contract fallback panic on dynamic violation
# ----------------------------------------------------------------------------
cat > "$TMPDIR_GATE/rt_fail.ep" << 'EOF'
To need_pos with x as Int returning Int:
    It requires that x > 0.
    Return x.
To main:
    Set arr to [5, 0].
    Set z to get_list(arr and 1).
    Say need_pos(z).
    Return 0.
EOF

for tool_name in ernos epc; do
    bin="$ERNOS"; [[ "$tool_name" == "epc" ]] && bin="$EPC"
    rm -f "$TMPDIR_GATE/rt_fail" "$TMPDIR_GATE/rt_fail_compiled.c"
    "$bin" "$TMPDIR_GATE/rt_fail.ep" > /dev/null 2>&1
    set +e
    "$TMPDIR_GATE/rt_fail" > "$TMPDIR_GATE/rt.out" 2> "$TMPDIR_GATE/rt.err"
    rc=$?
    set -e
    if [[ $rc -ne 0 ]] && grep -q "Contract Error \[requires\]" "$TMPDIR_GATE/rt.err"; then
        pass "[$tool_name] runtime contract check aborts cleanly with Contract Error [requires]"
    else
        fail "[$tool_name] runtime contract check did not trigger (rc=$rc)"
    fi
done

# ----------------------------------------------------------------------------
# 8. Content-hashed verification cache: hit on body edit, invalidate on contract weaken
# ----------------------------------------------------------------------------
mkdir -p "$TMPDIR_GATE/cache_test"
cat > "$TMPDIR_GATE/cache_test/mod.ep" << 'EOF'
Total to helper with n as Int returning Int:
    It requires that n >= 0.
    It guarantees that the result >= 1.
    Return n + 1.

Total to caller with x as Int returning Int:
    It requires that x >= 0.
    Set h to helper(x).
    Return 100 / h.

To main:
    Say caller(4).
    Return 0.
EOF

"$ERNOS" --verify --check --diag-format=json "$TMPDIR_GATE/cache_test/mod.ep" > "$TMPDIR_GATE/c1.json"
sed -i.bak 's/Return n + 1\./Return n + 2./' "$TMPDIR_GATE/cache_test/mod.ep"
"$ERNOS" --verify --check --diag-format=json "$TMPDIR_GATE/cache_test/mod.ep" > "$TMPDIR_GATE/c2.json"
sed -i.bak 's/the result >= 1\./the result >= 0./; s/Return n + 2\./Return n./' "$TMPDIR_GATE/cache_test/mod.ep"
set +e
"$ERNOS" --verify --check --diag-format=json "$TMPDIR_GATE/cache_test/mod.ep" > "$TMPDIR_GATE/c3.json"
c3_rc=$?
set -e

if python3 -c '
import json, sys
d1 = json.load(open(sys.argv[1]))
d2 = json.load(open(sys.argv[2]))
d3 = json.load(open(sys.argv[3]))
assert d1["ok"] is True and d1["verification"]["cache_hits"] == 0
assert d2["ok"] is True and d2["verification"]["cache_hits"] >= 1
assert d3["ok"] is False and any(x["code"] == "E0056" for x in d3["diagnostics"])
' "$TMPDIR_GATE/c1.json" "$TMPDIR_GATE/c2.json" "$TMPDIR_GATE/c3.json" && [[ $c3_rc -ne 0 ]]; then
    pass "[ernos] opaque verification cache hits on body edit & invalidates on contract weakening"
else
    fail "[ernos] opaque verification cache check failed"
fi

# ----------------------------------------------------------------------------
# 9. All 10 languages to-prose -> re-verify round-trip (ernos & epc)
# ----------------------------------------------------------------------------
LANG_OK=1
for lang in en es zh hi pt fr ar de ja ru; do
    if ! "$ERNOS" to-prose "$TMPDIR_GATE/prose_ok.ep" --lang "$lang" -o "$TMPDIR_GATE/p_${lang}.ep" --verify > /dev/null 2>&1; then
        echo "  [ernos] to-prose failed for lang=$lang"
        LANG_OK=0
    fi
    if ! "$EPC" --verify --check "$TMPDIR_GATE/p_${lang}.ep" > /dev/null 2>&1; then
        echo "  [epc] --verify --check failed for lang=$lang"
        LANG_OK=0
    fi
    if ! "$EPC" to-prose "$TMPDIR_GATE/prose_ok.ep" --lang "$lang" -o "$TMPDIR_GATE/epc_p_${lang}.ep" --verify > /dev/null 2>&1; then
        echo "  [epc] to-prose failed for lang=$lang"
        LANG_OK=0
    fi
done
if [[ $LANG_OK -eq 1 ]]; then
    pass "[both]  all 10 languages round-trip contracted prose under --verify"
else
    fail "[both]  10-language contracted prose round-trip failed"
fi

echo ""
echo "=== Contracts Gate Summary: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
