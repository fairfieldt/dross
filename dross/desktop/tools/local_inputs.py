"""Builds and tests read their inputs only from the start-up disk. macOS asks the user to approve every program that
touches a removable volume, so an input under /Volumes/ stops a build at a prompt nobody is watching (results/ links into
/Volumes/Green, 2026-11-14). The check follows links by reading them and never opens or stats anything under /Volumes/."""
import os
from pathlib import Path


def external(path):
    """The place under /Volumes/ that `path` leads to, or None if it stays on the start-up disk."""
    parts = list(Path(os.path.abspath(path)).parts[1:])
    current = Path('/')
    for _ in range(64):
        if not parts:
            return None
        part = parts.pop(0)
        if part == '..':
            current = current.parent
            continue
        current = current / part
        if current.parts[:2] == ('/', 'Volumes'):
            return current.joinpath(*parts)
        if os.path.islink(current):
            target = Path(os.readlink(current))
            parts = list((target if target.is_absolute() else current.parent / target).parts[1:]) + parts
            current = Path('/')
    return None


def refuse_external(path, what):
    """Stops the program if `path` leads under /Volumes/; `what` names the input in the message."""
    if path is None:
        return
    place = external(path)
    if place is not None:
        raise SystemExit(f'{what} {path} leads to {place}, on an external volume: macOS asks for approval at every '
                         'access there. Copy it to the start-up disk and pass that copy.')
