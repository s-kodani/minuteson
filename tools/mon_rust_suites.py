"""Shared Rust suite selection. New tests belong to quick unless listed as heavy.

No Cargo features or Rust profiles change between suites. Ignored libtest children
remain ignored unless explicitly requested by their existing parent tests.
"""
import json
from pathlib import Path
import re

RULES = Path(__file__).with_name("rust-test-suites.json")
SUITES = ("quick", "heavy", "full")


def heavy_rules(path=RULES):
    value = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(value, dict) or value.get("schemaVersion") != 1 or not isinstance(value.get("heavy"), list):
        raise ValueError("invalid Rust suite definition")
    seen = set()
    for rule in value["heavy"]:
        if not isinstance(rule, dict):
            raise ValueError("invalid heavy test rule")
        keys = set(rule) - {"reason"}
        if keys not in ({"prefix"}, {"name"}) or not isinstance(rule.get("reason"), str) or not rule["reason"].strip():
            raise ValueError("heavy rules require one name/prefix and a reason")
        key = next(iter(keys))
        name = rule[key]
        if (not isinstance(name, str) or not re.fullmatch(r"[A-Za-z_]\w*(?:::[A-Za-z_]\w*)*(?:::)?", name)
                or "::" not in name or (key == "prefix" and not name.endswith("::"))
                or (key == "name" and name.endswith(":")) or name in seen):
            raise ValueError("invalid or duplicate heavy test rule")
        seen.add(name)
    return value["heavy"]


def select_tests(names, suite, rules=None):
    if suite not in SUITES:
        raise ValueError("unknown Rust suite")
    rules = heavy_rules() if rules is None else rules
    if len(names) != len(set(names)):
        raise ValueError("duplicate tests in inventory")
    def heavy(name):
        return any(name.startswith(rule["prefix"]) if "prefix" in rule else name == rule["name"]
                   for rule in rules)
    return [name for name in names if suite == "full" or heavy(name) == (suite == "heavy")]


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
    terms = " | ".join(f"test(/^{rule['prefix']}/)" if "prefix" in rule else f"test(={rule['name']})"
                       for rule in rules)
    heavy = f"(kind(lib) & ({terms}))"
    return heavy if suite == "heavy" else f"not {heavy}"
