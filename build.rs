fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=tests/tenant_migrations");
    println!("cargo:rerun-if-changed=tests/failing_migrations");
    println!("cargo:rerun-if-changed=tests/resource_central_migrations");
    println!("cargo:rerun-if-changed=tests/resource_tenant_migrations");
    println!("cargo:rerun-if-changed=tests/queue_central_migrations");
    println!("cargo:rerun-if-changed=tests/rls_central_migrations");
}
