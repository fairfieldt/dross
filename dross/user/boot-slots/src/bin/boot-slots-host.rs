//! boot-slots on a disk image, for tests: the partition is BLOCKS 4 KiB blocks at byte OFFSET of IMAGE.
//! Usage: boot-slots-host IMAGE OFFSET BLOCKS (format | install FILE [--trial] | confirm | revert | rollback | clear |
//!        check-write | status)
//! `format` makes a new FAT there (IMAGE is made, or grown to hold it), in 512-byte sectors as GRUB and a disk of
//! 512-byte blocks read it, labelled DROSSBOOT: the Sony VAIO's D:\dross\boot.img is one (vaio/xp.py setup).
use boot_slots::{BlockDevice, Outcome};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};

const BLOCK: usize = 4096;

struct Partition {
    file: File,
    offset: u64,
    blocks: u64,
}

impl BlockDevice for Partition {
    type Error = std::io::Error;
    fn block_bytes(&self) -> usize {
        BLOCK
    }
    fn blocks(&self) -> u64 {
        self.blocks
    }
    fn most_blocks(&self) -> u32 {
        256
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> std::io::Result<()> {
        assert!(lba + (buf.len() / BLOCK) as u64 <= self.blocks, "read past the partition");
        self.file.seek(SeekFrom::Start(self.offset + lba * BLOCK as u64))?;
        self.file.read_exact(buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> std::io::Result<()> {
        assert!(lba + (buf.len() / BLOCK) as u64 <= self.blocks, "write past the partition");
        self.file.seek(SeekFrom::Start(self.offset + lba * BLOCK as u64))?;
        self.file.write_all(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.sync_data()
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert!(args.len() >= 5, "usage: boot-slots-host IMAGE OFFSET BLOCKS COMMAND [ARGS]");
    let (offset, blocks): (u64, u64) = (args[2].parse().unwrap(), args[3].parse().unwrap());
    if args[4] == "format" {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&args[1]).unwrap();
        let end = offset + blocks * BLOCK as u64;
        if file.metadata().unwrap().len() < end {
            file.set_len(end).unwrap();
        }
        let mut disk = boot_slots::Disk::new(Partition { file, offset, blocks });
        let options = fatfs::FormatVolumeOptions::new().bytes_per_sector(512).volume_label(*b"DROSSBOOT  ");
        fatfs::format_volume(&mut disk, options).unwrap();
        let fs = boot_slots::open(disk.into_inner()).unwrap();
        println!("formatted: {:?}, {} bytes per cluster, {} clusters free", fs.fat_type(), fs.cluster_size(),
            fs.stats().unwrap().free_clusters());
        fs.unmount().unwrap();
        return;
    }
    let file = OpenOptions::new().read(true).write(true).open(&args[1]).unwrap();
    let partition = Partition { file, offset, blocks };
    let fs = boot_slots::open(partition).unwrap();
    let result: Outcome<boot_slots::Status> = match args[4].as_str() {
        "install" => {
            let data = std::fs::read(&args[5]).unwrap();
            let sha: [u8; 32] = Sha256::digest(&data).into();
            let mut at = 0;
            let mut source = |buf: &mut [u8]| -> Outcome<usize> {
                let n = buf.len().min(data.len() - at);
                buf[..n].copy_from_slice(&data[at..at + n]);
                at += n;
                Ok(n)
            };
            boot_slots::install(&fs, data.len() as u64, sha, &mut source, args.iter().any(|a| a == "--trial"))
        }
        "confirm" => boot_slots::confirm(&fs),
        "revert" => boot_slots::revert(&fs),
        "rollback" => boot_slots::rollback(&fs),
        "clear" => boot_slots::clear(&fs),
        "check-write" => boot_slots::check_write(&fs),
        "status" => Ok(boot_slots::status(&fs)),
        other => panic!("unknown command {other}"),
    };
    fs.unmount().unwrap();
    match result {
        Ok(status) => println!("{status:?}"),
        Err(error) => {
            println!("error: {error}");
            std::process::exit(1);
        }
    }
}
