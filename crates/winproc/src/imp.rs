use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, FreeConsole,
    GenerateConsoleCtrlEvent, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation, OpenJobObjectW,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread,
    THREAD_SUSPEND_RESUME,
};

/// Process creation flags for `std::os::windows::process::CommandExt::creation_flags`.
pub const CREATE_SUSPENDED: u32 = windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
pub const CREATE_NEW_PROCESS_GROUP: u32 =
    windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
pub const CREATE_NO_WINDOW: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// Access rights for [`Job::open`]: assign (1), set attributes (2), query
/// (4), terminate (8). From `winnt.h`; windows-sys files them under a
/// feature we don't otherwise need.
const JOB_OPEN_RIGHTS: u32 = 0x1 | 0x2 | 0x4 | 0x8;

/// `GetExitCodeProcess` reports this while the process runs.
const STILL_ACTIVE: u32 = 259;

/// An owned Win32 handle, closed on drop.
#[derive(Debug)]
struct Owned(HANDLE);

// SAFETY: a Win32 handle is a process-wide value; the kernel object it names
// may be used from any thread.
unsafe impl Send for Owned {}
// SAFETY: as above; every call made through it is thread-safe in Win32.
unsafe impl Sync for Owned {}

impl Owned {
    /// `None` for the two "no handle" values Win32 functions return.
    fn new(h: HANDLE) -> Option<Owned> {
        (!h.is_null() && h != INVALID_HANDLE_VALUE).then_some(Owned(h))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid handle we own and close exactly once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// A Job Object.
#[derive(Debug)]
pub struct Job(Owned);

impl Job {
    /// Create a job, named `name` in this session's namespace
    /// (`Local\<name>`) if given, so another process can open it. With
    /// `kill_on_close`, its processes are killed when the last handle to it
    /// closes (for example when the process holding it dies).
    pub fn create(name: Option<&str>, kill_on_close: bool) -> io::Result<Job> {
        let name = name.map(|n| wide(&format!("Local\\{n}")));
        let name_ptr = name.as_ref().map_or(ptr::null(), Vec::as_ptr);
        // SAFETY: null security attributes are allowed; `name_ptr` is null or a
        // NUL-terminated UTF-16 string that outlives the call.
        let h = unsafe { CreateJobObjectW(ptr::null(), name_ptr) };
        let job = Job(Owned::new(h).ok_or_else(io::Error::last_os_error)?);
        if kill_on_close {
            // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a valid
            // value (plain integers and nested structs of integers).
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let len = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .unwrap_or(u32::MAX);
            // SAFETY: the job handle is valid; `info` is the struct this
            // information class expects, and `len` is its size.
            check(unsafe {
                SetInformationJobObject(
                    (job.0).0,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    len,
                )
            })?;
        }
        Ok(job)
    }

    /// Open the job another process created as `Local\<name>`.
    pub fn open(name: &str) -> io::Result<Job> {
        let name = wide(&format!("Local\\{name}"));
        // SAFETY: `name` is NUL-terminated UTF-16 and outlives the call.
        let h = unsafe { OpenJobObjectW(JOB_OPEN_RIGHTS, 0, name.as_ptr()) };
        Ok(Job(Owned::new(h).ok_or_else(io::Error::last_os_error)?))
    }

    /// Put `process` (a child, typically still suspended) in the job.
    pub fn assign(&self, process: &impl AsRawHandle) -> io::Result<()> {
        let p: RawHandle = process.as_raw_handle();
        // SAFETY: both handles are valid for the duration of the call; the
        // process handle is borrowed from its owner.
        check(unsafe { AssignProcessToJobObject((self.0).0, p) })
    }

    /// Kill every process in the job.
    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        // SAFETY: the job handle is valid.
        check(unsafe { TerminateJobObject((self.0).0, exit_code) })
    }

    /// How many processes in the job are still running.
    pub fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: an all-zero accounting struct is a valid value (integers only).
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let len =
            u32::try_from(size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>()).unwrap_or(u32::MAX);
        // SAFETY: the job handle is valid; `info` is the struct this class fills
        // and `len` its size; the returned-length pointer may be null.
        check(unsafe {
            QueryInformationJobObject(
                (self.0).0,
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                len,
                ptr::null_mut(),
            )
        })?;
        Ok(info.ActiveProcesses)
    }
}

/// Resume every thread of process `pid` (a child created with
/// [`CREATE_SUSPENDED`] has exactly one).
pub fn resume_process(pid: u32) -> io::Result<()> {
    // SAFETY: plain call; the result is checked before use.
    let snap = Owned::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })
        .ok_or_else(io::Error::last_os_error)?;
    // SAFETY: an all-zero THREADENTRY32 is valid; `dwSize` is set below as the
    // API requires.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(size_of::<THREADENTRY32>()).unwrap_or(u32::MAX);
    let mut resumed = 0;
    // SAFETY: valid snapshot handle and a correctly sized entry.
    let mut more = unsafe { Thread32First(snap.0, &raw mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: plain call; the result is checked before use.
            let t = Owned::new(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) })
                .ok_or_else(io::Error::last_os_error)?;
            // SAFETY: valid thread handle opened with THREAD_SUSPEND_RESUME.
            if unsafe { ResumeThread(t.0) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            resumed += 1;
        }
        // SAFETY: as for Thread32First.
        more = unsafe { Thread32Next(snap.0, &raw mut entry) } != 0;
    }
    if resumed == 0 {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no thread of process {pid} to resume"),
        ));
    }
    Ok(())
}

