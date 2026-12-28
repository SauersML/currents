//! Owner-only files and directories for keys and mail. On Unix: modes 0600 and 0700, no group or world bits. On
//! Windows: a protected DACL that grants only the current user; a file passes the check when it belongs to that user,
//! SYSTEM or Administrators (the Windows counterparts of root, which can read any file) and every allow entry names one of
//! them. An owner that no account of the computer has any more, as after a new installation, is nobody.

use std::fs::{File, OpenOptions};
use std::path::Path;

use anyhow::{Context, Result};

/// Open options that create files owner-only and do not follow a symlink at the final path component;
/// `check_file` refuses a file other users could read or write; `check_writers` refuses a file that decides what this
/// node trusts or holds (config, trust file) when another user could change it: on Unix, group or other write bits on
/// it, or on its folder without the sticky bit, or an owner other than this user or root (Windows: not checked, access
/// lists there are inherited and checked for key files only); `sync_dir` persists directory entries (Windows has no
/// directory fsync; NTFS journals metadata).
pub use imp::{check_file, check_writers, links, options, sync_dir};

pub fn restrict_file(file: &File, path: &Path) -> Result<()> {
    imp::restrict_file(file, path).with_context(|| format!("restricting {} to its owner", path.display()))
}

/// Create a directory (and missing parents) owner-only; an existing directory is left as it is.
pub fn create_dir(path: &Path) -> Result<()> {
    imp::create_dir(path).with_context(|| format!("creating {}", path.display()))
}

