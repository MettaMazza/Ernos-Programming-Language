#!/usr/bin/env bash
#
# tests/run_to_prose_gate.sh — End-to-end round-trip verification for `ernos to-prose`
#
# Proves that converting classic `.ep` programs into Fluid Prose English v1.1:
#   1. Passes `--verify` (re-parse, AST parity, zero type/borrow/safety regressions)
#   2. Compiles cleanly with BOTH `./target/release/ernos` AND `./epc`
#   3. Produces byte-identical stdout and exit codes to the original classic `.ep`
#   4. Is idempotent (a second pass of `ernos to-prose --verify` also succeeds)
#   5. Supports directory `--dry-run`, `-o <dir>`, `--in-place`, and atomic abort on error
#   6. Can convert the entire ~7,500-line self-hosted compiler (`epc.ep` + modules)
#      into Fluid Prose, compile it, and compile `examples/bakery.ep` with it!
#
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

ERNOS="$ROOT/target/release/ernos"
EPC="$ROOT/epc"

if [ ! -x "$ERNOS" ]; then echo "build Rust compiler first (cargo build --release)"; exit 1; fi
if [ ! -x "$EPC" ]; then echo "build self-hosted compiler first"; exit 1; fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
FAILURES=""

pass_case() {
    echo "  PASS  $1"
    PASS=$((PASS + 1))
}

fail_case() {
    echo "  FAIL  $1 — $2"
    FAIL=$((FAIL + 1))
    FAILURES="$FAILURES  - $1: $2\n"
}

