//! Conservative replacement of ordinary, local NTFS files. Keep a recovery
//! copy until both the old and new versions have been verified.
use super::{DiskVersion, SaveError};
use std::{
    fs::{self, File},
    io,
    os::windows::{ffi::OsStrExt, fs::MetadataExt, io::AsRawHandle},
    path::{Component, Path, Prefix},
    ptr::null_mut,
};
use windows_sys::{
    Wdk::Storage::FileSystem::{FILE_EA_INFORMATION, FileEaInformation, NtQueryInformationFile},
    Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        Security::{
            DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity,
            LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        },
        Storage::FileSystem::*,
        System::{IO::IO_STATUS_BLOCK, WindowsProgramming::DRIVE_FIXED},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    key: (u32, u64),
    links: u32,
    attributes: u32,
    created: i64,
    descriptor: Vec<u32>,
}

pub(super) fn validate_path(path: &Path) -> Result<(), String> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err("Choose an absolute local path.".into());
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err("Network shares and device paths are unsupported.".into());
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a terminated drive root.
    if !path.is_absolute() || unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
        return Err("Choose a file on a fixed local drive.".into());
    }
    for component in path.components() {
        if let Component::Normal(name) = component {
            let name = name.to_string_lossy();
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            if name.contains([':', '\0'])
                || name.ends_with(['.', ' '])
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                || (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem[3..].chars().count() == 1
                    && stem.ends_with(|c: char| c.is_ascii_digit() || "¹²³".contains(c))
            {
                return Err(
                    "Device names, streams and ambiguous Windows paths are unsupported.".into(),
                );
            }
        }
    }
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err("Reparse points and junctions are unsupported.".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn security(file: &File) -> io::Result<Vec<u32>> {
    // Query the owner, primary group, DACL and mandatory integrity label.
    // READ_CONTROL is included in GENERIC_READ. Never ignore an ACL error.
    let parts = OWNER_SECURITY_INFORMATION
        | GROUP_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | LABEL_SECURITY_INFORMATION;
    let mut len = 0;
    // SAFETY: the first call requests a size without writing a descriptor.
    unsafe { GetKernelObjectSecurity(file.as_raw_handle(), parts, null_mut(), 0, &mut len) };
    let err = io::Error::last_os_error();
    if err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || len == 0 || len > 256 * 1024
    {
        return Err(err);
    }
    let mut descriptor = vec![0u32; (len as usize).div_ceil(4)];
    // SAFETY: descriptor is DWORD-aligned and has at least len bytes.
    if unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            parts,
            descriptor.as_mut_ptr().cast(),
            len,
            &mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(descriptor)
}

pub(super) fn identity(file: &File) -> io::Result<Identity> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let handle = file.as_raw_handle();
    // SAFETY: file keeps the handle live and info is the documented output structure.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
        return Err(io::Error::other("Refusing a reparse point or directory."));
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok(Identity {
        key: (info.dwVolumeSerialNumber, index),
        links: info.nNumberOfLinks,
        attributes: info.dwFileAttributes,
        created: (i64::from(info.ftCreationTime.dwHighDateTime) << 32)
            | i64::from(info.ftCreationTime.dwLowDateTime),
        descriptor: security(file)?,
    })
}

fn plain_data(file: &File) -> io::Result<()> {
    let h = file.as_raw_handle();
    // Check the file object itself, including empty named streams. Any
    // overflow means more data than the one permitted unnamed stream.
    let mut streams = [0u64; 64];
    // SAFETY: eight-byte aligned storage is large enough for FILE_STREAM_INFO.
    if unsafe {
        GetFileInformationByHandleEx(
            h,
            FileStreamInfo,
            streams.as_mut_ptr().cast(),
            size_of_val(&streams) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: only inspect the fixed header and seven UTF-16 units in the
    // initialized allocation. No data-dependent pointer arithmetic.
    let stream = unsafe { &*streams.as_ptr().cast::<FILE_STREAM_INFO>() };
    let name = unsafe {
        std::slice::from_raw_parts(
            streams
                .as_ptr()
                .cast::<u8>()
                .add(std::mem::offset_of!(FILE_STREAM_INFO, StreamName))
                .cast::<u16>(),
            7,
        )
    };
    if stream.NextEntryOffset != 0
        || stream.StreamNameLength != 14
        || !name.iter().copied().eq("::$DATA".encode_utf16())
    {
        return Err(io::Error::other(
            "Alternate data streams are unsupported. Use Save As.",
        ));
    }
    let mut status = IO_STATUS_BLOCK::default();
    let mut ea = FILE_EA_INFORMATION::default();
    // SAFETY: the editor opens synchronous file handles. Both outputs are
    // live and correctly sized for FileEaInformation throughout the call.
    let result = unsafe {
        NtQueryInformationFile(
            h,
            &mut status,
            (&mut ea as *mut FILE_EA_INFORMATION).cast(),
            size_of_val(&ea) as u32,
            FileEaInformation,
        )
    };
    if result != 0 || ea.EaSize != 0 {
        return Err(io::Error::other(
            "Extended or unreadable file attributes. Use Save As.",
        ));
    }
    Ok(())
}

pub(super) fn validate_overwrite(file: &File, temporary: &File) -> io::Result<()> {
    let mut fs_name = [0u16; 32];
    // SAFETY: filesystem name buffer length is in UTF-16 units, all other
    // optional outputs are omitted.
    if unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if !fs_name
        .iter()
        .copied()
        .take_while(|&c| c != 0)
        .eq("NTFS".encode_utf16())
    {
        return Err(io::Error::other("Overwrite requires NTFS. Use Save As."));
    }
    let old = identity(file)?;
    let new = identity(temporary)?;
    let ordinary = FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_NORMAL;
    if old.key.1 == 0
        || new.key.1 == 0
        || old.links != 1
        || new.links != 1
        || old.key.0 != new.key.0
        || old.key == new.key
        || old.attributes & !ordinary != 0
        || new.attributes & !(ordinary | FILE_ATTRIBUTE_TEMPORARY) != 0
        || old.descriptor != new.descriptor
    {
        return Err(io::Error::other(
            "Unsupported links, attributes, ownership or permissions. Use Save As.",
        ));
    }
    plain_data(file)?;
    plain_data(temporary)
}

/// Opening the name is essential. ReOpenFile on the existing handle would
/// still refer to the staged object after somebody substituted its path.
pub(super) fn verify_stage(
    temporary: &mut tempfile::NamedTempFile,
    bytes: &[u8],
) -> Result<(), SaveError> {
    temporary.disable_cleanup(true);
    let original = identity(temporary.as_file())?;
    let (observed, _, _) = super::read_version(temporary.path())
        .map_err(SaveError::Failed)?
        .ok_or_else(|| SaveError::Failed("Temporary file disappeared. Save cancelled.".into()))?;
    if original != observed.identity || original.links != 1 || original.key.1 == 0 {
        return Err(SaveError::Failed(
            "Temporary file replaced. Save cancelled.".into(),
        ));
    }
    temporary.disable_cleanup(false);
    if observed.bytes != bytes {
        return Err(SaveError::Failed(
            "Temporary file changed. Save cancelled.".into(),
        ));
    }
    Ok(())
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub(super) fn persist(
    temporary: tempfile::NamedTempFile,
    path: &Path,
    expected: &DiskVersion,
    bytes: &[u8],
) -> Result<File, SaveError> {
    let parent = path
        .parent()
        .ok_or_else(|| SaveError::Failed("Missing parent".into()))?;
    // ReplaceFileW may merge inherited ACEs into the staged DACL even
    // when both descriptors were identical. Rename the already validated
    // file within its directory, preserving its exact security descriptor.
    let basic = FILE_BASIC_INFO {
        CreationTime: expected.identity.created,
        FileAttributes: expected.identity.attributes,
        ..Default::default()
    };
    // SAFETY: this handle was opened for writing. The structure and its
    // size match FileBasicInfo. Zero timestamps other than creation are kept.
    if unsafe {
        SetFileInformationByHandle(
            temporary.as_file().as_raw_handle(),
            FileBasicInfo,
            (&basic as *const FILE_BASIC_INFO).cast(),
            size_of_val(&basic) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    temporary.as_file().sync_all()?;
    let staged = identity(temporary.as_file())?;
    let mut tmp = temporary.into_temp_path();

    // A private recovery link pins the old file until after verification.
    // Never allow a temporary directory destructor to erase it.
    let folder = tempfile::Builder::new()
        .prefix(".ale-recovery-")
        .tempdir_in(parent)?
        .keep();
    let backup = folder.join("original");
    if let Err(failure) = fs::hard_link(path, &backup) {
        let _ = fs::remove_dir(&folder);
        return Err(failure.into());
    }
    let check = || -> io::Result<()> {
        let source = File::open(path)?;
        let pinned = File::open(&backup)?;
        let mut linked = expected.identity.clone();
        linked.links += 1;
        if identity(&source)? != linked || identity(&pinned)? != linked {
            return Err(io::Error::other(
                "The destination changed before replacement.",
            ));
        }
        plain_data(&source)?;
        Ok(())
    };
    if let Err(failure) = check() {
        return Err(recover(&folder, &backup, path, failure));
    }

    // SAFETY: both paths are NUL-terminated and live during the call.
    // No COPY_ALLOWED fallback. This must be a same-volume rename.
    if unsafe {
        MoveFileExW(
            wide(&tmp).as_ptr(),
            wide(path).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(recover(&folder, &backup, path, io::Error::last_os_error()));
    }
    // The staging name is free now. Never remove a later file at that name.
    tmp.disable_cleanup(true);
    let retained = |reason: &str| {
        SaveError::Failed(format!(
            "Replacement needs review ({reason}). Original retained at {}.",
            backup.display()
        ))
    };
    let (old, _, original) = super::read_version(&backup)
        .map_err(|e| retained(&e))?
        .ok_or_else(|| retained("backup unavailable"))?;
    let (new, _, committed) = super::read_version(path)
        .map_err(|e| retained(&e))?
        .ok_or_else(|| retained("destination unavailable"))?;
    if old.identity.key != expected.identity.key || old.bytes != expected.bytes {
        return Err(retained("original identity or contents changed"));
    }
    if new.identity.key != staged.key || new.bytes != bytes {
        return Err(retained("replacement identity or contents changed"));
    }
    if new.identity.descriptor != expected.identity.descriptor {
        return Err(retained("security descriptor changed"));
    }
    if new.identity.created != expected.identity.created {
        return Err(retained("creation timestamp changed"));
    }
    drop(original);
    fs::remove_file(&backup).map_err(|e| retained(&e.to_string()))?;
    let _ = fs::remove_dir(folder);
    Ok(committed)
}

fn recover(folder: &Path, backup: &Path, path: &Path, failure: io::Error) -> SaveError {
    // The normal failure case leaves both names linked to the original.
    // Remove the extra link only after checking the two handles.
    let same_file = |p: &Path| File::open(p).and_then(|f| identity(&f));
    if let (Ok(old), Ok(pinned)) = (same_file(path), same_file(backup))
        && old.key == pinned.key
        && pinned.links > 1
        && fs::remove_file(backup).is_ok()
    {
        let _ = fs::remove_dir(folder);
        return failure.into();
    }
    // No REPLACE_EXISTING flag. Never displace a concurrent writer.
    // SAFETY: both terminated paths remain live for the call.
    if unsafe {
        MoveFileExW(
            wide(backup).as_ptr(),
            wide(path).as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } != 0
    {
        let _ = fs::remove_dir(folder);
        return SaveError::Failed(format!("Save failed ({failure}). Original restored."));
    }
    SaveError::Failed(format!(
        "Save failed ({failure}). Check recovery file {}.",
        backup.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::super::{load, save};
    use super::*;
    use ale_editor_core::EditorBuffer;

    #[test]
    fn ntfs_overwrite_preserves_security_and_supports_another_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes λ.txt");
        fs::write(&path, "first").unwrap();
        let initial = load(&path).unwrap().version;
        let new = EditorBuffer::with_text("second").text_snapshot();
        let saved = save(&path, &new, Some(&initial)).unwrap();
        assert_eq!(saved.identity.descriptor, initial.identity.descriptor);
        assert_ne!(saved.identity.key, initial.identity.key);
        assert_eq!(saved.identity.created, initial.identity.created);
        assert_eq!(saved, load(&path).unwrap().version);
        let last = EditorBuffer::with_text("third").text_snapshot();
        save(&path, &last, Some(&saved)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"third");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn refuse_linked_files_and_alternate_streams() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("text");
        let other = dir.path().join("other");
        fs::write(&path, "original").unwrap();
        let new = EditorBuffer::with_text("different").text_snapshot();
        fs::hard_link(&path, &other).unwrap();
        let linked = load(&path).unwrap().version;
        assert!(matches!(
            save(&path, &new, Some(&linked)),
            Err(SaveError::Failed(_))
        ));
        fs::remove_file(&other).unwrap();
        let stream = dir.path().join("text:extra");
        fs::write(&stream, "metadata").unwrap();
        assert!(load(&stream).is_err());
        let streamed = load(&path).unwrap().version;
        assert!(matches!(
            save(&path, &new, Some(&streamed)),
            Err(SaveError::Failed(_))
        ));
        assert_eq!(fs::read(&stream).unwrap(), b"metadata");
        assert_eq!(fs::read(&path).unwrap(), b"original");
        for name in ["con.txt", "NUL", "lpt2", "name.", "trailing "] {
            assert!(validate_path(&dir.path().join(name)).is_err());
        }
    }

    #[test]
    fn a_substituted_staging_name_is_neither_installed_nor_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document");
        fs::write(&path, "original").unwrap();
        let old = load(&path).unwrap();
        let snapshot = EditorBuffer::with_text("mine").text_snapshot();
        let mut reused = None;
        let result = super::super::save_impl(&path, &snapshot, Some(&old.version), || {
            let stage = fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|p| p != &path)
                .unwrap();
            fs::rename(&stage, dir.path().join("moved")).unwrap();
            // Same bytes as the staging file. Different handle identity.
            fs::write(&stage, "mine").unwrap();
            reused = Some(stage);
        });
        assert!(matches!(result, Err(SaveError::Failed(_))));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read(reused.unwrap()).unwrap(), b"mine");
    }

    #[test]
    fn interrupted_replace_restores_only_to_a_vacant_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("text");
        let folder = dir.path().join("recovery");
        let backup = folder.join("original");
        fs::create_dir(&folder).unwrap();
        fs::write(&backup, "original").unwrap();
        fs::write(&path, "other writer").unwrap();
        let error = recover(&folder, &backup, &path, io::Error::other("injected"));
        let SaveError::Failed(message) = error else {
            panic!()
        };
        assert!(message.contains(backup.to_str().unwrap()));
        assert_eq!(fs::read(&path).unwrap(), b"other writer");
        assert_eq!(fs::read(&backup).unwrap(), b"original");
        fs::remove_file(&path).unwrap();
        recover(&folder, &backup, &path, io::Error::other("injected"));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(!folder.exists());
    }
}
