fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=tests/tenant_migrations");
    println!("cargo:rerun-if-changed=tests/failing_migrations");
}