/// Write a new owner-only file (refused if one is already there).
pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut f = options().write(true).create_new(true).open(path).with_context(|| format!("creating {}", path.display()))?;
    restrict_file(&f, path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

/// Make a directory, and files later created in it, owner-only.
pub fn restrict_dir(path: &Path) -> Result<()> {
    imp::restrict_dir(path).with_context(|| format!("restricting {} to its owner", path.display()))
}

/// Refuse a directory that is a symlink, not a directory, or open to other users.
pub fn check_dir(path: &Path) -> Result<()> {
    let md = path.symlink_metadata().with_context(|| format!("reading {}", path.display()))?;
    anyhow::ensure!(md.is_dir(), "{} is not a directory", path.display());
    imp::check_file(&imp::open_dir(path)?, path)
}

// The access list check runs on Windows; its parser is tested everywhere.
#[cfg(any(windows, test))]
const PRIVILEGED: [&str; 8] = ["SY", "S-1-5-18", "BA", "S-1-5-32-544", "OW", "S-1-3-4", "CO", "S-1-3-0"];

/// FULL, an absolute path, as a call of Windows' own takes it when it is long: verbatim, `\\?\` before it. None for one that
/// is short enough as it is, or has such a beginning already. The same length as in std, whose own calls do this.
#[cfg(any(windows, test))]
fn verbatim(full: &[u16]) -> Option<Vec<u16>> {
    let begins = |s: &str| full.iter().copied().take(s.len()).eq(s.encode_utf16());
    if full.len() + 1 < 248 || [r"\\?\", r"\\.\", r"\??\"].into_iter().any(begins) {
        return None;
    }
    let (prefix, rest) = if begins(r"\\") { (r"\\?\UNC\", &full[2..]) } else { (r"\\?\", full) };
    Some(prefix.encode_utf16().chain(rest.iter().copied()).collect())
}

/// The owner in an SDDL string: a SID, or two letters for a well-known one.
#[cfg(any(windows, test))]
fn sddl_owner(sddl: &str) -> Option<String> {
    sddl.strip_prefix("O:").map(|rest| match rest.strip_prefix("S-") {
        Some(tail) => format!("S-{}", tail.split(|c: char| !(c.is_ascii_digit() || c == '-')).next().unwrap_or("")),
        None => rest.chars().take(2).collect(),
    })
}

/// Where the entry that `s` begins with ends, after its opening bracket: a condition has brackets of its own, and texts.
#[cfg(any(windows, test))]
fn ace_end(s: &str) -> Option<usize> {
    let (mut depth, mut text) = (0, false);
    for (i, c) in s.char_indices() {
        match c {
            '"' => text = !text,
            '(' if !text => depth += 1,
            ')' if !text && depth == 0 => return Some(i),
            ')' if !text => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Check an SDDL string (owner and DACL). Err names the owner, who can always change the list, or the first trustee that
/// an allow entry grants access to, if that is another than `user` (a SID string), SYSTEM or the administrators. A missing
/// (NULL) DACL grants everyone. `nobody`: a SID that no account has, as in a file from an earlier installation; it counts as
/// the user's.
#[cfg(any(windows, test))]
pub fn sddl_private(sddl: &str, user: &str, nobody: Option<&str>) -> std::result::Result<(), String> {
    let owner = sddl_owner(sddl);
    // The built-in administrator and those of a domain are administrators: they can take any file.
    if let Some(o) = owner.as_deref().filter(|o| *o != user && Some(*o) != nobody && !PRIVILEGED.contains(o) && !["LA", "DA", "EA", "DD"].contains(o)) {
        return Err(o.to_string());
    }
    let Some(at) = sddl.find("D:") else { return Err("everyone (no access list)".into()) };
    let dacl = &sddl[at + 2..];
    let aces_at = dacl.find('(').unwrap_or(dacl.len());
    if dacl[..aces_at].contains("NO_ACCESS_CONTROL") {
        return Err("everyone (no access list)".into());
    }
    let mut rest = &dacl[aces_at..];
    while let Some(body) = rest.strip_prefix('(') {
        let Some(end) = ace_end(body) else { return Err("an unreadable access list".into()) };
        let fields: Vec<&str> = body[..end].split(';').collect();
        rest = &body[end + 1..];
        let (Some(kind), Some(sid)) = (fields.first(), fields.get(5)) else { return Err("an unreadable access list".into()) };
        if !matches!(*kind, "A" | "OA" | "XA" | "ZA") {
            continue;
        }
        let local_admin = *sid == "LA" && user.ends_with("-500");
        if *sid != user && Some(*sid) != owner.as_deref() && !PRIVILEGED.contains(sid) && !local_admin {
            return Err((*sid).to_string());
        }
    }
    if !rest.is_empty() && !rest.starts_with("S:") {
        return Err("an unreadable access list".into());
    }
    Ok(())
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    pub fn options() -> OpenOptions {
        let mut o = OpenOptions::new();
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        o
    }

    pub fn check_file(file: &File, path: &Path) -> Result<()> {
        let md = file.metadata()?;
        let mode = md.permissions().mode() & 0o777;
        anyhow::ensure!(mode & 0o077 == 0, "{} must be private but has mode {mode:o}; run chmod go= on it", path.display());
        check_owner(&md, path)
    }

    fn check_owner(md: &std::fs::Metadata, path: &Path) -> Result<()> {
        let me = unsafe { libc::geteuid() };
        anyhow::ensure!(md.uid() == me || md.uid() == 0,
                        "{} is owned by another user (uid {}); it must be this user's (uid {me}) or root's: run chown {me} on it",
                        path.display(), md.uid());
        Ok(())
    }

    pub fn check_writers(path: &Path) -> Result<()> {
        let md = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
        let mode = md.permissions().mode() & 0o7777;
        anyhow::ensure!(mode & 0o022 == 0,
                        "{} is writable by other users (mode {:o}); run chmod go-w on it", path.display(), mode & 0o777);
        check_owner(&md, path)?;
        // Whoever can write its folder can replace it, unless the folder is sticky (as /tmp is).
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let dmd = std::fs::metadata(dir).with_context(|| format!("reading {}", dir.display()))?;
        let dmode = dmd.permissions().mode() & 0o7777;
        anyhow::ensure!(dmode & 0o022 == 0 || dmode & 0o1000 != 0,
                        "{} is in {}, which other users can write (mode {:o}): they could replace it; run chmod go-w on \
                         that folder or move the file", path.display(), dir.display(), dmode & 0o777);
        check_owner(&dmd, dir)
    }

    pub fn restrict_file(file: &File, _path: &Path) -> Result<()> {
        Ok(file.set_permissions(std::fs::Permissions::from_mode(0o600))?)
    }

    pub fn create_dir(path: &Path) -> Result<()> {
        Ok(std::fs::DirBuilder::new().mode(0o700).recursive(true).create(path)?)
    }

    pub fn restrict_dir(path: &Path) -> Result<()> {
        Ok(std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?)
    }

    pub fn open_dir(path: &Path) -> Result<File> {
        Ok(OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY).open(path)?)
    }

    pub fn links(file: &File) -> Result<u64> {
        Ok(file.metadata()?.nlink())
    }

    pub fn sync_dir(path: &Path) -> Result<()> {
        Ok(File::open(path)?.sync_all()?)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::OsStr;

    pub fn check_writers(_path: &Path) -> Result<()> {
        Ok(())
    }
    use std::io::Error;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::null_mut;
    use windows_sys::core::PWSTR;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, LocalFree, ERROR_NONE_MAPPED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, GetSecurityInfo, SetNamedSecurityInfoW, SetSecurityInfo, SDDL_REVISION_1,
        SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, GetTokenInformation, LookupAccountSidW, TokenUser, ACL, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, CREATE_NEW, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING, WRITE_DAC,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    /// PATH for a call that std doesn't make for us.
    fn wide_path(path: &Path) -> std::io::Result<Vec<u16>> {
        let mut name = wide(path.as_os_str());
        if name[..name.len() - 1].contains(&0) {
            return Err(Error::new(std::io::ErrorKind::InvalidInput, "NUL in file name"));
        }
        let full: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
        if let Some(long) = verbatim(&full) {
            name = long;
            name.push(0);
        }
        Ok(name)
    }

    /// Copy and free a string the system allocated with LocalAlloc.
    unsafe fn take_wide(p: PWSTR) -> String {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        LocalFree(p.cast());
        s
    }

    pub fn user_sid() -> Result<String> {
        unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(Error::last_os_error().into());
            }
            let mut len = 0u32;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
            let err = Error::last_os_error();
            CloseHandle(token);
            anyhow::ensure!(ok != 0, "reading the current user: {err}");
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut s: PWSTR = null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
                return Err(Error::last_os_error().into());
            }
            Ok(take_wide(s))
        }
    }

    fn sddl_of(file: &File) -> Result<String> {
        let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let err = GetSecurityInfo(file.as_raw_handle() as HANDLE, SE_FILE_OBJECT, what, null_mut(), null_mut(),
                null_mut(), null_mut(), &mut sd);
            if err != 0 {
                return Err(Error::from_raw_os_error(err as i32).into());
            }
            let mut s: PWSTR = null_mut();
            let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, what, &mut s, null_mut());
            let err = Error::last_os_error();
            LocalFree(sd);
            anyhow::ensure!(ok != 0, "reading an access list: {err}");
            Ok(take_wide(s))
        }
    }

    /// Whether the system says that no account has this SID, as when a file is from an earlier installation. Not known (its
    /// domain cannot be asked) is no.
    fn nobody_has(sid: &str) -> bool {
        unsafe {
            let mut p: PSID = null_mut();
            if ConvertStringSidToSidW(wide(OsStr::new(sid)).as_ptr(), &mut p) == 0 {
                return false;
            }
            // Without room for the name it fails either way, and says why.
            let (mut name, mut domain, mut kind) = (0u32, 0u32, 0);
            let found = LookupAccountSidW(null_mut(), p, null_mut(), &mut name, null_mut(), &mut domain, &mut kind);
            let err = GetLastError();
            LocalFree(p.cast());
            found == 0 && err == ERROR_NONE_MAPPED
        }
    }

    pub fn check_file(file: &File, path: &Path) -> Result<()> {
        let (sddl, user) = (sddl_of(file)?, user_sid()?);
        let nobody = sddl_owner(&sddl).filter(|o| *o != user && o.starts_with("S-1-5-21-") && nobody_has(o));
        if let Err(who) = sddl_private(&sddl, &user, nobody.as_deref()) {
            let own = if sddl_owner(&sddl).as_ref() == Some(&who) { format!("takeown /F \"{}\", then ", path.display()) } else { String::new() };
            anyhow::bail!("{} must be private but {who} can access it; allow only your user \
                ({own}icacls \"{}\" /inheritance:r /grant:r \"%USERNAME%:F\")", path.display(), path.display());
        }
        Ok(())
    }

    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Drop for Descriptor {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0); }
        }
    }

    impl Descriptor {
        fn new(sddl: &str) -> std::io::Result<Self> {
            let mut sd = null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(OsStr::new(sddl)).as_ptr(), SDDL_REVISION_1,
                    &mut sd, null_mut())
            };
            if ok == 0 {
                return Err(Error::last_os_error());
            }
            Ok(Self(sd))
        }

        fn private_file() -> std::io::Result<Self> {
            Self::new(&format!("D:P(A;;FA;;;{})", user_sid().map_err(Error::other)?))
        }

        // The ACL points into this descriptor. Keep it alive until the system has copied the list.
        fn dacl(&self) -> std::io::Result<*mut ACL> {
            let (mut present, mut defaulted) = (0, 0);
            let mut dacl = null_mut();
            if unsafe { GetSecurityDescriptorDacl(self.0, &mut present, &mut dacl, &mut defaulted) } == 0 {
                return Err(Error::last_os_error());
            }
            if present == 0 || dacl.is_null() {
                return Err(Error::other("missing access list"));
            }
            Ok(dacl)
        }
    }

    pub fn set_dacl(path: &Path, sddl: &str) -> Result<()> {
        let (sd, name) = (Descriptor::new(sddl)?, wide_path(path)?);
        let err = unsafe {
            SetNamedSecurityInfoW(name.as_ptr(), SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, null_mut(), null_mut(), sd.dacl()?,
                null_mut())
        };
        if err != 0 {
            return Err(Error::from_raw_os_error(err as i32).into());
        }
        Ok(())
    }

    // std's OpenOptions has no way to supply a security descriptor at creation.
    #[derive(Clone, Default)]
    pub struct PrivateOptions {
        read: bool,
        write: bool,
        create: bool,
        create_new: bool,
    }

    pub fn options() -> PrivateOptions {
        PrivateOptions::default()
    }

    impl PrivateOptions {
        pub fn read(&mut self, read: bool) -> &mut Self {
            self.read = read;
            self
        }

        pub fn write(&mut self, write: bool) -> &mut Self {
            self.write = write;
            self
        }

        pub fn create(&mut self, create: bool) -> &mut Self {
            self.create = create;
            self
        }

        pub fn create_new(&mut self, create_new: bool) -> &mut Self {
            self.create_new = create_new;
            self
        }

        /// As on Unix, where it has to be said. `open` empties no file: it uses OPEN_ALWAYS or OPEN_EXISTING.
        pub fn truncate(&mut self, truncate: bool) -> &mut Self {
            debug_assert!(!truncate, "open() empties no file here");
            self
        }

        pub fn open(&self, path: impl AsRef<Path>) -> std::io::Result<File> {
            let path = path.as_ref();
            if !self.write {
                // Reading an existing key does not require permission to change its access list.
                return OpenOptions::new().read(self.read).create(self.create).create_new(self.create_new)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path);
            }
            let name = wide_path(path)?;
            let access = GENERIC_WRITE | WRITE_DAC | if self.read { GENERIC_READ } else { 0 };
            let disposition = if self.create_new { CREATE_NEW } else if self.create { OPEN_ALWAYS } else { OPEN_EXISTING };
            // CreateFileW uses this protected list only for a new file. Existing files are restricted by handle.
            let sd = Descriptor::private_file()?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: 0,
            };
            let handle = unsafe {
                CreateFileW(name.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    &attributes, disposition, FILE_FLAG_OPEN_REPARSE_POINT, null_mut())
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(Error::last_os_error());
            }
            // SAFETY: CreateFileW returned an owned, synchronous file handle. File closes it.
            Ok(unsafe { File::from_raw_handle(handle) })
        }
    }

    pub fn restrict_file(file: &File, _path: &Path) -> Result<()> {
        let sd = Descriptor::private_file()?;
        let err = unsafe {
            SetSecurityInfo(file.as_raw_handle() as HANDLE, SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, null_mut(), null_mut(), sd.dacl()?,
                null_mut())
        };
        if err != 0 {
            return Err(Error::from_raw_os_error(err as i32).into());
        }
        Ok(())
    }

    pub fn create_dir(path: &Path) -> Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        std::fs::create_dir_all(path)?;
        restrict_dir(path)
    }

    pub fn restrict_dir(path: &Path) -> Result<()> {
        // Object and container inherit: files and folders created inside get the same single entry.
        set_dacl(path, &format!("D:P(A;OICI;FA;;;{})", user_sid()?))
    }

    pub fn open_dir(path: &Path) -> Result<File> {
        Ok(OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?)
    }

    pub fn links(file: &File) -> Result<u64> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) } == 0 {
            return Err(Error::last_os_error().into());
        }
        Ok(u64::from(info.nNumberOfLinks))
    }

    pub fn sync_dir(_path: &Path) -> Result<()> {
        Ok(())
    }
}

