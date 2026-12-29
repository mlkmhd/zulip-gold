//! File operations anchored to an explicitly configured storage root.

#[cfg(unix)]
mod posix {
    use std::{
        ffi::{CStr, CString},
        fs::File,
        io::{self, Write},
        os::fd::{AsRawFd, FromRawFd},
        path::Path,
    };

    pub(crate) struct LocalStorage(File);

    impl LocalStorage {
        pub fn open(path: &Path) -> io::Result<Self> {
            if !path.is_absolute() {
                return Err(invalid_path());
            }
            let root = File::open(path)?;
            if !root.metadata()?.is_dir() {
                return Err(invalid_path());
            }
            Ok(Self(root))
        }

        pub fn open_file(&self, name: &str) -> io::Result<File> {
            let (parents, basename) = name.rsplit_once('/').ok_or_else(invalid_path)?;
            let basename = component(basename)?;
            let mut directory = self.0.try_clone()?;
            for part in parents.split('/') {
                directory = open_directory(&directory, &component(part)?)?;
            }
            // The final component is opened beneath the validated directory and may not be a symlink.
            let descriptor = unsafe {
                libc::openat(
                    directory.as_raw_fd(),
                    basename.as_ptr(),
                    libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                )
            };
            if descriptor < 0 {
                return Err(io::Error::last_os_error());
            }
            // A successful openat returns an owned descriptor.
            let file = unsafe { File::from_raw_fd(descriptor) };
            if !file.metadata()?.is_file() {
                return Err(invalid_path());
            }
            Ok(file)
        }

