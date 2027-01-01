//! The watchdog's Windows service has full rights over the computer. GAZE, which lies in the user's own folder, must not
//! get them: the service opens it as its user, with the rights that user's programs have.
//!
//! - Is the user signed in, GAZE is opened in their session, so it has its icon.
//! - Is nobody signed in (after a power cut), Windows gives a sign-in of that user without their password, for this
//!   computer only ("S4U", as its scheduled tasks and OpenSSH use it). An administrator's rights are taken out of it.
//!
//! Not Windows: nothing here.

/// Windows' own account: services run as it.
pub const SYSTEM: &str = "S-1-5-18";

/// An account of a person (and not one of Windows' own, or a group).
pub fn is_person(sid: &str) -> bool {
    (sid.starts_with("S-1-5-21-") || sid.starts_with("S-1-12-1-")) && sid[4..].chars().all(|c| c.is_ascii_digit() || c == '-')
}

/// A program's arguments in one line, as Windows' programs take them apart again.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn joined(program: &str, args: &[String]) -> String {
    let mut out = format!("\"{program}\"");
    for a in args {
        out.push(' ');
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            out.push_str(a);
            continue;
        }
        out.push('"');
        let mut slashes = 0;
        for c in a.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    // (Each \ before a quote counts double, and the quote needs one.)
                    out.push_str(&"\\".repeat(slashes + 1));
                    slashes = 0;
                }
                _ => slashes = 0,
            }
            out.push(c);
        }
        out.push_str(&"\\".repeat(slashes));
        out.push('"');
    }
    out
}

#[cfg(not(windows))]
mod imp {
    pub fn me() -> Option<String> {
        None
    }
    pub fn owner(_path: &std::path::Path) -> Option<String> {
        None
    }
    pub fn open(_sid: &str, _program: &std::path::Path, _args: &[String]) -> Result<&'static str, String> {
        Err("for Windows".into())
    }
}

