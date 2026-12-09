//! Embeds the Info.plist the App Sandbox needs into the RAR helper on macOS (#51, D94).

fn main() {
    println!("cargo:rerun-if-changed=unrar-Info.plist");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = concat!(env!("CARGO_MANIFEST_DIR"), "/unrar-Info.plist");
        println!(
            "cargo:rustc-link-arg-bin=symmedia-unrar=-Wl,-sectcreate,__TEXT,__info_plist,{plist}"
        );
    }
}
