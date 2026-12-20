//! Blocking single-file operations. Call only on the background executor.
//! Checks are conservative, but are not a filesystem transaction with other writers.
use ale_editor_core::{EditorBuffer, TextSnapshot};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[cfg(windows)]
mod windows;

const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiskVersion {
    bytes: Vec<u8>,
    modified: Option<SystemTime>,
    #[cfg(windows)]
    identity: windows::Identity,
    #[cfg(unix)]
    identity: (u64, u64, u32, u32, u32, u64),
}

impl DiskVersion {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn new(bytes: Vec<u8>, meta: &Metadata, _file: &File) -> std::io::Result<Self> {
        Ok(Self {
            bytes,
            modified: meta.modified().ok(),
            #[cfg(windows)]
            identity: windows::identity(_file)?,
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (
                    meta.dev(),
                    meta.ino(),
                    meta.mode(),
                    meta.uid(),
                    meta.gid(),
                    meta.nlink(),
                )
            },
        })
    }
}

pub(crate) struct Loaded {
    pub path: PathBuf,
    pub buffer: EditorBuffer,
    pub version: DiskVersion,
}

#[derive(Debug)]
pub(crate) enum SaveError {
    Conflict(Option<DiskVersion>),
    Failed(String),
}

impl From<std::io::Error> for SaveError {
    fn from(error: std::io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

pub(crate) fn checked_path(path: &Path) -> Result<PathBuf, String> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(path)
    };
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Paths containing '..' are unsupported; choose an absolute path.".into());
    }
    #[cfg(windows)]
    windows::validate_path(&path)?;
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(
                "Symbolic links (including parent directories) are unsupported. Choose the real path.".into()),
            Ok(_) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(path)
}

// Keep the opened descriptor until metadata checks finish. Reopening the
// path for attribute checks could accidentally validate a different file.
fn read_version(path: &Path) -> Result<Option<(DiskVersion, Metadata, File)>, String> {
    checked_path(path)?;
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(meta) if !meta.is_file() => return Err("Only regular files are supported.".into()),
        Ok(_) => {}
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Darwin rejects combining O_NOFOLLOW with O_NOFOLLOW_ANY.
        // The latter protects every path component, including the leaf.
        #[cfg(target_os = "macos")]
        let nofollow = libc::O_NOFOLLOW_ANY;
        #[cfg(not(target_os = "macos"))]
        let nofollow = libc::O_NOFOLLOW;
        options.custom_flags(nofollow | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|e| e.to_string())?;
    let before = file.metadata().map_err(|e| e.to_string())?;
    if !before.is_file() {
        return Err("Only regular files are supported.".into());
    }
    let initial = DiskVersion::new(Vec::new(), &before, &file).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Files larger than 16 MiB are not supported.".into());
    }
    let after = file.metadata().map_err(|e| e.to_string())?;
    let mut version = DiskVersion::new(Vec::new(), &after, &file).map_err(|e| e.to_string())?;
    if initial != version || after.len() != bytes.len() as u64 {
        return Err("The file changed while being read. Try again.".into());
    }
    version.bytes = bytes;
    Ok(Some((version, after, file)))
}

pub(crate) fn load(path: &Path) -> Result<Loaded, String> {
    let path = checked_path(path)?;
    let (version, _, _) = read_version(&path)?.ok_or("The selected file no longer exists.")?;
    let text = std::str::from_utf8(&version.bytes).map_err(
        |_| "Unsupported encoding: only strict UTF-8 is supported; no bytes were replaced.",
    )?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(
            "Binary/control-character input is unsupported; the current document is unchanged."
                .into(),
        );
    }
    Ok(Loaded {
        path,
        buffer: EditorBuffer::with_text(text),
        version,
    })
}

/// Expected=None means create only. Conflicts return the observed version so an
/// explicit overwrite decision can be tied to it, then checked again on retry.
pub(crate) fn save(
    path: &Path,
    snapshot: &TextSnapshot,
    expected: Option<&DiskVersion>,
) -> Result<DiskVersion, SaveError> {
    save_impl(path, snapshot, expected, || {})
}

