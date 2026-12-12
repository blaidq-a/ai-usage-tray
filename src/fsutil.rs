use std::collections::hash_map::RandomState;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::hash::BuildHasher;
use std::io::{self, Write};
use std::mem::{offset_of, size_of, MaybeUninit};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf, Prefix};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::{
    AddAccessAllowedAce, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenUser, ACCESS_ALLOWED_ACE, ACL,
    ACL_REVISION, PSID, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
    SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetVolumeInformationByHandleW, CREATE_NEW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
};
use windows_sys::Win32::System::SystemServices::{FILE_PERSISTENT_ACLS, SECURITY_DESCRIPTOR_REVISION};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 1177;
const MAX_PATH: usize = 260;

#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(existing: *const u16, destination: *const u16, flags: u32) -> i32;
    fn ReplaceFileW(
        destination: *const u16,
        replacement: *const u16,
        backup: *const u16,
        flags: u32,
        exclude: *mut std::ffi::c_void,
        reserved: *mut std::ffi::c_void,
    ) -> i32;
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_if(path, bytes, || Ok(true)).map(|_| ())
}

fn unique_sibling(path: &Path, name: &OsStr, extension: &str) -> PathBuf {
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    let counter = NEXT.get_or_init(|| AtomicU64::new(RandomState::new().hash_one(())));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = counter.fetch_add(1, Ordering::Relaxed);
    let mut sibling = OsString::from(".");
    sibling.push(name);
    sibling.push(format!(".{}.{nanos}.{seq}.{extension}", std::process::id()));
    path.with_file_name(sibling)
}

fn with_current_user_sid<T>(use_sid: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    #[repr(C)]
    struct TokenUserBuffer {
        user: TOKEN_USER,
        sid_storage: [u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()],
    }

    let mut token = ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // OpenProcessToken returns an owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut user = MaybeUninit::<TokenUserBuffer>::uninit();
    let mut returned = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of::<TokenUserBuffer>() as u32,
            &mut returned,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // The SID points into the buffer, which stays in place until the callback returns.
    use_sid(unsafe { (*user.as_ptr()).user.User.Sid })
}

fn create_private_temp(path: &Path) -> io::Result<File> {
    let path = wide_file_path(path)?;
    with_current_user_sid(|sid| {
        const ACL_WORDS: usize = (size_of::<ACL>()
            + offset_of!(ACCESS_ALLOWED_ACE, SidStart)
            + SECURITY_MAX_SID_SIZE as usize)
            .div_ceil(size_of::<u32>());
        let mut acl_storage = [0u32; ACL_WORDS];
        let acl = acl_storage.as_mut_ptr().cast::<ACL>();
        let mut descriptor = MaybeUninit::<SECURITY_DESCRIPTOR>::uninit();
        let descriptor = descriptor.as_mut_ptr().cast();
        // Create the file with one explicit ACE for the current user and disable inheritance.
        if unsafe {
            InitializeAcl(acl, size_of::<[u32; ACL_WORDS]>() as u32, ACL_REVISION) == 0
                || AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS, sid) == 0
                || InitializeSecurityDescriptor(descriptor, SECURITY_DESCRIPTOR_REVISION) == 0
                || SetSecurityDescriptorDacl(descriptor, 1, acl, 0) == 0
                || SetSecurityDescriptorControl(descriptor, SE_DACL_PROTECTED, SE_DACL_PROTECTED) == 0
        } {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE | FILE_READ_ATTRIBUTES,
                0,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(handle) })
    })
}

fn check_acl_support(file: &File) -> io::Result<()> {
    let mut flags = 0;
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(), ptr::null_mut(), 0, ptr::null_mut(), ptr::null_mut(),
            &mut flags, ptr::null_mut(), 0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "file system does not enforce ACLs"));
    }
    Ok(())
}

pub fn atomic_write_if(
    path: &Path,
    bytes: &[u8],
    still_current: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    atomic_write_with(path, bytes, still_current, replace_file)
}

