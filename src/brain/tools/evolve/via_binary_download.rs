//! The pre-built-binary upgrade strategy: download the release asset for
//! this platform, health-check it, swap it over the running binary with
//! rollback on failure, then schedule the restart.

use super::super::error::Result;
use super::super::r#trait::ToolResult;
use super::EvolveTool;
use super::archive::{extract_file_from_tar_gz, extract_file_from_zip};
use super::binary_health::{get_binary_migration_count, health_check_binary};
use super::restart_status::RestartStatus;
use super::systemd::{
    EVOLVE_UNIT_PREFIX, RestartPlan, build_systemd_restart_command, select_restart_targets,
    sweep_stale_evolve_units,
};
use super::verify::hex_from_digest;
use crate::brain::agent::ProgressEvent;
use crate::utils::install::{binary_name, platform_suffix};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Write;

impl EvolveTool {
    /// Update by downloading a pre-built binary from GitHub releases.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn evolve_via_binary_download(
        &self,
        sid: uuid::Uuid,
        client: &reqwest::Client,
        release: &Value,
        current_version: &str,
        latest_tag: &str,
        latest_version: &str,
        current_user_version: Option<i64>,
    ) -> Result<ToolResult> {
        let suffix = match platform_suffix() {
            Some(s) => s,
            None => {
                return Ok(ToolResult::error(format!(
                    "Unsupported platform: {}/{}. Build from source instead.",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )));
            }
        };

        // Root-swap opt-out (OC-03). Default allows it, so an existing root
        // daemon keeps auto-updating and a forgotten flag never breaks updates.
        // Only an operator who explicitly set evolve_allow_root=false is
        // refused here, with a note on what to do. The checksum verification
        // below is the real integrity gate and runs regardless.
        if super::verify::running_as_root()
            && !crate::config::Config::current().agent.evolve_allow_root
        {
            return Ok(ToolResult::error(
                "Refusing to self-update while running as root: [agent] evolve_allow_root is \
                 false. A root binary swap means a compromised release would run as root. To \
                 proceed, set [agent] evolve_allow_root = true (the default), or build from source \
                 under a non-root user."
                    .to_string(),
            ));
        }

        let is_windows = std::env::consts::OS == "windows";
        let ext = if is_windows { "zip" } else { "tar.gz" };
        let expected_asset = format!("opencrabs-{}-{}.{}", latest_tag, suffix, ext);

        let assets = release["assets"].as_array();
        let download_url = assets
            .and_then(|arr| {
                arr.iter().find_map(|a| {
                    let name = a["name"].as_str()?;
                    if name == expected_asset {
                        a["browser_download_url"].as_str().map(String::from)
                    } else {
                        None
                    }
                })
            })
            .or_else(|| {
                // Fallback: try legacy naming without version tag
                let legacy_asset = format!("opencrabs-{}.{}", suffix, ext);
                assets.and_then(|arr| {
                    arr.iter().find_map(|a| {
                        let name = a["name"].as_str()?;
                        if name == legacy_asset {
                            a["browser_download_url"].as_str().map(String::from)
                        } else {
                            None
                        }
                    })
                })
            });

        let download_url = match download_url {
            Some(url) => url,
            None => {
                return Ok(ToolResult::error(format!(
                    "No binary found for {} in v{}. Expected: {}. \
                     Available assets: {}. Build from source instead.",
                    suffix,
                    latest_version,
                    expected_asset,
                    assets
                        .map(|arr| arr
                            .iter()
                            .filter_map(|a| a["name"].as_str())
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default()
                )));
            }
        };

        // Pin the asset host before fetching (OC-03): a release JSON whose
        // browser_download_url points off-GitHub must not be fetched at all.
        if !super::verify::is_allowed_download_host(&download_url) {
            return Ok(ToolResult::error(format!(
                "Refusing to download the release asset from an unexpected host: {download_url}. \
                 Build from source instead."
            )));
        }

        // Download
        if let Some(ref cb) = self.progress {
            cb(
                sid,
                ProgressEvent::IntermediateText {
                    text: format!("Downloading opencrabs v{}...", latest_version),
                    reasoning: None,
                },
            );
        }

        tracing::info!(
            target: "evolve",
            url = %download_url,
            expected_asset = %expected_asset,
            session_id = %sid,
            "evolve: downloading release asset"
        );
        // Stream the asset straight to a temp file while hashing it, so the
        // archive never sits whole in RAM (#3301). Buffering both the archive
        // and the extracted binary pushed a memory-capped unit over its
        // ceiling mid-update and the release silently never landed.
        let (archive_tmp, archive_digest, archive_bytes_len) =
            match super::verify::get_with_retry(client, &download_url).await {
                Ok(mut resp) if resp.status().is_success() => {
                    let content_length = resp.content_length();
                    let tmp = match tempfile::NamedTempFile::new() {
                        Ok(tmp) => tmp,
                        Err(e) => {
                            tracing::warn!(
                                target: "evolve",
                                error = %e,
                                session_id = %sid,
                                "evolve: failed to create the temp file for the archive"
                            );
                            return Ok(ToolResult::error(format!(
                                "Failed to create a temp file for the download: {e}"
                            )));
                        }
                    };
                    let mut hasher = Sha256::new();
                    let mut total: u64 = 0;
                    let mut writer = tmp.as_file();
                    loop {
                        match resp.chunk().await {
                            Ok(Some(chunk)) => {
                                if let Err(e) = writer.write_all(&chunk) {
                                    tracing::warn!(
                                        target: "evolve",
                                        error = %e,
                                        session_id = %sid,
                                        "evolve: failed to write the archive stream to disk"
                                    );
                                    return Ok(ToolResult::error(format!(
                                        "Download from {download_url} failed mid-stream: {e}"
                                    )));
                                }
                                hasher.update(&chunk);
                                total += chunk.len() as u64;
                            }
                            Ok(None) => break,
                            Err(e) => {
                                tracing::warn!(
                                    target: "evolve",
                                    url = %download_url,
                                    error = %e,
                                    session_id = %sid,
                                    "evolve: download body read failed"
                                );
                                return Ok(ToolResult::error(format!(
                                    "Download from {download_url} failed mid-stream: {e}"
                                )));
                            }
                        }
                    }
                    if let Err(e) = writer.flush() {
                        tracing::warn!(
                            target: "evolve",
                            error = %e,
                            session_id = %sid,
                            "evolve: failed to flush the archive temp file"
                        );
                        return Ok(ToolResult::error(format!(
                            "Download from {download_url} failed mid-stream: {e}"
                        )));
                    }
                    if total == 0 {
                        tracing::warn!(
                            target: "evolve",
                            url = %download_url,
                            content_length = ?content_length,
                            session_id = %sid,
                            "evolve: download returned empty body"
                        );
                        return Ok(ToolResult::error(format!(
                            "Download from {download_url} returned an empty file \
                             (content-length={content_length:?}). The release asset \
                             may still be uploading — try again in a few minutes."
                        )));
                    }
                    let digest = hex_from_digest(hasher.finalize().into());
                    (tmp, digest, total)
                }
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let body_excerpt: String = body.chars().take(200).collect();
                tracing::warn!(
                    target: "evolve",
                    url = %download_url,
                    %status,
                    body_excerpt = %body_excerpt,
                    session_id = %sid,
                    "evolve: download returned non-2xx"
                );
                return Ok(ToolResult::error(format!(
                    "Download from {download_url} failed with status {status}{}",
                    if body_excerpt.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" — body: {body_excerpt}")
                    }
                )));
            }
            Err(e) => {
                tracing::warn!(
                    target: "evolve",
                    url = %download_url,
                    error = %e,
                    session_id = %sid,
                    "evolve: download request failed after retries"
                );
                return Ok(ToolResult::error(format!(
                    "Download from {download_url} failed: {e}. Nothing was changed, run /evolve \
                     again to retry."
                )));
            }
        };

        tracing::info!(
            target: "evolve",
            asset = %expected_asset,
            bytes = archive_bytes_len,
            session_id = %sid,
            "evolve: download complete"
        );

        // Integrity: verify the archive against the release's SHA256SUMS before
        // it is ever extracted or swapped in (OC-03). The prior gate was only a
        // `--version` health probe, which a hostile binary passes. Fails closed:
        // no SHA256SUMS, no entry, or a mismatch aborts the swap. The asset name
        // in SHA256SUMS is the download URL's basename.
        let sums_asset =
            super::verify::asset_basename(&download_url).unwrap_or_else(|| expected_asset.clone());
        if let Some(ref cb) = self.progress {
            cb(
                sid,
                ProgressEvent::IntermediateText {
                    text: "Verifying release checksum...".into(),
                    reasoning: None,
                },
            );
        }
        if let Err(failure) =
            super::verify::verify_asset_checksum(client, release, &sums_asset, &archive_digest)
                .await
        {
            let message = super::verify::failure_message(&failure);
            tracing::error!(
                target: "evolve",
                asset = %sums_asset,
                transient = failure.is_transient(),
                reason = %failure.message(),
                session_id = %sid,
                "evolve: checksum verification failed, refusing to swap"
            );
            return Ok(ToolResult::error(message));
        }
        tracing::info!(
            target: "evolve",
            asset = %sums_asset,
            session_id = %sid,
            "evolve: checksum verified against SHA256SUMS"
        );

        // Locate current executable. Use running_binary_path() (not raw
        // current_exe()) so a retry after a previous in-place swap doesn't
        // capture a "<path> (deleted)" path and write the next binary to a
        // literal "opencrabs (deleted)" file.
        let exe_path = match crate::brain::self_update::running_binary_path() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(
                    target: "evolve",
                    error = %e,
                    session_id = %sid,
                    "evolve: current_exe() failed — cannot locate running binary"
                );
                return Ok(ToolResult::error(format!(
                    "Cannot locate current binary: {e}"
                )));
            }
        };

        // Write temp file. The temp name is process-unique so a second
        // opencrabs process evolving at the same time (the in-process
        // single-flight guard can't see other processes) doesn't write to and
        // exec the same file — that collision produced the ETXTBSY/ENOENT
        // health-check failures.
        let tmp_path = exe_path.with_extension(format!("evolve_tmp.{}", std::process::id()));

        // Extract the new binary straight from the on-disk archive into the
        // temp file, one stream at a time (#3301). A missing member is a hard
        // failure, same as before.
        let bin_name = binary_name();
        if is_windows {
            extract_file_from_zip(archive_tmp.path(), bin_name, &tmp_path)?;
        } else {
            extract_file_from_tar_gz(archive_tmp.path(), bin_name, &tmp_path)?;
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o755);
            if let Err(e) = std::fs::set_permissions(&tmp_path, perms) {
                tracing::warn!(
                    target: "evolve",
                    tmp_path = %tmp_path.display(),
                    error = %e,
                    session_id = %sid,
                    "evolve: failed to set 0o755 on temp binary"
                );
                let _ = std::fs::remove_file(&tmp_path);
                return Ok(ToolResult::error(format!(
                    "Failed to set permissions on {}: {e}",
                    tmp_path.display()
                )));
            }
        }

        // Health-check before swap
        if let Some(ref cb) = self.progress {
            cb(
                sid,
                ProgressEvent::IntermediateText {
                    text: "Verifying new binary...".into(),
                    reasoning: None,
                },
            );
        }

        if let Err(reason) = health_check_binary(&tmp_path).await {
            tracing::warn!(
                target: "evolve",
                tmp_path = %tmp_path.display(),
                %reason,
                session_id = %sid,
                "evolve: pre-swap health check failed, discarding new binary"
            );
            let _ = std::fs::remove_file(&tmp_path);
            return Ok(ToolResult::error(format!(
                "Health check failed ({reason}). Keeping current v{current_version}."
            )));
        }

        // Migration compatibility check: ensure new binary can handle the current DB schema
        if let Some(db_version) = current_user_version {
            match get_binary_migration_count(&tmp_path).await {
                Ok(new_migration_count) => {
                    let db_migration = db_version as usize;
                    if db_migration > new_migration_count {
                        tracing::warn!(
                            target: "evolve",
                            db_user_version = db_version,
                            new_binary_migration_count = new_migration_count,
                            session_id = %sid,
                            "evolve: database schema v{} is newer than new binary's migration \
                             count v{} — refusing to swap",
                            db_migration,
                            new_migration_count,
                        );
                        let _ = std::fs::remove_file(&tmp_path);
                        return Ok(ToolResult::error(format!(
                            "Database schema v{db_migration} is newer than v{latest_version}'s \
                             migration support (v{new_migration_count}). \
                             Keeping current v{current_version}. \
                             This usually means the release predates your database schema."
                        )));
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        target: "evolve",
                        error = %e,
                        session_id = %sid,
                        "evolve: could not determine new binary's migration count, \
                         skipping compatibility check"
                    );
                }
            }
        }

        // Backup
        let backup_path = exe_path.with_extension("evolve_backup");
        if let Err(e) = std::fs::copy(&exe_path, &backup_path) {
            tracing::warn!(
                target: "evolve",
                exe_path = %exe_path.display(),
                backup_path = %backup_path.display(),
                error = %e,
                session_id = %sid,
                "evolve: backup copy failed — rollback will not be possible if swap goes bad"
            );
        }

        // Unlink old binary first so the directory entry is freed. On Linux,
        // rename(2) by itself already replaces the directory entry atomically
        // without touching the old inode (the running process keeps its mapped
        // memory).  We still do remove_file first as a belt-and-suspenders
        // guard against NFS / FUSE mounts where rename(2) may behave
        // differently when the target is a running executable.
        //
        // Failure here is non-fatal: if exe_path is already gone or we lack
        // permission, the rename below will surface the real error. Logged
        // at debug so a future incident can still see whether the unlink
        // succeeded (helps distinguish "rename failed because exe was
        // busy" from "rename failed because directory is read-only" etc.).
        // Windows cannot unlink a running image at all: the OS keeps the file
        // open for the mapped executable, so remove_file always fails with
        // sharing violation (32) AND the subsequent rename onto the path
        // fails too. What Windows DOES allow is renaming a loaded exe — the
        // mapping follows the file, not the path. So move the live binary
        // aside to a sibling name first; the shared `rename(tmp -> exe)`
        // below then lands unobstructed, and the existing health-check
        // rollback (which renames the backup copy back) keeps working
        // unchanged. The .old sibling is cleaned up next to the backup.
        #[cfg(windows)]
        let aside_path = {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            let mut p = exe_path.clone().into_os_string();
            p.push(format!(".old-{stamp}"));
            std::path::PathBuf::from(p)
        };
        #[cfg(windows)]
        {
            // Interrupted evolves leave .old-* siblings beside the binary,
            // so collect them here as hygiene: the success path deletes its
            // own copy, which bounds a crash to one leftover file. Deleting
            // an image another live process is running from fails with a
            // sharing violation, which we ignore; only truly dead orphans
            // get collected, so this can never pull a running binary's rug.
            if let (Some(dir), Some(name)) = (exe_path.parent(), exe_path.file_name()) {
                // Only the exact shape this code writes: "<name>.old-<nanos>",
                // where the suffix is a decimal stamp. A bare `starts_with`
                // on ".old" would also collect an operator's own
                // `opencrabs.exe.old.bak` sitting beside the binary.
                let prefix = format!("{}.old-", name.to_string_lossy());
                if let Ok(rd) = std::fs::read_dir(dir) {
                    for entry in rd.flatten() {
                        let fname = entry.file_name();
                        let f = fname.to_string_lossy();
                        let ours = f.strip_prefix(&prefix).is_some_and(|stamp| {
                            !stamp.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit())
                        });
                        if ours {
                            let _ = std::fs::remove_file(entry.path());
                        }
                    }
                }
            }
            if let Err(e) = std::fs::rename(&exe_path, &aside_path) {
                tracing::warn!(
                    target: "evolve",
                    exe_path = %exe_path.display(),
                    aside = %aside_path.display(),
                    error = %e,
                    session_id = %sid,
                    "evolve: could not move the running exe aside"
                );
                let _ = std::fs::remove_file(&tmp_path);
                return Ok(ToolResult::error(format!(
                    "Cannot replace the running binary at {} on Windows: {e}. \
                     The update download is intact. Stop this process (close its \
                     terminal, or end the opencrabs process in Task Manager) and \
                     re-run evolve to swap it in. There is no service manager on \
                     this platform yet; see #1821.",
                    exe_path.display()
                )));
            }
        }

        #[cfg(not(windows))]
        if let Err(e) = std::fs::remove_file(&exe_path) {
            tracing::debug!(
                target: "evolve",
                exe_path = %exe_path.display(),
                error = %e,
                session_id = %sid,
                "evolve: pre-rename unlink failed (non-fatal; rename will report the real error if any)"
            );
        }
        if let Err(e) = std::fs::rename(&tmp_path, &exe_path) {
            tracing::warn!(
                target: "evolve",
                tmp_path = %tmp_path.display(),
                exe_path = %exe_path.display(),
                error = %e,
                session_id = %sid,
                "evolve: atomic rename of tmp -> exe failed"
            );
            let _ = std::fs::remove_file(&tmp_path);
            // The Windows move-aside above means exe_path is EMPTY right
            // now: the live image sits at aside_path. Restore it before
            // returning, or a failed swap takes the installation offline
            // until a human notices. The running process keeps executing
            // from its mapped image either way; this is about the next
            // launch, not this one.
            #[cfg(windows)]
            {
                if let Err(re) = std::fs::rename(&aside_path, &exe_path) {
                    tracing::error!(
                        target: "evolve",
                        exe_path = %exe_path.display(),
                        aside = %aside_path.display(),
                        swap_error = %e,
                        restore_error = %re,
                        session_id = %sid,
                        "evolve: swap failed AND the move-aside restore failed; manual recovery required"
                    );
                    return Ok(ToolResult::error(format!(
                        "Failed to replace binary at {}: {e}. Restore ALSO failed ({re}): \
                     the previous executable is at {} and must be moved back manually.",
                        exe_path.display(),
                        aside_path.display(),
                    )));
                }
            }
            // Report the state that actually holds, not the state the
            // Windows branch is supposed to have produced. The restore above
            // is cfg(windows); on Unix the pre-rename unlink already removed
            // exe_path, so a hardcoded "was restored" told the operator to
            // retry with a binary that is not there. exists() is the fact.
            let still_there = exe_path.exists();
            return Ok(ToolResult::error(if still_there {
                format!(
                    "Failed to replace binary at {}: {e}. The previous executable is still in \
                     place; re-run evolve to retry the swap.",
                    exe_path.display()
                )
            } else {
                format!(
                    "Failed to replace binary at {}: {e}. The previous executable is gone -- it \
                     was unlinked before the rename, so there is nothing to restore on this \
                     platform. Reinstall from the release artifact, then re-run evolve.",
                    exe_path.display()
                )
            }));
        }

        // Post-swap verification
        if let Err(reason) = health_check_binary(&exe_path).await {
            if backup_path.exists() {
                // std::fs::rename does overwrite an existing target on
                // Windows (MoveFileExW with a SetFileInformationByHandle
                // fallback), so clearing the health-check-failed exe first
                // is belt-and-braces for pre-1607 hosts and for filesystems
                // without FileRenameInfoEx, not a prerequisite. The file is
                // no longer a loaded image (the running process is served by
                // the .old copy), so the delete should succeed; if it does
                // not, the rename below lands in the CRITICAL arm with a
                // truthful error. On Unix rename(2) replaces atomically, so
                // there is nothing to do.
                #[cfg(windows)]
                let _ = std::fs::remove_file(&exe_path);
                if let Err(e) = std::fs::rename(&backup_path, &exe_path) {
                    tracing::error!(
                        target: "evolve",
                        exe_path = %exe_path.display(),
                        backup_path = %backup_path.display(),
                        post_swap_reason = %reason,
                        rollback_error = %e,
                        session_id = %sid,
                        "evolve: CRITICAL — post-swap health check failed AND rollback failed; \
                         binary at exe_path is broken and backup could not be restored. \
                         Manual recovery needed."
                    );
                    return Ok(ToolResult::error(format!(
                        "CRITICAL: New binary failed ({reason}) AND rollback failed: {e}. \
                         Manual recovery needed (backup is at {}).",
                        backup_path.display()
                    )));
                }
                tracing::error!(
                    target: "evolve",
                    exe_path = %exe_path.display(),
                    post_swap_reason = %reason,
                    session_id = %sid,
                    "evolve: post-swap health check failed, rolled back to previous version"
                );
                return Ok(ToolResult::error(format!(
                    "New binary failed post-swap ({reason}). Rolled back to v{current_version}."
                )));
            }
            tracing::error!(
                target: "evolve",
                exe_path = %exe_path.display(),
                post_swap_reason = %reason,
                session_id = %sid,
                "evolve: post-swap health check failed and no backup exists for rollback"
            );
            return Ok(ToolResult::error(format!(
                "New binary failed post-swap ({reason}). No backup for rollback."
            )));
        }

        let _ = std::fs::remove_file(&backup_path);
        // Success: the moved-aside .old copy is dead weight — this process
        // is served by its image mapping, not its directory entry. Best
        // effort: a leftover .old is removed at the start of the next
        // evolve's move-aside, so a crash here never accumulates cruft
        // beyond one file.
        #[cfg(windows)]
        {
            let _ = std::fs::remove_file(&aside_path);
        }

        // Extract the bundled RTK binary from the same archive.
        // The release workflow packs `rtk` alongside `opencrabs` into the
        // release asset. This is best-effort: older releases without RTK
        // or extraction failures should not block the evolve.
        let rtk_bin_name = if is_windows { "rtk.exe" } else { "rtk" };
        let rtk_path = exe_path
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join(rtk_bin_name);
        let rtk_result = if is_windows {
            extract_file_from_zip(archive_tmp.path(), rtk_bin_name, &rtk_path)
        } else {
            extract_file_from_tar_gz(archive_tmp.path(), rtk_bin_name, &rtk_path)
        };
        match rtk_result {
            Ok(rtk_bytes) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perms = std::fs::Permissions::from_mode(0o755);
                    if let Err(e) = std::fs::set_permissions(&rtk_path, perms) {
                        tracing::warn!(
                            target: "evolve",
                            rtk_path = %rtk_path.display(),
                            error = %e,
                            "evolve: extracted RTK but failed to set executable permissions"
                        );
                    }
                }
                tracing::info!(
                    target: "evolve",
                    rtk_path = %rtk_path.display(),
                    bytes = rtk_bytes,
                    session_id = %sid,
                    "evolve: extracted and installed bundled RTK binary"
                );
            }
            Err(e) => {
                // Older releases may not bundle RTK — not a failure
                tracing::debug!(
                    target: "evolve",
                    error = %e,
                    session_id = %sid,
                    "evolve: no RTK binary found in release archive (expected in newer releases)"
                );
            }
        }

        // Install the desktop client the same archive carries. It is a
        // separate executable, so swapping only `opencrabs` leaves the window
        // running the previous release forever. Best effort like RTK above: a
        // TUI-only archive has nothing to extract and must not fail the
        // upgrade.
        install_desktop_client(archive_tmp.path(), &exe_path, is_windows, sid).await;

        // The on-disk archive has served every extraction; the temp file
        // self-deletes here so nothing large lingers past the swap.
        drop(archive_tmp);

        // Schedule a delayed daemon restart for systemd-managed services.
        // This runs 3 seconds after the tool returns, giving the current
        // response enough time to be delivered before the daemon exits.
        //
        // We use systemd-run --on-active=N, which creates a transient timer
        // unit tracked by PID 1, outside our service cgroup.  This means the
        // timer survives even after the restart kills the current process.
        //
        // The restart target is a resolved unit list, never the discovery
        // glob. The transient unit systemd-run creates is named
        // `opencrabs-evolve-<pid>`, which the glob also matches, so a glob
        // used as the restart target contains its own executor: systemd
        // SIGTERMs the transient unit mid-job, retries until
        // `start-limit-hit`, and every retry re-issues the restart job, so
        // the daemon is churned several times inside one second (#2081).
        // Adding a new profile (e.g. opencrabs-staging.service) is still
        // picked up automatically, because the glob remains the discovery
        // pattern the resolver lists with.
        //
        // Pre-flight resolves the units and the bus. A confirmed zero match
        // means the scheduled restart would be a no-op, the same
        // user-visible symptom as #136 (agent says "Evolved!", daemon never
        // restarts) for a different reason (unit name mismatch instead of a
        // missing restart), so we skip the spawn and tell the user honestly.
        //
        // OpenCrabs is commonly installed as a user-level systemd service
        // (`systemctl --user`), so if system-level units return 0 the
        // resolver falls through and checks user-level units too.
        let mut restart_status = RestartStatus::NotSystemd;
        if std::path::Path::new("/run/systemd/system").exists() {
            match select_restart_targets(sid) {
                RestartPlan::NoUnitsMatched => {
                    restart_status = RestartStatus::NoUnitsMatched;
                }
                RestartPlan::Unresolved => {
                    restart_status = RestartStatus::Unresolved;
                }
                RestartPlan::Targets(targets) => {
                    let pid = std::process::id();
                    let unit_name = format!("{EVOLVE_UNIT_PREFIX}{pid}");
                    // Garbage-collect spent evolve units from prior runs before
                    // scheduling a fresh one. Without --collect (unsupported on
                    // old systemd) finished/failed `opencrabs-evolve-<pid>`
                    // units pile up indefinitely; reset-failed clears them and
                    // works on every systemd we target. Best-effort: a cleanup
                    // failure must not block the restart.
                    sweep_stale_evolve_units(targets.user, sid);
                    // Failure to spawn systemd-run is the most user-visible
                    // regression mode: the binary on disk is updated, the
                    // agent says "Evolved!", but the daemon keeps running
                    // the old inode forever because no restart was ever
                    // scheduled. Log at warn so the user has actionable
                    // forensic evidence when "evolve said success but
                    // didn't restart" happens, exactly the symptom this
                    // whole code path was added to prevent (#136).
                    match build_systemd_restart_command(pid, targets.user, &targets.units).spawn() {
                        Ok(child) => {
                            tracing::info!(
                                target: "evolve",
                                unit = %unit_name,
                                systemd_run_pid = child.id(),
                                restart_units = ?targets.units,
                                session_id = %sid,
                                "evolve: systemd-run spawned; daemon will restart in 3s"
                            );
                            restart_status = RestartStatus::Scheduled;
                        }
                        Err(e) => {
                            tracing::warn!(
                                target: "evolve",
                                unit = %unit_name,
                                restart_units = ?targets.units,
                                error = %e,
                                session_id = %sid,
                                "evolve: failed to spawn systemd-run, daemon will NOT auto-restart, \
                                 a manual `systemctl --user restart <your-unit>` (or `systemctl \
                                 restart <your-unit>` for a system service) is required to load \
                                 the new binary"
                            );
                            restart_status = RestartStatus::SpawnFailed(e.to_string());
                        }
                    }
                }
            }
        }

        // Signal restart
        if let Some(ref cb) = self.progress {
            cb(
                sid,
                ProgressEvent::RestartReady {
                    status: format!(
                        "Evolved: v{} -> v{}. Restarting now.",
                        current_version, latest_version
                    ),
                    // Hand the restart the exact path we just wrote the new
                    // binary to — captured BEFORE the unlink/rename swap. If we
                    // passed None the handler would re-resolve via
                    // current_exe() AFTER the swap, and /proc/self/exe reads
                    // back as "<path> (deleted)" (the old inode was unlinked),
                    // so the exec would ENOENT on a literal "… (deleted)" path.
                    binary_path: Some(exe_path.clone()),
                },
            );
        }

        Ok(ToolResult::success(
            restart_status.user_message(current_version, latest_version),
        ))
    }
}

