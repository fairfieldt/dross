"""Faster chainload reads: up to 1 MiB per NVMe command instead of one 4 KiB block.

m1n1's chainload reads its image through fatfs, one cluster per call, and its NVMe storage turns every call into
synchronous single-block reads that share one sector buffer with the FAT lookups. A 408 MB desktop is then about
100,000 commands, plus a FAT re-read whenever the data read evicts it. With this patch a read of at least one block
fills a 1 MiB read-ahead buffer with one command (a PRP list, as dross's nvmed uses on ANS2), and smaller reads (GPT,
FAT entries, directory entries) keep the single-sector buffer, so the two no longer evict each other.
Read-only: nothing here writes the disk.
"""
VERSION = 'dross-chainload-fastread-v1'
READ_AHEAD = 256   # blocks: one PRP list page holds the 255 entries after prp1

C_FUNCTION = r'''
/* DROSS-FASTREAD-V1: COUNT (at most NVME_READ_MOST) consecutive 4 KiB blocks into a 4 KiB-aligned BUFFER. */
#define NVME_READ_MOST 256
static u64 *nvme_prp_list = NULL;

bool nvme_read_blocks(u32 nsid, u64 lba, u32 count, void *buffer)
{
    struct nvme_command cmd;
    u64 buffer_addr = (u64)buffer;

    if (!nvme_initialized || !count || count > NVME_READ_MOST)
        return false;
    if (buffer_addr & (SZ_4K - 1))
        return false;
    if (count > 2 && !nvme_prp_list) {
        nvme_prp_list = memalign(SZ_16K, SZ_4K);
        if (!nvme_prp_list)
            return false;
    }

    memset(&cmd, 0, sizeof(cmd));
    cmd.opcode = NVME_CMD_READ;
    cmd.nsid = nsid;
    cmd.prp1 = buffer_addr;
    if (count == 2) {
        cmd.prp2 = buffer_addr + SZ_4K;
    } else if (count > 2) {
        for (u32 i = 1; i < count; i++)
            nvme_prp_list[i - 1] = buffer_addr + (u64)i * SZ_4K;
        cmd.prp2 = (u64)nvme_prp_list;
    }
    cmd.cdw10 = lba;
    cmd.cdw11 = lba >> 32;
    cmd.cdw12 = count - 1; // 0-based; nvme_exec_command copies it to the NVMMU TCB length as Linux does

    return nvme_exec_command(&ioq, &cmd, NULL);
}
'''

RUST_EXTERN_OLD = '    pub(crate) fn nvme_read(nsid: u32, lba: u64, buffer: *mut c_void) -> bool;\n'
RUST_EXTERN_NEW = RUST_EXTERN_OLD + '    pub(crate) fn nvme_read_blocks(nsid: u32, lba: u64, count: u32, buffer: *mut c_void) -> bool;\n'

RUST_STRUCT_OLD = '''    buf: Box<SectorBuffer>,
    pos: u64,
}
'''
RUST_STRUCT_NEW = '''    buf: Box<SectorBuffer>,
    pos: u64,
    // DROSS-FASTREAD-V1: blocks [ahead_lba, ahead_lba + ahead_count) of the partition, for reads of a block or more.
    ahead: Option<Box<[SectorBuffer]>>,
    ahead_lba: u64,
    ahead_count: u64,
}

const READ_AHEAD: usize = %d;
''' % READ_AHEAD

RUST_NEW_OLD = '''            buf: alloc_sector_buf(),
            pos: 0,
        }
'''
RUST_NEW_NEW = '''            buf: alloc_sector_buf(),
            pos: 0,
            ahead: None,
            ahead_lba: 0,
            ahead_count: 0,
        }
'''

RUST_LOOP_OLD = '''        let mut read = 0;
'''
RUST_LOOP_NEW = '''        let mut read = 0;
        let large = buf.len() >= SECTOR_SIZE;
'''