fn atomic_write_with(
    path: &Path,
    bytes: &[u8],
    still_current: impl FnOnce() -> io::Result<bool>,
    replace: impl FnOnce(&Path, &Path, &Path) -> io::Result<()>,
) -> io::Result<bool> {
    let path = std::path::absolute(path)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing file name"))?;
    let (temp, mut file) = loop {
        let temp = unique_sibling(&path, name, "tmp");
        match create_private_temp(&temp) {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let written = check_acl_support(&file)
        .and_then(|_| file.write_all(bytes))
        .and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| {
        let exists = match fs::symlink_metadata(&path) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if !still_current()? {
            return Ok(false);
        }
        if exists {
            let backup = loop {
                let candidate = unique_sibling(&path, name, "bak");
                match fs::symlink_metadata(&candidate) {
                    Ok(_) => continue,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break candidate,
                    Err(e) => return Err(e),
                }
            };
            match replace(&path, &temp, &backup) {
                Ok(()) => {
                    let _ = fs::remove_file(backup);
                }
                Err(e) => {
                    // With a backup name, only 1177 moves the original away from its path.
                    if e.raw_os_error() == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) {
                        // Preserve the backup for recovery if Windows cannot restore it.
                        let _ = move_file(&backup, &path, MOVEFILE_WRITE_THROUGH);
                    }
                    return Err(e);
                }
            }
        } else {
            // Fail if another writer creates the destination before the move.
            move_file(&temp, &path, MOVEFILE_WRITE_THROUGH)?;
        }
        Ok(true)
    });
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(temp);
    }
    result
}

fn replace_file(destination: &Path, replacement: &Path, backup: &Path) -> io::Result<()> {
    let destination = wide_file_path(destination)?;
    let replacement = wide_file_path(replacement)?;
    let backup = wide_file_path(backup)?;
    let replaced = unsafe {
        ReplaceFileW(
            destination.as_ptr(), replacement.as_ptr(), backup.as_ptr(),
            0, ptr::null_mut(), ptr::null_mut(),
        )
    };
    if replaced == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn move_file(source: &Path, destination: &Path, flags: u32) -> io::Result<()> {
    let source = wide_file_path(source)?;
    let destination = wide_file_path(destination)?;
    let moved = unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) };
    if moved == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn wide_file_path(path: &Path) -> io::Result<Vec<u16>> {
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in file path"));
    }
    if wide.len() >= MAX_PATH {
        let prefix = match path.components().next() {
            Some(std::path::Component::Prefix(prefix)) => prefix.kind(),
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected an absolute file path")),
        };
        match prefix {
            Prefix::Disk(_) => wide.splice(..0, OsStr::new(r"\\?\").encode_wide()),
            Prefix::UNC(..) => wide.splice(..2, OsStr::new(r"\\?\UNC\").encode_wide()),
            _ => {
                wide.push(0);
                return Ok(wide);
            }
        };
    }
    wide.push(0);
    Ok(wide)
}

fn safe_app_path(dir: &Path, base: &Path, profile: &Path, allow_missing: bool) -> bool {
    let Ok(relative) = dir.strip_prefix(base) else { return false };
    let mut current = base.to_path_buf();
    let safe = |path: &Path| match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        Err(e) => allow_missing && e.kind() == io::ErrorKind::NotFound,
    };
    // Path checks leave a race with a same-user process swapping a directory afterward.
    if base != profile && !safe(base) {
        return false;
    }
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return false;
        }
        current.push(part);
        if !safe(&current) {
            return false;
        }
    }
    true
}

pub fn atomic_write_app_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_app_file_in(path, bytes, &crate::models::local_app_data())
}

pub fn atomic_write_app_file_in(path: &Path, bytes: &[u8], base: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    let dir = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing app directory"))?;
    prepare_app_dir(dir, base)?;
    atomic_write(&path, bytes)
}

