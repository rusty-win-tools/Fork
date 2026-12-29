use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io,
    mem::size_of,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_TIMEOUT},
    Storage::FileSystem::*,
    System::{
        Threading::WaitForSingleObject,
        WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    },
};

fn part(name: &str) -> Result<()> {
    let stem = name.split('.').next().unwrap().trim_end().to_uppercase();
    let device = matches!(
        stem.as_str(),
        "NUL" | "PRN" | "CON" | "AUX" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    });
    ensure!(
        !name.is_empty()
            && !device
            && !name.ends_with(['.', ' '])
            && !name.contains([':', '\\', '/', '<', '>', '"', '|', '?', '*'])
            && !name.chars().any(|c| c.is_control()
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')),
        "Unsupported Windows name: {name:?}"
    );
    Ok(())
}

pub fn relative(key: &Path) -> Result<()> {
    let key = key.to_str().context("File name is not valid Unicode.")?;
    ensure!(!key.contains('/'), "Invalid relative path.");
    for name in key.split('\\') {
        part(name)?;
    }
    Ok(())
}

pub fn absolute(path: &Path) -> Result<PathBuf> {
    let raw = path
        .to_str()
        .context("Expected a Unicode path.")?
        .replace('/', "\\");
    ensure!(!raw.is_empty(), "Choose a folder.");
    let raw = Path::new(&raw);
    let raw = if let Some(Component::Prefix(prefix)) = raw.components().next()
        && matches!(prefix.kind(), Prefix::VerbatimDisk(_))
    {
        Path::new(&raw.to_str().unwrap()[4..])
    } else {
        raw
    };
    let joined = if raw.is_absolute() {
        raw.to_owned()
    } else {
        ensure!(
            !raw.has_root() && !matches!(raw.components().next(), Some(Component::Prefix(_))),
            "Choose a local drive-letter path."
        );
        std::env::current_dir()?.join(raw)
    };
    let mut parts = joined.components();
    let Some(Component::Prefix(drive)) = parts.next() else {
        bail!("Missing drive letter.")
    };
    ensure!(
        matches!(drive.kind(), Prefix::Disk(_)) && parts.next() == Some(Component::RootDir),
        "Network and device paths are not supported."
    );
    let mut path = PathBuf::from(drive.as_os_str());
    path.push(r"\");
    for component in parts {
        let Component::Normal(name) = component else {
            bail!("Parent traversal is not allowed.")
        };
        part(name.to_str().context("Expected a Unicode path.")?)?;
        path.push(name);
    }
    Ok(path)
}

fn wide(path: &Path) -> Vec<u16> {
    r"\\?\"
        .encode_utf16()
        .chain(path.as_os_str().encode_wide())
        .chain([0])
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Identity {
    volume: u32,
    index: u64,
}

pub struct Node {
    pub file: File,
    pub id: Identity,
    pub directory: bool,
}

impl Node {
    // Open the link itself, not its target. Denying write/delete sharing keeps the
    // inspected object in place until the read or handle-based move has finished.
    pub fn open(path: &Path, movable: bool) -> Result<Self> {
        Self::open_with_share(path, movable, FILE_SHARE_READ)
    }

    fn open_with_share(path: &Path, movable: bool, share: u32) -> Result<Self> {
        let file = OpenOptions::new()
            .access_mode(FILE_GENERIC_READ | if movable { DELETE } else { 0 })
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .with_context(|| format!("Cannot lock {}", path.display()))?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `file` remains open and `info` is a writable, correctly sized buffer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(
            info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Reparse point or link is not allowed: {}",
            path.display()
        );
        let directory = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        ensure!(
            !movable || directory || info.nNumberOfLinks == 1,
            "Will not move a multiply linked file into a backup: {}",
            path.display()
        );
        let id = Identity {
            volume: info.dwVolumeSerialNumber,
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        };
        Ok(Self {
            file,
            id,
            directory,
        })
    }

    pub fn folder(path: &Path) -> Result<Self> {
        // A rename requests write access on its destination parent. Still deny
        // delete sharing so the parent itself cannot be moved out from under us.
        let node = Self::open_with_share(path, false, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
        ensure!(node.directory, "Expected a folder: {}", path.display());
        Ok(node)
    }

    pub fn copy_new(&self, from: &Path, to: &Path) -> Result<()> {
        ensure!(!self.directory, "Cannot copy a folder as a file.");
        // SAFETY: both paths are valid, terminated UTF-16 and fail-if-exists is set.
        if unsafe { CopyFileW(wide(from).as_ptr(), wide(to).as_ptr(), 1) } == 0 {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("Could not create {}", to.display()));
        }
        Ok(())
    }

    pub fn move_new(&self, destination: &Path) -> Result<()> {
        let name = wide(destination);
        let size = size_of::<FILE_RENAME_INFO>() + size_of_val(name.as_slice());
        let mut buffer = vec![0_usize; size.div_ceil(size_of::<usize>())];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: usize provides the structure's alignment. The trailing UTF-16
        // string fits in the extra bytes. The zeroed header refuses replacement.
        let ok = unsafe {
            (*info).FileNameLength = ((name.len() - 1) * 2).try_into()?;
            let tail = std::ptr::addr_of_mut!((*info).FileName).cast::<u16>();
            std::ptr::copy_nonoverlapping(name.as_ptr(), tail, name.len());
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileRenameInfo,
                info.cast(),
                size.try_into()?,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("Cannot move to {}", destination.display()));
        }
        Ok(())
    }
}

pub struct Folder {
    pub path: PathBuf,
    chain: Vec<Node>,
}

impl Folder {
    pub fn open(path: &Path) -> Result<Self> {
        let input = Self::pin(absolute(path)?)?;
        let resolved = absolute(&std::fs::canonicalize(&input.path)?)?;
        if resolved == input.path {
            return Ok(input);
        }
        let canonical = Self::pin(resolved)?;
        ensure!(canonical.id() == input.id(), "Folder identity changed.");
        Ok(canonical)
    }

    fn pin(path: PathBuf) -> Result<Self> {
        let components: Vec<_> = path.ancestors().collect();
        let drive: Vec<_> = components
            .last()
            .unwrap()
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: drive is a terminated UTF-16 volume root.
        ensure!(
            matches!(
                unsafe { GetDriveTypeW(drive.as_ptr()) },
                DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
            ),
            "Choose a local drive."
        );
        let chain = components
            .into_iter()
            .rev()
            .map(Node::folder)
            .collect::<Result<_>>()?;
        Ok(Self { path, chain })
    }

    pub fn id(&self) -> Identity {
        self.chain.last().unwrap().id
    }

    pub fn inside(&self, other: &Self) -> bool {
        self.chain.iter().any(|p| p.id == other.id())
    }

    pub fn separate(&self, other: &Self) -> Result<()> {
        ensure!(
            !self.inside(other) && !other.inside(self),
            "Folders must be separate, not equal or nested: {} and {}",
            self.path.display(),
            other.path.display()
        );
        Ok(())
    }
}

pub struct Watch(isize);

impl Watch {
    pub fn new(root: &Folder) -> Option<Self> {
        let events = FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_ATTRIBUTES;
        // SAFETY: root is a pinned local folder and the path is valid UTF-16.
        let handle = unsafe { FindFirstChangeNotificationW(wide(&root.path).as_ptr(), 1, events) };
        (handle != INVALID_HANDLE_VALUE).then(|| Self(handle as isize))
    }

    pub fn changed(&self) -> bool {
        // SAFETY: only Drop closes this handle, after polling has finished.
        unsafe { WaitForSingleObject(self.0 as _, 0) != WAIT_TIMEOUT }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the valid notification handle is uniquely owned by this object.
        unsafe {
            FindCloseChangeNotification(self.0 as _);
        }
    }
}
