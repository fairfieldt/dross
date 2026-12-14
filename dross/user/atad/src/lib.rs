//! A parallel ATA (IDE) channel's disks behind the block protocol fsd uses, with what touches the system kept in the
//! program: the channel's ports, its interrupt and the clock are `channel::Hw`, and its bus-master engine
//! `dma::BusMaster`, so the same code drives a fake channel in this crate's tests.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod ali;
pub mod channel;
pub mod cms;
pub mod dma;
pub mod identify;
pub mod scratch;
pub mod service;
pub mod task;
