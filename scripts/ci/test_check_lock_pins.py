import tempfile
import unittest
from pathlib import Path

import check_lock_pins


CRATES_IO = check_lock_pins.CRATES_IO


def package(name, version, dependencies=(), *, source=CRATES_IO, checksum="a" * 64):
    lines = ["[[package]]", f'name = "{name}"', f'version = "{version}"']
    if source:
        lines += [f'source = "{source}"', f'checksum = "{checksum}"']
    if dependencies:
        lines.append("dependencies = [")
        lines += [f'    "{dependency}",' for dependency in dependencies]
        lines.append("]")
    return "\n".join(lines)


def lock(*packages):
    return "version = 4\n\n" + "\n\n".join(packages) + "\n"


def check(mod_text, game_text):
    with tempfile.TemporaryDirectory() as tmp:
        mod_path = Path(tmp, "Cargo.lock")
        game_path = Path(tmp, "game.lock")
        mod_path.write_text(mod_text)
        game_path.write_text(game_text)
        mod_packages, mod_names = check_lock_pins.read_lock(mod_path)
        game_packages, game_names = check_lock_pins.read_lock(game_path)
        return check_lock_pins.check_pins(
            mod_packages, mod_names, game_packages, game_names
        )


TOKIO = package("tokio", "1.54.2", checksum="b" * 64)
FUTURES = package("wasm-bindgen-futures", "0.4.80", ["tokio 1.54.2"])


class PinTests(unittest.TestCase):
    def test_matching_graph_passes(self):
        self.assertEqual(check(lock(FUTURES, TOKIO), lock(FUTURES, TOKIO)), [])

    def test_moved_pinned_dependency_is_rejected(self):
        moved = package(
            "wasm-bindgen-futures",
            "0.4.80",
            ["tokio 1.55.0"],
        )
        newer = package("tokio", "1.55.0", checksum="c" * 64)

        errors = check(lock(moved, newer), lock(FUTURES, TOKIO))

        self.assertTrue(
            any(
                "wasm-bindgen-futures" in error
                and "tokio 1.54.2" in error
                and "tokio 1.55.0" in error
                for error in errors
            ),
            errors,
        )
        self.assertTrue(any("game locks tokio [1.54.2]" in error for error in errors))

    def test_moved_game_crate_version_is_rejected(self):
        moved = package("wasm-bindgen-futures", "0.4.80", ["tokio 1.55.0"])
        newer = package("tokio", "1.55.0", checksum="c" * 64)

        errors = check(lock(moved, newer), lock(FUTURES, TOKIO))

        self.assertTrue(any("game locks tokio [1.54.2]" in error for error in errors))

    def test_mod_specific_crate_is_allowed(self):
        mod_only = package("aes-gcm", "0.10.3", ["tokio 1.54.2"], checksum="d" * 64)

        self.assertEqual(check(lock(FUTURES, TOKIO, mod_only), lock(FUTURES, TOKIO)), [])

    def test_added_edge_to_new_crate_is_allowed(self):
        extra = package("extra", "1.0.0", checksum="e" * 64)
        parent_game = package("parent", "1.0.0", ["tokio 1.54.2"])
        parent_mod = package("parent", "1.0.0", ["tokio 1.54.2", "extra"])

        self.assertEqual(
            check(lock(parent_mod, TOKIO, extra), lock(parent_game, TOKIO)), []
        )

    def test_changed_edge_to_known_crate_is_rejected(self):
        parent_game = package("parent", "1.0.0", ["tokio"])
        parent_mod = package("parent", "1.0.0", ["tokio 1.55.0"])
        newer = package("tokio", "1.55.0", checksum="c" * 64)

        errors = check(lock(parent_mod, newer), lock(parent_game, TOKIO))

        self.assertTrue(any("parent" in error for error in errors), errors)


if __name__ == "__main__":
    unittest.main()
