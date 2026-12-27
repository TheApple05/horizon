//! Windows 10+ AppContainer. The helper is a trusted, single-launch process.
//! All restrictions attach at CreateProcess, before even a DLL initializer runs.
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString, c_void},
    fs::{self, File, OpenOptions},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::{Component, Path, PathBuf, Prefix},
    process::{Command, ExitStatus},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, Isolation::*, *},
    Storage::FileSystem::*,
    System::{
        Console::*, JobObjects::*, SystemInformation::*, SystemServices::SE_GROUP_ENABLED,
        Threading::*, WindowsProgramming::*,
    },
};

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn win32(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut v: Vec<_> = s.encode_wide().collect();
    if v.contains(&0) {
        return Err(invalid("embedded NUL"));
    }
    v.push(0);
    Ok(v)
}

// Quote every argument for CommandLineToArgvW and the Microsoft C runtime. Never use a shell.
fn command_line(cmd: &Command) -> io::Result<Vec<u16>> {
    let mut line = Vec::new();
    for arg in std::iter::once(cmd.get_program()).chain(cmd.get_args()) {
        if !line.is_empty() {
            line.push(b' ' as u16);
        }
        line.push(b'"' as u16);
        let mut slash = 0;
        for c in arg.encode_wide() {
            if c == 0 {
                return Err(invalid("embedded NUL in argument"));
            }
            if c == b'\\' as u16 {
                slash += 1;
                continue;
            }
            let escaped = if c == b'"' as u16 {
                2 * slash + 1
            } else {
                slash
            };
            line.extend(std::iter::repeat_n(b'\\' as u16, escaped));
            slash = 0;
            line.push(c);
        }
        line.extend(std::iter::repeat_n(b'\\' as u16, 2 * slash));
        line.push(b'"' as u16);
    }
    line.push(0);
    Ok(line)
}

fn environment(cmd: &Command, home: &Path) -> io::Result<Vec<u16>> {
    let mut buf = [0u16; 1024];
    // SAFETY: buffer length is in UTF-16 units.
    let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(io::Error::last_os_error());
    }
    let system = PathBuf::from(OsString::from_wide(&buf[..n]));
    let temp = home.join("Temp");
    let roaming = home.join("AppData/Roaming");
    let local = home.join("AppData/Local");
    for dir in [&temp, &roaming, &local] {
        fs::create_dir_all(dir)?;
    }
    let mut env = BTreeMap::<String, OsString>::new();
    // Only values deliberately set on this Command, never the launcher's environment.
    for (name, value) in cmd.get_envs() {
        let Some(value) = value else { continue };
        let key = name
            .to_str()
            .filter(|s| !s.is_empty() && s.is_ascii() && !s.contains('='))
            .ok_or_else(|| invalid("invalid environment key"))?;
        env.insert(key.to_ascii_uppercase(), value.into());
    }
    for (key, dir) in [
        ("SYSTEMROOT", system.as_path()),
        ("WINDIR", &system),
        ("PATH", &system.join("System32")),
        ("USERPROFILE", home),
        ("HOME", home),
        ("TEMP", &temp),
        ("TMP", &temp),
        ("APPDATA", &roaming),
        ("LOCALAPPDATA", &local),
    ] {
        env.insert(key.into(), dir.into());
    }
    let mut block = Vec::new();
    for (key, val) in env {
        let mut entry = OsString::from(key);
        entry.push("=");
        entry.push(val);
        block.extend(wide(&entry)?);
    }
    block.push(0);
    Ok(block)
}

// Profiles are unique even across concurrent launches. Never adopt a pre-existing profile.
struct Profile {
    name: Vec<u16>,
    sid: PSID,
}

impl Profile {
    fn new() -> io::Result<Self> {
        let nonce = getrandom::u64().map_err(|_| io::Error::other("sandbox ID unavailable"))?;
        let name = wide(OsStr::new(&format!("Horizon.Game.{nonce:016x}")))?;
        let mut sid = null_mut();
        // SAFETY: all three strings live through the call. No capabilities, in particular no network.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(Self { name, sid })
    }

