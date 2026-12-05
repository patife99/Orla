fn main() {
    println!("cargo:rustc-link-arg-cdylib=/DELAYLOAD:orla-probe-delayed.dll");
    println!("cargo:rustc-link-lib=delayimp");
}
