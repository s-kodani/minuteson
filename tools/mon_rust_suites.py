"""Shared Rust suite selection. New tests belong to quick unless listed as heavy.

No Cargo features or Rust profiles change between suites. Ignored libtest children
remain ignored unless explicitly requested by their existing parent tests.

`helper` is a part of heavy: the heavy tests whose only prerequisite is the built
Windows recording helper (`helperOnly` rules). A pull request that changes recording
code runs it after that helper is built; the full suite runs it together with every
other heavy test, so no test runs twice or not at all.
"""
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
RULES = Path(__file__).with_name("rust-test-suites.json")
RUST_SOURCES = ("crates", "app/src-tauri/src")
# `#[path = "x_tests.rs"] mod tests;`, possibly with other attributes and comments in between.
PATH_MODULE = re.compile(r'#\[path\s*=\s*"([^"]+)"\](?:\s*(?:#\[[^\]]*\]|//[^\n]*\n))*\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;')
SUITES = ("quick", "heavy", "full", "helper")


def heavy_rules(path=RULES):
    value = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(value, dict) or value.get("schemaVersion") != 1 or not isinstance(value.get("heavy"), list):
        raise ValueError("invalid Rust suite definition")
    seen = set()
    for rule in value["heavy"]:
        if not isinstance(rule, dict):
            raise ValueError("invalid heavy test rule")
        keys = set(rule) - {"reason", "helperOnly"}
        if keys not in ({"prefix"}, {"name"}) or not isinstance(rule.get("reason"), str) or not rule["reason"].strip():
            raise ValueError("heavy rules require one name/prefix and a reason")
        if "helperOnly" in rule and rule["helperOnly"] is not True:
            raise ValueError("helperOnly is true or absent")
        key = next(iter(keys))
        name = rule[key]
        if (not isinstance(name, str) or not re.fullmatch(r"[A-Za-z_]\w*(?:::[A-Za-z_]\w*)*(?:::)?", name)
                or "::" not in name or (key == "prefix" and not name.endswith("::"))
                or (key == "name" and name.endswith(":")) or name in seen):
            raise ValueError("invalid or duplicate heavy test rule")
        seen.add(name)
    return value["heavy"]


def matches(rule, name):
    return name.startswith(rule["prefix"]) if "prefix" in rule else name == rule["name"]


def missing_names(rules=None, root=ROOT):
    """Exact names whose test function is not in the sources.

    A rule for a deleted or renamed test selects nothing, so nextest cannot report it. The
    sources name the tests of every operating system, while one platform's test list does not.
    The function must be in a module of the rule's last module name.
    """
    sources = {path: path.read_text(encoding="utf-8")
               for folder in RUST_SOURCES for path in (Path(root) / folder).rglob("*.rs")}
    functions, renamed = {}, {}
    for path, text in sources.items():
        # `desktop_tests!` turns each listed name into a test of the module that holds the list.
        listed = re.findall(r"(?m)^\s+(\w+),$", text) if "desktop_tests!(" in text else []
        for name in (*re.findall(r"\bfn\s+(\w+)", text), *listed):
            functions.setdefault(name, set()).add(path)
        for target, module in PATH_MODULE.findall(text):
            renamed.setdefault(target.rsplit("/", 1)[-1], set()).add(module)
    def defined(name):
        module, leaf = name.split("::")[-2:]
        return any(module in (path.stem, path.parent.name, *renamed.get(path.name, ()))
                   or re.search(rf"\bmod\s+{module}\s*\{{", sources[path])
                   for path in functions.get(leaf, ()))
    rules = heavy_rules() if rules is None else rules
    return [rule["name"] for rule in rules if "name" in rule and not defined(rule["name"])]


def helper_rules(rules=None):
    """The heavy rules whose tests need only the built Windows recording helper."""
    return [rule for rule in (heavy_rules() if rules is None else rules) if rule.get("helperOnly")]


def select_tests(names, suite, rules=None):
    if suite not in SUITES:
        raise ValueError("unknown Rust suite")
    rules = heavy_rules() if rules is None else rules
    if len(names) != len(set(names)):
        raise ValueError("duplicate tests in inventory")
    helper = helper_rules(rules)
    def heavy(name):
        return any(matches(rule, name) for rule in rules)
    def helper_only(name):
        return any(matches(rule, name) for rule in helper)
    def selected(name):
        if suite == "full":
            return True
        if suite == "helper":
            return helper_only(name)
        return heavy(name) == (suite == "heavy")
    return [name for name in names if selected(name)]


def term(rule):
    return f"test(/^{rule['prefix']}/)" if "prefix" in rule else f"test(={rule['name']})"


def filterset(suite, rules=None):
    """The same partition as select_tests, as a cargo-nextest filterset.

    Only library targets are classified. Rule names are validated Rust paths, so
    they need no escaping.
    """
    if suite not in SUITES:
        raise ValueError("unknown Rust suite")
    if suite == "full":
        return None
    rules = heavy_rules() if rules is None else rules
    if suite == "helper":
        terms = " | ".join(term(rule) for rule in helper_rules(rules))
        return f"(kind(lib) & ({terms}))" if terms else "none()"
    heavy = f"(kind(lib) & ({' | '.join(term(rule) for rule in rules)}))"
    return heavy if suite == "heavy" else f"not {heavy}"