    fn remove(&mut self) -> io::Result<()> {
        if self.sid.is_null() {
            return Ok(());
        }
        // SAFETY: a fresh profile and its SID are solely owned here.
        let result = unsafe {
            FreeSid(self.sid);
            self.sid = null_mut();
            DeleteAppContainerProfile(self.name.as_ptr())
        };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

// GetSecurityInfo and SetEntriesInAcl allocate separate buffers with LocalAlloc.
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: this type is only constructed for LocalAlloc results.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn grant(file: &File, sid: PSID, access: u32, directory: bool) -> io::Result<()> {
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: access,
        grfAccessMode: if access == 0 {
            REVOKE_ACCESS
        } else {
            GRANT_ACCESS
        },
        grfInheritance: if directory {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            0
        },
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid.cast(),
            ..Default::default()
        },
    };
    let mut old = null_mut();
    let mut sd = null_mut();
    let mut acl = null_mut();
    // SAFETY: keep descriptor owning old DACL alive until the new ACL has been installed.
    // The root handle stays open without delete sharing across the entire launch.
    unsafe {
        win32(GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut sd,
        ))?;
        let _descriptor = Local(sd);
        if old.is_null() {
            return Err(invalid("staging requires an access-controlled volume"));
        }
        win32(SetEntriesInAclW(1, &entry, old, &mut acl))?;
        let _new_acl = Local(acl.cast());
        if acl.is_null() {
            return Err(invalid("refusing empty security descriptor"));
        }
        win32(SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        ))
    }
}

struct Grant<'a> {
    profile: &'a Profile,
    file: File,
    directory: bool,
    active: bool,
}
impl<'a> Grant<'a> {
    fn new(profile: &'a Profile, root: &Path, write: bool) -> io::Result<Self> {
        let file = OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root)?;
        let directory = file.metadata()?.is_dir();
        let mut rights = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
        if write {
            // Atomic replace needs DELETE on both the source and destination.
            // The root handle itself stays open without FILE_SHARE_DELETE.
            rights |= FILE_GENERIC_WRITE | FILE_DELETE_CHILD | DELETE;
        }
        let entry = Self {
            profile,
            file,
            directory,
            active: true,
        };
        grant(&entry.file, profile.sid, rights, directory)?;
        Ok(entry)
    }

    fn revoke(&mut self) -> io::Result<()> {
        if self.active {
            // Preserve unrelated entries, including any concurrent grants.
            grant(&self.file, self.profile.sid, 0, self.directory)?;
            self.active = false;
        }
        Ok(())
    }
}
impl Drop for Grant<'_> {
    fn drop(&mut self) {
        let _ = self.revoke();
    }
}

fn local(path: &Path) -> io::Result<PathBuf> {
    let disk = |p: &Path| matches!(p.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_)));
    if !path.is_absolute() || !disk(path) {
        return Err(invalid("expected absolute sandbox path"));
    }
    let resolved = path.canonicalize()?;
    if !disk(&resolved) || resolved.parent().is_none() {
        return Err(invalid(
            "sandbox access requires a local path below the drive root",
        ));
    }
    Ok(resolved)
}

/// The Windows JDK's ZIP filesystem resolves each ancestor of an absolute
/// path with FindFirstFile. Giving it directory listing access above the
/// staging tree would expose user files. Use a temporary drive root for the
/// child's arguments only. All grants, checks and publication use real paths.
pub struct InstallerDrive {
    name: Vec<u16>,
    target: Vec<u16>,
    root: PathBuf,
    active: bool,
}

