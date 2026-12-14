fn main() {
    // a host does not start a scene whose memory declares no maximum, or one past 512 MiB
    println!("cargo:rustc-link-arg-cdylib=--max-memory=536870912");
}
