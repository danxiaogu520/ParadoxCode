//! Derive targeted packages from the exact CI extension and verified native archives.
use super::*;
use release::{ArchiveKind, ServerArtifact};
use std::io::{Cursor, Write};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(super) fn platform(target: &ServerArtifact) -> Result<&'static str, String> {
    match target.target.as_str() {
        "x86_64-pc-windows-msvc" => Ok("win32-x64"),
        "x86_64-unknown-linux-gnu" => Ok("linux-x64"),
        "aarch64-unknown-linux-gnu" => Ok("linux-arm64"),
        "x86_64-apple-darwin" => Ok("darwin-x64"),
        "aarch64-apple-darwin" => Ok("darwin-arm64"),
        other => Err(format!("no VSIX platform for {other}")),
    }
}

pub(super) fn name(version: &str, platform: &str) -> String {
    format!("paradoxcode-vscode-{version}-{platform}.vsix")
}

pub(super) fn local(root: &Path, args: &Args) -> Result<String, String> {
    let version = workspace_version(root)?;
    let base = args.path("--vsix").ok_or("missing --vsix")?;
    let server = args.path("--directory").ok_or("missing --directory")?;
    let (limits, targets) = release::load_contract(root).map_err(|e| e.to_string())?;
    let triple = args.required("--target")?;
    let target = targets
        .iter()
        .find(|t| t.target == triple)
        .ok_or("unsupported target")?;
    verify_vsix(&base, &version)?;
    let archive = server.join(target.archive_name(&version));
    release::verify_archive(
        &archive,
        &server.join(target.checksum_name(&version)),
        target,
        &limits,
    )
    .map_err(|e| e.to_string())?;
    let path = report::output(
        root,
        &root.join("target").join(name(&version, platform(target)?)),
        "",
    )?;
    let bytes =
        package(&base, &archive, target, limits.executable_bytes).map_err(|e| e.to_string())?;
    release::atomic_write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

// The caller verifies the single-file archive, checksum, name and size before packaging.
pub(super) fn package(
    base: &Path,
    archive: &Path,
    target: &ServerArtifact,
    limit: u64,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let platform = platform(target)?;
    let binary = format!("extension/bin/{platform}/{}", target.binary);
    let mut input = ZipArchive::new(fs::File::open(base)?)?;
    let mut output = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        // Preserve executable bits even when cross-packaging on Windows.
        .system(zip::System::Unix)
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default());
    let mut metadata = 0;
    for i in 0..input.len() {
        let entry = input.by_index(i)?;
        let name = entry.name()?.into_owned();
        if name.starts_with("extension/bin/") {
            return Err("unexpected native payload in CI VSIX".into());
        }
        let (marker, replacement) = match name.as_str() {
            "extension.vsixmanifest" => (
                "<Identity ",
                format!("<Identity TargetPlatform=\"{platform}\" "),
            ),
            "[Content_Types].xml" => (
                "</Types>",
                format!(
                    "<Override PartName=\"/{binary}\" ContentType=\"application/octet-stream\"/></Types>"
                ),
            ),
            _ => {
                output.raw_copy_file(entry)?;
                continue;
            }
        };
        let mut xml = String::new();
        entry.take(1024 * 1024 + 1).read_to_string(&mut xml)?;
        if xml.len() > 1024 * 1024
            || xml.matches(marker).count() != 1
            || xml.contains("TargetPlatform=")
        {
            return Err(format!("invalid universal VSIX metadata: {name}").into());
        }
        output.start_file(name, options)?;
        output.write_all(xml.replace(marker, &replacement).as_bytes())?;
        metadata += 1;
    }
    if metadata != 2 {
        return Err("missing VSIX metadata".into());
    }
    output.start_file(binary, options.unix_permissions(0o755))?;
    let file = fs::File::open(archive)?;
    let mut copy = |reader: &mut dyn Read| std::io::copy(&mut reader.take(limit + 1), &mut output);
    let size = match target.archive_kind().map_err(|e| e.to_string())? {
        ArchiveKind::Zip => copy(&mut ZipArchive::new(file)?.by_name(&target.binary)?)?,
        ArchiveKind::TarGz => {
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
            let mut entry = tar.entries()?.next().ok_or("missing server")??;
            copy(&mut entry)?
        }
    };
    if size == 0 || size > limit {
        return Err("invalid bundled executable size".into());
    }
    Ok(output.finish()?.into_inner())
}