        pub fn create_file(&self, name: &str, data: &[u8]) -> io::Result<()> {
            let (parents, basename) = name.rsplit_once('/').ok_or_else(invalid_path)?;
            let basename = component(basename)?;
            let mut directory = self.0.try_clone()?;
            for part in parents.split('/') {
                let part = component(part)?;
                directory = match open_directory(&directory, &part) {
                    Ok(child) => child,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        // SAFETY: these are an owned parent descriptor and a valid C string.
                        if unsafe { libc::mkdirat(directory.as_raw_fd(), part.as_ptr(), 0o777) }
                            != 0
                        {
                            let error = io::Error::last_os_error();
                            if error.kind() != io::ErrorKind::AlreadyExists {
                                return Err(error);
                            }
                        }
                        open_directory(&directory, &part)?
                    }
                    Err(error) => return Err(error),
                };
            }
            // SAFETY: directory and basename remain live; exclusive creation prevents replacing a file.
            let fd = unsafe {
                libc::openat(
                    directory.as_raw_fd(),
                    basename.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_CLOEXEC
                        | libc::O_NOFOLLOW,
                    0o666,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: successful openat returns an owned descriptor.
            let mut file = unsafe { File::from_raw_fd(fd) };
            if let Err(error) = file.write_all(data) {
                drop(file);
                // SAFETY: the name remains anchored to the same parent descriptor.
                unsafe { libc::unlinkat(directory.as_raw_fd(), basename.as_ptr(), 0) };
                return Err(error);
            }
            Ok(())
        }

        pub fn replace_file(&self, name: &str, data: &[u8]) -> io::Result<()> {
            let (parent, basename) = name.rsplit_once('/').ok_or_else(invalid_path)?;
            let basename = component(basename)?;
            let temporary = format!("{parent}/.image-upload-{:032x}", rand::random::<u128>());
            self.create_file(&temporary, data)?;
            let Deletion::Present {
                directories,
                basename: staged,
                ..
            } = self.plan_delete(&temporary)?
            else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Temporary image disappeared",
                ));
            };
            let directory = directories.last().expect("directory stack has a root");
            // Both names are checked single path components anchored to the same open directory.
            if unsafe {
                libc::renameat(
                    directory.as_raw_fd(),
                    staged.as_ptr(),
                    directory.as_raw_fd(),
                    basename.as_ptr(),
                )
            } != 0
            {
                let error = io::Error::last_os_error();
                // The temporary name belongs exclusively to this upload.
                unsafe { libc::unlinkat(directory.as_raw_fd(), staged.as_ptr(), 0) };
                return Err(error);
            }
            Ok(())
        }

        pub fn has_regular_file(&self, name: &str) -> io::Result<bool> {
            let mut directory = self.0.try_clone()?;
            for part in name.split('/') {
                directory = match open_directory(&directory, &component(part)?) {
                    Ok(child) => child,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                    Err(error) => return Err(error),
                };
            }
            has_regular_file(&directory)
        }

        pub fn plan_delete(&self, name: &str) -> io::Result<Deletion> {
            self.plan_delete_entry(name, false)
        }

        pub fn plan_delete_directory(&self, name: &str) -> io::Result<Vec<Deletion>> {
            let mut directory = self.0.try_clone()?;
            for part in name.split('/') {
                directory = match open_directory(&directory, &component(part)?) {
                    Ok(child) => child,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                    Err(error) => return Err(error),
                };
            }
            let mut files = Vec::new();
            for entry in rustix::fs::Dir::read_from(&directory)? {
                let entry = entry?;
                let basename = entry.file_name().to_str().map_err(|_| invalid_path())?;
                if !matches!(basename, "." | "..") {
                    files.push(self.plan_delete(&format!("{name}/{basename}"))?);
                }
            }
            files.push(self.plan_delete_entry(name, true)?);
            Ok(files)
        }

        fn plan_delete_entry(&self, name: &str, remove_directory: bool) -> io::Result<Deletion> {
            let (parent, basename) = name.rsplit_once('/').ok_or_else(invalid_path)?;
            let basename = component(basename)?;
            let mut directories = vec![self.0.try_clone()?];
            let mut names = Vec::new();
            for part in parent.split('/') {
                let part = component(part)?;
                let directory = directories.last().expect("directory stack has a root");
                match open_directory(directory, &part) {
                    Ok(child) => directories.push(child),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        return Ok(Deletion::Missing);
                    }
                    Err(error) => return Err(error),
                }
                names.push(part);
            }
            let directory = directories.last().expect("directory stack has a root");
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: the output buffer is valid for one stat and both inputs
            // remain alive. The raw name is a single path component.
            let status = unsafe {
                libc::fstatat(
                    directory.as_raw_fd(),
                    basename.as_ptr(),
                    stat.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if status != 0 {
                let error = io::Error::last_os_error();
                return if error.kind() == io::ErrorKind::NotFound {
                    Ok(Deletion::Missing)
                } else {
                    Err(error)
                };
            }
            // SAFETY: successful fstatat initialized the buffer.
            let stat = unsafe { stat.assume_init() };
            let expected = if remove_directory {
                libc::S_IFDIR
            } else {
                libc::S_IFREG
            };
            if stat.st_mode & libc::S_IFMT != expected {
                return Err(invalid_path());
            }
            Ok(Deletion::Present {
                directories,
                names,
                basename,
                remove_directory,
            })
        }
    }

    pub(crate) enum Deletion {
        Missing,
        Present {
            directories: Vec<File>,
            names: Vec<CString>,
            basename: CString,
            remove_directory: bool,
        },
    }

    impl Deletion {
        pub fn is_missing(&self) -> bool {
            matches!(self, Self::Missing)
        }

        pub fn remove(self) -> io::Result<()> {
            let Self::Present {
                directories,
                names,
                basename,
                remove_directory,
            } = self
            else {
                return Ok(());
            };
            // SAFETY: the parent descriptor and NUL-terminated name remain alive.
            // unlinkat cannot follow a symlink at the final path component.
            let result = unsafe {
                libc::unlinkat(
                    directories.last().expect("open parent").as_raw_fd(),
                    basename.as_ptr(),
                    if remove_directory {
                        libc::AT_REMOVEDIR
                    } else {
                        0
                    },
                )
            };
            if result != 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::NotFound {
                    return Err(error);
                }
            }
            for (dir, name) in directories.iter().zip(names.iter()).rev() {
                // SAFETY: dir and name remain valid and AT_REMOVEDIR constrains
                // the operation to an empty directory relative to this descriptor.
                if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) }
                    != 0
                {
                    break;
                }
            }
            Ok(())
        }
    }

    fn has_regular_file(directory: &File) -> io::Result<bool> {
        use rustix::fs::{AtFlags, Dir, FileType, statat};

        for entry in Dir::read_from(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let kind = match entry.file_type() {
                FileType::Unknown => match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                    Err(rustix::io::Errno::NOENT) => continue,
                    Err(error) => return Err(error.into()),
                },
                kind => kind,
            };
            match kind {
                FileType::RegularFile => return Ok(true),
                FileType::Directory => match open_directory(directory, name) {
                    Ok(child) if has_regular_file(&child)? => return Ok(true),
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                },
                FileType::Symlink => return Err(invalid_path()),
                _ => {}
            }
        }
        Ok(false)
    }

    fn open_directory(parent: &File, name: &CStr) -> io::Result<File> {
        // SAFETY: parent is an owned descriptor and name is a valid C string.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful openat returns an owned descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn component(name: &str) -> io::Result<CString> {
        if name.is_empty()
            || matches!(name, "." | "..")
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(invalid_path());
        }
        CString::new(name).map_err(|_| invalid_path())
    }

    fn invalid_path() -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported local storage path",
        )
    }
}

#[cfg(unix)]
pub(super) use posix::{Deletion, LocalStorage};

#[cfg(not(unix))]
mod unsupported {
    use std::{io, path::Path};

    pub(crate) struct LocalStorage;
    pub(crate) struct Deletion;

    impl LocalStorage {
        pub fn open(_path: &Path) -> io::Result<Self> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        pub fn has_regular_file(&self, _name: &str) -> io::Result<bool> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        pub fn open_file(&self, _name: &str) -> io::Result<std::fs::File> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        pub fn create_file(&self, _name: &str, _data: &[u8]) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        pub fn replace_file(&self, _name: &str, _data: &[u8]) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Local image storage requires Unix",
            ))
        }

        pub fn plan_delete(&self, _name: &str) -> io::Result<Deletion> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }

        pub fn plan_delete_directory(&self, _name: &str) -> io::Result<Vec<Deletion>> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }

    impl Deletion {
        pub fn is_missing(&self) -> bool {
            true
        }

        pub fn remove(self) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }
}

#[cfg(not(unix))]
pub(super) use unsupported::{Deletion, LocalStorage};
