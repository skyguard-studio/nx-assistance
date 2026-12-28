fn main() {
    // The address of the server, see `server.rs`.
    println!("cargo:rerun-if-env-changed=NX_SERVER");
}
