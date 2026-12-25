//! `laravel::db::migrations!` reads the migrations folder at compile time, and Cargo does not see a
//! file added there by itself. Watching the folder rebuilds the crate when a migration is added,
//! edited or renamed (laravel-rust 0.5.0, docs/packages.md, "Migrations").

fn main() {
    println!("cargo::rerun-if-changed=src/database/migrations");
}