impl InstallerDrive {
    /// Only map the disposable writable staging directory. No shell, elevation,
    /// persisted mapping or change notification is needed.
    pub fn new(stage: &Path) -> io::Result<Self> {
        let canonical = local(stage)?;
        if !stage.is_dir()
            || stage.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(invalid("expected a staged directory"));
        }
        let target = wide(stage.as_os_str())?;
        let mut buffer = [0u16; 1024];
        for letter in (b'D'..=b'Z').rev() {
            let drive = format!("{}:", char::from(letter));
            let name = wide(OsStr::new(&drive))?;
            // SAFETY: the terminated device name and output buffer live through the call.
            let n =
                unsafe { QueryDosDeviceW(name.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
            if n != 0
                || io::Error::last_os_error().raw_os_error() != Some(ERROR_FILE_NOT_FOUND as i32)
            {
                continue;
            }
            // SAFETY: both strings are NUL terminated and kept for exact removal.
            check(unsafe {
                DefineDosDeviceW(DDD_NO_BROADCAST_SYSTEM, name.as_ptr(), target.as_ptr())
            })?;
            let alias = Self {
                name,
                target,
                root: PathBuf::from(format!("{drive}\\")),
                active: true,
            };
            if alias.root.canonicalize()? != canonical {
                return Err(invalid("installer drive does not match staging"));
            }
            return Ok(alias);
        }
        Err(io::Error::other(
            "No free drive letter for the isolated installer",
        ))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn close(mut self) -> io::Result<()> {
        self.remove()
    }

    fn remove(&mut self) -> io::Result<()> {
        if self.active {
            // SAFETY: only remove the exact association we made. Never pop an
            // unrelated drive definition if another process changed the name.
            check(unsafe {
                DefineDosDeviceW(
                    DDD_NO_BROADCAST_SYSTEM | DDD_REMOVE_DEFINITION | DDD_EXACT_MATCH_ON_REMOVE,
                    self.name.as_ptr(),
                    self.target.as_ptr(),
                )
            })?;
            self.active = false;
        }
        Ok(())
    }
}

impl Drop for InstallerDrive {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// Budget and copy independent inputs into a fresh, trusted staging directory.
/// Keep the same budget across all inputs of an installation or launch.
pub struct Staging {
    remaining_bytes: u64,
    remaining_entries: usize,
}

impl Staging {
    /// A selected JDK can contain unrelated projects and caches. Only the
    /// runtime directories (including the Java 8 layout) belong in the job.
    pub fn copy_runtime(&mut self, home: &Path, to: &Path) -> io::Result<()> {
        let root = home.symlink_metadata()?;
        if !root.is_dir() || root.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("expected a local Java installation"));
        }
        for name in ["bin", "lib", "conf", "release", "jre"] {
            let path = home.join(name);
            if name == "bin" || path.try_exists()? {
                self.copy(&path, &to.join(name))?;
            }
        }
        Ok(())
    }

    pub fn new(bytes: u64, entries: usize) -> Self {
        Self {
            remaining_bytes: bytes,
            remaining_entries: entries,
        }
    }

    pub fn copy(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        use std::io::Read;
        let source = local(&std::path::absolute(from)?)?;
        let parent = to
            .parent()
            .ok_or_else(|| invalid("missing staging parent"))?;
        fs::create_dir_all(parent)?;
        if local(parent)?.starts_with(&source) {
            return Err(invalid("cannot stage a folder inside itself"));
        }
        let mut pending = vec![(from.to_owned(), to.to_owned())];
        while let Some((src, dst)) = pending.pop() {
            self.remaining_entries = self
                .remaining_entries
                .checked_sub(1)
                .ok_or_else(|| invalid("too many staging entries"))?;
            let meta = src.symlink_metadata()?;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(invalid("cannot stage linked files"));
            }
            if meta.is_dir() {
                fs::create_dir(&dst)?;
                for file in fs::read_dir(&src)? {
                    if pending.len() >= self.remaining_entries {
                        return Err(invalid("too many staging entries"));
                    }
                    let file = file?;
                    pending.push((file.path(), dst.join(file.file_name())));
                }
            } else {
                let file = independent_file(&src, GENERIC_READ)?;
                let size = file.metadata()?.len();
                self.remaining_bytes = self
                    .remaining_bytes
                    .checked_sub(size)
                    .ok_or_else(|| invalid("staging size limit exceeded"))?;
                let mut output = File::create_new(dst)?;
                if io::copy(&mut file.take(size.saturating_add(1)), &mut output)? != size {
                    return Err(invalid("input changed during staging"));
                }
            }
        }
        Ok(())
    }
}

fn independent_file(path: &Path, access: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: valid file handle and writable output structure.
    check(unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) })?;
    if info.nNumberOfLinks != 1
        || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(invalid("staging requires independent files"));
    }
    Ok(file)
}

// Stage ordinary copies only. ACL inheritance must never reach outside a staged tree.
fn check_tree(path: &Path) -> io::Result<()> {
    let mut pending = vec![path.to_owned()];
    let mut remaining = 250_000;
    while let Some(path) = pending.pop() {
        let metadata = path.symlink_metadata()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("reparse points in staging are not allowed"));
        }
        if metadata.is_dir() {
            for entry in fs::read_dir(path)? {
                if remaining == 0 {
                    return Err(invalid("too many entries in the sandbox"));
                }
                remaining -= 1;
                pending.push(entry?.path());
            }
        } else {
            independent_file(&path, FILE_READ_ATTRIBUTES)?;
        }
    }
    Ok(())
}

// The launcher may be running under a controller with trusted RPC pipes.
// Even the standard handles must be private to the sandbox.
fn stdio(kind: STD_HANDLE) -> io::Result<OwnedHandle> {
    let nul = OpenOptions::new()
        .read(kind == STD_INPUT_HANDLE)
        .write(kind != STD_INPUT_HANDLE)
        .open("NUL")?;
    inheritable(&nul)
}