/// Send Ctrl-Break to the process group `pgid` (the pid of a process created
/// with [`CREATE_NEW_PROCESS_GROUP`]) on the console this process is
/// attached to.
pub fn send_ctrl_break(pgid: u32) -> io::Result<()> {
    // SAFETY: plain call with integer arguments.
    check(unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pgid) })
}

/// Leave this process's console and attach to the console of `pid`, so
/// [`send_ctrl_break`] can reach processes there. Call [`on_ctrl`] first:
/// this process becomes a target of that console's events too.
pub fn attach_console(pid: u32) -> io::Result<()> {
    // SAFETY: plain call; failing (no console) is fine.
    unsafe {
        FreeConsole();
    }
    // SAFETY: plain call with an integer argument.
    check(unsafe { AttachConsole(pid) })
}

static FLAG: OnceLock<&'static AtomicBool> = OnceLock::new();

unsafe extern "system" fn handler(event: u32) -> i32 {
    match event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT => {
            if let Some(f) = FLAG.get() {
                f.store(true, Ordering::SeqCst);
            }
            1
        }
        _ => 0,
    }
}

/// Handle Ctrl-C, Ctrl-Break and console close by setting `flag` instead of
/// terminating the process. The first flag given wins; later calls only
/// make sure the handler is installed.
pub fn on_ctrl(flag: &'static AtomicBool) -> io::Result<()> {
    let _ = FLAG.set(flag);
    // SAFETY: `handler` is a valid `extern "system"` routine that lives for
    // the whole program and only touches an atomic.
    check(unsafe { SetConsoleCtrlHandler(Some(handler), 1) })
}

/// Make this process's stdin, stdout and stderr handles non-inheritable.
/// Windows children inherit every inheritable handle, whatever their own
/// stdio is: a detached child would otherwise keep the parent's stdout
/// pipe open, and whoever reads it would wait for the child to exit.
pub fn disinherit_std_handles() -> io::Result<()> {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain call; the result is checked before use and not owned
        // by us (no close).
        let h = unsafe { GetStdHandle(which) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: `h` is a valid handle of this process; only its inherit
        // flag changes.
        if unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) } == 0 {
            let e = io::Error::last_os_error();
            // A console handle can't carry the flag on some versions: nothing
            // to disinherit then.
            if e.raw_os_error() != Some(6) {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Whether `pid` is a running process.
pub fn alive(pid: u32) -> bool {
    // SAFETY: plain call; the result is checked before use.
    let Some(h) = Owned::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
    else {
        return false;
    };
    let mut code = 0u32;
    // SAFETY: valid process handle opened with query rights; `code` is a
    // valid out pointer.
    let ok = unsafe { GetExitCodeProcess(h.0, &raw mut code) } != 0;
    ok && code == STILL_ACTIVE
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// A child that waits about `secs` seconds without a console of its own.
    fn sleeper(secs: u32, flags: u32) -> std::process::Child {
        Command::new("ping")
            .args(["-n", &(secs + 1).to_string(), "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
            .unwrap()
    }

    #[test]
    fn suspended_child_in_a_job_resumes_and_terminates_with_it() {
        let job = Job::create(None, false).unwrap();
        let mut child = sleeper(30, CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP);
        job.assign(&child).unwrap();
        resume_process(child.id()).unwrap();
        assert!(alive(child.id()));
        assert_eq!(job.active_processes().unwrap(), 1);
        job.terminate(1).unwrap();
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(1));
        assert!(!alive(child.id()));
        assert_eq!(job.active_processes().unwrap(), 0);
    }

    #[test]
    fn named_jobs_open_from_elsewhere_and_kill_on_close() {
        let name = format!("winproc-test-{}", std::process::id());
        let job = Job::create(Some(&name), true).unwrap();
        let mut child = sleeper(30, CREATE_SUSPENDED);
        job.assign(&child).unwrap();
        resume_process(child.id()).unwrap();
        let other = Job::open(&name).unwrap();
        assert_eq!(other.active_processes().unwrap(), 1);
        drop(other);
        drop(job); // last handle: kill on close
        let until = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "child survived its job");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(Job::open(&name).is_err(), "the name goes with the job");
    }

    #[test]
    fn ctrl_break_reaches_a_process_group_on_our_console() {
        // `findstr` waiting on an open pipe has the default handler, so
        // Ctrl-Break ends it (`ping` would only print statistics). It is in
        // its own group, so the break doesn't reach this test process.
        static GOT: AtomicBool = AtomicBool::new(false);
        on_ctrl(&GOT).unwrap();
        let mut child = Command::new("findstr")
            .arg("never-typed")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        match send_ctrl_break(child.id()) {
            Ok(()) => {
                let until = Instant::now() + Duration::from_secs(10);
                while child.try_wait().unwrap().is_none() {
                    assert!(Instant::now() < until, "Ctrl-Break was ignored");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            // No console (a CI runner without one): nothing to deliver to.
            Err(e) => {
                eprintln!("SKIPPED ctrl_break: {e}");
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        assert!(!GOT.load(Ordering::SeqCst), "the break stayed in its group");
    }

    #[test]
    fn std_handles_can_be_made_non_inheritable() {
        disinherit_std_handles().unwrap();
    }

    #[test]
    fn missing_processes_are_not_alive() {
        assert!(alive(std::process::id()));
        assert!(!alive(u32::MAX - 1));
        assert!(resume_process(u32::MAX - 1).is_err());
    }
}
