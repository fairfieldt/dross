#!/usr/bin/env python3
"""Run the mounted-listing reconciliation code with a deterministic RPC/write race."""
from pathlib import Path
import argparse, subprocess, tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--source', type=Path, default=Path(__file__).resolve().parents[1] / 'src/compat/linux/unix/vfs.rs')
a = parser.parse_args()
source = a.source.read_text()
listed = source[source.index('fn listed('):source.index('/// Brings a mounted directory')]
listing = source[source.index('fn list('):source.index('/// Lists a mounted directory before')]
missing = source[source.index('fn missing('):source.index('fn resolve(')]
harness = r'''
extern crate alloc;
use alloc::{sync::{Arc,Weak},vec::Vec,string::String,collections::BTreeMap};
use core::sync::atomic::{AtomicU64,AtomicBool,Ordering};
type Errno = i32;
const ENOENT: Errno = 2;
struct Mutex<T>(std::sync::Mutex<T>);
impl<T> Mutex<T> {
 const fn new(x:T)->Self { Self(std::sync::Mutex::new(x)) }
 fn lock(&self)->std::sync::MutexGuard<'_,T>{self.0.lock().unwrap()}
}
#[derive(Clone)]
struct Listed {name:String,inode:u64,size:u64,mode:u32,uid:u32,gid:u32,mtime:u64,target:Vec<u8>}
struct Mount {local:AtomicU64,native:AtomicU64,race:AtomicBool,entries:Mutex<Vec<Listed>>,calls:AtomicU64}
impl Mount {
 fn changes(&self)->u64{self.local.load(Ordering::Acquire)+self.native_changes()}
 fn native_changes(&self)->u64{self.native.load(Ordering::Acquire)}
 fn list(&self,_:&str)->Result<Vec<Listed>,Errno>{
  self.calls.fetch_add(1,Ordering::Relaxed);
  let entries=self.entries.lock().clone();
  // A write on an independent open-file endpoint completes after the LIST
  // snapshot and before the client reconciles it with its cached TREE.
  if self.race.swap(false,Ordering::AcqRel){self.local.fetch_add(1,Ordering::Release);}
  Ok(entries)
 }
}
struct Remote {mount:Arc<Mount>,path:Mutex<String>,size:AtomicU64,inode:AtomicU64,links:AtomicU64,
 listed:AtomicBool,listed_at:AtomicU64,needs_prune:AtomicBool,content:Mutex<Weak<()>>,asked:AtomicU64}
struct Attr {mode:u32,uid:u32,gid:u32,atime:u64,mtime:u64,ctime:u64}
struct Node {remote:Option<Remote>}
impl Node {fn inode(&self)->u64{self.remote.as_ref().unwrap().inode.load(Ordering::Relaxed)} fn forget_content(&self){}}
struct Tree {nodes:BTreeMap<String,Arc<Node>>}
static TREE:Mutex<Tree>=Mutex::new(Tree{nodes:BTreeMap::new()});
fn new_node(_:&mut Tree,_:Attr,_:Vec<u8>,remote:Option<Remote>)->Arc<Node>{Arc::new(Node{remote})}
fn parent(path:&str)->&str{path.rsplit_once('/').map(|(p,_)|if p.is_empty(){"/"}else{p}).unwrap_or("/")}
enum Miss {Error(Errno),List(Arc<Node>,String)}
fn main(){
 let entry=Listed{name:"a".into(),inode:42,size:1,mode:0o100644,uid:0,gid:0,mtime:0,target:Vec::new()};
 let mount=Arc::new(Mount{local:0.into(),native:0.into(),race:false.into(),entries:Mutex::new(vec![entry]),calls:0.into()});
 let dir=Arc::new(Node{remote:Some(Remote{mount:mount.clone(),path:Mutex::new("/".into()),size:0.into(),inode:2.into(),links:1.into(),listed:false.into(),listed_at:0.into(),needs_prune:false.into(),content:Mutex::new(Weak::new()),asked:0.into()})});
 TREE.lock().nodes.insert("/d".into(),dir.clone());
 list(&dir,"/d").unwrap();assert!(TREE.lock().nodes.contains_key("/d/a"));
 // A native deletion precedes readdir. An unrelated Linux file write races
 // that directory RPC, so this pass conservatively keeps old cached names.
 mount.entries.lock().clear();mount.native.store(1,Ordering::Release);mount.race.store(true,Ordering::Release);
 list(&dir,"/d").unwrap();
 assert!(TREE.lock().nodes.contains_key("/d/a"));
 assert!(matches!(missing(&TREE.lock(),"/d/not-present"),Miss::Error(ENOENT)),"raced listings must let missing-name lookup finish, not retry into ELOOP");
 // No more mutations: the next readdir must reconcile the removed name.
 list(&dir,"/d").unwrap();
 assert!(!TREE.lock().nodes.contains_key("/d/a"),"a raced listing must not permanently acknowledge an unpruned directory");
 let calls=mount.calls.load(Ordering::Relaxed);list(&dir,"/d").unwrap();
 assert_eq!(mount.calls.load(Ordering::Relaxed),calls,"a clean revision can be cached");
 println!("mounted listing: negative lookup progresses and later readdir prunes native deletion PASS");
}
'''
if 'needs_prune:' not in source:
    harness = harness.replace('needs_prune:AtomicBool,', '').replace('needs_prune:false.into(),', '')
with tempfile.TemporaryDirectory(prefix='dross-listing-cache-') as directory:
    directory = Path(directory)
    code = directory / 'race.rs'
    code.write_text(harness + '\n' + listed + '\n' + listing + '\n' + missing)
    binary = directory / 'race'
    subprocess.run(['rustc', '--edition=2024', '-Awarnings', str(code), '-o', str(binary)], check=True)
    subprocess.run([str(binary)], check=True)
