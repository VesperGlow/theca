#!/usr/bin/env python3
"""Small source-level guard for Revaro's feature boundaries (no Rust parser dependency).

Rust privacy remains authoritative for individual symbols. This guard checks
the feature dependency DAG, following shared services/UI composition, and
prevents features from importing the application composition implementation.
"""
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
FEATURES = {"files", "images", "music", "videos", "books", "luneri"}


def use_paths(tree, prefix=()):
    """Expand Rust use groups, including crate::{modules::{files::service, ...}}."""
    depth, start = 0, 0
    for index, char in enumerate(tree + ","):
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
        elif char == "," and depth == 0:
            part = tree[start:index].strip()
            start = index + 1
            if "{" in part:
                head, body = part.split("{", 1)
                yield from use_paths(body.rsplit("}", 1)[0], prefix + tuple(re.findall(r"\w+", head)))
            elif part:
                names = tuple(re.findall(r"\w+", re.split(r"\s+as\s+", part)[0]))
                yield prefix + names


def references(source):
    # Check all items, including test helpers; never truncate the file at a
    # cfg(test) function placed before production handlers.
    source = re.sub(r"/\*.*?\*/|//[^\n]*", "", source, flags=re.S)
    paths = set()
    for statement in re.findall(r"\buse\s+(.*?);", source, re.S):
        paths.update(use_paths(statement))
    paths.update(tuple(path.split("::")) for path in re.findall(r"\bcrate::(?:modules|services|components)(?:::\w+)+", source))
    return {path for path in paths if len(path) >= 3 and path[0] == "crate"
            and path[1] in {"modules", "services", "components"}}


def node(path):
    parts = path.parts
    if parts[0] == "modules" and len(parts) >= 3:
        return parts[1]
    if parts[0] in {"services", "components"}:
        name = Path(parts[1]).stem
        if name not in {"mod", "content_shell"}:
            return f"{parts[0]}:{name}"
    return None  # composition roots are intentionally above every feature


def feature_graph(graph):
    projected = {feature: set() for feature in FEATURES}
    for feature in FEATURES:
        pending, seen = list(graph.get(feature, ())), set()
        while pending:
            target = pending.pop()
            if target in seen:
                continue
            seen.add(target)
            if target in FEATURES:
                if target != feature:
                    projected[feature].add(target)
            else:
                pending.extend(graph.get(target, ()))
    return projected


def audit(crate):
    source_root = ROOT / "crates" / crate / "src"
    graph, errors = {}, []
    allowed = {"books": {"files"}, "luneri": {"files"}, "music": {"files"}}
    if crate == "revaro-web":
        allowed = {"files": {"books", "images", "luneri"}}
    for file in sorted(source_root.rglob("*.rs")):
        relative = file.relative_to(source_root)
        owner = node(relative)
        if owner is None:
            continue
        for path in references(file.read_text()):
            target = path[2] if path[1] == "modules" else f"{path[1]}:{path[2]}"
            if owner == target:
                continue
            if path[1] == "modules":
                if target not in FEATURES:
                    errors.append(f"{relative}: unknown feature {target}")
                if owner in FEATURES and target not in allowed.get(owner, set()):
                    errors.append(f"{relative}: forbidden feature edge {owner} -> {target}")
                # Only the named files service is an intentional public
                # sub-namespace. All other cross-feature calls use the facade.
                if len(path) > 4 and not (crate == "revaro-server" and path[2:4] == ("files", "service")):
                    errors.append(f"{relative}: bypasses feature facade: {'::'.join(path)}")
            if owner in FEATURES and path[1:3] == ("components", "content_shell"):
                errors.append(f"{relative}: feature imports application composition")
            graph.setdefault(owner, set()).add(target)

    direct_graph = graph
    # Shared UI contains both callbacks and their rendering (for example the
    # topbar imports the upload controller supplied by files). Such a path back
    # to the same feature is not a cycle between business modules. Follow shared
    # composition to the next feature and audit that projected graph instead.
    if crate == "revaro-web":
        graph = feature_graph(graph)

    def visit(current, chain):
        if current in chain:
            errors.append("dependency cycle: " + " -> ".join(chain + [current]))
            return
        if current in visited:
            return
        for target in sorted(graph.get(current, ())):
            visit(target, chain + [current])
        visited.add(current)

    visited = set()
    for owner in sorted(graph):
        visit(owner, [])
    if errors:
        raise SystemExit(crate + ":\n" + "\n".join(errors))
    for owner in sorted(FEATURES):
        direct = sorted(target for target in direct_graph.get(owner, ()) if target in FEATURES)
        print(f"{crate}: {owner} -> {', '.join(direct) or '(shared contracts only)'}")
    print(f"{crate}: feature dependency graph is acyclic; facade checks passed")


if __name__ == "__main__":
    assert list(use_paths("crate::{modules::{files::service, books::ReaderView}, state::AppState}")) == [
        ("crate", "modules", "files", "service"), ("crate", "modules", "books", "ReaderView"), ("crate", "state", "AppState")
    ]
    assert feature_graph({"files": {"components:preview"}, "components:preview": {"images"},
                          "images": {"components:dialog"}, "components:dialog": {"files"}})["images"] == {"files"}
    for crate_name in ("revaro-server", "revaro-web"):
        audit(crate_name)