fn save_impl(
    path: &Path,
    snapshot: &TextSnapshot,
    expected: Option<&DiskVersion>,
    before_commit: impl FnOnce(),
) -> Result<DiskVersion, SaveError> {
    save_with_directory_sync(path, snapshot, expected, before_commit, |parent| {
        #[cfg(all(unix, not(target_os = "macos")))]
        File::open(parent)?.sync_all()?;
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            let directory = File::open(parent)?;
            // std::fs::File::sync_all uses F_FULLFSYNC on Darwin. Use
            // fsync for directory entries after fully syncing file contents.
            // SAFETY: The directory owns its descriptor throughout this call.
            if unsafe { libc::fsync(directory.as_raw_fd()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        #[cfg(not(unix))]
        let _ = parent;
        Ok(())
    })
}

pub(crate) fn save_with_directory_sync(
    path: &Path,
    snapshot: &TextSnapshot,
    expected: Option<&DiskVersion>,
    before_commit: impl FnOnce(),
    sync_directory: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<DiskVersion, SaveError> {
    save_with_hooks(
        path,
        snapshot,
        expected,
        before_commit,
        |snapshot, file| snapshot.write_to(file),
        sync_directory,
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn require_plain_metadata(file: &File) -> Result<(), SaveError> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    // SAFETY: The live descriptor and null, zero-length buffer query the
    // list size without writing data. Reject errors and nonempty lists.
    #[cfg(target_os = "linux")]
    let count = unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0) };
    #[cfg(target_os = "macos")]
    let count =
        unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0, libc::XATTR_SHOWCOMPRESSION) };
    if count != 0 {
        return Err(SaveError::Failed("Files with extended attributes/ACLs (or unreadable attributes) are unsupported. Use Save As.".into()));
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        // Darwin ACLs are separate from extended attributes. Request only
        // ATTR_CMN_EXTENDED_SECURITY. An empty ACL response consists of a
        // 32-bit result length and one attrreference_t with zero data bytes.
        // FSOPT_REPORT_FULLSIZE makes any larger (truncated) response fail.
        let mut request = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: libc::ATTR_CMN_EXTENDED_SECURITY,
            volattr: 0,
            dirattr: 0,
            fileattr: 0,
            forkattr: 0,
        };
        let mut reply = [0u32; 3];
        // SAFETY: Both initialized buffers live for the entire syscall. The
        // reply buffer is 4-byte aligned and passed with its exact byte size.
        let status = unsafe {
            libc::fgetattrlist(
                fd,
                std::ptr::from_mut(&mut request).cast(),
                reply.as_mut_ptr().cast(),
                size_of_val(&reply),
                libc::FSOPT_REPORT_FULLSIZE,
            )
        };
        if status != 0
            || reply[0] as usize != size_of_val(&reply)
            || reply[2] != 0
            || file.metadata()?.st_flags() != 0
        {
            return Err(SaveError::Failed("Files with ACLs, BSD flags or unreadable security metadata are unsupported. Use Save As.".into()));
        }
    }
    Ok(())
}

