//! Match the signed-reexecution behavior of the native host in platform tests.
fn main() {
    // The native integration test re-executes its own Mach-O, as the CLI does.
    if std::env::var("TARGET").as_deref() == Ok("x86_64-apple-darwin") {
        println!("cargo:rustc-link-arg-tests=-Wl,-adhoc_codesign");
    }
}
