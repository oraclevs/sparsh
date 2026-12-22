"""Disposable HOME directories for benchmarks and PTY suites, so a test can never touch real user data."""
import os
import shutil
import tempfile
from pathlib import Path


def refuse_real_home(path):
    """Exit unless `path` is somewhere other than the invoking user's real home."""
    real = Path(os.path.expanduser("~")).resolve()
    chosen = Path(path).resolve()
    if chosen == real or real in chosen.parents and not str(chosen).startswith(tempfile.gettempdir()):
        raise SystemExit(f"refusing to run against the real HOME ({chosen}); pass a disposable directory")
    return chosen


def disposable_home():
    """A temp HOME holding a copy of the user's Sparsh configuration (never its caches or history)."""
    home = Path(tempfile.mkdtemp(prefix="sparsh-home-"))
    source = Path(os.environ.get("XDG_CONFIG_HOME", "~/.config")).expanduser() / "sparsh"
    if source.is_dir():
        shutil.copytree(source, home / ".config/sparsh", ignore=shutil.ignore_patterns(".compiled"))
    return home
