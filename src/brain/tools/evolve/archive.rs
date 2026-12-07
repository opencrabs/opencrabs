//! Extraction of the released binary from its on-disk archive
//! (`.tar.gz` on Linux/macOS, `.zip` on Windows), streamed member by member
//! straight to the destination file. The whole archive and the whole member
//! are never held in memory: a memory-capped systemd unit froze mid-update
//! buffering both (#3301), and `evolve` is the recovery path that must stay
//! the most frugal operation in the binary.

use super::super::error::{Result, ToolError};
use std::path::Path;

/// Extract a named file from a .tar.gz archive on disk, streaming it straight
/// into `dest`. Returns the number of bytes written; a member with no payload
/// (for example a tar link entry) yields `Ok(0)`.
pub(super) fn extract_file_from_tar_gz(
    archive_path: &Path,
    file_name: &str,
    dest: &Path,
) -> Result<u64> {
    let file = std::fs::File::open(archive_path).map_err(|e| {
        ToolError::Execution(format!(
            "Failed to open archive {}: {}",
            archive_path.display(),
            e
        ))
    })?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);

    for entry in archive
        .entries()
        .map_err(|e| ToolError::Execution(format!("Failed to read archive: {}", e)))?
    {
        let mut entry =
            entry.map_err(|e| ToolError::Execution(format!("Failed to read entry: {}", e)))?;

        let path = entry
            .path()
            .map_err(|e| ToolError::Execution(format!("Invalid path in archive: {}", e)))?
            .to_path_buf();

        if path.file_name().and_then(|n| n.to_str()) == Some(file_name) {
            let mut out = std::fs::File::create(dest).map_err(|e| {
                ToolError::Execution(format!("Failed to create {}: {}", dest.display(), e))
            })?;
            let written = std::io::copy(&mut entry, &mut out)
                .map_err(|e| ToolError::Execution(format!("Failed to extract: {}", e)))?;
            return Ok(written);
        }
    }

    Err(ToolError::Execution(format!(
        "'{}' not found in archive",
        file_name
    )))
}

/// Extract a named file from a .zip archive on disk, streaming it straight
/// into `dest`. Returns the number of bytes written.
pub(super) fn extract_file_from_zip(
    archive_path: &Path,
    file_name: &str,
    dest: &Path,
) -> Result<u64> {
    let file = std::fs::File::open(archive_path).map_err(|e| {
        ToolError::Execution(format!(
            "Failed to open archive {}: {}",
            archive_path.display(),
            e
        ))
    })?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| ToolError::Execution(format!("Failed to read zip: {}", e)))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| ToolError::Execution(format!("Failed to read zip entry: {}", e)))?;

        let name = entry
            .name()
            .map_err(|e| ToolError::Execution(format!("Failed to read zip entry name: {}", e)))?
            .into_owned();
        if name.ends_with(file_name) {
            let mut out = std::fs::File::create(dest).map_err(|e| {
                ToolError::Execution(format!("Failed to create {}: {}", dest.display(), e))
            })?;
            let written = std::io::copy(&mut entry, &mut out)
                .map_err(|e| ToolError::Execution(format!("Failed to extract: {}", e)))?;
            return Ok(written);
        }
    }

    Err(ToolError::Execution(format!(
        "'{}' not found in zip",
        file_name
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a .tar.gz fixture on disk from `(name, bytes)` pairs, the shape
    /// the release asset uses on unix.
    fn fixture_tar_gz(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write;

        let file = std::fs::File::create(path).expect("create tar.gz fixture");
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        for (name, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            builder
                .append_data(&mut header, *name, *bytes)
                .expect("append tar entry");
        }
        let encoder = builder.into_inner().expect("finish tar");
        encoder.finish().expect("finish gzip");
    }

    /// Build a .zip fixture on disk from `(name, bytes)` pairs.
    fn fixture_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write;

        let file = std::fs::File::create(path).expect("create zip fixture");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in entries {
            writer.start_file(*name, options).expect("start zip entry");
            writer.write_all(bytes).expect("write zip entry");
        }
        writer.finish().expect("finish zip");
    }

    #[test]
    fn tar_gz_member_streams_to_the_destination_file() {
        let home = tempfile::tempdir().expect("temp dir");
        let archive = home.path().join("asset.tar.gz");
        fixture_tar_gz(
            &archive,
            &[("opencrabs", b"terminal"), ("rtk", b"rtk-bytes")],
        );

        let dest = home.path().join("out.bin");
        let written = extract_file_from_tar_gz(&archive, "rtk", &dest).expect("extract rtk member");

        assert_eq!(written, b"rtk-bytes".len() as u64);
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"rtk-bytes");
    }

    #[test]
    fn tar_gz_missing_member_is_an_error() {
        let home = tempfile::tempdir().expect("temp dir");
        let archive = home.path().join("asset.tar.gz");
        fixture_tar_gz(&archive, &[("opencrabs", b"terminal")]);

        let dest = home.path().join("out.bin");
        let error =
            extract_file_from_tar_gz(&archive, "opencrabs-gui", &dest).expect_err("no member");

        assert!(
            error.to_string().contains("not found"),
            "a missing member names the miss, got: {error}"
        );
    }

    #[test]
    fn tar_gz_payload_free_member_reports_zero_bytes() {
        // A tar link entry carries no payload. The GUI install path treats a
        // zero-byte extraction as "not shipped", so the count must surface it.
        let home = tempfile::tempdir().expect("temp dir");
        let archive = home.path().join("asset.tar.gz");
        fixture_tar_gz(&archive, &[("opencrabs-gui", b"")]);

        let dest = home.path().join("out.bin");
        let written =
            extract_file_from_tar_gz(&archive, "opencrabs-gui", &dest).expect("extract member");

        assert_eq!(written, 0, "a payload-free member must report zero bytes");
    }

    #[test]
    fn zip_member_streams_to_the_destination_file() {
        let home = tempfile::tempdir().expect("temp dir");
        let archive = home.path().join("asset.zip");
        fixture_zip(
            &archive,
            &[("opencrabs.exe", b"terminal"), ("rtk.exe", b"rtk-bytes")],
        );

        let dest = home.path().join("out.bin");
        let written = extract_file_from_zip(&archive, "rtk.exe", &dest).expect("extract rtk");

        assert_eq!(written, b"rtk-bytes".len() as u64);
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"rtk-bytes");
    }

    #[test]
    fn zip_missing_member_is_an_error() {
        let home = tempfile::tempdir().expect("temp dir");
        let archive = home.path().join("asset.zip");
        fixture_zip(&archive, &[("opencrabs.exe", b"terminal")]);

        let dest = home.path().join("out.bin");
        let error =
            extract_file_from_zip(&archive, "opencrabs-gui.exe", &dest).expect_err("no member");

        assert!(
            error.to_string().contains("not found"),
            "a missing member names the miss, got: {error}"
        );
    }
}
