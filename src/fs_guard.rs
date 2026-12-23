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

// Stable std::os::windows::fs::MetadataExt does not expose a hard-link
// count on our minimum Rust version. Query the documented Windows API using
// a metadata-only handle, rather than reading file contents or adding a CLI
// dependency. The caller has already checked every path component for links.
#[cfg(windows)]
pub(crate) fn windows_hard_linked(path: &Path) -> std::io::Result<bool> {
    use std::{
        ffi::c_void,
        io,
        mem::size_of,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };

    // FILE_STANDARD_INFO (winbase.h), used with FileStandardInfo.
    // https://learn.microsoft.com/windows/win32/api/winbase/ns-winbase-file_standard_info
    #[repr(C)]
    struct FileStandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        number_of_links: u32,
        delete_pending: u8,
        directory: u8,
    }

    #[link(name = "kernel32")]
    extern "system" {
        #[link_name = "GetFileInformationByHandleEx"]
        fn get_file_information_by_handle_ex(
            file: *mut c_void,
            class: i32,
            information: *mut c_void,
            size: u32,
        ) -> i32;
    }

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_STANDARD_INFO_CLASS: i32 = 1;
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = FileStandardInfo {
        allocation_size: 0,
        end_of_file: 0,
        number_of_links: 0,
        delete_pending: 0,
        directory: 0,
    };
    // SAFETY: file owns a live Windows HANDLE throughout the call. The
    // repr(C) buffer has the documented FILE_STANDARD_INFO layout, is
    // writable, and its exact size fits in DWORD. The chosen information
    // class is a metadata query; it neither reads nor modifies file contents.
    let result = unsafe {
        get_file_information_by_handle_ex(
            file.as_raw_handle(),
            FILE_STANDARD_INFO_CLASS,
            (&mut info as *mut FileStandardInfo).cast(),
            size_of::<FileStandardInfo>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.number_of_links == 0 || info.directory != 0 || info.delete_pending != 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "could not establish the link count of a regular file",
        ));
    }
    Ok(info.number_of_links > 1)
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
                    #[cfg(windows)]
                    if windows_hard_linked(&path)
                        .map_err(|e| format!("{rel}: could not verify hard-link count: {e}"))?
                    {
                        return Err(format!("{rel}: hard-linked file"));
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

#[cfg(windows)]
const READONLY_DESTINATION: &str = "existing file is read-only; make it writable and retry";

pub(crate) fn apply_plan(root: &Path, plan: &[crate::Target]) -> Result<(), String> {
    let changes = plan
        .iter()
        .filter(|t| t.old.as_deref() != Some(t.new.as_str()));

    // Find known read-only changed destinations before the first write on
    // Windows. Unchanged files and creates do not need this attribute check.
    // This is a metadata preflight in a trusted, quiescent tree, not a
    // transaction; write() still checks paths, permissions and contents.
    #[cfg(windows)]
    for t in changes.clone().filter(|t| t.old.is_some()) {
        let dest = validate(root, &t.path)?;
        let permissions = fs::symlink_metadata(&dest)
            .map_err(|e| format!("{}: {e}", t.path))?
            .permissions();
        if permissions.readonly() {
            return Err(format!(
                "{}: {READONLY_DESTINATION}. Nothing written.",
                t.path
            ));
        }
    }

    for t in changes {
        write(root, &t.path, t.old.as_deref(), &t.new)?;
    }
    Ok(())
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
            let permissions = fs::metadata(&dest)
                .map_err(|e| e.to_string())?
                .permissions();
            // Windows cannot replace a read-only destination with rename,
            // nor remove a read-only temporary file on failure. Leave our
            // temp writable so cleanup succeeds; never clear user's attribute.
            #[cfg(windows)]
            if permissions.readonly() {
                return Err(READONLY_DESTINATION.into());
            }
            f.set_permissions(permissions).map_err(|e| e.to_string())?;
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
