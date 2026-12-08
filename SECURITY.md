# Security Policy

## Supported Versions

Security fixes are applied to the latest `main` branch of ErnosPlain (covering both `ernos`, the self-hosted compiler `epc`, the shared C runtime `runtime/ep_runtime.c`, `ep_runtime_gen.ep`, and `bootstrap/epc_bootstrap.c`).

## Reporting a Vulnerability

Please report security vulnerabilities through one of these channels:

1. **GitHub Security Advisories** (preferred for private disclosure): open a private vulnerability report under the **Security → Advisories → Report a vulnerability** tab of this repository.
2. **GitHub Issues**: for non-sensitive hardening findings or public security bugs, open an issue using the **Bug Report** or **Security / Hardening Report** template.

### What to Include

- Affected compiler (`ernos`, `epc`, runtime, stdlib, or package manager) and commit hash
- Minimal reproduction `.ep` program or test case
- Platform / architecture (macOS, Linux ARM64/x86_64, Windows)
- Expected vs. actual behavior (including ASan/UBSan output if applicable)

We aim to acknowledge reports promptly and ship fixes with regression tests across both compilers and the frozen clang-only bootstrap.
