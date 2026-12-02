// Embeds the app icon, version info and the Windows manifest (DPI awareness,
// long paths, Windows 10/11 compatibility) into kestrel.exe.
fn main() {
    println!("cargo:rerun-if-changed=kestrel.rc");
    println!("cargo:rerun-if-changed=assets/kestrel.manifest");
    println!("cargo:rerun-if-changed=assets/kestrel.ico");
    // On non-Windows hosts this is a no-op, so `cargo check` works anywhere.
    embed_resource::compile("kestrel.rc", embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed Windows resources (needs rc.exe from the Windows SDK / VS Build Tools)");
}
