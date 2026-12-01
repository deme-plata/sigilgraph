fn main() {
    // The fonts and the whole interface go into the binary: one file to ship.
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).unwrap();

    // Windows only: put the sigil on the .exe itself, so Explorer and any shortcut Windows
    // makes for it show the mark instead of a blank default. Best-effort — if the resource
    // compiler is not there it is skipped, and the running window's own icon is unaffected.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let _ = winresource::WindowsResource::new().set_icon("src/icon.ico").compile();
    }
}
