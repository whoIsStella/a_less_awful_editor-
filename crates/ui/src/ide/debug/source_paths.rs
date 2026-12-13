//! Windows debug adapters can expand 8.3 names in stack frames. Keep the
//! editor spelling for the launch target and files with breakpoints so a
//! stop highlights the open tab and navigation does not open a duplicate.
use std::{
    collections::HashMap,
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;

#[derive(Default)]
pub(super) struct SourcePaths(HashMap<PathBuf, PathBuf>);

impl SourcePaths {
    pub(super) fn for_program(program: &Path) -> Self {
        let mut paths = Self::default();
        paths.update(program, true);
        paths
    }

    pub(super) fn update(&mut self, path: &Path, enabled: bool) {
        // Only expand paths the user has selected. Never probe the filesystem
        // for a path supplied by a debug adapter in a stack trace.
        self.0.retain(|_, editor| editor != path);
        if !enabled || !path.as_os_str().as_encoded_bytes().contains(&b'~') {
            return;
        }
        let input: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: input is NUL-terminated. A zero capacity requests the
        // required buffer length including the terminator.
        let len = unsafe { GetLongPathNameW(input.as_ptr(), std::ptr::null_mut(), 0) };
        if !(1..=32768).contains(&len) {
            return;
        }
        let mut output = vec![0; len as usize];
        // SAFETY: both buffers live across the call, and output has len units.
        let written = unsafe { GetLongPathNameW(input.as_ptr(), output.as_mut_ptr(), len) };
        if written == 0 || written >= len {
            return;
        }
        let long = PathBuf::from(OsString::from_wide(&output[..written as usize]));
        if long != path {
            self.0.insert(long, path.to_owned());
        }
    }

    pub(super) fn editor_path(&self, reported: PathBuf) -> PathBuf {
        self.0.get(&reported).cloned().unwrap_or(reported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_aliases_navigate_to_the_existing_tab() {
        let mut paths = SourcePaths::default();
        let short = PathBuf::from(r"C:\PROJEC~1\foo.py");
        let long = PathBuf::from(r"C:\Project Name\foo.py");
        paths.0.insert(long.clone(), short.clone());
        assert_eq!(paths.editor_path(long.clone()), short);
        let other = PathBuf::from(r"C:\Project Name\bar.py");
        assert_eq!(paths.editor_path(other.clone()), other);
        paths.update(&short, false);
        assert_eq!(paths.editor_path(long.clone()), long);
    }
}
