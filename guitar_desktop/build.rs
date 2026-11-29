//! Embeds the app icon and version info in the Windows executable, so the
//! exe, its Start menu shortcut and the taskbar show the icon. Nothing to do
//! on other platforms: Linux and macOS packages carry the icon themselves.

fn main() {
    println!("cargo:rerun-if-changed=../packaging/icons/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../packaging/icons/icon.ico")
            .set("ProductName", "Guitar Virtual Amp")
            .set("FileDescription", "Guitar Virtual Amp")
            .set("LegalCopyright", "Copyright (C) 2025-2026 Breno de Angelo");
        if let Err(e) = res.compile() {
            // A missing resource compiler shouldn't stop a developer build.
            println!("cargo:warning=could not embed the Windows icon: {e}");
        }
    }
}
