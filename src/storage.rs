//! Saves to <Pictures>\Screenshots\Screenshot_YYYYMMDD_HHMMSS.webp
//! (known-folder lookup, so OneDrive-redirected Pictures works).
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{FOLDERID_Pictures, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

fn pictures_dir() -> PathBuf {
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) {
            let s = p.to_string();
            CoTaskMemFree(Some(p.0 as *const _));
            if let Ok(s) = s {
                return PathBuf::from(s);
            }
        }
    }
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Pictures"))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn save(data: &[u8]) -> io::Result<PathBuf> {
    save_as(data, "Screenshot", "webp")
}

/// <Pictures>\Screenshots\<prefix>_YYYYMMDD_HHMMSS.<ext>
pub fn save_as(data: &[u8], prefix: &str, ext: &str) -> io::Result<PathBuf> {
    let (mut f, path) = create(prefix, ext)?;
    f.write_all(data)?;
    Ok(path)
}

/// Creates a new, empty file with a name as above.
pub fn create(prefix: &str, ext: &str) -> io::Result<(File, PathBuf)> {
    let dir = pictures_dir().join("Screenshots");
    std::fs::create_dir_all(&dir)?;
    let t = unsafe { GetLocalTime() };
    let base = format!(
        "{prefix}_{:04}{:02}{:02}_{:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    for n in 0..100 {
        // create_new: never overwrite; suffix if two shots share a second
        let name = if n == 0 {
            format!("{base}.{ext}")
        } else {
            format!("{base}_{n}.{ext}")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many files in one second",
    ))
}
