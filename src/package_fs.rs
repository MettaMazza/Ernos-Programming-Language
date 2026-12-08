use std::fs;
use std::path::{Component, Path};

/// Validate that a manifest package name, dependency name, or version is a
/// single normal path component with no traversal, separators, drive prefixes,
/// NUL bytes, or ASCII control characters.
pub fn validate_single_component<'a>(label: &str, value: &'a str) -> Result<&'a str, String> {
    if value.is_empty() {
        return Err(format!("Invalid {}: must not be empty", label));
    }
    if value == "." || value == ".." {
        return Err(format!("Invalid {} '{}': path traversal is not allowed", label, value));
    }
    if value.contains('/') || value.contains('\\') || value.contains('\0') {
        return Err(format!("Invalid {} '{}': must be a single path component without separators", label, value));
    }
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(format!("Invalid {} '{}': control characters are not allowed", label, value));
    }
    let mut comps = Path::new(value).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(os)), None) if os.to_str() == Some(value) => Ok(value),
        _ => Err(format!("Invalid {} '{}': must be a single normal path component", label, value)),
    }
}

/// Safely install `src_dir` into `<modules_root>/<dep_name>`.
///
/// On macOS and Linux, opens `<modules_root>` with `O_DIRECTORY | O_NOFOLLOW`,
/// verifies identity before/after, unlinks symlinks without following them,
/// recursively deletes existing directories via directory-relative `openat` +
/// `unlinkat`, and copies package files relative to open directory descriptors
/// so symlink-swap TOCTOU races cannot escape `<modules_root>`.
pub fn install_package_dir(modules_root: &Path, dep_name: &str, src_dir: &Path) -> Result<(), String> {
    let dep_name = validate_single_component("dependency name", dep_name)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        unix_impl::install_package_dir_unix(modules_root, dep_name, src_dir)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        fallback_install_package_dir(modules_root, dep_name, src_dir)
    }
}