# Round-trip a single runnable .ep file:
#   convert (--verify) -> compile orig (ernos) -> compile prose (ernos + epc) -> diff stdout -> idempotency check
round_trip_file() {
    local SRC="$1"
    local LABEL="$2"
    local CASE_DIR="$WORK/case_$(echo "$LABEL" | tr '/. ' '___')"
    mkdir -p "$CASE_DIR/orig/sub" "$CASE_DIR/prose_r/sub" "$CASE_DIR/prose_e/sub"
    ln -sf "$ROOT/stdlib" "$CASE_DIR/orig/stdlib"
    ln -sf "$ROOT/stdlib" "$CASE_DIR/prose_r/stdlib"
    ln -sf "$ROOT/stdlib" "$CASE_DIR/prose_e/stdlib"
    local BASE
    BASE=$(basename "$SRC" .ep)

    # Copy original alongside sibling ../stdlib symlink so relative imports resolve
    cp "$SRC" "$CASE_DIR/orig/sub/$BASE.ep"

    # 1. Convert original -> prose with --verify (run from ROOT so stdlib/ imports resolve)
    local PROSE_FILE="$CASE_DIR/prose_r/sub/$BASE.ep"
    if ! CONV_OUT=$("$ERNOS" to-prose "$SRC" -o "$PROSE_FILE" --verify 2>&1); then
        fail_case "$LABEL" "to-prose --verify failed: $(echo "$CONV_OUT" | head -n 2 | tr '\n' ' ')"
        return
    fi

    # 2. Idempotency pass: convert the converted prose a second time with --verify
    if ! IDEM_OUT=$("$ERNOS" to-prose "$PROSE_FILE" --dry-run --verify 2>&1); then
        fail_case "$LABEL" "second-pass idempotency failed: $(echo "$IDEM_OUT" | head -n 2 | tr '\n' ' ')"
        return
    fi

    # 3. Compile & run original with ernos (from repo root so stdlib/ imports resolve)
    local ORIG_EP="$CASE_DIR/orig/sub/$BASE.ep"
    if ! (cd "$ROOT" && "$ERNOS" "$ORIG_EP" >"$CASE_DIR/orig/compile.log" 2>&1); then
        fail_case "$LABEL" "original failed to compile with ernos"
        return
    fi
    (cd "$CASE_DIR/orig/sub" && perl -e 'alarm 20; exec @ARGV' "./$BASE" >"$CASE_DIR/orig/run.out" 2>"$CASE_DIR/orig/run.err")
    local ORIG_RC=$?

    # 4. Compile & run converted prose with ernos
    if ! (cd "$ROOT" && "$ERNOS" "$PROSE_FILE" >"$CASE_DIR/prose_r/compile.log" 2>&1); then
        fail_case "$LABEL" "prose failed to compile with ernos: $(tail -n 3 "$CASE_DIR/prose_r/compile.log" | tr '\n' ' ')"
        return
    fi
    (cd "$CASE_DIR/prose_r/sub" && perl -e 'alarm 20; exec @ARGV' "./$BASE" >"$CASE_DIR/prose_r/run.out" 2>"$CASE_DIR/prose_r/run.err")
    local PROSE_R_RC=$?

    if [ "$ORIG_RC" -ne "$PROSE_R_RC" ] || ! diff -q "$CASE_DIR/orig/run.out" "$CASE_DIR/prose_r/run.out" >/dev/null; then
        fail_case "$LABEL" "ernos output/exit mismatch (orig rc=$ORIG_RC, prose rc=$PROSE_R_RC)"
        diff -u "$CASE_DIR/orig/run.out" "$CASE_DIR/prose_r/run.out" | head -n 10 | sed 's/^/        /'
        return
    fi

    # 5. Check epc parity: if epc compiles original cleanly, epc MUST also compile prose cleanly with identical stdout!
    cp "$SRC" "$CASE_DIR/prose_e/sub/${BASE}_orig.ep"
    cp "$PROSE_FILE" "$CASE_DIR/prose_e/sub/$BASE.ep"
    if (cd "$ROOT" && "$EPC" "$CASE_DIR/prose_e/sub/${BASE}_orig.ep" >"$CASE_DIR/prose_e/orig_epc.log" 2>&1); then
        if ! (cd "$ROOT" && "$EPC" "$CASE_DIR/prose_e/sub/$BASE.ep" >"$CASE_DIR/prose_e/prose_epc.log" 2>&1); then
            fail_case "$LABEL" "prose failed to compile with epc: $(tail -n 3 "$CASE_DIR/prose_e/prose_epc.log" | tr '\n' ' ')"
            return
        fi
        (cd "$CASE_DIR/prose_e/sub" && perl -e 'alarm 20; exec @ARGV' "./$BASE" >"$CASE_DIR/prose_e/run.out" 2>"$CASE_DIR/prose_e/run.err")
        local PROSE_E_RC=$?
        if [ "$ORIG_RC" -ne "$PROSE_E_RC" ] || ! diff -q "$CASE_DIR/orig/run.out" "$CASE_DIR/prose_e/run.out" >/dev/null; then
            fail_case "$LABEL" "epc output/exit mismatch (orig rc=$ORIG_RC, epc prose rc=$PROSE_E_RC)"
            diff -u "$CASE_DIR/orig/run.out" "$CASE_DIR/prose_e/run.out" | head -n 10 | sed 's/^/        /'
            return
        fi
        pass_case "$LABEL (ernos + epc byte-identical)"
    else
        pass_case "$LABEL (ernos byte-identical; epc skips orig)"
    fi
}

echo "═══ Tier 1: Flagship Demo (examples/bakery.ep) ═══"
round_trip_file "examples/bakery.ep" "examples/bakery"

echo ""
echo "═══ Tier 2A: All Runnable Primary Tests (tests/test_*.ep) ═══"
for f in tests/test_*.ep; do
    [ -f "$f" ] || continue
    name=$(basename "$f" .ep)
    if head -5 "$f" | grep -q '# expected_compile_error'; then
        continue
    fi
    # Skip tests requiring interactive stdin or loopback TCP socket if sandboxed
    if [ "$name" = "test_net_send_raw" ]; then
        continue
    fi
    # Verify original actually compiles & exits 0 (skip negative runtime tests if any)
    round_trip_file "$f" "tests/$name"
done

