//! Windows projection for the owner and write tests in compaudit.
use super::*;
use std::os::windows::fs::OpenOptionsExt;
use windows_sys::Win32::{
    Foundation::{ERROR_NO_TOKEN, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT,
        },
        *,
    },
    Storage::FileSystem::*,
};

pub(crate) fn identity(_: &str) -> u32 {
    1
}
pub(crate) fn identity_name(name: &[u8], _: bool) -> Option<u32> {
    env::var_os("USERNAME")
        .filter(|s| s.as_encoded_bytes().eq_ignore_ascii_case(name))
        .map(|_| 1)
}
struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
// TOKEN_USER points into its own allocation. Keep that allocation stationary.
fn user_token() -> io::Result<&'static [usize]> {
    static TOKEN: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
    if let Some(buf) = TOKEN.get() {
        return Ok(buf);
    }
    let buf = read_token(TokenUser)?;
    Ok(TOKEN.get_or_init(|| buf))
}
/// The owner this process stamps on what it creates: the user, or for an
/// elevated administrator usually BUILTIN\Administrators.
fn default_owner() -> io::Result<PSID> {
    static TOKEN: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
    let buf = match TOKEN.get() {
        Some(buf) => buf,
        None => {
            let buf = read_token(TokenOwner)?;
            TOKEN.get_or_init(|| buf)
        }
    };
    // SAFETY: TOKEN_OWNER points into the same stationary allocation.
    Ok(unsafe { (*buf.as_ptr().cast::<TOKEN_OWNER>()).Owner })
}
/// A private file must be ours: owned by this user, or by the default owner
/// the token gives new objects (an elevated administrator's own files).
fn owner_is_ours(owner: PSID, user: PSID, default: PSID) -> bool {
    // SAFETY: every non-null SID here is a valid SID for the call's duration.
    !owner.is_null() && unsafe { EqualSid(owner, user) != 0 || EqualSid(owner, default) != 0 }
}
fn read_token(class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<usize>> {
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(token.as_raw_handle(), class, ptr::null_mut(), 0, &mut size);
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        if GetTokenInformation(
            token.as_raw_handle(),
            class,
            buf.as_mut_ptr().cast(),
            size,
            &mut size,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(buf)
    }
}

impl Descriptor {
    fn from_sddl(sddl: &str) -> io::Result<Self> {
        let wide = wide(OsStr::new(sddl))?;
        let mut sd = ptr::null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                1,
                &mut sd,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(sd))
    }
}

fn current_sid_string() -> io::Result<&'static str> {
    static SID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(sid) = SID.get() {
        return Ok(sid);
    }
    let sid = sid_string()?;
    Ok(SID.get_or_init(|| sid))
}
fn sid_string() -> io::Result<String> {
    let token = user_token()?;
    unsafe {
        let mut raw = ptr::null_mut();
        if ConvertSidToStringSidW((*token.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _free = Descriptor(raw.cast());
        // The returned SID is a NUL-terminated string allocated by Windows.
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(
            raw, len,
        )))
    }
}

const HISTORY_ACCESS: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | WRITE_DAC;

pub(crate) fn create_private_history(path: &Path) -> io::Result<File> {
    create_private_file(path, FILE_SHARE_READ | FILE_SHARE_DELETE)
}
pub(crate) fn create_cache_file(path: &Path) -> io::Result<File> {
    create_private_file(path, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
}
fn create_private_file(path: &Path, sharing: u32) -> io::Result<File> {
    let sid = current_sid_string()?;
    let sd = Descriptor::from_sddl(&format!("O:{sid}D:P(A;;0x{HISTORY_ACCESS:x};;;{sid})"))?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let path = wide(path.as_os_str())?;
    unsafe {
        let handle = CreateFileW(
            path.as_ptr(),
            FILE_GENERIC_READ | FILE_GENERIC_WRITE,
            sharing,
            &sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(handle))
    }
}

pub(crate) fn same_history_file(a: &File, b: &File) -> io::Result<bool> {
    fn identity(file: &File) -> io::Result<(u32, u32, u32)> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the borrowed handle is live and the output structure is writable.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }
    Ok(identity(a)? == identity(b)?)
}

// The handle used for an append must itself refer to a protected, private file.
pub(crate) fn private_history(file: &File) -> io::Result<bool> {
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    private_acl(file, true)
}

