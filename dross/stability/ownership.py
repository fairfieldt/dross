"""Keep device exclusions until verified recovery or a recorded handoff."""
import json
import time
from pathlib import Path


def handoff(out, ticket):
    path = Path(out)/'HANDOFF.json'
    if path.is_symlink() or not path.is_file(): return False
    try: record = json.loads(path.read_text())
    except (OSError, ValueError): return False
    if not isinstance(record,dict): return False
    if type(record.get('ticket')) is not int or record.get('ticket') != int(ticket) or not isinstance(record.get('reason'), str) or not record['reason'].strip():
        return False
    return True


def hold_unsafe(out, ticket, ready=handoff, sleep=time.sleep):
    """Caller must still own gpuq and the legacy lock throughout this wait."""
    while not ready(out, ticket): sleep(1)