echo ""
echo "═══ Tier 2B: All Runnable Differential Tests (tests/differential/*.ep) ═══"
for f in tests/differential/*.ep; do
    [ -f "$f" ] || continue
    name=$(basename "$f" .ep)
    # Only convert differential tests that actually compile on the original
    TMP_CHK="$WORK/diffchk_$name"
    mkdir -p "$TMP_CHK"
    cp "$f" "$TMP_CHK/$name.ep"
    if ! (cd "$ROOT" && "$ERNOS" "$TMP_CHK/$name.ep" >/dev/null 2>&1); then
        continue
    fi
    round_trip_file "$f" "differential/$name"
done

echo ""
echo "═══ Tier 3: CLI Modes (emit --prose, directory --dry-run / -o / --in-place / atomic abort) ═══"
# 3a. emit --prose
if "$ERNOS" emit examples/bakery.ep --prose -o "$WORK/emit_bakery.ep" >/dev/null 2>&1 \
   && "$ERNOS" check "$WORK/emit_bakery.ep" >/dev/null 2>&1; then
    pass_case "cli/emit_prose"
else
    fail_case "cli/emit_prose" "ernos emit --prose failed"
fi

# 3b. Directory --dry-run --verify, -o <dir> --verify, --in-place --verify
DIR_SRC="$WORK/proj_src"
mkdir -p "$DIR_SRC/sub"
cp examples/bakery.ep "$DIR_SRC/bakery.ep"
cp tests/test_enum_method.ep "$DIR_SRC/sub/enums.ep"
cp tests/test_closures.ep "$DIR_SRC/sub/closures.ep"

if "$ERNOS" to-prose "$DIR_SRC" --dry-run --verify >/dev/null 2>&1; then
    pass_case "cli/dir_dry_run_verify"
else
    fail_case "cli/dir_dry_run_verify" "directory --dry-run --verify failed"
fi

DIR_OUT="$WORK/proj_out"
if "$ERNOS" to-prose "$DIR_SRC" -o "$DIR_OUT" --verify >/dev/null 2>&1 \
   && [ -f "$DIR_OUT/bakery.ep" ] && [ -f "$DIR_OUT/sub/enums.ep" ] && [ -f "$DIR_OUT/sub/closures.ep" ] \
   && grep -q "^To start\." "$DIR_OUT/bakery.ep"; then
    pass_case "cli/dir_output_mirror"
else
    fail_case "cli/dir_output_mirror" "directory -o <dir> failed"
fi

DIR_INPLACE="$WORK/proj_inplace"
cp -R "$DIR_SRC" "$DIR_INPLACE"
if "$ERNOS" to-prose "$DIR_INPLACE" --in-place --verify >/dev/null 2>&1 \
   && grep -q "^To start\." "$DIR_INPLACE/bakery.ep" \
   && "$ERNOS" check "$DIR_INPLACE/bakery.ep" >/dev/null 2>&1; then
    pass_case "cli/dir_in_place_verify"
else
    fail_case "cli/dir_in_place_verify" "directory --in-place --verify failed"
fi

# 3c. Atomic abort: broken file in directory must leave good files untouched on --in-place
DIR_ABORT="$WORK/proj_abort"
mkdir -p "$DIR_ABORT"
cp tests/test_enum_method.ep "$DIR_ABORT/good.ep"
printf 'define broken with ::::\n    this is not valid syntax\n' > "$DIR_ABORT/bad.ep"
ORIG_HASH=$(shasum "$DIR_ABORT/good.ep" | awk '{print $1}')
if ! "$ERNOS" to-prose "$DIR_ABORT" --in-place --verify >/dev/null 2>&1; then
    AFTER_HASH=$(shasum "$DIR_ABORT/good.ep" | awk '{print $1}')
    if [ "$ORIG_HASH" = "$AFTER_HASH" ]; then
        pass_case "cli/dir_atomic_abort_on_error"
    else
        fail_case "cli/dir_atomic_abort_on_error" "good.ep was modified despite error in bad.ep"
    fi
else
    fail_case "cli/dir_atomic_abort_on_error" "expected non-zero exit on bad.ep"
fi

echo ""
echo "═══ Tier 4: Self-Hosted Compiler Torture Test (epc.ep + all modules -> Fluid Prose) ═══"
PROSE_EPC_DIR="$WORK/prose_epc"
mkdir -p "$PROSE_EPC_DIR"
for mod in epc.ep ep_i18n.ep ep_i18n_tables.ep ep_lexer.ep ep_parser.ep ep_check.ep ep_proof_kernel.ep ep_mir.ep ep_smt.ep ep_optimizer.ep ep_codegen.ep ep_native.ep ep_lsp.ep ep_emit_prose.ep ep_runtime_gen.ep; do
    cp "$ROOT/$mod" "$PROSE_EPC_DIR/$mod"
done
if ! CONV_EPC_OUT=$("$ERNOS" to-prose "$PROSE_EPC_DIR" --in-place --verify 2>&1); then
    fail_case "self_hosted/to_prose_convert" "$(echo "$CONV_EPC_OUT" | tail -n 5 | tr '\n' ' ')"
else
    pass_case "self_hosted/to_prose_convert (15 compiler modules)"
    # Compile the Fluid Prose self-hosted compiler using ernos AND run it on examples/bakery_prose.ep!
    if ! (cd "$PROSE_EPC_DIR" && "$ERNOS" epc.ep >compile_r.log 2>&1); then
        fail_case "self_hosted/ernos_build_prose_epc" "$(tail -n 5 "$PROSE_EPC_DIR/compile_r.log" | tr '\n' ' ')"
    else
        pass_case "self_hosted/ernos_build_prose_epc"
        # Use the Fluid-Prose-compiled epc to compile examples/bakery_prose.ep!
        mkdir -p "$WORK/prose_epc_run"
        cp "$ROOT/examples/bakery_prose.ep" "$WORK/prose_epc_run/bakery_prose.ep"
        if ! (cd "$ROOT" && "$PROSE_EPC_DIR/epc" "$WORK/prose_epc_run/bakery_prose.ep" >"$WORK/prose_epc_run/build.log" 2>&1); then
            fail_case "self_hosted/prose_epc_compile_bakery" "$(tail -n 5 "$WORK/prose_epc_run/build.log" | tr '\n' ' ')"
        else
            (cd "$WORK/prose_epc_run" && ./bakery_prose >out.txt)
            # Compare with regular ./epc compiling examples/bakery_prose.ep
            mkdir -p "$WORK/orig_epc_run"
            cp "$ROOT/examples/bakery_prose.ep" "$WORK/orig_epc_run/bakery_prose.ep"
            (cd "$ROOT" && "$EPC" "$WORK/orig_epc_run/bakery_prose.ep" >/dev/null 2>&1)
            (cd "$WORK/orig_epc_run" && ./bakery_prose >out.txt)
            if diff -q "$WORK/prose_epc_run/out.txt" "$WORK/orig_epc_run/out.txt" >/dev/null; then
                pass_case "self_hosted/prose_epc_runs_bakery_identical"
            else
                fail_case "self_hosted/prose_epc_runs_bakery_identical" "output diverged"
            fi
        fi
    fi

    # Also compile the Fluid Prose self-hosted compiler using ./epc itself!
    PROSE_EPC_DIR2="$WORK/prose_epc_by_epc"
    cp -R "$PROSE_EPC_DIR" "$PROSE_EPC_DIR2"
    rm -f "$PROSE_EPC_DIR2/epc" "$PROSE_EPC_DIR2/epc_compiled.c" "$PROSE_EPC_DIR2/compile_r.log"
    if ! (cd "$PROSE_EPC_DIR2" && "$EPC" epc.ep >compile_e.log 2>&1); then
        fail_case "self_hosted/epc_build_prose_epc" "$(tail -n 5 "$PROSE_EPC_DIR2/compile_e.log" | tr '\n' ' ')"
    else
        pass_case "self_hosted/epc_build_prose_epc"
    fi
fi

echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo "  to-prose gate: $PASS passed, $FAIL failed"
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ "$FAIL" -gt 0 ]; then
    printf "Failures:\n%b" "$FAILURES"
    exit 1
fi
