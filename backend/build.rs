fn main() {
    // The frontend is embedded by a macro that cargo cannot see the inputs of.
    println!("cargo:rerun-if-changed=../frontend/dist");
}