/// Safely publish package files from `project_dir` into
/// `<registry_root>/<pkg_name>/<pkg_version>`.
pub fn publish_package_dir(
    registry_root: &Path,
    pkg_name: &str,
    pkg_version: &str,
    project_dir: &Path,
) -> Result<(), String> {
    let pkg_name = validate_single_component("package name", pkg_name)?;
    let pkg_version = validate_single_component("package version", pkg_version)?;

    if let Ok(meta) = fs::symlink_metadata(registry_root) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Security error: registry root '{}' must not be a symlink",
                registry_root.display()
            ));
        }
    }
    fs::create_dir_all(registry_root)
        .map_err(|e| format!("Failed to create registry root '{}': {}", registry_root.display(), e))?;

    let pkg_dir = registry_root.join(pkg_name);
    if let Ok(meta) = fs::symlink_metadata(&pkg_dir) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Security error: registry package dir '{}' must not be a symlink",
                pkg_dir.display()
            ));
        }
    }
    fs::create_dir_all(&pkg_dir)
        .map_err(|e| format!("Failed to create registry package dir '{}': {}", pkg_dir.display(), e))?;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        unix_impl::publish_into_version_dir_unix(&pkg_dir, pkg_version, project_dir)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let reg_dir = pkg_dir.join(pkg_version);
        if let Ok(meta) = fs::symlink_metadata(&reg_dir) {
            if meta.file_type().is_symlink() {
                return Err(format!("Security error: destination '{}' is a symlink", reg_dir.display()));
            }
        }
        fs::create_dir_all(&reg_dir).map_err(|e| e.to_string())?;
        fs::copy(project_dir.join("ernos.toml"), reg_dir.join("ernos.toml")).map_err(|e| e.to_string())?;
        let src_dir = project_dir.join("src");
        if src_dir.is_dir() {
            let dst_src = reg_dir.join("src");
            fs::create_dir_all(&dst_src).map_err(|e| e.to_string())?;
            for entry in fs::read_dir(&src_dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let p = entry.path();
                if p.is_file() {
                    fs::copy(&p, dst_src.join(entry.file_name())).map_err(|e| e.to_string())?;
                }
            }
        } else if project_dir.join("lib.ep").is_file() {
            fs::copy(project_dir.join("lib.ep"), reg_dir.join("lib.ep")).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn fallback_install_package_dir(modules_root: &Path, dep_name: &str, src_dir: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(modules_root) {
        if meta.file_type().is_symlink() {
            return Err(format!("Security error: '{}' must not be a symlink", modules_root.display()));
        }
    }
    fs::create_dir_all(modules_root).map_err(|e| e.to_string())?;
    let target_dir = modules_root.join(dep_name);
    if let Ok(meta) = fs::symlink_metadata(&target_dir) {
        if meta.file_type().is_symlink() || meta.is_file() {
            fs::remove_file(&target_dir).map_err(|e| e.to_string())?;
        } else {
            fs::remove_dir_all(&target_dir).map_err(|e| e.to_string())?;
        }
    }
    fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
    fn copy_plain(src: &Path, dst: &Path) -> Result<(), String> {
        for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                return Err(format!("Security error: refusing symlink '{}' in package", path.display()));
            }
            let name = entry.file_name();
            let name_str = name.to_str().ok_or_else(|| "Non-UTF-8 entry in package".to_string())?;
            validate_single_component("package entry", name_str)?;
            let dest = dst.join(name_str);
            if meta.is_dir() {
                fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
                copy_plain(&path, &dest)?;
            } else if meta.is_file() {
                fs::copy(&path, &dest).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    copy_plain(src_dir, &target_dir)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod unix_impl {
    use super::validate_single_component;
    use std::ffi::{CStr, CString};
    use std::fs::{self, File};
    use std::io;
    use std::os::raw::{c_char, c_int, c_uint, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::path::Path;

    const O_RDONLY: c_int = 0;
    const O_WRONLY: c_int = 1;

    #[cfg(target_os = "macos")]
    const O_CREAT: c_int = 0x0200;
    #[cfg(target_os = "macos")]
    const O_EXCL: c_int = 0x0800;
    #[cfg(target_os = "macos")]
    const O_NOFOLLOW: c_int = 0x0100;
    #[cfg(target_os = "macos")]
    const O_DIRECTORY: c_int = 0x100000;
    #[cfg(target_os = "macos")]
    const O_CLOEXEC: c_int = 0x1000000;
    #[cfg(target_os = "macos")]
    const AT_REMOVEDIR: c_int = 0x0080;

    #[cfg(target_os = "linux")]
    const O_CREAT: c_int = 0o100;
    #[cfg(target_os = "linux")]
    const O_EXCL: c_int = 0o200;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const O_DIRECTORY: c_int = 0o40000;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const O_NOFOLLOW: c_int = 0o100000;
    #[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
    const O_DIRECTORY: c_int = 0o200000;
    #[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
    const O_NOFOLLOW: c_int = 0o400000;
    #[cfg(target_os = "linux")]
    const O_CLOEXEC: c_int = 0o2000000;
    #[cfg(target_os = "linux")]
    const AT_REMOVEDIR: c_int = 0x200;

    #[cfg(target_os = "macos")]
    const DIRENT_NAME_OFFSET: usize = 21;
    #[cfg(target_os = "linux")]
    const DIRENT_NAME_OFFSET: usize = 19;

    const ENOENT: c_int = 2;
    const EPERM: c_int = 1;
    const EEXIST: c_int = 17;
    const EISDIR: c_int = 21;

    extern "C" {
        fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
        fn openat(dirfd: c_int, path: *const c_char, oflag: c_int, ...) -> c_int;
        fn mkdirat(dirfd: c_int, path: *const c_char, mode: c_uint) -> c_int;
        fn unlinkat(dirfd: c_int, path: *const c_char, flags: c_int) -> c_int;
        fn dup(fd: c_int) -> c_int;
        fn fdopendir(fd: c_int) -> *mut c_void;
        fn readdir(dirp: *mut c_void) -> *const u8;
        fn closedir(dirp: *mut c_void) -> c_int;
    }

    fn to_cstring(s: &str) -> Result<CString, String> {
        CString::new(s).map_err(|_| format!("Invalid path component containing NUL: '{}'", s))
    }

    fn path_to_cstring(p: &Path) -> Result<CString, String> {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| format!("Invalid path containing NUL: '{}'", p.display()))
    }

    fn open_dir_nofollow(path: &Path) -> Result<(OwnedFd, u64, u64), String> {
        // Ensure directory exists without following a symlink at `path`
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "Security error: '{}' is a symlink (refusing symlinked root directory)",
                        path.display()
                    ));
                }
                if !meta.is_dir() {
                    return Err(format!("Error: '{}' exists and is not a directory", path.display()));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(path)
                    .map_err(|err| format!("Failed to create '{}': {}", path.display(), err))?;
            }
            Err(e) => {
                return Err(format!("Failed to inspect '{}': {}", path.display(), e));
            }
        }

        let cpath = path_to_cstring(path)?;
        let raw = unsafe { open(cpath.as_ptr(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
        if raw < 0 {
            let err = io::Error::last_os_error();
            return Err(format!(
                "Security error: failed to open '{}' safely (O_DIRECTORY|O_NOFOLLOW): {}",
                path.display(),
                err
            ));
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let (dev, ino) = fd_dev_ino(fd.as_raw_fd())?;
        verify_root_identity(path, dev, ino)?;
        Ok((fd, dev, ino))
    }

    fn fd_dev_ino(fd: RawFd) -> Result<(u64, u64), String> {
        let dup_fd = unsafe { dup(fd) };
        if dup_fd < 0 {
            return Err(format!("dup failed: {}", io::Error::last_os_error()));
        }
        let file = unsafe { File::from_raw_fd(dup_fd) };
        let meta = file.metadata().map_err(|e| format!("fstat failed: {}", e))?;
        Ok((meta.dev(), meta.ino()))
    }

    fn verify_root_identity(path: &Path, expected_dev: u64, expected_ino: u64) -> Result<(), String> {
        let meta = fs::symlink_metadata(path)
            .map_err(|e| format!("Security error: '{}' disappeared during operation: {}", path.display(), e))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "Security error: '{}' was replaced by a symlink or non-directory during operation",
                path.display()
            ));
        }
        if meta.dev() != expected_dev || meta.ino() != expected_ino {
            return Err(format!(
                "Security error: '{}' identity changed during operation (possible TOCTOU swap)",
                path.display()
            ));
        }
        Ok(())
    }

    fn read_dir_names_fd(dir_fd: RawFd) -> Result<Vec<String>, String> {
        let dup_fd = unsafe { dup(dir_fd) };
        if dup_fd < 0 {
            return Err(format!("dup failed: {}", io::Error::last_os_error()));
        }
        let dirp = unsafe { fdopendir(dup_fd) };
        if dirp.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = OwnedFd::from_raw_fd(dup_fd);
            }
            return Err(format!("fdopendir failed: {}", err));
        }
        let mut names = Vec::new();
        loop {
            let ent = unsafe { readdir(dirp) };
            if ent.is_null() {
                break;
            }
            let name_ptr = unsafe { ent.add(DIRENT_NAME_OFFSET) as *const c_char };
            let cstr = unsafe { CStr::from_ptr(name_ptr) };
            if let Ok(s) = cstr.to_str() {
                if s != "." && s != ".." {
                    names.push(s.to_string());
                }
            }
        }
        unsafe {
            closedir(dirp);
        }
        Ok(names)
    }

    /// Recursively remove `name` inside `parent_fd` without ever following symlinks.
    /// If `name` is a symlink or file, it is unlinked directly. If it is a directory,
    /// its children are removed relative to an `O_NOFOLLOW` descriptor first.
    fn remove_entry_at(parent_fd: RawFd, name: &str) -> Result<(), String> {
        let cname = to_cstring(name)?;
        if unsafe { unlinkat(parent_fd, cname.as_ptr(), 0) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        let code = err.raw_os_error().unwrap_or(0);
        if code == ENOENT {
            return Ok(());
        }
        if code != EISDIR && code != EPERM {
            return Err(format!("Failed to remove '{}': {}", name, err));
        }
        // Entry is a directory: open with O_DIRECTORY | O_NOFOLLOW and empty it first
        let sub_raw = unsafe { openat(parent_fd, cname.as_ptr(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
        if sub_raw < 0 {
            let sub_err = io::Error::last_os_error();
            if sub_err.raw_os_error().unwrap_or(0) == ENOENT {
                return Ok(());
            }
            return Err(format!("Failed to open directory '{}' safely for removal: {}", name, sub_err));
        }
        let sub_fd = unsafe { OwnedFd::from_raw_fd(sub_raw) };
        for child in read_dir_names_fd(sub_fd.as_raw_fd())? {
            remove_entry_at(sub_fd.as_raw_fd(), &child)?;
        }
        drop(sub_fd);
        if unsafe { unlinkat(parent_fd, cname.as_ptr(), AT_REMOVEDIR) } != 0 {
            let rm_err = io::Error::last_os_error();
            return Err(format!("Failed to remove directory '{}': {}", name, rm_err));
        }
        Ok(())
    }

    fn mkdir_and_open_at(parent_fd: RawFd, name: &str) -> Result<OwnedFd, String> {
        let cname = to_cstring(name)?;
        if unsafe { mkdirat(parent_fd, cname.as_ptr(), 0o755) } != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error().unwrap_or(0) != EEXIST {
                return Err(format!("Failed to create directory '{}': {}", name, err));
            }
        }
        let raw = unsafe { openat(parent_fd, cname.as_ptr(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
        if raw < 0 {
            return Err(format!(
                "Security error: failed to open subdirectory '{}' safely: {}",
                name,
                io::Error::last_os_error()
            ));
        }
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }

    fn copy_file_into_fd(src_path: &Path, dst_dir_fd: RawFd, name: &str) -> Result<(), String> {
        let meta = fs::symlink_metadata(src_path)
            .map_err(|e| format!("Failed to stat '{}': {}", src_path.display(), e))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!(
                "Security error: refusing to copy symlink or non-regular file '{}'",
                src_path.display()
            ));
        }
        let mut src = File::open(src_path)
            .map_err(|e| format!("Failed to open '{}': {}", src_path.display(), e))?;
        let cname = to_cstring(name)?;
        let raw = unsafe {
            openat(
                dst_dir_fd,
                cname.as_ptr(),
                O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC,
                0o644 as c_uint,
            )
        };
        if raw < 0 {
            return Err(format!(
                "Failed to create destination file '{}' safely: {}",
                name,
                io::Error::last_os_error()
            ));
        }
        let mut dst = unsafe { File::from_raw_fd(raw) };
        io::copy(&mut src, &mut dst)
            .map_err(|e| format!("Failed to copy '{}': {}", src_path.display(), e))?;
        Ok(())
    }

    fn copy_dir_into_fd(src_dir: &Path, dst_dir_fd: RawFd) -> Result<(), String> {
        for entry in fs::read_dir(src_dir).map_err(|e| format!("Failed to read '{}': {}", src_dir.display(), e))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| format!("Failed to stat '{}': {}", path.display(), e))?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Security error: refusing symlink '{}' inside package",
                    path.display()
                ));
            }
            let os_name = entry.file_name();
            let name = os_name
                .to_str()
                .ok_or_else(|| format!("Non-UTF-8 entry in '{}'", src_dir.display()))?;
            validate_single_component("package entry", name)?;
            if meta.is_dir() {
                let sub_fd = mkdir_and_open_at(dst_dir_fd, name)?;
                copy_dir_into_fd(&path, sub_fd.as_raw_fd())?;
            } else if meta.is_file() {
                copy_file_into_fd(&path, dst_dir_fd, name)?;
            }
        }
        Ok(())
    }

    pub fn install_package_dir_unix(modules_root: &Path, dep_name: &str, src_dir: &Path) -> Result<(), String> {
        let (root_fd, dev, ino) = open_dir_nofollow(modules_root)?;
        // Remove any existing package entry (or unlink a symlink without following it)
        remove_entry_at(root_fd.as_raw_fd(), dep_name)?;
        verify_root_identity(modules_root, dev, ino)?;
        let dep_fd = mkdir_and_open_at(root_fd.as_raw_fd(), dep_name)?;
        copy_dir_into_fd(src_dir, dep_fd.as_raw_fd())?;
        verify_root_identity(modules_root, dev, ino)?;
        Ok(())
    }

    pub fn publish_into_version_dir_unix(
        pkg_dir: &Path,
        pkg_version: &str,
        project_dir: &Path,
    ) -> Result<(), String> {
        let (pkg_fd, dev, ino) = open_dir_nofollow(pkg_dir)?;
        remove_entry_at(pkg_fd.as_raw_fd(), pkg_version)?;
        verify_root_identity(pkg_dir, dev, ino)?;
        let ver_fd = mkdir_and_open_at(pkg_fd.as_raw_fd(), pkg_version)?;
        copy_file_into_fd(&project_dir.join("ernos.toml"), ver_fd.as_raw_fd(), "ernos.toml")?;
        let src_dir = project_dir.join("src");
        if src_dir.exists() {
            let src_meta = fs::symlink_metadata(&src_dir).map_err(|e| e.to_string())?;
            if src_meta.file_type().is_symlink() || !src_meta.is_dir() {
                return Err("Security error: 'src' must be a regular directory".to_string());
            }
            let dst_src_fd = mkdir_and_open_at(ver_fd.as_raw_fd(), "src")?;
            for entry in fs::read_dir(&src_dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let p = entry.path();
                let em = fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
                if em.file_type().is_symlink() {
                    return Err(format!("Security error: refusing symlink '{}' during publish", p.display()));
                }
                if em.is_file() {
                    let fname = entry
                        .file_name()
                        .to_str()
                        .ok_or_else(|| "Non-UTF-8 filename in src/".to_string())?
                        .to_string();
                    validate_single_component("source file", &fname)?;
                    copy_file_into_fd(&p, dst_src_fd.as_raw_fd(), &fname)?;
                }
            }
        } else if project_dir.join("lib.ep").exists() {
            copy_file_into_fd(&project_dir.join("lib.ep"), ver_fd.as_raw_fd(), "lib.ep")?;
        }
        verify_root_identity(pkg_dir, dev, ino)?;
        Ok(())
    }
}
