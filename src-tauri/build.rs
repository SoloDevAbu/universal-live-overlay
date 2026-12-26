use std::path::PathBuf;

fn main() {
    let mut attributes = tauri_build::Attributes::new();

    // tauri-build embeds its Windows manifest into the app binary only. Test
    // executables link Tauri too and will not start without the manifest, so
    // we embed our own into every executable of this crate instead.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        attributes = attributes
            .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());

        let manifest = PathBuf::from(
            std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"),
        )
        .join("windows-app-manifest.xml");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    }

    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
