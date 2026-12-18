//! Version resource: winBar's installer checks ProductName "Spotlite" and FileVersion x.y.z.0
//! against the GitHub release tag, so both come from the package version.

fn main() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let numbers: Vec<&str> = version.split(['.', '-']).take(3).collect();
    let comma = format!("{},0", numbers.join(","));
    let dotted = format!("{}.0", numbers.join("."));
    let rc = format!(
        r#"1 VERSIONINFO
FILEVERSION {comma}
PRODUCTVERSION {comma}
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "Spotlite"
      VALUE "FileVersion", "{dotted}"
      VALUE "ProductName", "Spotlite"
      VALUE "ProductVersion", "{dotted}"
      VALUE "OriginalFilename", "Spotlite.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = format!("{}\\version.rc", std::env::var("OUT_DIR").unwrap_or_default());
    if std::fs::write(&path, rc).is_ok() {
        embed_resource::compile(&path, embed_resource::NONE).manifest_optional().ok();
    }
}
