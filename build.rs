//! Windows only: give cs2imp.exe a proper version resource and manifest.
//!
//! An .exe with no publisher, product name or version info is exactly what antivirus heuristics score as
//! suspicious. This does not change what the program does; it only labels it. Other targets do nothing.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/cs2imp.manifest");
    println!("cargo:rerun-if-changed=packaging/cs2imp.ico");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set("ProductName", "CS2imp")
            .set("FileDescription", "CS2imp: Source 1 to CS2 map import tool")
            .set("CompanyName", "SamuelH98")
            .set("LegalCopyright", "GPL-3.0-or-later")
            .set("OriginalFilename", "cs2imp.exe")
            .set("InternalName", "cs2imp")
            .set_manifest_file("packaging/cs2imp.manifest")
            // the logo, shown in Explorer, the taskbar and Alt+Tab
            .set_icon("packaging/cs2imp.ico");
        // ProductVersion / FileVersion come from Cargo.toml's version automatically.
        if let Err(e) = res.compile() {
            // Never fail the build over a label (e.g. no resource compiler on a cross-compile host).
            println!("cargo:warning=could not embed Windows version info: {e}");
        }
    }
}