fn validate_overwrite(metadata: &Metadata, file: &File, temporary: &File) -> Result<(), SaveError> {
    if metadata.permissions().readonly() {
        return Err(SaveError::Failed(
            "File is read-only. Use Save As to choose another destination.".into(),
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::MetadataExt;
        let ours = temporary.metadata()?;
        if metadata.nlink() != 1
            || ours.nlink() != 1
            || metadata.mode() & 0o7000 != 0
            || metadata.uid() != ours.uid()
            || metadata.gid() != ours.gid()
        {
            return Err(SaveError::Failed("Hard links, special permission bits, or differing ownership are unsupported. Use Save As.".into()));
        }
        // Reject inherited ACLs on the replacement too, before copying bytes.
        require_plain_metadata(file)?;
        require_plain_metadata(temporary)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        windows::validate_overwrite(file, temporary)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (file, temporary);
        Err(SaveError::Failed(
            "Overwriting existing files is unsupported on this system. Use Save As.".into(),
        ))
    }
}

// Keep the displaced file until we know what actually occupied the destination
// at the instant of replacement. A plain rename loses that evidence.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn replace_checked(
    mut staged: tempfile::NamedTempFile,
    path: &Path,
    expected: &DiskVersion,
    replacement: &DiskVersion,
) -> Result<(), SaveError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let name = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| SaveError::Failed("Invalid path.".into()))
    };
    let from = name(staged.path())?;
    let to = name(path)?;
    // SAFETY: Both NUL-terminated paths live for the entire exchange.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        return Err(SaveError::Failed(format!(
            "Cannot exchange files safely ({error}). Use Save As to a new file."
        )));
    }

    // The staging name now belongs to the displaced file. Never delete it on
    // an error or blindly roll it back over a further external change.
    staged.disable_cleanup(true);
    let retained = |reason: &str| {
        SaveError::Failed(format!(
            "File exchanged but {reason}. Check the previous file at {}. Buffer remains dirty.",
            staged.path().display()
        ))
    };
    let displaced = read_version(staged.path())
        .map_err(|e| retained(&e))?
        .ok_or_else(|| retained("the previous file moved"))?;
    if &displaced.0 != expected {
        return Err(retained("another writer changed the original"));
    }
    validate_overwrite(&displaced.1, &displaced.2, staged.as_file())
        .map_err(|_| retained("file permissions or metadata changed"))?;
    let installed = read_version(path).map_err(|e| retained(&e))?;
    if installed.as_ref().map(|(v, _, _)| v) != Some(replacement) {
        return Err(retained("the destination changed"));
    }
    fs::remove_file(staged.path()).map_err(|e| retained(&e.to_string()))?;
    Ok(())
}

