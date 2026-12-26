//! The CLI integration tests, one module per area, linked as one binary. The allocation, memory
//! and scaling tests stay binaries of their own: each sets its own global allocator or is run by
//! name under valgrind.

#[path = "../common/mod.rs"]
mod common;

mod catalog;
mod changed_file_ci;
mod cli;
mod corpus;
mod file_lists;
mod fix;
mod fmt;
mod inspect;
mod remote;
mod schemastore;
