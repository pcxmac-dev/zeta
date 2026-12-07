//! Windows projection for the owner and write tests in compaudit.
use super::*;
use std::os::windows::fs::OpenOptionsExt;
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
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
fn user_token() -> io::Result<Vec<usize>> {
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut size,
        );
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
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
pub(crate) fn file_access(
    path: &Path,
    _: &std::fs::Metadata,
    follow: bool,
) -> io::Result<(u32, u32, u32)> {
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
    let token = user_token()?;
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
        let current = (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let id = |sid: PSID| {
            if sid.is_null() {
                2
            } else if IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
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
                match (*raw.cast::<ACE_HEADER>()).AceType {
                    0 => {
                        let ace = &*raw.cast::<ACCESS_ALLOWED_ACE>();
                        let sid = ptr::addr_of!(ace.SidStart).cast_mut().cast();
                        let writes = FILE_WRITE_DATA
                            | FILE_APPEND_DATA
                            | FILE_WRITE_EA
                            | FILE_WRITE_ATTRIBUTES
                            | FILE_DELETE_CHILD
                            | DELETE
                            | WRITE_DAC
                            | WRITE_OWNER
                            | 0x40000000
                            | 0x10000000;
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