pub fn prepare_app_dir(dir: &Path, base: &Path) -> io::Result<PathBuf> {
    let dir = std::path::absolute(dir)?;
    let base = std::path::absolute(base)?;
    let profile = std::path::absolute(crate::models::user_home())?;
    let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "unsafe app directory");
    if !safe_app_path(&dir, &base, &profile, true) {
        return Err(denied());
    }
    fs::create_dir_all(&dir)?;
    if !safe_app_path(&dir, &base, &profile, false) {
        return Err(denied());
    }
    Ok(dir)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    pub(crate) fn create_junction(link: &Path, target: &Path) {
        let cmd = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32").join("cmd.exe");
        let output = Command::new(cmd)
            .raw_arg(r#"/d /s /v:off /c "mklink /j "%AIUT_TEST_LINK%" "%AIUT_TEST_TARGET%"""#)
            .env("AIUT_TEST_LINK", link)
            .env("AIUT_TEST_TARGET", target)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;

    fn test_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ai-tray-fsutil-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn creates_and_replaces_file() {
        let dir = test_dir("replace");
        let path = dir.join("cache.json");
        let legacy_temp = dir.join("cache.json.tmp");
        fs::write(&legacy_temp, b"existing").unwrap();
        atomic_write(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        atomic_write(&path, b"replacement").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
        assert_eq!(fs::read(&legacy_temp).unwrap(), b"existing");
        fs::remove_file(path).unwrap();
        fs::remove_file(legacy_temp).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn atomic_write_temp_has_a_protected_user_only_dacl() {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
        use windows_sys::Win32::Security::{
            EqualSid, GetAce, GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION,
        };
        use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
        use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;
        use std::os::windows::fs::OpenOptionsExt;

        let dir = test_dir("protected-temp");
        let path = dir.join("credentials.json");
        fs::write(&path, b"original").unwrap();
        let mut protected = false;
        let changed = atomic_write_with(&path, b"refreshed", || Ok(true), |dest, temp, backup| {
            let file = OpenOptions::new().access_mode(READ_CONTROL).open(temp)?;
            protected = with_current_user_sid(|sid| {
                let mut dacl = ptr::null_mut();
                let mut descriptor = ptr::null_mut();
                let status = unsafe {
                    GetSecurityInfo(
                        file.as_raw_handle(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION,
                        ptr::null_mut(), ptr::null_mut(), &mut dacl, ptr::null_mut(), &mut descriptor,
                    )
                };
                if status != 0 {
                    return Err(io::Error::from_raw_os_error(status as i32));
                }
                let mut control = 0;
                let mut revision = 0;
                let mut ace = ptr::null_mut();
                let protected = unsafe {
                    let protected = GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) != 0
                        && control & SE_DACL_PROTECTED != 0
                        && !dacl.is_null()
                        && (*dacl).AceCount == 1
                        && GetAce(dacl, 0, &mut ace) != 0;
                    let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
                    let only_user = protected
                        && (*ace).Header.AceType == ACCESS_ALLOWED_ACE_TYPE as u8
                        && (*ace).Header.AceFlags == 0
                        && (*ace).Mask == FILE_ALL_ACCESS
                        && EqualSid(sid, ptr::addr_of_mut!((*ace).SidStart).cast()) != 0;
                    LocalFree(descriptor);
                    only_user
                };
                Ok(protected)
            })?;
            drop(file);
            replace_file(dest, temp, backup)
        });
        let remaining = fs::read_dir(&dir).unwrap().count();
        fs::remove_dir_all(dir).unwrap();
        assert!(changed.unwrap());
        assert!(protected);
        assert_eq!(remaining, 1);
    }

    #[test]
    fn failed_move_cleans_up_temp_file() {
        let dir = test_dir("move-error");
        let destination = dir.join("existing-directory");
        fs::create_dir(&destination).unwrap();
        assert!(atomic_write(&destination, b"data").is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir(destination).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn replace_errors_keep_or_restore_the_original() {
        let dir = test_dir("replace-errors");
        let path = dir.join("credentials.json");
        fs::write(&path, b"original").unwrap();
        for code in [1175, 1176, ERROR_UNABLE_TO_MOVE_REPLACEMENT_2] {
            let err = atomic_write_with(&path, b"new", || Ok(true), |dest, temp, backup| {
                assert_eq!(fs::read(temp).unwrap(), b"new");
                assert_eq!(backup.parent(), temp.parent());
                assert_eq!(backup.extension().unwrap(), "bak");
                if code == ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 {
                    fs::rename(dest, backup).unwrap();
                }
                Err(io::Error::from_raw_os_error(code))
            }).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(code));
            assert_eq!(fs::read(&path).unwrap(), b"original");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_restore_preserves_backup_and_new_destination() {
        let dir = test_dir("restore-error");
        let path = dir.join("credentials.json");
        fs::write(&path, b"original").unwrap();
        let mut saved = None;
        let err = atomic_write_with(&path, b"new", || Ok(true), |dest, _, backup| {
            fs::rename(dest, backup).unwrap();
            fs::write(dest, b"another writer").unwrap();
            saved = Some(backup.to_owned());
            Err(io::Error::from_raw_os_error(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2))
        }).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2));
        assert_eq!(fs::read(&path).unwrap(), b"another writer");
        assert_eq!(fs::read(saved.unwrap()).unwrap(), b"original");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn successful_replace_tolerates_an_open_backup() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = test_dir("backup-cleanup-error");
        let path = dir.join("credentials.json");
        fs::write(&path, b"original").unwrap();
        let mut held_backup = None;
        let mut saved_backup = None;
        assert!(atomic_write_with(&path, b"new", || Ok(true), |dest, temp, backup| {
            replace_file(dest, temp, backup)?;
            // Share reads and writes while denying deletion.
            held_backup = Some(OpenOptions::new().read(true).share_mode(0x3).open(backup)?);
            saved_backup = Some(backup.to_owned());
            Ok(())
        }).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read(saved_backup.unwrap()).unwrap(), b"original");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        drop(held_backup);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn normal_app_directory_is_safe() {
        let dir = test_dir("normal-dir");
        let profile = dir.parent().unwrap();
        let app = dir.join("ancestor").join("app");
        assert!(safe_app_path(&app, &dir, profile, true));
        fs::create_dir_all(&app).unwrap();
        assert!(safe_app_path(&app, &dir, profile, false));
        assert!(safe_app_path(&app, &dir, &dir, false));
        fs::remove_dir_all(dir.join("ancestor")).unwrap();
        fs::write(dir.join("ancestor"), b"file").unwrap();
        assert!(!safe_app_path(&app, &dir, profile, true));
        assert!(!safe_app_path(&app, &dir, &dir, true));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_fallback_checks_reparse_points_below_the_profile_root() {
        let dir = test_dir("profile-fallback");
        let real = dir.join("real");
        let target = dir.join("target");
        fs::create_dir(&real).unwrap();
        fs::create_dir(&target).unwrap();
        let root = dir.join("profile");
        test_support::create_junction(&root, &real);
        let child = root.join("child");
        test_support::create_junction(&child, &target);

        let safe = root.join("AIUsageTray");
        let unsafe_dir = child.join("AIUsageTray");
        assert!(safe_app_path(&safe, &root, &root, true));
        assert!(!safe_app_path(&unsafe_dir, &root, &root, true));
        assert!(!safe_app_path(&unsafe_dir, &root, &root, false));
        fs::remove_dir(child).unwrap();
        fs::remove_dir(root).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn atomic_write_preserves_existing_file_when_the_guard_fails() {
        let dir = test_dir("guard");
        let path = dir.join("credentials.json");
        fs::write(&path, b"newer credentials").unwrap();
        assert!(!atomic_write_if(&path, b"stale refresh", || Ok(false)).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"newer credentials");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn atomically_creates_and_replaces_long_paths() {
        let root = test_dir("long");
        let dir = root.join("a".repeat(120)).join("b".repeat(120));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.json");
        assert!(path.as_os_str().encode_wide().count() >= MAX_PATH);
        atomic_write(&path, b"first").unwrap();
        atomic_write(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
