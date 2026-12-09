"""Behavioral tests for the crate-level Rust test plan."""
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import mon_ci_rust_scope as rust_scope

BASE = "1" * 40
DESKTOP = [{"os": "macos-15", "scope": "desktop"}]


class Workspace:
    """A synthetic checkout plus the parts of `cargo metadata` the planner reads."""

    def __init__(self, root):
        self.root = root
        self.packages = {}
        # Mirrors the reviewed shape: a contracts/core cycle, then a chain up to desktop.
        self.add("mon-contracts", "crates/mon-contracts", bins=("export-schema",),
                 deps=[("mon-core", "dev", None, False)])
        self.add("mon-core", "crates/mon-core", deps=[("mon-contracts", None, None, False)])
        self.add("mon-storage", "crates/mon-storage", deps=[("mon-core", None, None, False)])
        self.add("mon-processing", "crates/mon-processing", deps=[("mon-storage", None, None, False)])
        self.add("mon-desktop", "app/src-tauri", lib="mon_desktop_lib", kinds=["staticlib", "cdylib", "rlib"],
                 bins=("mon-desktop",), build=True,
                 deps=[("mon-processing", None, None, False), ("mon-storage", "dev", None, False)])
        self.add("mon-update-verify", "crates/mon-update-verify", lib=None, bins=("mon-update-verify",))

    def add(self, name, folder, *, lib="", kinds=("lib",), bins=(), build=False, deps=()):
        self.packages[name] = {"folder": folder, "deps": list(deps), "targets": []}
        targets = self.packages[name]["targets"]
        if lib is not None:
            targets.append((lib or name.replace("-", "_"), list(kinds), "src/lib.rs", True))
        for binary in bins:
            source = "src/bin/export-schema.rs" if binary == "export-schema" else "src/main.rs"
            targets.append((binary, ["bin"], source, True))
        if build:
            targets.append(("build-script-build", ["custom-build"], "build.rs", False))
        self.write(f"{folder}/src/lib.rs", "pub fn value() {}\n")
        self.write(f"{folder}/Cargo.toml", f"[package]\nname = '{name}'\n")

    def write(self, name, content):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    def identifier(self, name):
        return f"path+file:///repo/{self.packages[name]['folder']}#{name}@1.0.0"

    def metadata(self, root, *options):
        packages = []
        for name, value in self.packages.items():
            folder = self.root / value["folder"]
            packages.append({
                "id": self.identifier(name), "name": name, "source": None,
                "manifest_path": str(folder / "Cargo.toml"),
                "targets": [{"name": target, "kind": kinds, "src_path": str(folder / source),
                             "test": test, "doctest": "lib" in kinds}
                            for target, kinds, source, test in value["targets"]],
                "dependencies": [
                    {"name": dependency, "kind": kind, "target": cfg, "optional": optional,
                     "path": str(self.root / self.packages[dependency]["folder"])}
                    for dependency, kind, cfg, optional in value["deps"]],
            })
        result = {"packages": packages, "workspace_members": [item["id"] for item in packages]}
        if "--all-features" in options:
            result["resolve"] = {"nodes": [
                {"id": self.identifier(name),
                 "deps": [{"pkg": self.identifier(dependency[0])} for dependency in value["deps"]]}
                for name, value in self.packages.items()]}
        return result


class RustScopeTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.workspace = Workspace(self.root)
        self.base_sources = {}

    def references(self, root, revision, name):
        if revision == BASE:
            source = self.base_sources.get(name, "pub fn value() {}\n")
        else:
            source = (root / name).read_text(encoding="utf-8")
        return sorted(rust_scope.REFERENCE.findall(source))

    def calculate(self, changes, metadata=None):
        return rust_scope.calculate(changes, BASE, self.root, metadata=metadata or self.workspace.metadata,
                                    read_references=self.references)

    def candidates(self, *changes):
        return set(self.calculate(list(changes))["candidatePackages"])

    def assertUncertain(self, changes, reason, metadata=None):
        with self.assertRaisesRegex(rust_scope.UncertainPlan, reason):
            self.calculate(changes, metadata)

    def test_changed_package_selects_itself_and_every_reverse_dependency(self):
        self.assertEqual(self.candidates(("M", "crates/mon-processing/src/lib.rs")),
                         {"mon-processing", "mon-desktop"})
        self.assertEqual(self.candidates(("M", "crates/mon-storage/src/lib.rs")),
                         {"mon-storage", "mon-processing", "mon-desktop"})
        self.assertEqual(self.candidates(("M", "app/src-tauri/src/lib.rs")), {"mon-desktop"})

    def test_every_quick_library_target_is_listed_so_excluded_results_can_be_compared(self):
        result = self.calculate([("M", "app/src-tauri/src/lib.rs")])
        self.assertEqual(result["selection"], "candidates")
        self.assertEqual(result["changedPackages"], ["mon-desktop"])
        self.assertEqual([entry["package"] for entry in result["quickTargets"]],
                         ["mon-contracts", "mon-core", "mon-desktop", "mon-processing", "mon-storage"])
        self.assertEqual(result["quickTargets"][2]["target"], "mon_desktop_lib")
        self.assertEqual(result["quickTargets"][2]["kind"], ["cdylib", "rlib", "staticlib"])
        self.assertEqual(result["dependencyGraph"]["mon-processing"], ["mon-storage"])

    def test_dependency_cycle_terminates_and_selects_both_sides(self):
        everything = {"mon-contracts", "mon-core", "mon-storage", "mon-processing", "mon-desktop"}
        self.assertEqual(self.candidates(("M", "crates/mon-core/src/lib.rs")), everything)
        self.assertEqual(self.candidates(("M", "crates/mon-contracts/src/lib.rs")), everything)

    def test_dev_build_optional_and_cfg_edges_all_count(self):
        for kind, cfg, optional in (("dev", None, False), ("build", None, False), (None, None, True),
                                    (None, 'cfg(target_os = "macos")', False), (None, "cfg(windows)", False)):
            with self.subTest(kind=kind, cfg=cfg, optional=optional):
                self.workspace.packages["mon-processing"]["deps"] = [("mon-storage", kind, cfg, optional)]
                self.assertIn("mon-processing", self.candidates(("M", "crates/mon-storage/src/lib.rs")))

    def test_added_deleted_and_renamed_sources_stay_with_their_owners(self):
        self.workspace.write("crates/mon-processing/src/new.rs", "pub fn new() {}\n")
        self.assertEqual(self.candidates(("A", "crates/mon-processing/src/new.rs")),
                         {"mon-processing", "mon-desktop"})
        self.assertEqual(self.candidates(("D", "crates/mon-processing/src/old.rs")),
                         {"mon-processing", "mon-desktop"})
        # A move across crates is a deletion plus an addition: both owners count.
        self.assertEqual(self.candidates(("D", "crates/mon-storage/src/moved.rs"),
                                         ("A", "crates/mon-processing/src/new.rs")),
                         {"mon-storage", "mon-processing", "mon-desktop"})
        self.assertUncertain([("D", "crates/mon-storage/src/moved.rs"), ("A", "crates/moved.rs")],
                             "missing or indirect|outside a workspace")

    def test_unknown_paths_resources_and_shared_configuration_keep_every_package(self):
        source = ("M", "crates/mon-processing/src/lib.rs")
        for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/config.toml",
                     "crates/mon-processing/Cargo.toml", "app/src-tauri/build.rs",
                     "crates/mon-processing/src/evidence.json", "app/model-catalog/macos.json",
                     "third-party/vendor/flacenc-0.5.1/src/lib.rs", "new-directory/src/lib.rs",
                     "crates/mon-processing/tests/integration.rs", "crates/mon-processing/benches/b.rs",
                     "app/tests/fixtures/model.json", "tools/mon_ci_scope.py", ".gitattributes",
                     ".github/workflows/desktop-platform-build.yml"):
            with self.subTest(name=name):
                self.workspace.write(name, "x\n")
                with self.assertRaises(rust_scope.UncertainPlan):
                    self.calculate([source, ("M", name)])

    def test_binary_sources_require_a_separate_review(self):
        for name in ("app/src-tauri/src/main.rs", "crates/mon-contracts/src/bin/export-schema.rs"):
            self.workspace.write(name, "fn main() {}\n")
            self.assertUncertain([("M", name)], "Binary target")
        self.assertUncertain([("M", "crates/mon-update-verify/src/lib.rs")], "no quick library target")

    def test_broken_or_ambiguous_diffs_are_never_selected(self):
        source = "crates/mon-processing/src/lib.rs"
        for changes, reason in (
                (None, "diff unavailable"), ([], "No Rust source"), ([("R", source)], "Ambiguous"),
                ([("T", source)], "Ambiguous"), ([("M", "/" + source)], "Ambiguous"),
                ([("M", "crates/mon-processing/src/../src/lib.rs")], "Ambiguous"),
                ([("M", source.replace("/", "\\"))], "Ambiguous"),
                ([("M", "crates/mon-processing/src/with space.rs")], "Ambiguous"),
                ([("D", source), ("A", "crates/mon-processing/src/Lib.rs")], "Ambiguous"),
                ([("M", "crates/mon-processing/src/missing.rs")], "missing or indirect")):
            with self.subTest(changes=changes):
                self.assertUncertain(changes, reason)

    def test_changed_references_outside_the_cargo_graph_keep_every_package(self):
        name = "crates/mon-processing/src/lib.rs"
        original = 'const A: &str = include_str!("../../../app/model-catalog/macos.json");\n'
        self.base_sources[name] = original
        self.workspace.write(name, original + "pub fn unrelated() {}\n")
        self.assertIn("mon-processing", self.candidates(("M", name)))
        for addition in ('#[path = "../../mon-storage/src/shared.rs"]\nmod shared;\n',
                         'include!(concat!(env!("OUT_DIR"), "/generated.rs"));\n',
                         'let root = Path::new(env!("CARGO_MANIFEST_DIR"));\n',
                         'let file = std::fs::read("../../probes/value");\n',
                         'let file = base.join("..").join("mon-storage");\n',
                         'let file = base.join("crates/mon-storage/src/storage.rs");\n'):
            with self.subTest(addition=addition):
                self.workspace.write(name, original + addition)
                self.assertUncertain([("M", name)], "references changed")
        # Dropping a reference, including by deleting the file, is also a change.
        self.workspace.write(name, "pub fn value() {}\n")
        self.assertUncertain([("M", name)], "references changed")
        self.assertUncertain([("D", name)], "references changed")

    def test_new_or_changed_targets_and_members_need_review(self):
        change = [("M", "crates/mon-processing/src/lib.rs")]
        targets = self.workspace.packages["mon-processing"]["targets"]
        for added in (("integration", ["test"], "tests/integration.rs", True),
                      ("tool", ["bin"], "src/tool.rs", True),
                      ("build-script-build", ["custom-build"], "build.rs", False),
                      ("macro", ["proc-macro"], "src/macro.rs", True)):
            with self.subTest(added=added[1]):
                targets.append(added)
                self.assertUncertain(change, "target")
                targets.pop()

        def incomplete(root, *options):
            value = self.workspace.metadata(root, *options)
            value["workspace_members"].append("unknown")
            return value
        self.assertUncertain(change, "membership", incomplete)

        def unresolved(root, *options):
            value = self.workspace.metadata(root, *options)
            value["packages"][2]["dependencies"].append(
                {"name": "mon-new", "kind": None, "path": str(self.root / "crates/mon-new")})
            return value
        self.assertUncertain(change, "Unresolved local", unresolved)

    def test_resolved_feature_graph_must_not_contain_unknown_edges(self):
        change = [("M", "crates/mon-processing/src/lib.rs")]

        def audited(mutate):
            def metadata(root, *options):
                value = self.workspace.metadata(root, *options)
                if "--all-features" in options:
                    mutate(value)
                return value
            return metadata

        def hidden_edge(value):
            value["resolve"]["nodes"][1]["deps"].append({"pkg": self.workspace.identifier("mon-processing")})

        def external(depends_on, source="registry+index", manifest="/registry/x/Cargo.toml"):
            def mutate(value):
                value["packages"].append({"id": "external", "source": source,
                                          "manifest_path": str(self.root / manifest)})
                value["resolve"]["nodes"].append(
                    {"id": "external", "deps": [{"pkg": item} for item in depends_on]})
            return mutate

        self.assertUncertain(change, "unknown workspace edge", audited(hidden_edge))
        self.assertUncertain(change, "External package depends",
                             audited(external([self.workspace.identifier("mon-core")])))
        self.assertUncertain(change, "Unreviewed local", audited(external([], None, "third-party/x/Cargo.toml")))
        self.assertUncertain(change, "Incomplete resolved", audited(external(["missing"])))
        self.assertIn("mon-processing", self.calculate(
            change, audited(external([], None, rust_scope.VENDORED)))["candidatePackages"])

    def test_plan_records_the_reason_and_falls_back_when_inputs_are_unavailable(self):
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q",
                        "--allow-empty", "-m", "base"], cwd=self.root, check=True)
        change = [("M", "crates/mon-processing/src/lib.rs")]
        for matrix, changes, selection, reason in (
                ([{"os": "macos-15", "scope": "capture"}], change, "not-applicable", "No desktop"),
                (DESKTOP, None, "all", "diff unavailable"),
                # This synthetic checkout has no Cargo workspace for the real Cargo to read.
                (DESKTOP, change, "all", "metadata unavailable or inconsistent")):
            with self.subTest(selection=selection, reason=reason):
                report = rust_scope.plan(changes, BASE, matrix, self.root)
                self.assertEqual((report["selection"], report["candidatePackages"]), (selection, []))
                self.assertIn(reason, report["reason"])
                self.assertNotIn("mode", report)
                if selection == "all":
                    self.assertRegex(report["sourceSha"], r"^[0-9a-f]{40}$")
                json.dumps(report)


