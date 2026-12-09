//! Stand-ins for sys.rs when fwin is built outside Windows, for development and tests.
//! fwin then writes nothing outside $LOCALAPPDATA, which has to be set explicitly.

use std::path::PathBuf;
use std::{env, io};

/// No registry PATH outside Windows: nothing to update
pub fn add_to_user_path(_dirs: &[PathBuf]) -> io::Result<Vec<String>> {
    Ok(Vec::new())
}

pub fn remove_from_user_path(_dirs: &[PathBuf]) -> io::Result<Vec<String>> {
    Ok(Vec::new())
}

/// PowerShell profiles go to $LOCALAPPDATA/Documents, next to the apps folder
pub fn documents_dir() -> io::Result<PathBuf> {
    let local =
        env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("LOCALAPPDATA is not set"))?;
    Ok(PathBuf::from(local).join("Documents"))
}
