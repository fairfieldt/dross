"""Rollback for the installed stage 1: `chainload=UUID;CURRENT;MARKER;PREVIOUS`.

m1n1 can read the internal SSD but not write it, so it can't count boot attempts. Instead, a marker file on the
dross-boot partition selects the previous image, and a current image that can't be opened falls back to it. Specs
with only `UUID;PATH` load PATH as before.
"""
VERSION = 'dross-chainload-rollback-v1'
SPEC = '{uuid};dross/boot.bin;dross/rollback;dross/previous.bin'

RUST = r'''    // DROSS-ROLLBACK-V1: a marker file selects the previous image; a current image that can't be opened falls
    // back to it.
    let mut path = path;
    if let (Some(marker), Some(previous)) = (args.next(), args.next()) {
        if fs.root_dir().open_file(marker).is_ok() {
            println!("Rollback marker {} present: loading {}", marker, previous);
            path = previous;
        } else if fs.root_dir().open_file(path).is_err() {
            println!("{} can't be opened: loading {}", path, previous);
            path = previous;
        }
    }
    let mut file = fs.root_dir().open_file(path)?;
'''


def patch_sources(sources):
    result = dict(sources)
    text = result['rust/src/chainload.rs']
    old = '    let mut file = fs.root_dir().open_file(path)?;\n'
    if text.count(old) != 1:
        raise ValueError('pinned m1n1 chainload changed')
    result['rust/src/chainload.rs'] = text.replace(old, RUST)
    return result
