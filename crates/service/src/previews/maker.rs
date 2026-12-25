//! Makes the pictures, and decides where that happens. Windows' decoders, and the ones other programs added to it, look at
//! files that can come from anywhere, and one that's made for it could take over the program that opens it. On Windows,
//! OpenLTO runs as administrator, so it leaves this to a second OpenLTO that has no more rights than any other program.

use super::from_tape::{flat, Piece};
use super::{carefully, encode, picture};
use std::io::{self, Read, Write};
#[cfg(any(windows, test))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// How the second one is started.
pub const ARGUMENT: &str = "--pictures";
/// No preview is larger.
#[cfg(any(windows, test))]
const MOST: usize = 1 << 20;

/// The program that can be started for this.
static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Says which program that is. It has to call [`serve`] if it's started with [`ARGUMENT`].
pub fn made_by(program: PathBuf) {
    let _ = PROGRAM.set(program);
}

pub(super) enum Job {
    /// A file on this computer.
    File(PathBuf),
    /// What came off a tape.
    Piece(Arc<Piece>),
}

impl Job {
    #[cfg(any(windows, test))]
    fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let mut put = |b: &[u8]| to.write_all(&(b.len() as u64).to_le_bytes()).and_then(|()| to.write_all(b));
        match self {
            Job::File(p) => {
                put(b"file")?;
                put(p.to_string_lossy().as_bytes())?;
            }
            Job::Piece(p) => {
                put(b"piece")?;
                put(p.kind.as_bytes())?;
                put(&p.length.to_le_bytes())?;
                put(&p.start)?;
                put(&p.end)?;
            }
        }
        to.flush()
    }

    fn read(from: &mut impl Read) -> io::Result<Job> {
        let text = |b: Vec<u8>| String::from_utf8(b).map_err(io::Error::other);
        Ok(match &take(from, 8)?[..] {
            b"file" => Job::File(text(take(from, 1 << 20)?)?.into()),
            b"piece" => {
                let kind = text(take(from, 100)?)?;
                let length = u64::from_le_bytes(take(from, 8)?.try_into().map_err(|_| io::Error::other("a number is too short"))?);
                let (start, end) = (take(from, 1 << 30)?, take(from, 1 << 30)?);
                if (start.len() + end.len()) as u64 > length {
                    return Err(io::Error::other("there's more than the whole"));
                }
                Job::Piece(Arc::new(Piece { kind, length, start, end }))
            }
            _ => return Err(io::Error::other("nobody knows what that is")),
        })
    }

    /// The picture, as a small JPEG. Nothing if there can't be one.
    fn done(&self) -> Option<Vec<u8>> {
        carefully(|| match self {
            Job::File(p) => encode(&picture::of(p)?),
            // A picture of a part may show nothing.
            Job::Piece(p) => encode(&picture::from_piece(p).filter(|made| p.whole() || !flat(made))?),
        })
    }
}