fn save_with_hooks(
    path: &Path,
    snapshot: &TextSnapshot,
    expected: Option<&DiskVersion>,
    before_commit: impl FnOnce(),
    write_temporary: impl FnOnce(&TextSnapshot, &mut File) -> std::io::Result<()>,
    sync_directory: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<DiskVersion, SaveError> {
    let path = checked_path(path).map_err(SaveError::Failed)?;
    let current = read_version(&path).map_err(SaveError::Failed)?;
    if current.as_ref().map(|(version, _, _)| version) != expected {
        return Err(SaveError::Conflict(current.map(|(v, _, _)| v)));
    }
    let parent = path
        .parent()
        .ok_or_else(|| SaveError::Failed("No parent directory.".into()))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    if let Some((_, metadata, file)) = &current {
        validate_overwrite(metadata, file, temporary.as_file())?;
    }
    write_temporary(snapshot, temporary.as_file_mut())?;
    temporary.flush()?;
    if temporary.as_file().metadata()?.len() > MAX_BYTES {
        return Err(SaveError::Failed(
            "Saving more than 16 MiB is unsupported. Buffer retained.".into(),
        ));
    }
    #[cfg(unix)]
    if let Some((_, metadata, _)) = &current {
        temporary
            .as_file()
            .set_permissions(metadata.permissions())?;
    }
    drop(current);
    temporary.as_file().sync_all()?;
    let mut bytes = Vec::new();
    snapshot.write_to(&mut bytes)?;
    if std::str::from_utf8(&bytes)
        .expect("rope contains UTF-8")
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(SaveError::Failed("Unsupported control characters in the buffer. Remove them before saving; disk is unchanged.".into()));
    }
    #[cfg(not(windows))]
    let version = DiskVersion::new(bytes, &temporary.as_file().metadata()?, temporary.as_file())?;
    before_commit();
    #[cfg(windows)]
    windows::verify_stage(&mut temporary, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // persist() renames a path. Do not install a substitute or remove
        // somebody else's file if the staging name was reused.
        let staged = fs::symlink_metadata(temporary.path())?;
        if (staged.dev(), staged.ino()) != (version.identity.0, version.identity.1) {
            temporary.disable_cleanup(true);
            return Err(SaveError::Failed(
                "The temporary file was replaced. Save cancelled.".into(),
            ));
        }
        let observed = DiskVersion::new(Vec::new(), &staged, temporary.as_file())?;
        if staged.len() != version.bytes.len() as u64
            || observed.identity != version.identity
            || observed.modified != version.modified
        {
            return Err(SaveError::Failed(
                "The temporary file changed. Save cancelled.".into(),
            ));
        }
        // Check the bytes through the original descriptor as well. A
        // same-length write can leave the timestamp unchanged.
        use std::io::Seek;
        let staged = temporary.as_file_mut();
        staged.rewind()?;
        let mut scratch = [0u8; 16 * 1024];
        for expected in version.bytes.chunks(scratch.len()) {
            let chunk = &mut scratch[..expected.len()];
            staged.read_exact(chunk)?;
            if chunk != expected {
                return Err(SaveError::Failed(
                    "The temporary file contents changed. Save cancelled.".into(),
                ));
            }
        }
    }
    let latest = read_version(&path).map_err(SaveError::Failed)?;
    if latest.as_ref().map(|(v, _, _)| v) != expected {
        return Err(SaveError::Conflict(latest.map(|(v, _, _)| v)));
    }
    if let Some((_, metadata, file)) = &latest {
        validate_overwrite(metadata, file, temporary.as_file())?;
    }
    drop(latest);
    if let Some(_expected) = expected {
        #[cfg(windows)]
        windows::persist(temporary, &path, _expected, &bytes)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        replace_checked(temporary, &path, _expected, &version)?;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        return Err(SaveError::Failed(
            "Overwriting existing files is unsupported.".into(),
        ));
    } else {
        temporary
            .persist_noclobber(&path)
            .map_err(|e| SaveError::Failed(e.error.to_string()))?;
    }
    sync_directory(parent).map_err(|e| SaveError::Failed(format!(
        "File replaced, but directory sync failed ({e}). Durability is uncertain; buffer remains dirty.")))?;
    // Even a successful sync cannot confirm that the path still contains
    // this revision. Win32 timestamps are final only after handles close.
    let observed = read_version(&path).map_err(|reason| {
        SaveError::Failed(format!(
            "File installed but verification failed ({reason}). Buffer remains dirty."
        ))
    })?;
    match observed {
        #[cfg(windows)]
        Some((installed, _, _)) if installed.bytes == bytes => Ok(installed),
        #[cfg(not(windows))]
        Some((installed, _, _)) if installed == version => Ok(installed),
        _ => Err(SaveError::Failed(
            "File installed but changed during verification. Buffer remains dirty.".into(),
        )),
    }
}

