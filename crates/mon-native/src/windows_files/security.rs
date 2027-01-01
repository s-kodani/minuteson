//! Private local payloads grant access to their owner and OS administrators
//! only. Never change an existing imported source's access-control list.
use std::{
    fs::{File, OpenOptions},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr::NonNull,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{Authorization::*, *},
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};
struct Local(*mut core::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn sid_text(sid: PSID) -> Result<String, String> {
    let mut text = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let _owned = Local(text.cast());
    let mut len = 0;
    unsafe {
        while *text.add(len) != 0 && len < 256 {
            len += 1;
        }
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(
            text, len,
        )))
    }
}
/// このプロセスの利用者。実行中に変わらないため、一度だけ求める。
pub fn current_sid() -> Result<String, String> {
    static SID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(sid) = SID.get() {
        return Ok(sid.clone());
    }
    let sid = token_sid()?;
    Ok(SID.get_or_init(|| sid).clone())
}
fn token_sid() -> Result<String, String> {
    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    struct Token(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let _owned = Token(token);
    let mut size = 0;
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut size);
    }
    if size == 0 || size > 65536 {
        return Err("利用者の所有情報を取得できません".into());
    }
    let mut data = vec![0u64; (size as usize).div_ceil(8)];
    if unsafe { GetTokenInformation(token, TokenUser, data.as_mut_ptr().cast(), size, &mut size) }
        == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    sid_text(unsafe { (*(data.as_ptr().cast::<TOKEN_USER>())).User.Sid })
}
pub(super) fn current_owner() -> Result<u32, String> {
    Ok(current_sid()?.bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    }))
}
pub(super) fn metadata(file: &File) -> Result<(u32, bool), String> {
    let access = inspect(file)?;
    Ok((owner_id(&access.owner), access.private))
}
pub(crate) fn access(file: &File) -> Result<(u32, bool, bool), String> {
    let access = inspect(file)?;
    Ok((
        owner_id(&access.owner),
        access.private,
        access.others_can_write,
    ))
}
fn owner_id(owner: &str) -> u32 {
    owner.bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    })
}
struct Access {
    owner: String,
    /// No other user is allowed anything at all.
    private: bool,
    /// Another user may change the object, its permission or its owner.
    others_can_write: bool,
}
/// Rights that let a holder change contents, entries, attributes, permission or owner:
/// FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_DELETE_CHILD |
/// FILE_WRITE_ATTRIBUTES | DELETE | WRITE_DAC | WRITE_OWNER | MAXIMUM_ALLOWED |
/// GENERIC_ALL | GENERIC_WRITE.
const WRITE_RIGHTS: u32 = 0x2
    | 0x4
    | 0x10
    | 0x40
    | 0x100
    | 0x1_0000
    | 0x4_0000
    | 0x8_0000
    | 0x0200_0000
    | 0x1000_0000
    | 0x4000_0000;