pub(crate) fn private_cache_directory(path: &Path) -> io::Result<File> {
    let file = File::options()
        .access_mode(READ_CONTROL | FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || crate::fpath::linked(&meta) || !private_acl(&file, true)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

pub(crate) fn private_acl(file: &File, require_protected: bool) -> io::Result<bool> {
    let token = user_token()?;
    unsafe {
        let (mut acl, mut owner, mut sd) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        let rc = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut acl,
            ptr::null_mut(),
            &mut sd,
        );
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let _guard = Descriptor(sd);
        let mut control = 0;
        let mut revision = 0;
        if GetSecurityDescriptorControl(sd, &mut control, &mut revision) == 0 {
            return Err(io::Error::last_os_error());
        }
        let current = (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        if !owner_is_ours(owner, current, default_owner()?) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if acl.is_null() || require_protected && control & SE_DACL_PROTECTED == 0 {
            return Ok(false);
        }
        for index in 0..(*acl).AceCount {
            let mut raw = ptr::null_mut();
            if GetAce(acl, index.into(), &mut raw) == 0 {
                return Err(io::Error::last_os_error());
            }
            match (*raw.cast::<ACE_HEADER>()).AceType {
                1 => (),
                0 if EqualSid(
                    ptr::addr_of!((*raw.cast::<ACCESS_ALLOWED_ACE>()).SidStart)
                        .cast_mut()
                        .cast(),
                    current,
                ) != 0 => {}
                _ => return Ok(false),
            }
        }
        Ok(true)
    }
}

pub(crate) fn check_history_replacement(path: &Path) -> io::Result<()> {
    // Require every right the new descriptor grants on the original as well.
    let file = File::options().access_mode(HISTORY_ACCESS).open(path)?;
    private_history(&file)?;
    if file.metadata()?.permissions().readonly() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn fixture_directory(path: &Path, inherited_access: &str) {
    fixture_directory_acl(path, &format!("(A;OICI;{inherited_access};;;WD)"));
}
#[cfg(test)]
pub(crate) fn fixture_directory_acl(path: &Path, grants: &str) {
    create_directory_acl(path, grants).unwrap();
}

#[test]
fn access_predicates_check_denials_without_opening_file_data() {
    let dir = tempfile::tempdir().unwrap();
    fixture_directory_acl(&dir.path().join("restricted"), "(D;;0x2;;;WD)");
    // No other handle may open the file for data while this handle is live.
    let _exclusive = File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(dir.path().join("exclusive"))
        .unwrap();
    let fds = Descriptors::new();
    let mut session = crate::Interactive::with_io(dir.path().into(), fds.clone(), false).unwrap();
    for (code, expected) in [
        ("test -w restricted", 1),
        ("test -r restricted", 0),
        ("[[ -r exclusive && -w exclusive ]]", 0),
        ("test -r missing", 1),
    ] {
        assert_eq!(
            session
                .shell
                .evaluate(code.as_bytes(), "test", &fds)
                .unwrap(),
            expected,
            "{code}"
        );
    }
}

pub(crate) fn create_cache_dir(path: &Path) -> io::Result<()> {
    create_directory_acl(path, "")
}

fn create_directory_acl(path: &Path, grants: &str) -> io::Result<()> {
    let sid = current_sid_string()?;
    let sd = Descriptor::from_sddl(&format!("O:{sid}D:P{grants}(A;OICI;FA;;;{sid})"))?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let name = wide(path.as_os_str())?;
    if unsafe { CreateDirectoryW(name.as_ptr(), &sa) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
pub(crate) fn file_access(
    path: &Path,
    _: &std::fs::Metadata,
    follow: bool,
) -> io::Result<(u32, u32, u32)> {
    path_access(path, follow, false)
}

// AccessCheck takes an impersonation token. Only fall back to the process
// when the caller is not impersonating anyone.
fn effective_token() -> io::Result<OwnedHandle> {
    // SAFETY: each successful token call transfers one fresh handle, wrapped
    // before any fallible work. The thread and process pseudo-handles are borrowed.
    unsafe {
        let mut token = ptr::null_mut();
        if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NO_TOKEN as i32) {
                return Err(error);
            }
            let mut process = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &mut process) == 0 {
                return Err(io::Error::last_os_error());
            }
            let process = OwnedHandle::from_raw_handle(process);
            if DuplicateToken(process.as_raw_handle(), SecurityIdentification, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(OwnedHandle::from_raw_handle(token))
    }
}

pub(crate) fn check_access(path: &Path, write: bool) -> io::Result<()> {
    let file = File::options()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if write && meta.is_file() && meta.permissions().readonly() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let token = effective_token()?;
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ,
        GenericWrite: FILE_GENERIC_WRITE,
        GenericExecute: FILE_GENERIC_EXECUTE,
        GenericAll: FILE_ALL_ACCESS,
    };
    // FILE_READ_DATA and FILE_WRITE_DATA are the same bits as listing a
    // directory and creating a child file, respectively.
    let desired = if write {
        FILE_WRITE_DATA
    } else {
        FILE_READ_DATA
    };
    // SAFETY: both handles stay live. GetSecurityInfo allocates the descriptor
    // guarded through AccessCheck. All output buffers are sized for their types.
    unsafe {
        let mut sd = ptr::null_mut();
        let rc = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        );
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let sd = Descriptor(sd);
        let mut privileges = PRIVILEGE_SET::default();
        let mut size = size_of::<PRIVILEGE_SET>() as u32;
        let (mut granted, mut allowed) = (0, 0);
        if AccessCheck(
            sd.0,
            token.as_raw_handle(),
            desired,
            &mapping,
            &mut privileges,
            &mut size,
            &mut granted,
            &mut allowed,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if allowed == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

pub(crate) fn ancestor_access(path: &Path) -> io::Result<(u32, u32, u32)> {
    path_access(path, false, true)
}

fn path_access(path: &Path, follow: bool, ancestor: bool) -> io::Result<(u32, u32, u32)> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS
        | if follow {
            0
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT
        };
    let file = File::options()
        .access_mode(READ_CONTROL)
        .custom_flags(flags)
        .open(path)?;
    access(&file, ancestor)
}
pub(crate) fn handle_access(file: &File) -> io::Result<(u32, u32, u32)> {
    access(file, false)
}
fn access(file: &File, ancestor: bool) -> io::Result<(u32, u32, u32)> {
    let token = user_token()?;
    // FILE_ADD_FILE and FILE_ADD_SUBDIRECTORY share their bits with file
    // write and append. Creating siblings cannot replace an existing child.
    let mut writes = FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES
        | FILE_DELETE_CHILD
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | windows_sys::Win32::Foundation::GENERIC_WRITE
        | windows_sys::Win32::Foundation::GENERIC_ALL;
    if !ancestor {
        writes |= FILE_WRITE_DATA | FILE_APPEND_DATA;
    }
    // GetSecurityInfo owns the descriptor and all owner, group and ACE pointers
    // below. GetTokenInformation's self-referential buffer stays at its address.
    unsafe {
        let (mut acl, mut owner, mut group, mut descriptor) = (
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        let rc = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            &mut acl,
            ptr::null_mut(),
            &mut descriptor,
        );
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let _guard = Descriptor(descriptor);
        // The Windows Modules Installer owns the system drive on stock Windows.
        let mut installer = ptr::null_mut();
        if ConvertStringSidToSidW(
            windows_sys::w!("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"),
            &mut installer,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let installer = Descriptor(installer);
        let current = (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let id = |sid: PSID| {
            if sid.is_null() {
                2
            } else if IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                || EqualSid(sid, installer.0) != 0
            {
                0
            } else if EqualSid(sid, current) != 0 {
                1
            } else {
                2
            }
        };
        // A missing DACL allows everyone. A grant to any other principal
        // counts as world-writable, even when a separate deny might narrow it.
        let mut mode = 0o700;
        if acl.is_null() {
            mode |= 0o022;
        } else {
            for index in 0..(*acl).AceCount {
                let mut raw = ptr::null_mut();
                if GetAce(acl, u32::from(index), &mut raw) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let header = &*raw.cast::<ACE_HEADER>();
                if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                    continue;
                }
                match header.AceType {
                    0 => {
                        let ace = &*raw.cast::<ACCESS_ALLOWED_ACE>();
                        let sid = ptr::addr_of!(ace.SidStart).cast_mut().cast();
                        if ace.Mask & writes != 0
                            && id(sid) == 2
                            && IsWellKnownSid(sid, WinCreatorOwnerSid) == 0
                        {
                            mode |= 0o022;
                        }
                    }
                    1 => {} // ACCESS_DENIED_ACE grants nothing
                    _ => mode |= 0o022,
                }
            }
        }
        Ok((id(owner), id(group), mode))
    }
}

#[test]
fn an_elevated_default_owner_is_ours_and_other_owners_are_not() {
    fn well_known(kind: WELL_KNOWN_SID_TYPE) -> Vec<usize> {
        let mut buf = vec![0usize; 16];
        let mut size = (buf.len() * size_of::<usize>()) as u32;
        // SAFETY: the buffer is writable for `size` bytes.
        let ok = unsafe {
            CreateWellKnownSid(kind, ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size)
        };
        assert_ne!(ok, 0);
        buf
    }
    let mut admins = well_known(WinBuiltinAdministratorsSid);
    let mut system = well_known(WinLocalSystemSid);
    let token = user_token().unwrap();
    // SAFETY: TOKEN_USER's SID points into the stationary token buffer.
    let user = unsafe { (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let (admins, system): (PSID, PSID) = (admins.as_mut_ptr().cast(), system.as_mut_ptr().cast());
    assert!(owner_is_ours(user, user, user));
    // Elevated: new files belong to Administrators, the token's default owner.
    assert!(owner_is_ours(admins, user, admins));
    // Not elevated: an Administrators-owned file is someone else's.
    assert!(!owner_is_ours(admins, user, user));
    assert!(!owner_is_ours(system, user, admins));
    assert!(!owner_is_ours(ptr::null_mut(), user, admins));
    // This process's default owner is its user or, when elevated, Administrators.
    let default = default_owner().unwrap();
    assert!(owner_is_ours(default, user, default));
}