fn inheritable(handle: &impl AsRawHandle) -> io::Result<OwnedHandle> {
    let source = handle.as_raw_handle();
    let mut dup = null_mut();
    // SAFETY: duplicate, never transfer ownership of the helper's originals.
    unsafe {
        let here = GetCurrentProcess();
        check(DuplicateHandle(
            here,
            source,
            here,
            &mut dup,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ))?;
        Ok(OwnedHandle::from_raw_handle(dup))
    }
}

fn job() -> io::Result<OwnedHandle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    // SAFETY: the unnamed job is never inherited. Its lifetime bounds the game.
    unsafe {
        let handle = CreateJobObjectW(null(), null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        check(SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        Ok(job)
    }
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new(entries: &[(u32, *const c_void, usize)]) -> io::Result<Self> {
        let count = entries.len() as u32;
        let mut bytes = 0;
        // SAFETY: the initial call with a null pointer requests the allocation size.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes);
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let ptr = storage.as_mut_ptr().cast();
            check(InitializeProcThreadAttributeList(ptr, count, 0, &mut bytes))?;
            let list = Self(storage);
            for &(key, value, len) in entries {
                check(UpdateProcThreadAttribute(
                    ptr,
                    0,
                    key as usize,
                    value,
                    len,
                    null_mut(),
                    null(),
                ))?;
            }
            Ok(list)
        }
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: the initialized buffer has not moved or changed size.
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

fn attribute<T>(key: u32, value: &T) -> (u32, *const c_void, usize) {
    (key, (value as *const T).cast(), size_of_val(value))
}

fn verify_process(process: &OwnedHandle, profile: &Profile) -> io::Result<()> {
    let mut raw = null_mut();
    let mut length = 0;
    // SAFETY: the suspended child's process handle stays live for these token queries.
    unsafe {
        check(OpenProcessToken(
            process.as_raw_handle(),
            TOKEN_QUERY,
            &mut raw,
        ))?;
        let token = OwnedHandle::from_raw_handle(raw);
        // TokenIsLessPrivilegedAppContainer is unavailable on Windows 10 build 19044.
        // Require the LPAC opt-out at creation and verify the actual package SID.
        let mut enabled = 0u32;
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenIsAppContainer,
            (&raw mut enabled).cast(),
            size_of_val(&enabled) as u32,
            &mut length,
        ))?;
        if enabled == 0 {
            return Err(io::Error::other(
                "Windows did not apply the AppContainer restriction",
            ));
        }
        // Allocate space for the structure and the variable-length SID it points to.
        let mut buffer = [0usize; 64];
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenAppContainerSid,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut length,
        ))?;
        let actual = (*buffer.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()).TokenAppContainer;
        if actual.is_null() || EqualSid(actual, profile.sid) == 0 {
            return Err(io::Error::other(
                "Windows did not apply the requested AppContainer identity",
            ));
        }
    }
    Ok(())
}

// LPAC removes ALL APPLICATION PACKAGES. WinSock initialization reads Windows'
// registry catalog even when connections are prohibited. Grant that capability
// without enabling network or COM access.
fn registry_read() -> io::Result<Local> {
    let name = wide(OsStr::new("registryRead"))?;
    let (mut groups, mut sids) = (null_mut(), null_mut());
    let (mut group_count, mut count) = (0, 0);
    // SAFETY: Windows returns two LocalAlloc arrays of individually allocated
    // SIDs. Keep only the capability SID and release every other allocation.
    unsafe {
        check(DeriveCapabilitySidsFromName(
            name.as_ptr(),
            &mut groups,
            &mut group_count,
            &mut sids,
            &mut count,
        ))?;
        let mut result = None;
        for (array, len) in [(groups, group_count), (sids, count)] {
            let _list = Local(array.cast());
            for i in 0..len {
                let sid = Local(*array.add(i as usize));
                if array == sids && len == 1 {
                    result = Some(sid);
                }
            }
        }
        result.ok_or_else(|| io::Error::other("unexpected capability SID count"))
    }
}

const DIAGNOSTIC_BYTES: usize = 16 * 1024;
const DIAGNOSTIC_LINES: usize = 12;

