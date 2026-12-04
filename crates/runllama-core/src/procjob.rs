//! Ties child processes to the lifetime of this process.
//!
//! On Windows every llama-server is put into a Job Object created with
//! `KILL_ON_JOB_CLOSE`. The job handle is never closed explicitly, so the OS
//! closes it when RunLlama exits for any reason (normal exit, crash, killed
//! from Task Manager) and then terminates every process still in the job.
//! Without this a crashed RunLlama left llama-server running with the model
//! still in VRAM.

#[cfg(windows)]
mod imp {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    struct Job(HANDLE);
    // The handle is only used for AssignProcessToJobObject, which is thread safe.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    fn job() -> Option<&'static Job> {
        static JOB: OnceLock<Option<Job>> = OnceLock::new();
        JOB.get_or_init(|| unsafe {
            let h = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .ok()?;
            Some(Job(h))
        })
        .as_ref()
    }

    pub fn adopt(child: &std::process::Child) -> bool {
        let Some(j) = job() else { return false };
        unsafe { AssignProcessToJobObject(j.0, HANDLE(child.as_raw_handle())).is_ok() }
    }
}

#[cfg(not(windows))]
mod imp {
    // Elsewhere the child is still killed on normal exit and on stop(); a
    // crash can leave it running (prctl/kqueue based cleanup not implemented).
    pub fn adopt(_child: &std::process::Child) -> bool {
        false
    }
}

/// Makes `child` end when this process ends. Returns false if that is not
/// supported or failed; the child keeps running normally either way.
pub fn adopt(child: &std::process::Child) -> bool {
    imp::adopt(child)
}
