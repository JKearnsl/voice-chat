#!/usr/bin/env python3
import argparse
import sys
import tomllib
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"


class PinError(Exception):
    pass


def read_lock(path):
    data = tomllib.loads(Path(path).read_text())
    raw = data.get("package")
    if not isinstance(raw, list):
        raise PinError(f"Cargo.lock: missing packages in {path}")
    packages = {}
    names = defaultdict(list)
    pending = []
    for entry in raw:
        name = entry.get("name")
        version = entry.get("version")
        source = entry.get("source", "")
        if not name or not version:
            raise PinError(f"Cargo.lock: invalid package in {path}")
        if source and source != CRATES_IO:
            raise PinError(f"Cargo.lock: {name} {version}: unsupported source {source}")
        identity = (name, version, source)
        if identity in packages:
            raise PinError(f"Cargo.lock: duplicate package {name} {version} in {path}")
        record = {
            "identity": identity,
            "checksum": entry.get("checksum"),
            "dependencies": [],
        }
        packages[identity] = record
        names[name].append(identity)
        pending.append((entry, record))
    for entry, record in pending:
        for reference in entry.get("dependencies", []):
            identity = resolve_reference(reference, names, path)
            record["dependencies"].append(identity)
    return packages, names


def resolve_reference(reference, names, path):
    parts = reference.split()
    if not parts or len(parts) > 3:
        raise PinError(f"Cargo.lock: invalid dependency {reference!r} in {path}")
    version = parts[1] if len(parts) > 1 else None
    source = parts[2][1:-1] if len(parts) > 2 and parts[2].startswith("(") else (parts[2] if len(parts) > 2 else None)
    matches = [
        identity
        for identity in names.get(parts[0], [])
        if (version is None or identity[1] == version)
        and (source is None or identity[2] == source)
    ]
    if len(matches) != 1:
        raise PinError(f"Cargo.lock: ambiguous or missing dependency {reference!r} in {path}")
    return matches[0]


def check_pins(mod_packages, mod_names, game_packages, game_names):
    errors = []
    for identity, record in mod_packages.items():
        name, version, source = identity
        if not source:
            continue
        game_matches = game_names.get(name, [])
        if not game_matches:
            continue
        game_record = game_packages.get(identity)
        if game_record is None:
            versions = ", ".join(old[1] for old in game_matches)
            errors.append(
                f"Cargo.lock: game locks {name} [{versions}], mod locks {version}; "
                "the game graph must not move"
            )
            continue
        game_edges = set(game_record["dependencies"])
        game_edge_names = {edge[0] for edge in game_edges}
        for edge in record["dependencies"]:
            if edge in game_edges:
                continue
            if edge[0] not in game_edge_names and edge[2]:
                continue
            errors.append(describe_edge_change(name, game_record, record))
            break
    return errors


def describe_edge_change(name, game_record, mod_record):
    def labels(edges):
        return ", ".join(f"{edge[0]} {edge[1]}" for edge in sorted(edges))

    game_label = f"{name} {game_record['identity'][1]}: {labels(game_record['dependencies'])}"
    mod_label = f"{name} {mod_record['identity'][1]}: {labels(mod_record['dependencies'])}"
    return (
        f"Cargo.lock: game or pinned package {name} moved or changed its dependency graph: "
        f"[{game_label}] -> [{mod_label}]"
    )


def default_game_lock(root=ROOT):
    manifest = tomllib.loads((root / "horizon-mod.toml").read_text())
    revision = manifest["native"]["horizon"]
    return root / "target" / "horizon-mod" / "native" / revision[:12] / "sdk-whole" / "Cargo.lock"


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--mod-lock", type=Path, default=ROOT / "Cargo.lock")
    parser.add_argument("--game-lock", type=Path)
    args = parser.parse_args(argv)
    game_lock = args.game_lock or default_game_lock()
    if not game_lock.is_file():
        print(f"Cargo.lock: game lock is missing: {game_lock}", file=sys.stderr)
        return 1
    try:
        mod_packages, mod_names = read_lock(args.mod_lock)
        game_packages, game_names = read_lock(game_lock)
        errors = check_pins(mod_packages, mod_names, game_packages, game_names)
    except PinError as error:
        print(error, file=sys.stderr)
        return 1
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