// Never buffer an entire line. A broken processor can print gigabytes without a newline.
fn diagnostic_tail(mut reader: impl io::Read) -> io::Result<String> {
    let mut ring = [0u8; DIAGNOSTIC_BYTES];
    let mut end = 0;
    let mut full = false;
    loop {
        match reader.read(&mut ring[end..]) {
            Ok(0) => break,
            Ok(count) => {
                end += count;
                if end == ring.len() {
                    full = true;
                    end = 0;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
            Err(e) => return Err(e),
        }
    }
    if full {
        ring.rotate_left(end);
        end = ring.len();
    }

    let text = String::from_utf8_lossy(&ring[..end]);
    let mut lines: Vec<_> = text.lines().rev().take(DIAGNOSTIC_LINES).collect();
    lines.reverse();
    let mut tail = String::new();
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            tail.push('\n');
        }
        append_plain_text(&mut tail, line);
    }
    // Lossy UTF-8 decoding can expand an invalid byte into three bytes.
    let start = tail.len().saturating_sub(DIAGNOSTIC_BYTES);
    tail.drain(..tail.ceil_char_boundary(start));
    Ok(tail)
}

// Treat diagnostics as untrusted text. Discard terminal commands, including
// colour changes and OSC payloads, and keep bidirectional overrides out of UI.
fn append_plain_text(out: &mut String, line: &str) {
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\x1b' => match chars.next() {
                Some('[') => '\u{9b}',
                Some(']' | 'P' | 'X' | '^' | '_') => '\u{9d}',
                _ => continue,
            },
            c => c,
        };
        match c {
            '\u{9b}' => {
                chars.find(|c| ('@'..='~').contains(c));
            }
            '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => {
                let end = chars.find(|&c| matches!(c, '\x07' | '\x1b' | '\u{9c}'));
                if end == Some('\x1b') {
                    chars.next_if_eq(&'\\');
                }
            }
            '\t' => out.push(' '),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}

fn launch(
    cmd: &Command,
    env: &[u16],
    profile: &Profile,
    capture: bool,
) -> io::Result<(ExitStatus, String)> {
    let program = wide(cmd.get_program())?;
    let mut args = command_line(cmd)?;
    let cwd = wide(
        cmd.get_current_dir()
            .ok_or_else(|| invalid("missing working directory"))?
            .as_os_str(),
    )?;
    let job = job()?;
    let input = stdio(STD_INPUT_HANDLE)?;
    let (reader, output, error) = if capture {
        let (reader, writer) = io::pipe()?;
        // Only the two write duplicates enter the inheritance list. The
        // original writer closes at the end of this block.
        (Some(reader), inheritable(&writer)?, inheritable(&writer)?)
    } else {
        (None, stdio(STD_OUTPUT_HANDLE)?, stdio(STD_ERROR_HANDLE)?)
    };
    let handles = [
        input.as_raw_handle(),
        output.as_raw_handle(),
        error.as_raw_handle(),
    ];
    let registry = registry_read()?;
    let mut enabled = SID_AND_ATTRIBUTES {
        Sid: registry.0,
        Attributes: SE_GROUP_ENABLED as u32,
    };
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid,
        Capabilities: &mut enabled,
        CapabilityCount: 1,
        ..Default::default()
    };
    let child_policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    let opt_out = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
    let jobs = [job.as_raw_handle()];
    let mut attrs = Attributes::new(&[
        attribute(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities),
        attribute(
            PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
            &opt_out,
        ),
        attribute(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles),
        attribute(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &child_policy),
        attribute(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs),
    ])?;
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: handles[0],
            hStdOutput: handles[1],
            hStdError: handles[2],
            ..Default::default()
        },
        lpAttributeList: attrs.0.as_mut_ptr().cast(),
    };
    // CREATE_NO_WINDOW still starts a hidden console host. The job allows
    // just one process, so detach from the console and use private handles.
    let flags = EXTENDED_STARTUPINFO_PRESENT
        | CREATE_UNICODE_ENVIRONMENT
        | CREATE_SUSPENDED
        | DETACHED_PROCESS;
    let mut child = PROCESS_INFORMATION::default();
    // SAFETY: all strings are NUL-terminated, the environment block is double-NUL-terminated,
    // and the backing values for the attribute list stay live through process creation.
    let (process, thread) = unsafe {
        check(CreateProcessW(
            program.as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            1,
            flags,
            env.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut child,
        ))?;
        (
            OwnedHandle::from_raw_handle(child.hProcess),
            OwnedHandle::from_raw_handle(child.hThread),
        )
    };
    drop(attrs);
    drop((input, output, error));
    // Any verification error drops the job and terminates the still-suspended process.
    verify_process(&process, profile)?;
    // SAFETY: this is the verified child's still-suspended primary thread.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    // Drain before waiting: either stream can fill the pipe. Only this child
    // owns writers now, so exit closes the last one and releases the read.
    let tail = reader.map(diagnostic_tail).transpose()?.unwrap_or_default();
    let mut code = 0;
    // SAFETY: the process handle returned by CreateProcessW remains owned here.
    unsafe {
        if WaitForSingleObject(process.as_raw_handle(), INFINITE) != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        check(GetExitCodeProcess(process.as_raw_handle(), &mut code))?;
    }
    let status = ExitStatus::from_raw(code);
    let tail = if status.success() {
        String::new()
    } else {
        tail
    };
    Ok((status, tail))
}

