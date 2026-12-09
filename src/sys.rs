//! Windows-specific bits: the user PATH in the registry and the Documents folder.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::{ptr, slice};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ};
use winreg::types::{FromRegValue, ToRegValue};

/// Appends the missing dirs to the user PATH. Returns the dirs it added.
pub fn add_to_user_path(dirs: &[PathBuf]) -> io::Result<Vec<String>> {
    update_user_path(|path| path_with(path, dirs))
}

/// Removes the dirs from the user PATH. Returns the entries it removed.
pub fn remove_from_user_path(dirs: &[PathBuf]) -> io::Result<Vec<String>> {
    update_user_path(|path| path_without(path, dirs))
}

/// Rewrites the user PATH with `edit`, which returns the new value and the entries it added or removed
fn update_user_path(edit: impl FnOnce(&str) -> (String, Vec<String>)) -> io::Result<Vec<String>> {
    let env = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)?;
    let (old, vtype) = match env.get_raw_value("Path") {
        Ok(v) if v.vtype == REG_SZ || v.vtype == REG_EXPAND_SZ => {
            (String::from_reg_value(&v)?, v.vtype)
        }
        Ok(v) => {
            return Err(io::Error::other(format!(
                "user Path has unexpected registry type {:?}",
                v.vtype
            )));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (String::new(), REG_EXPAND_SZ),
        Err(e) => return Err(e),
    };

    let (new, changed) = edit(&old);
    if !changed.is_empty() {
        // Keep the value type: REG_EXPAND_SZ entries like %USERPROFILE%\bin must stay unexpanded
        let mut value = new.to_reg_value();
        value.vtype = vtype;
        env.set_raw_value("Path", &value)?;
        broadcast_env_change();
    }
    Ok(changed)
}

/// PATH entries compare case-insensitively, with or without a trailing \
fn norm(entry: &str) -> String {
    entry.trim().trim_end_matches('\\').to_lowercase()
}

/// `path` with the missing `dirs` appended. Existing entries are kept as they are.
fn path_with(path: &str, dirs: &[PathBuf]) -> (String, Vec<String>) {
    let mut out = path.trim_end_matches(';').to_string();
    let mut added = Vec::new();
    for dir in dirs {
        let dir = dir.to_string_lossy();
        if !out.split(';').any(|e| norm(e) == norm(&dir)) {
            if !out.is_empty() {
                out.push(';');
            }
            out.push_str(&dir);
            added.push(dir.into_owned());
        }
    }
    (out, added)
}

/// `path` without the entries matching `dirs`. Other entries are kept as they are.
fn path_without(path: &str, dirs: &[PathBuf]) -> (String, Vec<String>) {
    let dirs: Vec<String> = dirs.iter().map(|d| norm(&d.to_string_lossy())).collect();
    let (removed, kept): (Vec<&str>, Vec<&str>) =
        path.split(';').partition(|e| dirs.contains(&norm(e)));
    (
        kept.join(";"),
        removed.into_iter().map(String::from).collect(),
    )
}

/// Tells Explorer the environment changed, so apps started from it see the new PATH.
/// Best effort: does nothing without a desktop, e.g. over SSH.
fn broadcast_env_change() {
    let name: Vec<u16> = "Environment\0".encode_utf16().collect();
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            name.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5000,
            ptr::null_mut(),
        );
    }
}

/// The real Documents folder, which may be redirected (e.g. to OneDrive)
pub fn documents_dir() -> io::Result<PathBuf> {
    let mut raw = ptr::null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_Documents,
            KF_FLAG_DEFAULT as u32,
            ptr::null_mut(),
            &mut raw,
        )
    };
    let result = if hr >= 0 {
        let len = unsafe { (0..).take_while(|&i| *raw.add(i) != 0).count() };
        Ok(PathBuf::from(OsString::from_wide(unsafe {
            slice::from_raw_parts(raw, len)
        })))
    } else {
        Err(io::Error::other(format!(
            "cannot find the Documents folder (HRESULT {hr:#x})"
        )))
    };
    // The buffer must be freed even when the call fails
    unsafe { CoTaskMemFree(raw as _) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_only_missing_dirs_and_keeps_the_rest() {
        let dirs = [
            PathBuf::from(r"C:\fwin\apps\rg"),
            PathBuf::from(r"C:\fwin\apps\fd"),
        ];
        let (path, added) = path_with(r"%USERPROFILE%\bin;C:\FWIN\apps\rg\;", &dirs);
        assert_eq!(path, r"%USERPROFILE%\bin;C:\FWIN\apps\rg\;C:\fwin\apps\fd");
        assert_eq!(added, [r"C:\fwin\apps\fd"]);

        assert_eq!(
            path_with("", &dirs[..1]),
            (
                r"C:\fwin\apps\rg".to_string(),
                vec![r"C:\fwin\apps\rg".to_string()]
            )
        );
        assert!(path_with(&path, &dirs).1.is_empty());
    }

    #[test]
    fn removes_only_matching_dirs_and_keeps_the_rest() {
        let dirs = [PathBuf::from(r"C:\fwin\apps\rg")];
        let (path, removed) = path_without(
            r"%USERPROFILE%\bin;C:\FWIN\apps\rg\;C:\fwin\apps\rg2;",
            &dirs,
        );
        assert_eq!(path, r"%USERPROFILE%\bin;C:\fwin\apps\rg2;");
        assert_eq!(removed, [r"C:\FWIN\apps\rg\"]);
        assert!(path_without(&path, &dirs).1.is_empty());
        assert_eq!(path_without("", &dirs), (String::new(), vec![]));
    }
}