/// Bytes this user can still write on the disk that holds `path`; None if the system does not say.
#[cfg(unix)]
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends in a zero byte, and `s` is read only once statvfs has filled it.
    let s = unsafe { if libc::statvfs(path.as_ptr(), s.as_mut_ptr()) != 0 { return None; } s.assume_init() };
    #[allow(clippy::unnecessary_cast)]
    Some((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
}

/// Bytes this user can still write on the disk that holds `path`; None if the system does not say.
#[cfg(windows)]
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `path` ends in a zero; the other two results are not asked for.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "S-1-5-21-1-2-3-1001";

    #[test]
    fn sddl_allows_only_the_user_owner_system_and_administrators() {
        assert_eq!(sddl_private("O:S-1-5-21-1-2-3-1001G:S-1-5-21-1-2-3-513D:P(A;;FA;;;S-1-5-21-1-2-3-1001)", ME, None), Ok(()));
        assert_eq!(sddl_private("O:BAD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;OICIID;FA;;;S-1-5-21-1-2-3-1001)", ME, None), Ok(()));
        assert_eq!(sddl_private("O:BAD:P(A;OICIIO;GA;;;CO)(D;;FA;;;WD)", ME, None), Ok(()));
        assert_eq!(sddl_private("O:DDD:P", ME, None), Ok(()));
        assert_eq!(sddl_private("O:S-1-5-21-1-2-3-1001D:P(A;;FR;;;WD)", ME, None), Err("WD".into()));
        assert_eq!(sddl_private("O:S-1-5-21-1-2-3-1001D:AI(A;ID;0x1200a9;;;BU)", ME, None), Err("BU".into()));
        assert_eq!(sddl_private("O:S-1-5-21-1-2-3-1001D:P(A;;FA;;;S-1-5-21-1-2-3-1002)", ME, None), Err("S-1-5-21-1-2-3-1002".into()));
        assert!(sddl_private("O:S-1-5-21-1-2-3-1001D:NO_ACCESS_CONTROL", ME, None).is_err());
        assert!(sddl_private("O:S-1-5-21-1-2-3-1001", ME, None).is_err());
        assert_eq!(sddl_private("O:BAD:P(A;;FA;;;LA)", "S-1-5-21-1-2-3-500", None), Ok(()));
        assert_eq!(sddl_private("O:BAD:P(A;;FA;;;LA)", ME, None), Err("LA".into()));
    }

    #[test]
    fn sddl_reads_the_whole_list_and_who_the_file_belongs_to() {
        // The owner of a file can always change who may read it.
        assert_eq!(sddl_private("O:S-1-5-21-1-2-3-1002D:P(A;;FA;;;S-1-5-21-1-2-3-1001)", ME, None), Err("S-1-5-21-1-2-3-1002".into()));
        assert_eq!(sddl_private("O:S-1-5-21-1-2-3-1002D:P(A;;FA;;;S-1-5-21-1-2-3-1002)(A;;FA;;;S-1-5-21-1-2-3-1001)", ME, None),
                   Err("S-1-5-21-1-2-3-1002".into()));
        for owner in ["SY", "BA", "LA", "DA", "S-1-5-18", "S-1-5-32-544", ME] {
            assert_eq!(sddl_private(&format!("O:{owner}D:P(A;;FA;;;{ME})"), ME, None), Ok(()), "{owner}");
        }
        // A SID that nobody has counts as the user's, and no other that begins or ends like it.
        let old = "S-1-5-21-1-2-3-100";
        assert_eq!(sddl_private(&format!("O:{old}D:P(A;;FA;;;{old})(A;;FA;;;{ME})"), ME, Some(old)), Ok(()));
        assert_eq!(sddl_private(&format!("O:{old}D:P(A;;FA;;;{ME})(A;;FR;;;{old}2)"), ME, Some(old)), Err(format!("{old}2")));
        // An entry with a condition has brackets of its own, and text in quotes.
        let mine = "(XA;;FA;;;S-1-5-21-1-2-3-1001;(Exists WIN://SYSAPPID))";
        assert_eq!(sddl_private(&format!("O:BAD:P{mine}"), ME, None), Ok(()));
        assert_eq!(sddl_private(&format!("O:BAD:P{mine}(A;;FR;;;WD)"), ME, None), Err("WD".into()));
        assert_eq!(sddl_private("O:BAD:P(XA;;FA;;;SY;(@User.Title == \"a) b(\"))(A;;FR;;;BU)", ME, None), Err("BU".into()));
        assert!(sddl_private("O:BAD:P(A;;FA;;;SY)x(A;;FR;;;WD)", ME, None).is_err());
    }

    #[test]
    fn the_system_says_how_much_room_the_disk_has() {
        let here = std::env::temp_dir();
        assert!(free_space(&here).is_some_and(|b| b > 1 << 20 && b < 1 << 60), "{:?}", free_space(&here));
        assert_eq!(free_space(&here.join("currents-no-such-folder").join("x")), None);
    }

    #[test]
    fn only_a_long_path_becomes_verbatim() {
        let long = |begin: &str| verbatim(&format!("{begin}{}", "x".repeat(247 - begin.len())).encode_utf16().collect::<Vec<_>>())
            .map(|v| String::from_utf16(&v).unwrap());
        assert_eq!(long(r"C:\"), Some(format!(r"\\?\C:\{}", "x".repeat(244))));
        assert_eq!(long(r"\\host\share\"), Some(format!(r"\\?\UNC\host\share\{}", "x".repeat(234))));
        for already in [r"\\?\C:\", r"\\?\UNC\host\share\", r"\\.\pipe\", r"\??\C:\"] { assert_eq!(long(already), None, "{already}"); }
        assert_eq!(verbatim(&format!(r"C:\{}", "x".repeat(243)).encode_utf16().collect::<Vec<_>>()), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_private_files_in_a_deep_folder() -> Result<()> {
        let top = std::env::temp_dir().join(format!("currents-node-deep-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let mut dir = top.clone();
        while dir.as_os_str().len() < 300 { dir.push("a folder with a long name"); }
        create_dir(&dir)?;
        check_dir(&dir)?;
        let path = dir.join("key");
        write(&path, b"one")?;
        assert_eq!(options().write(true).create_new(true).open(&path).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(options().read(true).write(true).open(dir.join("none")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        let file = options().read(true).write(true).create(true).open(&path)?;
        restrict_file(&file, &path)?;
        check_file(&file, &path)?;
        drop(file);
        // Under the name it has already, too, and with the other separator.
        for same in [std::fs::canonicalize(&path)?, path.to_string_lossy().replace('\\', "/").into()] {
            check_file(&options().read(true).write(true).open(&same)?, &same)?;
        }
        assert_eq!(std::fs::read(&path)?, b"one");
        std::fs::remove_dir_all(top)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn config_and_trust_files_others_can_write_are_refused() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("currents-node-writers-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        create_dir(&dir)?;
        let path = dir.join("members.json");
        std::fs::write(&path, b"{}")?;
        for (mode, ok) in [(0o644, true), (0o600, true), (0o664, false), (0o646, false), (0o666, false)] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
            let r = check_writers(&path);
            assert_eq!(r.is_ok(), ok, "mode {mode:o}");
            if let Err(e) = r {
                assert!(format!("{e:#}").contains("chmod go-w"), "{e:#}");
            }
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        // A folder others can write (not sticky): the file could be replaced.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777))?;
        assert!(format!("{:#}", check_writers(&path).unwrap_err()).contains("replace"));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o1777))?;
        check_writers(&path)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        check_writers(&path)?;
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[cfg(windows)]
    fn shared_test_folder() -> Result<std::path::PathBuf> {
        let dir = std::env::temp_dir().join(format!("currents-node-acl-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        imp::set_dacl(&dir, &format!("D:P(A;OICI;FA;;;{})(A;OICI;FR;;;WD)", imp::user_sid()?))?;
        Ok(dir)
    }

    #[cfg(windows)]
    #[test]
    fn windows_private_from_first_open() -> Result<()> {
        let dir = shared_test_folder()?;
        let ordinary = dir.join("ordinary");
        std::fs::write(&ordinary, b"")?;
        assert!(check_file(&File::open(&ordinary)?, &ordinary).is_err(), "fixture must inherit the folder list");
        for new in [true, false] {
            let path = dir.join(if new { "new" } else { "store" });
            let mut opts = options();
            opts.write(true);
            if new { opts.create_new(true); } else { opts.read(true).create(true); }
            let file = opts.open(&path)?;
            // No restrict_file call and no data written yet.
            check_file(&file, &path)?;
            if new {
                assert_eq!(opts.open(&path).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
            }
        }
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_restricts_the_open_file() -> Result<()> {
        let dir = shared_test_folder()?;
        let old = dir.join("old");
        let moved = dir.join("moved");
        std::fs::write(&old, b"existing")?;
        let file = options().read(true).write(true).open(&old)?;
        assert!(check_file(&file, &old).is_err());
        std::fs::rename(&old, &moved)?;
        std::fs::write(&old, b"other")?;
        restrict_file(&file, &old)?;
        check_file(&file, &moved)?;
        assert!(check_file(&File::open(&old)?, &old).is_err());
        drop(file);
        assert_eq!(std::fs::read(&moved)?, b"existing");
        assert_eq!(std::fs::read(&old)?, b"other");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn created_files_and_dirs_are_private_and_open_ones_are_refused() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-node-private-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        create_dir(&dir.join("inner"))?;
        check_dir(&dir.join("inner"))?;
        let path = dir.join("inner").join("f");
        let f = options().write(true).create_new(true).open(&path)?;
        restrict_file(&f, &path)?;
        check_file(&f, &path)?;
        assert_eq!(links(&f)?, 1);
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))?;
        }
        #[cfg(windows)]
        imp::set_dacl(&path, &format!("D:P(A;;FA;;;{})(A;;FR;;;WD)", imp::user_sid()?))?;
        let f = options().read(true).open(&path)?;
        assert!(check_file(&f, &path).is_err());
        drop(f);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