#[cfg(any(test, feature = "test-support"))]
thread_local! { static ACCESS_CHECKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
/// このスレッドで所有者とアクセス権を調べた回数。
#[cfg(any(test, feature = "test-support"))]
pub fn access_checks() -> u64 {
    ACCESS_CHECKS.with(std::cell::Cell::get)
}
fn inspect(file: &File) -> Result<Access, String> {
    #[cfg(any(test, feature = "test-support"))]
    ACCESS_CHECKS.with(|count| count.set(count.get() + 1));
    let mut owner = std::ptr::null_mut();
    let mut dacl = std::ptr::null_mut();
    let mut sd = std::ptr::null_mut();
    let error = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if error != 0 {
        return Err(std::io::Error::from_raw_os_error(error as i32).to_string());
    }
    let _owned = Local(sd);
    let owner = NonNull::new(owner).ok_or("ファイルの所有者情報がありません")?;
    let owner_text = sid_text(owner.as_ptr())?;
    let Some(dacl) = NonNull::new(dacl) else {
        // A missing DACL grants everyone everything.
        return Ok(Access {
            owner: owner_text,
            private: false,
            others_can_write: true,
        });
    };
    // uid() is a compatibility identifier. Authorize against the complete SID.
    // Elevated tokens may give inherited children an Administrators owner.
    // Such an object belongs logically to this user only when its effective
    // DACL grants this exact user full control and excludes other users.
    let user = current_sid()?;
    let administrator_owner = owner_text == "S-1-5-32-544";
    let mut private = owner_text == user || administrator_owner;
    let mut user_controls = false;
    // An owner can always rewrite the permission, so a foreign owner can write.
    let mut others_can_write =
        owner_text != user && owner_text != "S-1-5-18" && !administrator_owner;
    // GetSecurityInfo outputs borrow from sd, retained by _owned until return.
    for index in 0..unsafe { dacl.as_ref().AceCount } {
        let mut ace = std::ptr::null_mut();
        if unsafe { GetAce(dacl.as_ptr(), u32::from(index), &mut ace) } == 0 {
            return Err("ファイル権限を検査できません".into());
        }
        let ace = NonNull::new(ace).ok_or("ファイル権限の項目がありません")?;
        // GetAce success supplies an entry inside the same live ACL allocation.
        let header = unsafe { ace.cast::<ACE_HEADER>().as_ref() };
        if header.AceFlags & 0x08 != 0 {
            continue;
        }
        // WinNT.h: ACCESS_ALLOWED_ACE_TYPE=0, ACCESS_DENIED_ACE_TYPE=1,
        // ACCESS_ALLOWED_CALLBACK_ACE_TYPE=9, ACCESS_DENIED_CALLBACK_ACE_TYPE=10.
        if matches!(header.AceType, 1 | 10) {
            continue;
        }
        if !matches!(header.AceType, 0 | 9) || header.AceSize < 12 {
            private = false;
            others_can_write = true;
            continue;
        }
        // A conditional (callback) entry keeps the object from counting as private, as
        // before. It starts with the same mask and SID, so writing is judged from those.
        private &= header.AceType == 0;
        let allowed = unsafe { ace.cast::<ACCESS_ALLOWED_ACE>().as_ref() };
        if allowed.Mask == 0 {
            continue;
        }
        let sid = sid_text((&allowed.SidStart as *const u32).cast_mut().cast())?;
        if header.AceType == 0 && sid == user && allowed.Mask & FILE_ALL_ACCESS == FILE_ALL_ACCESS {
            user_controls = true;
        }
        // OWNER RIGHTS (S-1-3-4) speaks about the owner, which is checked above.
        if sid != user && sid != "S-1-5-18" && sid != "S-1-5-32-544" {
            private = false;
            others_can_write |= sid != "S-1-3-4" && allowed.Mask & WRITE_RIGHTS != 0;
        }
    }
    if administrator_owner {
        private &= user_controls;
        if private {
            return Ok(Access {
                owner: user,
                private: true,
                others_can_write,
            });
        }
    }
    Ok(Access {
        owner: owner_text,
        private,
        others_can_write,
    })
}
pub fn set_private(path: &Path) -> Result<(), String> {
    let _parents = super::parents(path.parent().ok_or("非公開領域の親がありません")?)?;
    let sid = current_sid()?;
    let sddl: Vec<u16> = format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut sd = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let _owned = Local(sd);
    let mut owner = std::ptr::null_mut();
    let mut owner_defaulted = 0;
    if unsafe { GetSecurityDescriptorOwner(sd, &mut owner, &mut owner_defaulted) } == 0
        || owner.is_null()
    {
        return Err("非公開領域の所有者を生成できません".into());
    }
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl = std::ptr::null_mut();
    if unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) } == 0
        || present == 0
        || dacl.is_null()
    {
        return Err("非公開権限の生成に失敗しました".into());
    }
    let file = OpenOptions::new()
        .access_mode(0x40000 | 0x20000 | 0x80)
        .share_mode(3)
        .custom_flags(0x02000000 | 0x00200000)
        .open(path)
        .map_err(|e| e.to_string())?;
    super::identity(&file)?;
    // Reapplying an identical inheritable DACL changes NTFS change times on
    // descendants. Cold recovery must retain their saved identity proofs.
    let Access {
        owner: existing_owner,
        private,
        ..
    } = inspect(&file)?;
    if existing_owner == sid && private {
        return Ok(());
    }
    // Elevated Windows tokens can default new objects to Administrators.
    // Bind our private payload to the actual user; never adopt another user's
    // object. Keep the original handle/parents pinned while requesting the
    // additional WRITE_OWNER right only for this group-owned case.
    let change_owner = existing_owner != sid;
    let file = if change_owner {
        if existing_owner != "S-1-5-32-544" {
            return Err("非公開領域の所有者が現在の利用者と異なります".into());
        }
        let owned = OpenOptions::new()
            .access_mode(0x80000 | 0x40000 | 0x20000 | 0x80)
            .share_mode(3)
            .custom_flags(0x02000000 | 0x00200000)
            .open(path)
            .map_err(|e| e.to_string())?;
        if super::identity(&owned)? != super::identity(&file)? {
            return Err("非公開領域の実体が変更されています".into());
        }
        owned
    } else {
        file
    };
    let result = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION
                | if change_owner {
                    OWNER_SECURITY_INFORMATION
                } else {
                    0
                },
            if change_owner {
                owner
            } else {
                std::ptr::null_mut()
            },
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        )
    };
    if result != 0 {
        return Err(std::io::Error::from_raw_os_error(result as i32).to_string());
    }
    if !metadata(&file)?.1 {
        return Err("非公開権限を確認できません".into());
    }
    Ok(())
}