/// Replace the desktop client beside the running binary with the one the
/// release archive carries.
///
/// The client has no version surface of its own (#2841): it cannot be asked
/// what it is, so there is nothing to compare and no skip path. Whenever the
/// archive ships a client it is installed. A TUI-only archive (an older
/// release, or a build without the `gui` feature) carries no client, and that
/// is not an error: the installed one is left exactly as it was.
///
/// The bytes land through a temporary file and a rename rather than a direct
/// write, because the window may be open while evolve runs: truncating the
/// inode a running process has mapped is a crash on macOS and `ETXTBSY` on
/// Linux, while a rename leaves the old inode alive for the running image.
/// The rename also breaks the hard link the macOS packaging shares between
/// the two bundles, so the second bundle is written separately when present.
async fn install_desktop_client(
    archive_path: &std::path::Path,
    exe_path: &std::path::Path,
    is_windows: bool,
    sid: uuid::Uuid,
) {
    let gui_name = if is_windows {
        "opencrabs-gui.exe"
    } else {
        "opencrabs-gui"
    };

    let dir = exe_path.parent().unwrap_or(std::path::Path::new("."));

    // Extract once to a staging file, then copy per target below: the archive
    // is read straight off disk and the client binary never sits whole in RAM
    // (#3301).
    let staged = dir.join(format!("{gui_name}.evolve-stage-{}", std::process::id()));
    let staged_bytes = if is_windows {
        extract_file_from_zip(archive_path, gui_name, &staged)
    } else {
        extract_file_from_tar_gz(archive_path, gui_name, &staged)
    };

    let staged_bytes = match staged_bytes {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::debug!(
                target: "evolve",
                error = %e,
                session_id = %sid,
                "evolve: no desktop client in the release archive (expected for a TUI-only build)"
            );
            return;
        }
    };

    // A tar link entry carries no payload. Installing zero bytes over a
    // working client would leave a window that cannot start, so an empty
    // extraction counts as "not shipped" rather than as a client of length
    // zero.
    if staged_bytes == 0 {
        let _ = std::fs::remove_file(&staged);
        tracing::warn!(
            target: "evolve",
            session_id = %sid,
            "evolve: desktop client entry in the archive carried no bytes; leaving the installed one alone"
        );
        return;
    }

    #[cfg(target_os = "macos")]
    let targets = {
        let mut paths = vec![dir.join(gui_name)];
        // Double-clicking "OpenCrabs Desktop" runs this copy, so it has to
        // carry the new build too: the rename below gives the first path a new
        // inode, so the shared hard link no longer reaches this one.
        let desktop = dir
            .join("../../../OpenCrabs Desktop.app/Contents/MacOS")
            .join(gui_name);
        if desktop.exists() {
            paths.push(desktop);
        }
        paths
    };
    #[cfg(not(target_os = "macos"))]
    let targets = vec![dir.join(gui_name)];

    for path in targets {
        let tmp = path.with_extension(format!("evolve-tmp-{}", std::process::id()));
        if let Err(e) = std::fs::copy(&staged, &tmp) {
            tracing::warn!(
                target: "evolve",
                path = %tmp.display(),
                error = %e,
                session_id = %sid,
                "evolve: failed to write the bundled desktop client; the window keeps the previous build"
            );
            continue;
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)) {
                tracing::warn!(
                    target: "evolve",
                    path = %tmp.display(),
                    error = %e,
                    "evolve: installed the desktop client but failed to set executable permissions"
                );
            }
        }

        match std::fs::rename(&tmp, &path) {
            Ok(()) => {
                tracing::info!(
                    target: "evolve",
                    path = %path.display(),
                    bytes = staged_bytes,
                    session_id = %sid,
                    "evolve: installed bundled desktop client"
                );
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                tracing::warn!(
                    target: "evolve",
                    path = %path.display(),
                    error = %e,
                    session_id = %sid,
                    "evolve: failed to install the bundled desktop client; the window keeps the previous build"
                );
            }
        }
    }

    let _ = std::fs::remove_file(&staged);
}