/// Run one game from a trusted, single-use helper process. No network capability,
/// extra child processes, inherited secrets, launcher files, or implicit path grants.
///
/// Use private, isolated copies for all roots, never live installation or user directories.
/// Each read-only entry is a file or folder. The first writable directory is the private
/// home. The working directory and executable must be covered by grants. Do not overlap
/// roots or modify staging concurrently. All three standard streams use NUL.
/// Only explicit, reviewed Command args and environment values are used. No raw args.
pub fn run(cmd: &Command, read_only: &[PathBuf], writable: &[PathBuf]) -> io::Result<ExitStatus> {
    run_inner(cmd, read_only, writable, false).map(|(status, _)| status)
}

/// Apply the same restrictions as [`run`] with a private pipe for stdout and
/// stderr. Return at most the final 12 lines (16 KiB) on failure and an empty
/// string on success. The returned text is untrusted processor output.
pub fn run_with_diagnostics(
    cmd: &Command,
    read_only: &[PathBuf],
    writable: &[PathBuf],
) -> io::Result<(ExitStatus, String)> {
    run_inner(cmd, read_only, writable, true)
}

fn run_inner(
    cmd: &Command,
    read_only: &[PathBuf],
    writable: &[PathBuf],
    capture: bool,
) -> io::Result<(ExitStatus, String)> {
    let home = writable
        .first()
        .ok_or_else(|| invalid("missing sandbox home"))?;
    let exe = Path::new(cmd.get_program());
    if !exe
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("expected Windows executable"));
    }
    let exe = local(exe)?;
    let cwd = local(
        cmd.get_current_dir()
            .ok_or_else(|| invalid("missing working directory"))?,
    )?;
    let mut roots: Vec<PathBuf> = Vec::new();
    for path in read_only.iter().chain(writable) {
        let root = local(path)?;
        check_tree(path)?;
        if roots
            .iter()
            .any(|p| root.starts_with(p) || p.starts_with(&root))
        {
            return Err(invalid("overlapping sandbox paths"));
        }
        roots.push(root);
    }
    if !home.is_dir() {
        return Err(invalid("sandbox home must be a directory"));
    }
    if !roots.iter().any(|r| exe.starts_with(r)) || !roots.iter().any(|r| cwd.starts_with(r)) {
        return Err(invalid(
            "executable and working directory require explicit sandbox access",
        ));
    }
    let env = environment(cmd, home)?;
    let mut profile = Profile::new()?;
    let mut access = roots
        .iter()
        .enumerate()
        .map(|(i, path)| Grant::new(&profile, path, i >= read_only.len()))
        .collect::<io::Result<Vec<_>>>()?;
    let status = launch(cmd, &env, &profile, capture);
    // Report cleanup errors even after a successful run. Drop remains a safety net
    // for early setup failures and ensures every other root is visited on error.
    for entry in &mut access {
        entry.revoke()?;
    }
    drop(access);
    profile.remove()?;
    // A processor may have produced new files. Reject links before the
    // trusted caller tries to check or promote any output.
    if status.is_ok() {
        for dir in writable {
            check_tree(dir)?;
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn diagnostics_bound_an_unterminated_line_even_after_utf8_replacement() {
        let line = io::repeat(b'x').take(3 * DIAGNOSTIC_BYTES as u64 + 5);
        let tail = diagnostic_tail(line.chain("end".as_bytes())).unwrap();
        assert_eq!(tail.len(), DIAGNOSTIC_BYTES);
        assert!(tail.ends_with("xxxend"));

        let invalid = io::repeat(0xff).take(2 * DIAGNOSTIC_BYTES as u64);
        let tail = diagnostic_tail(invalid.chain("bad\u{202e}\x1b[2Kfile".as_bytes())).unwrap();
        assert!(tail.len() <= DIAGNOSTIC_BYTES);
        assert!(tail.ends_with("badfile"));
    }
}
