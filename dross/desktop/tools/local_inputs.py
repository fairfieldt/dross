"""Builds and tests read their inputs only from the start-up disk. macOS asks the user to approve every program that
touches a removable volume, so an input under /Volumes/ stops a build at a prompt nobody is watching (results/ links into
/Volumes/Green, 2026-11-14). The check follows links by reading them and never opens or stats anything under /Volumes/."""
import os
from pathlib import Path

# /Volumes, and its other name through the data volume's firmlink. The start-up disk ignores case, so these compare
# lower-cased.
VOLUMES = (('volumes',), ('system', 'volumes', 'data', 'volumes'))
STEPS = 256


class TooManyLinks(ValueError):
    pass


def _on_volume(path):
    parts = tuple(part.lower() for part in path.parts[1:])
    return any(parts[:len(prefix)] == prefix for prefix in VOLUMES)


def _parts(path):
    # Path keeps `..`, so it is resolved after the links before it, not by text.
    return [part for part in Path(path).parts[1:] if part != '.']


def external(path):
    """The place under /Volumes/ that `path` leads to, or None if it stays on the start-up disk. Raises TooManyLinks
    for a link loop or a chain too long to follow."""
    parts = _parts(os.path.join(os.getcwd(), path))
    current = Path('/')
    for _ in range(STEPS):
        if not parts:
            return None
        part = parts.pop(0)
        if part == '..':
            current = current.parent
            continue
        current = current / part
        if _on_volume(current):
            return current.joinpath(*parts)
        if os.path.islink(current):
            target = Path(os.readlink(current))
            parts = _parts(target if target.is_absolute() else current.parent / target) + parts
            current = Path('/')
    raise TooManyLinks(f'{path}: too many links to follow')


def refuse_external(path, what):
    """Stops the program if `path` leads under /Volumes/ or can't be followed; `what` names the input in the message."""
    if path is None:
        return
    try:
        place = external(path)
    except TooManyLinks as error:
        raise SystemExit(f'{what} {error}: refusing an input that may lead to an external volume.')
    if place is not None:
        raise SystemExit(f'{what} {path} leads to {place}, on an external volume: macOS asks for approval at every '
                         'access there. Copy it to the start-up disk and pass that copy.')
