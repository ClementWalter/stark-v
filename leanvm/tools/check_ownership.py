# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Exercise the source guard against three duplicates, restoring each source before the next."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
TEST = "one_declaration_owns_the_air"


def guard_binary() -> Path:
    """Build once so the guard, rather than a Rust compile error, diagnoses each duplicate."""
    command = [
        "cargo",
        "test",
        "--release",
        "--locked",
        "-p",
        "conformance",
        "--test",
        "owners",
        "--no-run",
        "--message-format=json-render-diagnostics",
    ]
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=False)
    if result.returncode:
        raise RuntimeError(result.stderr)
    for line in result.stdout.splitlines():
        artifact = json.loads(line)
        if artifact.get("target", {}).get("name") == "owners" and artifact.get("executable"):
            return Path(artifact["executable"])
    raise RuntimeError("Cargo did not report the owners test binary")


def duplicates():
    layout = "verifier/src/layout.rs"
    reference = ROOT / "reference/crates"
    source = (reference / layout).read_text()
    start = source.index("fn flushes_jump()")
    end = source.index("\n}", start) + 2
    helper = source[start:end].replace("flushes_jump", "helper", 1)
    yield layout, helper, "handwritten flush state_derived"

    boundary = "lean_vm_core/src/cpu/layout.rs"
    source = (reference / "prover" / boundary).read_text()
    start = source.index("push.push(Block::full(0, vec![Const(SEP_STATE)")
    statement = source[start : source.index(";", start) + 1]
    yield boundary, f"fn helper() {{ {statement} }}", "handwritten boundary SEP_STATE"

    machine = (ROOT / "crates/verifier/src/machine.rs").read_text()
    body = machine.split("$backend! {", 1)[1].rsplit("}", 3)[0]
    second = f"binary_air_macros::define_binary_air! {{ {body} }}"
    yield "verifier/src/keccak.rs", second, "direct define_binary_air!"


def exercise(command: list[str], relative: str, extra: str, expected: str) -> None:
    path = ROOT / "crates" / relative
    if not path.is_file() or path.resolve() != path:
        raise ValueError(f"expected a real source file at {relative}")
    original = path.read_bytes()
    try:
        path.write_bytes(original + f"\n{extra}\n".encode())
        result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=False)
    finally:
        path.write_bytes(original)
    if path.read_bytes() != original:
        raise RuntimeError(f"could not restore {relative}")
    output = result.stdout + result.stderr
    print(relative, output, sep="\n", flush=True)
    if result.returncode != 101 or f"{TEST} ... FAILED" not in output or expected not in output:
        raise RuntimeError(f"expected {TEST} to reject {relative} for {expected!r}")


def main() -> None:
    command = [str(guard_binary()), "--exact", TEST, "--color", "never"]
    subprocess.run(command, cwd=ROOT, check=True)
    for case in duplicates():
        exercise(command, *case)
    subprocess.run(command, cwd=ROOT, check=True)


if __name__ == "__main__":
    main()
