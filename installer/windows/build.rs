fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    winresource::WindowsResource::new()
        .set_icon("../kittycord.ico")
        .set_manifest_file("app.manifest")
        .set("ProductName", "Kittycord")
        .set("CompanyName", "Kittycord")
        .set("FileDescription", "Kittycord Installer")
        .set("LegalCopyright", "Kittycord contributors, GPL-3.0-or-later")
        .set("OriginalFilename", "Kittycord-Installer.exe")
        .compile()
        .expect("resources compile");
}