#[cfg(test)]
mod tests {
    use super::install_desktop_client;

    /// Build a .tar.gz in memory from `(name, bytes)` pairs, which is the
    /// shape the release asset uses on unix.
    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;

        let mut builder = tar::Builder::new(Vec::new());
        for (name, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            builder
                .append_data(&mut header, name, *bytes)
                .expect("append tar entry");
        }
        let tar_bytes = builder.into_inner().expect("finish tar");

        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&tar_bytes).expect("gzip archive");
        encoder.finish().expect("finish gzip")
    }

    /// A throwaway install root: `bin/opencrabs`, plus the temp home around
    /// it so a test can never reach the live profile.
    fn prepared_bin() -> (tempfile::TempDir, std::path::PathBuf) {
        let home = tempfile::tempdir().expect("temp dir");
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).expect("create bin");
        std::fs::write(bin.join("opencrabs"), b"terminal").expect("write exe");
        (home, bin)
    }

    /// Run the install with the profile home pointed at the test's tempdir.
    /// The extraction is path-parameterised and never reads a home, but the
    /// override keeps that true if a future code path starts asking for one
    /// (#1399).
    async fn install(
        home: &tempfile::TempDir,
        exe_path: &std::path::Path,
        entries: &[(&str, &[u8])],
    ) {
        let archive_path = home.path().join("release-asset.tar.gz");
        std::fs::write(&archive_path, tar_gz(entries)).expect("write archive fixture");
        crate::config::profile::with_home_override_async(home.path().to_path_buf(), async {
            install_desktop_client(&archive_path, exe_path, false, uuid::Uuid::nil()).await;
        })
        .await;
    }

    #[tokio::test]
    async fn installs_the_client_the_archive_ships() {
        let (home, bin) = prepared_bin();
        let exe_path = bin.join("opencrabs");

        install(
            &home,
            &exe_path,
            &[("opencrabs", b"terminal"), ("opencrabs-gui", b"window")],
        )
        .await;

        let gui_path = bin.join("opencrabs-gui");
        assert_eq!(
            std::fs::read(&gui_path).expect("client installed beside the binary"),
            b"window".to_vec()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&gui_path)
                .expect("client metadata")
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o755,
                "the installed client must be executable"
            );
        }

        // The temporary file used for the swap must not survive it.
        let leftovers: Vec<_> = std::fs::read_dir(&bin)
            .expect("read bin")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("evolve-tmp") || name.contains("evolve-stage"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    #[tokio::test]
    async fn tui_only_archive_leaves_the_installed_client_alone() {
        let (home, bin) = prepared_bin();
        let exe_path = bin.join("opencrabs");

        let gui_path = bin.join("opencrabs-gui");
        std::fs::write(&gui_path, b"previous").expect("write existing client");

        install(&home, &exe_path, &[("opencrabs", b"terminal")]).await;

        assert_eq!(
            std::fs::read(&gui_path).expect("existing client survives"),
            b"previous".to_vec(),
            "a TUI-only archive must not touch an installed client"
        );
    }

    #[tokio::test]
    async fn tui_only_archive_creates_no_client() {
        let (home, bin) = prepared_bin();
        let exe_path = bin.join("opencrabs");

        install(&home, &exe_path, &[("opencrabs", b"terminal")]).await;

        assert!(
            !bin.join("opencrabs-gui").exists(),
            "a TUI-only archive must not create a client"
        );
    }
}
