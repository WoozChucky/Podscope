//! Platform process resource controls. This is not a filesystem/network sandbox.

#[cfg(windows)]
mod platform {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr;
    use tokio::process::Child;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };

    const PROCESS_MEMORY_BYTES: usize = 1024 * 1024 * 1024;

    /// Keep the job handle alive until the operation completes. Closing it
    /// terminates any worker that is still in the job.
    pub struct Job(OwnedHandle);

    pub fn attach(child: &Child) -> Result<Job, ()> {
        let process = child.raw_handle().ok_or(())?;
        // SAFETY: CreateJobObjectW returns a new owned handle or null. No
        // pointers passed to it outlive this call. OwnedHandle closes it once.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            return Err(());
        }
        let job = Job(unsafe { OwnedHandle::from_raw_handle(raw) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = PROCESS_MEMORY_BYTES;
        // SAFETY: the job handle is live and limits points to an initialized
        // structure of exactly the size required by this information class.
        let configured = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            return Err(());
        }
        // SAFETY: both handles are valid for the duration of this call. The
        // worker has not received the component bytes yet.
        if unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), process) } == 0 {
            return Err(());
        }
        Ok(job)
    }
}

#[cfg(not(windows))]
mod platform {
    use tokio::process::Child;

    pub struct Job;

    /// Fail closed until an equivalent process limit is implemented.
    pub fn attach(_child: &Child) -> Result<Job, ()> {
        Err(())
    }
}

pub use platform::attach;