#[cfg(windows)]
mod imp {
    use super::joined;
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LUID, LocalFree};
    use windows_sys::Win32::Security::Authentication::Identity::{
        LSA_STRING, LSA_UNICODE_STRING, LsaDeregisterLogonProcess, LsaFreeReturnBuffer, LsaLogonUser, LsaLookupAuthenticationPackage, LsaNtStatusToWinError,
        LsaRegisterLogonProcess, MSV1_0_S4U_LOGON, MsV1_0S4ULogon, SECURITY_LOGON_TYPE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows_sys::Win32::System::RemoteDesktop::{WTS_SESSION_INFOW, WTSEnumerateSessionsW, WTSFreeMemory, WTSQueryUserToken};
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, DETACHED_PROCESS, GetCurrentProcess, OpenProcessToken, PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows_sys::Win32::UI::Shell::{LoadUserProfileW, PROFILEINFOW};

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn last() -> String {
        std::io::Error::last_os_error().to_string()
    }

    struct Token(HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Memory that Windows wants back.
    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }

    fn sid_text(sid: PSID) -> Option<String> {
        let mut p = null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut p) } == 0 {
            return None;
        }
        let _free = Local(p as _);
        let n = (0..).take_while(|i| unsafe { *p.add(*i) } != 0).count();
        Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) }))
    }

    fn sid_of(text: &str) -> Result<Local, String> {
        let (t, mut sid) = (w(text), null_mut());
        if unsafe { ConvertStringSidToSidW(t.as_ptr(), &mut sid) } == 0 { Err(last()) } else { Ok(Local(sid)) }
    }

    fn user_of(t: &Token) -> Option<String> {
        // (Room for the answer and the SID it points at, aligned.)
        let (mut buf, mut len) = ([0u64; 32], 0u32);
        let ok = unsafe { GetTokenInformation(t.0, TokenUser, buf.as_mut_ptr() as _, std::mem::size_of_val(&buf) as u32, &mut len) } != 0;
        ok.then(|| sid_text(unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid })).flatten()
    }

    /// Who runs this program.
    pub fn me() -> Option<String> {
        let mut t = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) } == 0 {
            return None;
        }
        user_of(&Token(t))
    }

    /// Whose file or folder it is.
    pub fn owner(path: &Path) -> Option<String> {
        let (p, mut sid, mut sd) = (w(&path.to_string_lossy()), null_mut(), null_mut());
        if unsafe { GetNamedSecurityInfoW(p.as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, &mut sid, null_mut(), null_mut(), null_mut(), &mut sd) } != 0 {
            return None;
        }
        let _free = Local(sd);
        sid_text(sid)
    }

    /// The user's own sign-in, if they are signed in.
    fn signed_in(sid: &str) -> Option<Token> {
        let (mut list, mut n): (*mut WTS_SESSION_INFOW, u32) = (null_mut(), 0);
        if unsafe { WTSEnumerateSessionsW(null_mut(), 0, 1, &mut list, &mut n) } == 0 {
            return None;
        }
        let sessions: Vec<u32> = unsafe { std::slice::from_raw_parts(list, n as usize) }.iter().map(|s| s.SessionId).collect();
        unsafe { WTSFreeMemory(list as _) };
        sessions.into_iter().find_map(|s| {
            let mut t = null_mut();
            if unsafe { WTSQueryUserToken(s, &mut t) } == 0 {
                return None;
            }
            let t = Token(t);
            (user_of(&t).as_deref() == Some(sid)).then_some(t)
        })
    }

    /// The account's name, and the computer or domain it belongs to.
    fn name_of(sid: &str) -> Result<(String, String), String> {
        let s = sid_of(sid)?;
        let (mut name, mut domain, mut kind) = ([0u16; 257], [0u16; 257], 0);
        let (mut n, mut d) = (name.len() as u32, domain.len() as u32);
        if unsafe { LookupAccountSidW(null(), s.0, name.as_mut_ptr(), &mut n, domain.as_mut_ptr(), &mut d, &mut kind) } == 0 {
            return Err(last());
        }
        Ok((String::from_utf16_lossy(&name[..n as usize]), String::from_utf16_lossy(&domain[..d as usize])))
    }

    /// A sign-in of that user without a password, with an ordinary program's rights.
    fn signed_in_for_them(sid: &str) -> Result<Token, String> {
        let (name, domain) = name_of(sid)?;
        let text = |s: &'static [u8]| LSA_STRING { Length: s.len() as u16, MaximumLength: s.len() as u16, Buffer: s.as_ptr() as _ };
        let status = |r: i32| std::io::Error::from_raw_os_error(unsafe { LsaNtStatusToWinError(r) } as i32).to_string();
        // What Windows wants to know in one piece: the request, then both names.
        let head = std::mem::size_of::<MSV1_0_S4U_LOGON>();
        let (n, d): (Vec<u16>, Vec<u16>) = (name.encode_utf16().collect(), domain.encode_utf16().collect());
        let size = head + (n.len() + d.len()) * 2;
        let mut ask = vec![0u64; size.div_ceil(8)];
        let mut token = null_mut();
        unsafe {
            let at = (ask.as_mut_ptr() as *mut u8).add(head) as *mut u16;
            std::ptr::copy_nonoverlapping(n.as_ptr(), at, n.len());
            std::ptr::copy_nonoverlapping(d.as_ptr(), at.add(n.len()), d.len());
            let part = |p: *mut u16, len: usize| LSA_UNICODE_STRING { Length: len as u16 * 2, MaximumLength: len as u16 * 2, Buffer: p };
            *(ask.as_mut_ptr() as *mut MSV1_0_S4U_LOGON) =
                MSV1_0_S4U_LOGON { MessageType: MsV1_0S4ULogon, Flags: 0, UserPrincipalName: part(at, n.len()), DomainName: part(at.add(n.len()), d.len()) };
            let (mut lsa, mut mode, mut package) = (null_mut(), 0, 0);
            let r = LsaRegisterLogonProcess(&text(b"GazeWatchdog"), &mut lsa, &mut mode);
            if r != 0 {
                return Err(status(r));
            }
            let mut r = LsaLookupAuthenticationPackage(lsa, &text(b"MICROSOFT_AUTHENTICATION_PACKAGE_V1_0"), &mut package);
            if r == 0 {
                let mut source = TOKEN_SOURCE { SourceName: [0; 8], SourceIdentifier: LUID::default() };
                for (to, from) in source.SourceName.iter_mut().zip(b"GazeWd") {
                    *to = *from as _;
                }
                AllocateLocallyUniqueId(&mut source.SourceIdentifier);
                let (mut profile, mut len, mut id, mut quota, mut sub) = (null_mut(), 0, LUID::default(), QUOTA_LIMITS::default(), 0);
                r = LsaLogonUser(
                    lsa,
                    &text(b"GazeWatchdog"),
                    SECURITY_LOGON_TYPE::Network,
                    package,
                    ask.as_ptr() as _,
                    size as u32,
                    null(),
                    &source,
                    &mut profile,
                    &mut len,
                    &mut id,
                    &mut token,
                    &mut quota,
                    &mut sub,
                );
                if !profile.is_null() {
                    LsaFreeReturnBuffer(profile);
                }
            }
            LsaDeregisterLogonProcess(lsa);
            if r != 0 {
                return Err(status(r));
            }
        }
        ordinary(Token(token), sid)
    }

    /// The same sign-in without an administrator's rights, as Windows gives it to the programs someone opens.
    fn ordinary(t: Token, sid: &str) -> Result<Token, String> {
        let (mut less, mut own) = (null_mut(), null_mut());
        unsafe {
            if CreateRestrictedToken(t.0, LUA_TOKEN, 0, null(), 0, null(), 0, null(), &mut less) == 0 {
                return Err(last());
            }
            let less = Token(less);
            if DuplicateTokenEx(less.0, TOKEN_ALL_ACCESS, null(), SecurityImpersonation, TokenPrimary, &mut own) == 0 {
                return Err(last());
            }
            let own = Token(own);
            let set = |what, v: *const c_void, size: usize| if SetTokenInformation(own.0, what, v, size as u32) == 0 { Err(last()) } else { Ok(()) };
            // "Medium", as every ordinary program.
            let medium = sid_of("S-1-16-8192")?;
            let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: medium.0, Attributes: 0x20 } }; // SE_GROUP_INTEGRITY
            set(TokenIntegrityLevel, &label as *const _ as _, std::mem::size_of_val(&label))?;
            // What it makes is the user's, and the user's to open. (An administrator's belongs to all administrators.)
            let user = sid_of(sid)?;
            let owner = TOKEN_OWNER { Owner: user.0 };
            set(TokenOwner, &owner as *const _ as _, std::mem::size_of_val(&owner))?;
            let text = w(&format!("D:(A;;GA;;;SY)(A;;GA;;;{sid})"));
            let (mut sd, mut dacl, mut there, mut usual) = (null_mut(), null_mut(), 0, 0);
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), 1, &mut sd, null_mut()) == 0 {
                return Err(last());
            }
            let _free = Local(sd);
            if GetSecurityDescriptorDacl(sd, &mut there, &mut dacl, &mut usual) == 0 {
                return Err(last());
            }
            let d = TOKEN_DEFAULT_DACL { DefaultDacl: dacl };
            set(TokenDefaultDacl, &d as *const _ as _, std::mem::size_of_val(&d))?;
            Ok(own)
        }
    }

    /// Open a program as that user, on its own: it goes on without this one. Says how.
    pub fn open(sid: &str, program: &Path, args: &[String]) -> Result<&'static str, String> {
        let here = signed_in(sid);
        let (token, desktop, how) = match here {
            Some(t) => (t, "winsta0\\default", "as its user, who is signed in"),
            None => (signed_in_for_them(sid)?, "", "as its user, who isn't signed in"),
        };
        // Their settings (the registry), loaded for as long as the watchdog runs. (GAZE runs without, too.)
        if desktop.is_empty()
            && let Ok((name, _)) = name_of(sid)
        {
            let mut name = w(&name);
            let mut p = PROFILEINFOW { dwSize: std::mem::size_of::<PROFILEINFOW>() as u32, dwFlags: 1, lpUserName: name.as_mut_ptr(), ..Default::default() }; // PI_NOUI
            unsafe { LoadUserProfileW(token.0, &mut p) };
        }
        let text = program.to_string_lossy();
        let (exe, mut line, mut desk) = (w(&text), w(&joined(&text, args)), w(desktop));
        let folder = program.parent().filter(|d| d.is_dir()).map(|d| w(&d.to_string_lossy()));
        let (mut env, mut pi) = (null_mut(), PROCESS_INFORMATION::default());
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, lpDesktop: desk.as_mut_ptr(), ..Default::default() };
        unsafe {
            if CreateEnvironmentBlock(&mut env, token.0, 0) == 0 {
                return Err(last());
            }
            let flags = CREATE_UNICODE_ENVIRONMENT | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
            let dir = folder.as_ref().map_or(null(), |f| f.as_ptr());
            let ok = CreateProcessAsUserW(token.0, exe.as_ptr(), line.as_mut_ptr(), null(), null(), 0, flags, env, dir, &si, &mut pi) != 0;
            let e = last();
            DestroyEnvironmentBlock(env);
            if !ok {
                return Err(e);
            }
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        Ok(how)
    }
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_and_windows_own_accounts() {
        assert!(is_person("S-1-5-21-1-2-3-1001") && is_person("S-1-12-1-5-6-7-8"));
        for s in [SYSTEM, "S-1-5-32-544", "", "S-1-5-21-1\" --x"] {
            assert!(!is_person(s), "{s}");
        }
    }

    #[test]
    fn arguments_as_windows_takes_them_apart() {
        let a = |v: &[&str]| joined(r"C:\My GAZE\GAZE.exe", &v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&[r"C:\a\nvr.toml", "--dir", r"C:\My GAZE\"]), r#""C:\My GAZE\GAZE.exe" C:\a\nvr.toml --dir "C:\My GAZE\\""#);
        assert_eq!(a(&["", r#"say "hi""#, r"a\\b c"]), r#""C:\My GAZE\GAZE.exe" "" "say \"hi\"" "a\\b c""#);
    }
}
