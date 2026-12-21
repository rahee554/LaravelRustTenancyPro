//! The package's own central migrations as a set this backend can read and run on its own.
//!
//! `crate::migrations::register` adds the same directory to the application's migration set for
//! the framework's `migrate` command. This copy is a separate value, so the backend never depends
//! on what the application registered (D-005: the central registry holds only central migrations).
//!
//! The migration files are compiled once, in `crate::migrations`: the `migrations!` macro loads
//! each file as a module, and loading the same directory twice is a compile error.

pub use crate::migrations::central_migrations as central_schema;
