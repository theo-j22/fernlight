use std::path::Path;

fn main() {
    // Puts WinUI beside the app, so that nothing else has to be installed.
    windows_reactor_setup::as_self_contained();

    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let target = Path::new(&out)
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(Path::parent)
        .expect("cargo builds in a folder of that name")
        .join("Assets");
    std::fs::create_dir_all(&target).expect("the target folder can be written");
    for file in std::fs::read_dir("assets").expect("the assets are here").flatten() {
        std::fs::copy(file.path(), target.join(file.file_name())).expect("an asset can be copied");
    }
    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rerun-if-changed=build.rs");
    resources(&out);
}

/// The icon and the version that Explorer shows for the program.
fn resources(out: &str) {
    let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets the version");
    let numbers = version.replace('.', ",");
    let icon = std::fs::canonicalize("assets/Fernlight.ico").expect("the icon is here");
    let icon = icon.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    let script = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Fernlight (Rust)"
      VALUE "ProductName", "Fernlight (Rust)"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "LegalCopyright", "GPL-3.0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let (from, to) = (Path::new(out).join("app.rc"), Path::new(out).join("app.res"));
    std::fs::write(&from, script).expect("the build folder can be written");
    let done = compiler().is_some_and(|rc| {
        std::process::Command::new(rc).args(["/nologo", "/fo"]).arg(&to).arg(&from).status().is_ok_and(|s| s.success())
    });
    if done {
        println!("cargo:rustc-link-arg-bins={}", to.display());
    } else {
        println!("cargo:warning=The resource compiler of the Windows SDK was not found, so the program has no icon.");
    }
}

/// The newest rc.exe of the Windows SDK.
fn compiler() -> Option<std::path::PathBuf> {
    let kits = Path::new(&std::env::var("ProgramFiles(x86)").ok()?).join("Windows Kits/10/bin");
    let mut found: Vec<_> = std::fs::read_dir(kits).ok()?.flatten().map(|v| v.path().join("x64/rc.exe")).filter(|p| p.exists()).collect();
    found.sort();
    found.pop()
}
