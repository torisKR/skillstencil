//! Operate only on known paths in a trusted, quiescent local working tree.
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

const MAX: u64 = 256 * 1024;

pub(crate) fn linked(md: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if md.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    md.file_type().is_symlink()
}

pub fn validate(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let parts: Vec<_> = Path::new(rel).components().collect();
    let mut path = root.to_path_buf();
    for (i, part) in parts.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err("invalid project path".into());
        };
        path.push(name);
        match fs::symlink_metadata(&path) {
            Ok(md) => {
                if linked(&md) {
                    return Err(format!(
                        "{rel}: symbolic links or reparse points not supported"
                    ));
                }
                if i + 1 < parts.len() && !md.is_dir() {
                    return Err(format!("{rel}: parent is not a directory"));
                }
                if i + 1 == parts.len() && !md.is_file() {
                    return Err(format!("{rel}: not a regular file"));
                }
                if i + 1 == parts.len() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        if md.nlink() > 1 {
                            return Err(format!("{rel}: hard-linked file"));
                        }
                    }
                    if md.len() > MAX {
                        return Err(format!("{rel}: exceeds 256 KiB"));
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(format!("{rel}: {e}")),
        }
    }
    Ok(path)
}

pub fn read(root: &Path, rel: &str) -> Result<Option<String>, String> {
    let path = validate(root, rel)?;
    match File::open(path) {
        Ok(f) => {
            let mut data = String::new();
            f.take(MAX + 1)
                .read_to_string(&mut data)
                .map_err(|_| format!("{rel}: not readable UTF-8 text"))?;
            if !supported_text(&data) {
                return Err(format!("{rel}: not supported plain text"));
            }
            Ok(Some(data))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{rel}: {e}")),
    }
}

pub(crate) fn supported_text(data: &str) -> bool {
    data.len() as u64 <= MAX
        && !data.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && !data.replace("\r\n", "").contains('\r')
}

pub fn write(root: &Path, rel: &str, old: Option<&str>, new: &str) -> Result<(), String> {
    if new.len() as u64 > MAX {
        return Err(format!("{rel}: output exceeds 256 KiB"));
    }
    let dest = validate(root, rel)?;
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent).map_err(|e| format!("{rel}: {e}"))?;
    let tmp = parent.join(format!(".skillstencil-{}.tmp", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .map_err(|e| format!("{rel}: could not create temporary file: {e}"))?;
    let result = (|| -> Result<(), String> {
        f.write_all(new.as_bytes()).map_err(|e| e.to_string())?;
        if old.is_some() {
            f.set_permissions(
                fs::metadata(&dest)
                    .map_err(|e| e.to_string())?
                    .permissions(),
            )
            .map_err(|e| e.to_string())?;
        }
        f.sync_all().map_err(|e| e.to_string())?;
        drop(f);
        if read(root, rel)?.as_deref() != old {
            return Err("changed since preview; retry".into());
        }
        // For creates, linking a completed temporary file never replaces a new arrival.
        if old.is_none() {
            fs::hard_link(&tmp, &dest).map_err(|e| e.to_string())?;
        } else {
            fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    // Only remove the exclusively created temporary file, never a user path.
    match fs::remove_file(&tmp) {
        Ok(()) => (),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) if result.is_ok() => return Err(format!("{rel}: temp cleanup failed: {e}")),
        Err(_) => (),
    }
    result.map_err(|e| format!("{rel}: {e}"))
}
