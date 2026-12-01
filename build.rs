fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=explorer-icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("icon.ico")
            .set_icon_with_id("explorer-icon.ico", "2")
            .set("ProductName", "Starkee DiskMap")
            .set("FileDescription", "Starkee DiskMap")
            .compile()?;
    }
    Ok(())
}
