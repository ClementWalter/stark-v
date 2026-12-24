"""Check the DSL extension boundaries without compiling either proof system."""

from pathlib import Path
from unittest.mock import Mock

import air_propagation as driver
import pytest


@pytest.mark.parametrize(
    "signature", ["relation program_access(5);", "relation program_access(6);"]
)
def test_local_width_is_rejected(tmp_path, signature):
    opcode = tmp_path / "opcode.rs"
    opcode.write_text(signature)
    with pytest.raises(ValueError, match="expected registry width"):
        driver.require_registry_width(opcode, "program_access")


@pytest.fixture(scope="module")
def variant(tmp_path_factory):
    root = tmp_path_factory.mktemp("variant")
    driver.checkout(root)
    driver.extend_vm(root)
    driver.extend_recursion(root)
    return root


@pytest.mark.parametrize(
    ("path", "expression"),
    [
        ("air/src/schema.rs", "0, 0, 0, pc + 4,"),
        ("air/src/schema.rs", "value_3, addr + 4)"),
        ("air/src/opcodes/base_alu_imm.rs", "assert pc_copy == pc;"),
        ("air/src/opcodes/base_alu_imm.rs", "imm, pc_copy + 4);"),
        ("recursion/src/pow.rs", "constrain enabler * (bits_next - bits - 1);"),
        ("recursion/src/pow.rs", "word_0, bits_next);"),
        ("recursion/src/pow.rs", "word, bits + 1);"),
        ("recursion/src/universal_relations.rs", "PowCheckRelation(6)"),
    ],
)
def test_variant_declaration(variant: Path, path: str, expression: str):
    assert (variant / "crates" / path).read_text().count(expression) == 1


def test_benchmark_requires_export(tmp_path, monkeypatch):
    monkeypatch.setattr(driver, "ROOT", tmp_path)
    with pytest.raises(ValueError, match="requires the tree produced by export"):
        driver.benchmark()


@pytest.mark.parametrize("filename", ["metrics.json", "root.bin"])
def test_benchmark_preserves_results(tmp_path, monkeypatch, filename):
    monkeypatch.setattr(driver, "ROOT", tmp_path)
    (tmp_path / ".air-variant").touch()
    (tmp_path / filename).touch()
    with pytest.raises(FileExistsError, match="preserve benchmark results"):
        driver.benchmark()


@pytest.fixture
def benchmark_commands(tmp_path, monkeypatch):
    monkeypatch.setattr(driver, "ROOT", tmp_path)
    (tmp_path / ".air-variant").touch()
    metrics = tmp_path / "metrics.json"
    commands = Mock(
        side_effect=lambda args, **_: (
            metrics.write_text('{"segments": 2, "verified": true}')
            if "--metrics-out" in args
            else None
        )
    )
    monkeypatch.setattr(driver.subprocess, "run", commands)
    driver.benchmark()
    return commands.call_args_list


def test_benchmark_splits_the_guest(benchmark_commands):
    args = benchmark_commands[-1].args[0]
    assert args[args.index("--segment-cycles") + 1] == "64"


def test_root_uses_parallel_proving(benchmark_commands):
    args = benchmark_commands[-1].args[0]
    assert args[args.index("--features") + 1] == "parallel"


def test_benchmark_reads_the_built_guest(benchmark_commands):
    build, bench = (call.args[0] for call in benchmark_commands)
    target = Path(build[build.index("--target-dir") + 1])
    assert Path(bench[bench.index("--elf") + 1]).is_relative_to(target)


@pytest.mark.parametrize(
    ("mode", "stage", "checks", "measurements", "rejections"),
    [
        ("vm", "baseline", 1, 0, 0),
        ("vm", "variant", 1, 0, 0),
        ("recursion", "dimensions", 0, 2, 0),
        ("vm", "column", 0, 0, 1),
        ("recursion", "tuple", 0, 0, 1),
        ("vm", "all", 2, 2, 2),
        ("recursion", "all", 2, 2, 2),
    ],
)
def test_stage_selection(
    tmp_path, monkeypatch, mode, stage, checks, measurements, rejections
):
    check = Mock()
    dimensions = Mock()
    reject = Mock()
    monkeypatch.setattr(driver, "check", check)
    monkeypatch.setattr(driver, "dimensions", dimensions)
    monkeypatch.setattr(driver, "compare", Mock())
    monkeypatch.setattr(driver, "reject", reject)
    driver.run(tmp_path, mode, stage)
    assert (check.call_count, dimensions.call_count, reject.call_count) == (
        checks,
        measurements,
        rejections,
    )


def test_root_runs_inside_export(tmp_path, monkeypatch):
    commands = Mock()
    monkeypatch.setattr(driver, "checkout", Mock())
    monkeypatch.setattr(driver, "extend_vm", Mock())
    monkeypatch.setattr(driver, "extend_recursion", Mock())
    monkeypatch.setattr(driver.subprocess, "run", commands)
    driver.export(tmp_path, prove=True)
    tree = commands.call_args.kwargs["cwd"]
    commands.assert_called_once_with(
        ["uv", "run", str(tree / "tools/air_propagation.py"), "benchmark"],
        cwd=tree,
        check=True,
    )
