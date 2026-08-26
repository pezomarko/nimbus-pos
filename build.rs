fn main() {
    // sqlx::migrate! embeds ./migrations at compile time — without this, adding
    // a migration file alone doesn't trigger a recompile and it never runs.
    println!("cargo:rerun-if-changed=migrations");
}
