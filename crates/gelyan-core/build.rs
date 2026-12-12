fn main() {
    // sqlx::migrate! embeds known files. Watch the directory for new migrations too.
    println!("cargo::rerun-if-changed=migrations");
}