/// Something with its length in front.
fn take(from: &mut impl Read, most: usize) -> io::Result<Vec<u8>> {
    let mut n = [0; 8];
    from.read_exact(&mut n)?;
    let n = u64::from_le_bytes(n);
    if n > most as u64 {
        return Err(io::Error::other("that's too long"));
    }
    let mut b = Vec::with_capacity(n as usize);
    if from.take(n).read_to_end(&mut b)? as u64 != n {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(b)
}

/// What the second OpenLTO does until the first one is gone.
pub fn serve() {
    let _ready = picture::Ready::new();
    let (mut from, mut to) = (io::stdin().lock(), io::stdout().lock());
    while let Ok(job) = Job::read(&mut from) {
        let made = job.done().unwrap_or_default();
        if to.write_all(&(made.len() as u64).to_le_bytes()).and_then(|()| to.write_all(&made)).and_then(|()| to.flush()).is_err() {
            return;
        }
    }
}

/// For one thread that makes pictures.
pub(super) struct Maker {
    _ready: picture::Ready,
    #[cfg(windows)]
    apart: Option<apart::Other>,
}

impl Maker {
    pub fn new() -> Maker {
        Maker { _ready: picture::Ready::new(), #[cfg(windows)] apart: None }
    }

    /// Nothing if it couldn't be tried. If it was, and there can't be a picture, there's none inside.
    pub fn make(&mut self, job: &Job) -> Option<Option<Vec<u8>>> {
        #[cfg(windows)]
        if let Some(program) = PROGRAM.get().filter(|_| crate::admin::is_administrator()) {
            return self.elsewhere(program, job);
        }
        Some(job.done())
    }

    #[cfg(windows)]
    fn elsewhere(&mut self, program: &Path, job: &Job) -> Option<Option<Vec<u8>>> {
        if self.apart.is_none() {
            self.apart = apart::Other::start(program).ok();
        }
        let made = self.apart.as_mut()?.ask(job);
        if made.is_err() {
            // The file brought it down, or kept it busy for too long. The next file gets a new one.
            self.apart = None;
        }
        Some(made.ok().flatten())
    }
}

/// For tests: one picture, made by another process without administrator rights.
#[cfg(windows)]
#[doc(hidden)]
pub fn make_elsewhere(program: &Path, file: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut o = apart::Other::start(program)?;
    // Twice, since it's there for more than one.
    o.ask(&Job::File(file.into()))?;
    let all = std::fs::read(file)?;
    let kind = openlto_engine::choose::file_type(&file.to_string_lossy());
    o.ask(&Job::Piece(Arc::new(Piece { kind, length: all.len() as u64, start: all, end: vec![] })))
}

/// For tests: whether another process like that has administrator rights, by what Windows says about it.
#[cfg(windows)]
#[doc(hidden)]
pub fn is_raised_elsewhere(program: &Path) -> io::Result<bool> {
    apart::Other::start(program)?.is_raised()
}

#[cfg(windows)]
mod apart {
    use super::{take, Job, ARGUMENT, MOST};
    use std::fs::File;
    use std::io::{self, Write as _};
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::*;

    /// A file that takes longer than this doesn't get a picture.
    const PATIENCE: Duration = Duration::from_secs(120);

    /// A process that makes pictures. It ends when this is dropped.
    pub struct Other {
        to: File,
        from: File,
        process: OwnedHandle,
        /// Tells whoever watches the time that something begins or is done.
        busy: Sender<()>,
    }

    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    unsafe fn owned(h: HANDLE) -> OwnedHandle {
        unsafe { OwnedHandle::from_raw_handle(h) }
    }

    /// The two ends of a pipe, for reading and for writing.
    fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
        let (mut r, mut w) = (null_mut(), null_mut());
        unsafe {
            check(CreatePipe(&mut r, &mut w, null(), 1 << 20))?;
            Ok((owned(r), owned(w)))
        }
    }

    /// This process' own token without administrator rights, at the level of programs that somebody just started.
    fn plain_token() -> io::Result<OwnedHandle> {
        unsafe {
            let mut mine = null_mut();
            check(OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, &mut mine))?;
            let mine = owned(mine);
            let mut plain = null_mut();
            check(CreateRestrictedToken(mine.as_raw_handle(), LUA_TOKEN | DISABLE_MAX_PRIVILEGE, 0, null(), 0, null(), 0, null(), &mut plain))?;
            let plain = owned(plain);
            let set = |what, value: *const core::ffi::c_void, size: usize| check(SetTokenInformation(plain.as_raw_handle(), what, value, size as u32));

            let mut level = [0u64; 16];
            let mut size = size_of_val(&level) as u32;
            check(CreateWellKnownSid(WinMediumLabelSid, null_mut(), level.as_mut_ptr().cast(), &mut size))?;
            let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: level.as_mut_ptr().cast(), Attributes: 0x20 } };
            set(TokenIntegrityLevel, (&raw const label).cast(), size_of_val(&label))?;

            // What it makes for itself would belong to the administrators, and it isn't one anymore.
            let mut user = [0u64; 32];
            check(GetTokenInformation(mine.as_raw_handle(), TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut size))?;
            let me = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let owner = TOKEN_OWNER { Owner: me };
            set(TokenOwner, (&raw const owner).cast(), size_of_val(&owner))?;
            let mut system = [0u64; 16];
            let mut size = size_of_val(&system) as u32;
            check(CreateWellKnownSid(WinLocalSystemSid, null_mut(), system.as_mut_ptr().cast(), &mut size))?;
            let mut list = [0u64; 64];
            let acl: *mut ACL = list.as_mut_ptr().cast();
            check(InitializeAcl(acl, size_of_val(&list) as u32, ACL_REVISION))?;
            check(AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_ALL, me))?;
            check(AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_ALL, system.as_mut_ptr().cast()))?;
            let list = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
            set(TokenDefaultDacl, (&raw const list).cast(), size_of_val(&list) + size_of::<ACL>())?;
            Ok(plain)
        }
    }

    impl Other {
        pub fn start(program: &Path) -> io::Result<Other> {
            let token = plain_token()?;
            let ((read, to), (from, write)) = (pipe()?, pipe()?);
            let name: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
            let mut line: Vec<u16> = format!("\"{}\" {ARGUMENT}", program.display()).encode_utf16().chain([0]).collect();
            unsafe {
                // It gets its ends of the two pipes, and nothing else this process has open.
                let theirs = [read.as_raw_handle(), write.as_raw_handle()];
                for h in theirs {
                    check(SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT))?;
                }
                let mut size = 0;
                InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
                let mut list = vec![0u64; size.div_ceil(8)];
                let list: LPPROC_THREAD_ATTRIBUTE_LIST = list.as_mut_ptr().cast();
                check(InitializeProcThreadAttributeList(list, 1, 0, &mut size))?;
                check(UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, theirs.as_ptr().cast(), size_of_val(&theirs), null_mut(), null()))?;
                let mut start: STARTUPINFOEXW = std::mem::zeroed();
                start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
                start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                (start.StartupInfo.hStdInput, start.StartupInfo.hStdOutput) = (theirs[0], theirs[1]);
                start.lpAttributeList = list;
                let mut made: PROCESS_INFORMATION = std::mem::zeroed();
                let how = CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED;
                let ok = check(CreateProcessAsUserW(token.as_raw_handle(), name.as_ptr(), line.as_mut_ptr(), null(), null(), 1, how, null(), null(), &start.StartupInfo, &mut made));
                DeleteProcThreadAttributeList(list);
                ok?;
                let (process, thread) = (owned(made.hProcess), owned(made.hThread));
                let job = match together(&process) {
                    Ok(j) => j,
                    Err(e) => {
                        TerminateProcess(process.as_raw_handle(), 1);
                        return Err(e);
                    }
                };
                ResumeThread(thread.as_raw_handle());
                let (busy, news) = channel();
                std::thread::spawn(move || {
                    // Letting go of it ends the process.
                    let _job = job;
                    while news.recv().is_ok() {
                        if let Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) = news.recv_timeout(PATIENCE) {
                            return;
                        }
                    }
                });
                Ok(Other { to: to.into(), from: from.into(), process, busy })
            }
        }

        pub fn ask(&mut self, job: &Job) -> io::Result<Option<Vec<u8>>> {
            let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
            self.busy.send(()).map_err(gone)?;
            // In large pieces, because a photo can have hundreds of megabytes.
            let mut to = io::BufWriter::with_capacity(1 << 16, &self.to);
            job.write(&mut to)?;
            to.flush()?;
            drop(to);
            let made = take(&mut self.from, MOST)?;
            self.busy.send(()).map_err(gone)?;
            // Whatever has taken over the other process could send anything. This is only ever shown as a picture.
            Ok((made.starts_with(&[0xFF, 0xD8])).then_some(made))
        }

        pub fn is_raised(&self) -> io::Result<bool> {
            unsafe {
                let mut token = null_mut();
                check(OpenProcessToken(self.process.as_raw_handle(), TOKEN_QUERY, &mut token))?;
                let token = owned(token);
                let mut level = [0u64; 16];
                let mut size = 0;
                check(GetTokenInformation(token.as_raw_handle(), TokenIntegrityLevel, level.as_mut_ptr().cast(), size_of_val(&level) as u32, &mut size))?;
                let sid = (*level.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
                let level = *GetSidSubAuthority(sid, 0);
                let mut admins = [0u64; 16];
                let mut size = size_of_val(&admins) as u32;
                check(CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), admins.as_mut_ptr().cast(), &mut size))?;
                // Asking takes a token for acting in somebody's name.
                let mut same = null_mut();
                let mut all = null_mut();
                check(OpenProcessToken(self.process.as_raw_handle(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut all))?;
                let all = owned(all);
                check(DuplicateToken(all.as_raw_handle(), SecurityIdentification, &mut same))?;
                let same = owned(same);
                let mut member = 0;
                check(CheckTokenMembership(same.as_raw_handle(), admins.as_mut_ptr().cast(), &mut member))?;
                Ok(level > 0x2000 || member != 0)
            }
        }
    }

    /// Puts the process in a group that ends when nobody holds on to it anymore, even if this one crashes.
    fn together(process: &OwnedHandle) -> io::Result<OwnedHandle> {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            check(!job.is_null() as i32)?;
            let job = owned(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            check(SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32))?;
            check(AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()))?;
            Ok(job)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_sent_arrives() {
        let mut b = vec![];
        Job::File("D:\\Fotos\\é.jpg".into()).write(&mut b).unwrap();
        Job::Piece(Arc::new(Piece { kind: ".mov".into(), length: 100, start: vec![1; 10], end: vec![2; 5] })).write(&mut b).unwrap();
        let mut from = &b[..];
        assert!(matches!(Job::read(&mut from).unwrap(), Job::File(p) if p == Path::new("D:\\Fotos\\é.jpg")));
        assert!(matches!(Job::read(&mut from).unwrap(), Job::Piece(p) if (p.kind.as_str(), p.length, &p.start[..], &p.end[..]) == (".mov", 100, &[1; 10][..], &[2; 5][..])));
        assert!(Job::read(&mut from).is_err(), "that was all");
        for cut in 0..b.len() {
            let mut from = &b[..cut];
            while Job::read(&mut from).is_ok() {}
        }
        // More than a whole file, and a length that nobody has memory for.
        let mut b = vec![];
        Job::Piece(Arc::new(Piece { kind: ".jpg".into(), length: 3, start: vec![1; 10], end: vec![] })).write(&mut b).unwrap();
        assert!(Job::read(&mut &b[..]).is_err());
        assert!(take(&mut &u64::MAX.to_le_bytes()[..], MOST).is_err());
    }
}