RUST_READ_OLD = '''            if Some(lba) != self.lba {
                self.lba = Some(lba);
                let lba = lba + self.offset;
                if !unsafe { nvme_read(self.nsid, lba, self.buf.0.as_mut_ptr() as *mut c_void) } {
                    println!("nvme_read({}, {}) failed", self.nsid, lba);
                    return Err(());
                }
            }
            let copy_len = min(SECTOR_SIZE - off, buf.len());
            buf[..copy_len].copy_from_slice(&self.buf.0[off..off + copy_len]);
'''
RUST_READ_NEW = '''            let copy_len = min(SECTOR_SIZE - off, buf.len());
            if large {
                // DROSS-FASTREAD-V1: file data, read ahead in one command.
                if lba < self.ahead_lba || lba >= self.ahead_lba + self.ahead_count {
                    let ahead = self.ahead.get_or_insert_with(|| {
                        (0..READ_AHEAD).map(|_| SectorBuffer([0; SECTOR_SIZE])).collect::<alloc::vec::Vec<_>>().into_boxed_slice()
                    });
                    let ptr = ahead.as_mut_ptr() as *mut c_void;
                    let needed = ((off + buf.len()).div_ceil(SECTOR_SIZE)).min(READ_AHEAD) as u32;
                    self.ahead_count = 0;
                    // A full read-ahead can run past the end of the disk; then read only what was asked for.
                    let count = if unsafe { nvme_read_blocks(self.nsid, lba + self.offset, READ_AHEAD as u32, ptr) } {
                        READ_AHEAD as u32
                    } else if unsafe { nvme_read_blocks(self.nsid, lba + self.offset, needed, ptr) } {
                        needed
                    } else {
                        println!("nvme_read_blocks({}, {}, {}) failed", self.nsid, lba + self.offset, needed);
                        return Err(());
                    };
                    self.ahead_lba = lba;
                    self.ahead_count = count as u64;
                }
                let sector = &self.ahead.as_ref().unwrap()[(lba - self.ahead_lba) as usize];
                buf[..copy_len].copy_from_slice(&sector.0[off..off + copy_len]);
            } else {
                if Some(lba) != self.lba {
                    self.lba = Some(lba);
                    let lba = lba + self.offset;
                    if !unsafe { nvme_read(self.nsid, lba, self.buf.0.as_mut_ptr() as *mut c_void) } {
                        println!("nvme_read({}, {}) failed", self.nsid, lba);
                        return Err(());
                    }
                }
                buf[..copy_len].copy_from_slice(&self.buf.0[off..off + copy_len]);
            }
'''

H_OLD = 'bool nvme_read(u32 nsid, u64 lba, void *buffer);\n'
H_NEW = H_OLD + 'bool nvme_read_blocks(u32 nsid, u64 lba, u32 count, void *buffer);\n'

C_ANCHOR = 'bool nvme_read(u32 nsid, u64 lba, void *buffer)\n'


def replace_once(text, old, new, name):
    if text.count(old) != 1:
        raise ValueError(f'pinned m1n1 {name} changed')
    return text.replace(old, new)


def patch_sources(sources):
    result = dict(sources)
    result['src/nvme.h'] = replace_once(result['src/nvme.h'], H_OLD, H_NEW, 'nvme.h')
    c = result['src/nvme.c']
    if 'malloc.h' not in c:
        raise ValueError('pinned m1n1 nvme.c no longer includes malloc.h')
    result['src/nvme.c'] = replace_once(c, C_ANCHOR, C_FUNCTION.lstrip('\n') + '\n' + C_ANCHOR, 'nvme.c')
    rust = result['rust/src/nvme.rs']
    for old, new in ((RUST_EXTERN_OLD, RUST_EXTERN_NEW), (RUST_STRUCT_OLD, RUST_STRUCT_NEW),
                     (RUST_NEW_OLD, RUST_NEW_NEW), (RUST_LOOP_OLD, RUST_LOOP_NEW), (RUST_READ_OLD, RUST_READ_NEW)):
        rust = replace_once(rust, old, new, 'nvme.rs')
    result['rust/src/nvme.rs'] = rust
    return result