#[cfg(test)]
pub(crate) fn fixture() -> tempfile::TempDir {
    // On macOS /var can alias /private/var. Fixtures use physical paths
    // so the parent symlink restriction remains active under test.
    #[cfg(target_os = "macos")]
    return tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    #[cfg(not(target_os = "macos"))]
    tempfile::tempdir().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(text: &str) -> TextSnapshot {
        EditorBuffer::with_text(text).text_snapshot()
    }

    #[test]
    fn unicode_lf_crlf_mixed_and_bom_round_trip_exactly() {
        let dir = fixture();
        for text in [
            "",
            "a\nb\n",
            "a\r\nb\r\n",
            "\u{feff}e\u{301}👩‍💻\r\n東京\nx\r",
        ] {
            let path = dir.path().join("roundtrip");
            fs::write(&path, text).unwrap();
            let mut loaded = load(&path).unwrap();
            loaded.buffer.select_all();
            loaded.buffer.insert("replacement");
            loaded.buffer.undo();
            save(&path, &loaded.buffer.text_snapshot(), Some(&loaded.version)).unwrap();
            assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
        }
    }

    #[test]
    fn save_as_is_create_only_until_explicit_overwrite_of_observed_version() {
        let dir = fixture();
        let path = dir.path().join("new");
        save(&path, &snapshot("one"), None).unwrap();
        let Err(SaveError::Conflict(observed)) = save(&path, &snapshot("two"), None) else {
            panic!("must conflict")
        };
        assert_eq!(fs::read(&path).unwrap(), b"one");
        save(&path, &snapshot("two"), observed.as_ref()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
    }

    #[test]
    fn external_change_deletion_and_second_change_require_new_decision() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let loaded = load(&path).unwrap();
        fs::write(&path, "outside").unwrap();
        let Err(SaveError::Conflict(observed)) =
            save(&path, &snapshot("mine"), Some(&loaded.version))
        else {
            panic!("must conflict")
        };
        fs::write(&path, "changed again").unwrap();
        assert!(matches!(
            save(&path, &snapshot("mine"), observed.as_ref()),
            Err(SaveError::Conflict(_))
        ));
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            save(&path, &snapshot("mine"), Some(&loaded.version)),
            Err(SaveError::Conflict(None))
        ));
        save(&path, &snapshot("mine"), None).unwrap();
    }

    #[test]
    fn late_conflict_preserves_destination_and_cleans_temporary_file() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let loaded = load(&path).unwrap();
        let result = save_impl(&path, &snapshot("mine"), Some(&loaded.version), || {
            fs::write(&path, "racing writer").unwrap()
        });
        assert!(matches!(result, Err(SaveError::Conflict(_))));
        assert_eq!(fs::read(&path).unwrap(), b"racing writer");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_temporary_write_keeps_destination_and_dirty_buffer() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "original").unwrap();
        let mut loaded = load(&path).unwrap();
        loaded.buffer.insert("edit");
        let snapshot = loaded.buffer.text_snapshot();
        let result = save_with_hooks(
            &path,
            &snapshot,
            Some(&loaded.version),
            || panic!("commit must not run after a failed write"),
            |_, file| {
                file.write_all(b"partial")?;
                Err(std::io::Error::other("injected write failure"))
            },
            |_| panic!("directory sync must not run after a failed write"),
        );
        assert!(matches!(result, Err(SaveError::Failed(_))));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(loaded.buffer.is_dirty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn directory_sync_failure_reports_uncertain_durability_after_replace() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "original").unwrap();
        let mut loaded = load(&path).unwrap();
        loaded.buffer.insert("edit");
        let snapshot = loaded.buffer.text_snapshot();
        let result = save_with_directory_sync(
            &path,
            &snapshot,
            Some(&loaded.version),
            || {},
            |_| Err(std::io::Error::other("injected sync failure")),
        );
        let Err(SaveError::Failed(message)) = result else {
            panic!("directory sync failure must be reported")
        };
        assert!(message.contains("File replaced"));
        assert!(message.contains("Durability is uncertain"));
        let mut expected = Vec::new();
        snapshot.write_to(&mut expected).unwrap();
        assert_eq!(fs::read(&path).unwrap(), expected);
        assert!(loaded.buffer.is_dirty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn exchange_preserves_the_writer_that_won_the_last_race() {
        use std::io::Write;
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "original").unwrap();
        let expected = load(&path).unwrap().version;
        let mut staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        staged.write_all(b"new text").unwrap();
        staged.as_file().sync_all().unwrap();
        let backup = staged.path().to_owned();
        let replacement = load(&backup).unwrap().version;
        // The final validation has already completed. A writer arrives
        // immediately before the exchange, using the same byte count.
        fs::write(&path, "external").unwrap();
        let Err(SaveError::Failed(message)) =
            replace_checked(staged, &path, &expected, &replacement)
        else {
            panic!("a displaced edit must not be acknowledged as a successful save")
        };
        assert!(message.contains(&backup.display().to_string()));
        assert_eq!(fs::read(&backup).unwrap(), b"external");
        assert_eq!(fs::read(&path).unwrap(), b"new text");
    }

    #[test]
    fn late_writer_during_directory_sync_prevents_save_acknowledgement() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "original").unwrap();
        let mut loaded = load(&path).unwrap();
        loaded.buffer.insert("edit");
        let result = save_with_directory_sync(
            &path,
            &loaded.buffer.text_snapshot(),
            Some(&loaded.version),
            || {},
            |_| fs::write(&path, "external"),
        );
        assert!(matches!(result, Err(SaveError::Failed(_))));
        assert_eq!(fs::read(&path).unwrap(), b"external");
        assert!(loaded.buffer.is_dirty());
    }

    #[test]
    fn same_length_external_replacement_is_a_conflict() {
        let dir = fixture();
        let path = dir.path().join("file");
        let replacement = dir.path().join("replacement");
        fs::write(&path, "original").unwrap();
        fs::write(&replacement, "original").unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        OpenOptions::new()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(
            fs::metadata(&replacement).unwrap().modified().unwrap(),
            modified
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_ne!(
                fs::metadata(&path).unwrap().ino(),
                fs::metadata(&replacement).unwrap().ino()
            );
        }
        let loaded = load(&path).unwrap();
        let result = save_impl(&path, &snapshot("mine"), Some(&loaded.version), || {
            fs::rename(&replacement, &path).unwrap();
        });
        assert!(matches!(result, Err(SaveError::Conflict(_))));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn delete_and_recreate_during_save_requires_new_consent() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let loaded = load(&path).unwrap();
        let result = save_impl(&path, &snapshot("mine"), Some(&loaded.version), || {
            fs::remove_file(&path).unwrap();
            fs::write(&path, "recreated").unwrap();
        });
        assert!(matches!(result, Err(SaveError::Conflict(_))));
        assert_eq!(fs::read(&path).unwrap(), b"recreated");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn late_readonly_or_metadata_change_is_not_silently_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let loaded = load(&path).unwrap();
        let result = save_impl(&path, &snapshot("mine"), Some(&loaded.version), || {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        });
        assert!(matches!(result, Err(SaveError::Conflict(_))));
        assert_eq!(fs::read(&path).unwrap(), b"initial");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o400
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn altered_staging_bytes_are_not_installed_even_when_size_matches() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let loaded = load(&path).unwrap();
        let result = save_with_hooks(
            &path,
            &snapshot("mine"),
            Some(&loaded.version),
            || {},
            |_, file| file.write_all(b"oops"),
            |_| panic!("wrong bytes must never be committed"),
        );
        assert!(matches!(result, Err(SaveError::Failed(_))));
        assert_eq!(fs::read(&path).unwrap(), b"initial");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn substituted_staging_name_is_neither_installed_nor_deleted() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let loaded = load(&path).unwrap();
        let mut substituted = PathBuf::new();
        let result = save_impl(&path, &snapshot("mine"), Some(&loaded.version), || {
            substituted = fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p != &path)
                .unwrap();
            fs::remove_file(&substituted).unwrap();
            fs::write(&substituted, "outside").unwrap();
        });
        assert!(matches!(result, Err(SaveError::Failed(_))));
        assert_eq!(fs::read(&path).unwrap(), b"initial");
        assert_eq!(fs::read(&substituted).unwrap(), b"outside");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn late_extended_attribute_is_not_silently_discarded() {
        use std::os::fd::AsRawFd;
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let loaded = load(&path).unwrap();
        let result = save_impl(&path, &snapshot("mine"), Some(&loaded.version), || {
            let file = OpenOptions::new().write(true).open(&path).unwrap();
            let name = c"user.editor";
            let value = b"keep";
            // SAFETY: A live descriptor, NUL-terminated attribute name, and
            // valid input bytes of the exact specified length.
            #[cfg(target_os = "linux")]
            let status = unsafe {
                libc::fsetxattr(
                    file.as_raw_fd(),
                    name.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            };
            #[cfg(target_os = "macos")]
            let status = unsafe {
                libc::fsetxattr(
                    file.as_raw_fd(),
                    name.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                    0,
                )
            };
            assert_eq!(status, 0, "{}", std::io::Error::last_os_error());
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"initial");
        assert!(require_plain_metadata(&File::open(&path).unwrap()).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn extended_acl_and_bsd_flags_are_preserved_by_refusing_overwrite() {
        use std::os::fd::AsRawFd;
        let dir = fixture();
        for name in ["acl", "flags"] {
            let path = dir.path().join(name);
            fs::write(&path, "initial").unwrap();
            if name == "acl" {
                assert!(
                    std::process::Command::new("/bin/chmod")
                        .args(["+a", "everyone allow read"])
                        .arg(&path)
                        .status()
                        .unwrap()
                        .success()
                );
            } else {
                let file = File::open(&path).unwrap();
                // SAFETY: The descriptor is open and owned by this fixture.
                assert_eq!(
                    unsafe { libc::fchflags(file.as_raw_fd(), libc::UF_HIDDEN) },
                    0
                );
            }
            let loaded = load(&path).unwrap();
            let result = save(&path, &snapshot("mine"), Some(&loaded.version));
            assert!(
                matches!(result, Err(SaveError::Failed(_))),
                "{name} {result:?}"
            );
            assert_eq!(fs::read(&path).unwrap(), b"initial");
        }
    }

    #[test]
    fn invalid_utf8_binary_directory_and_missing_file_are_rejected() {
        let dir = fixture();
        let path = dir.path().join("file");
        for bytes in [b"a\0b".as_slice(), b"\xff\xfe", b"\x01"] {
            fs::write(&path, bytes).unwrap();
            assert!(load(&path).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        assert!(load(dir.path()).is_err());
        assert!(load(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn failed_save_keeps_buffer_dirty_and_destination_intact() {
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "original").unwrap();
        let mut loaded = load(&path).unwrap();
        loaded.buffer.insert("edit");
        let saved = loaded.buffer.text_snapshot();
        assert!(save(&dir.path().join("missing-parent/file"), &saved, None).is_err());
        assert!(loaded.buffer.is_dirty());
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn save_in_flight_uses_a_defined_snapshot_and_undo_finds_it() {
        let dir = fixture();
        let path = dir.path().join("file");
        let mut buffer = EditorBuffer::new();
        buffer.insert("captured");
        let saved = buffer.text_snapshot();
        save_impl(&path, &saved, None, || buffer.insert(" newer")).unwrap();
        buffer.mark_saved(&saved);
        assert_eq!(fs::read(&path).unwrap(), b"captured");
        assert!(buffer.is_dirty());
        buffer.undo();
        assert!(!buffer.is_dirty());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn readonly_hardlink_symlink_and_symlink_parent_are_rejected() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = fixture();
        let path = dir.path().join("file");
        fs::write(&path, "original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let loaded = load(&path).unwrap();
        assert!(matches!(
            save(&path, &snapshot("new"), Some(&loaded.version)),
            Err(SaveError::Failed(_))
        ));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let loaded = load(&path).unwrap();
        save(&path, &snapshot("original"), Some(&loaded.version)).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        fs::hard_link(&path, dir.path().join("hard")).unwrap();
        let loaded = load(&path).unwrap();
        assert!(matches!(
            save(&path, &snapshot("new"), Some(&loaded.version)),
            Err(SaveError::Failed(_))
        ));
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(load(&link).is_err());
        assert!(save(&link, &snapshot("new"), None).is_err());
        let parent = dir.path().join("parent");
        symlink(dir.path(), &parent).unwrap();
        assert!(save(&parent.join("new"), &snapshot("new"), None).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }
}