@unittest.skipUnless(shutil.which("cargo"), "Cargo is required to read the checked-in workspace")
class RepositoryGraphTests(unittest.TestCase):
    """Independent expectations: a green full run alone cannot prove nothing was missed."""

    @classmethod
    def setUpClass(cls):
        value = rust_scope.cargo_metadata(ROOT, "--no-deps", "--offline")
        cls.roots, cls.libraries, cls.edges = rust_scope.workspace_graph(value, ROOT)

    def selected(self, folder):
        changed = {self.roots[rust_scope.PurePosixPath(folder)]}
        return {self.libraries[package]["package"]
                for package in rust_scope.reverse_closure(self.edges, changed)}

    def test_representative_changes_select_every_expected_reverse_dependency(self):
        # The Windows transport owns its curl through the processing crate.
        self.assertEqual(self.selected("crates/mon-processing"),
                         {"mon-processing", "mon-model-download", "mon-integration-tests", "mon-desktop"})
        self.assertEqual(self.selected("crates/mon-storage"),
                         {"mon-storage", "mon-processing", "mon-startup", "mon-recording", "mon-admission",
                          "mon-model-download", "mon-history", "mon-data-operations", "mon-integration-tests",
                          "mon-desktop"})
        # The synthetic download test joins both in the integration harness.
        self.assertEqual(self.selected("crates/mon-model-download"),
                         {"mon-model-download", "mon-integration-tests", "mon-desktop"})
        self.assertEqual(self.selected("crates/mon-history"),
                         {"mon-history", "mon-integration-tests", "mon-desktop"})
        self.assertEqual(self.selected("crates/mon-admission"),
                         {"mon-admission", "mon-startup", "mon-model-download", "mon-data-operations",
                          "mon-recording", "mon-integration-tests", "mon-desktop"})
        # Only tests live in the harness, so nothing else depends on it.
        self.assertEqual(self.selected("crates/mon-integration-tests"), {"mon-integration-tests"})
        self.assertEqual(self.selected("app/src-tauri"), {"mon-desktop"})
        # The fake worker depends on nothing, so a change to the core leaves it out.
        self.assertEqual(self.selected("crates/mon-core"),
                         {entry["package"] for entry in self.libraries.values()} - {"mon-test-worker"})
        # Every crate whose tests install the fake worker runs when the worker changes.
        self.assertEqual(self.selected("crates/mon-test-worker"),
                         {"mon-test-worker", "mon-native", "mon-admission", "mon-data-operations",
                          "mon-history", "mon-integration-tests", "mon-media", "mon-model-download",
                          "mon-models", "mon-processing", "mon-recording", "mon-startup", "mon-storage",
                          "mon-desktop"})

    def test_no_rust_source_pulls_another_packages_source_around_cargo(self):
        # Ownership by crate folder is only sound while no crate compiles or reads
        # another crate's Rust files. A new case needs an explicit dependency rule.
        literal = re.compile(r'"([^"\n]*\.rs)"')
        crates = [ROOT / folder.as_posix() for folder in self.roots]
        offenders = []
        for crate in crates:
            for source in (crate / "src").rglob("*.rs"):
                for line in source.read_text(encoding="utf-8").splitlines():
                    for value in literal.findall(line):
                        if ".." not in value and "crates/" not in value and "src-tauri/" not in value:
                            continue
                        target = (source.parent / value).resolve()
                        if value.startswith(("crates/", "src-tauri/")) or not target.is_relative_to(crate):
                            offenders.append(f"{source.relative_to(ROOT).as_posix()}: {value}")
        self.assertEqual(offenders, [])


if __name__ == "__main__":
    unittest.main()
