# Native SQLite VFS

This crate implements SQLite's OS_OTHER interface over explicit Directory/File
capabilities, with the pinned libsqlite3-sys patch and genuine pthread mutexes.
Call `initialize(Config { files, working_directory, temporary_directory })`
before starting SQLite threads. Paths stay within the delegated directory.
Missing directory, entropy or wall-clock authority fails initialization.
The namespace remains fixed for process lifetime.

The client implements positional I/O, sync, complete-set byte-range locks and
WAL shared-memory generation operations. Each SQLite file owns one RPC reader
and one server lock owner. Shared pages are exposed as raw pointers and require
SQLite's WAL synchronization. Dynamic loading is unsupported; database xFetch
uses ordinary reads. This integration does not qualify a Files service's new
lock/shared-region implementation or durable/concurrent storage. Those require
service integration and executable acceptance before persistence is claimed.

The M2 local-page cohort links this actual VFS without delegating storage.
Its HTML/JavaScript/paint test makes no persistence claim. The source is imported
from Servo port commit 7913ded33e0686b366eeb71ececed1bc2415e194.
