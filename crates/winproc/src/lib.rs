//! The Windows calls the `proctree` crate needs, behind a safe interface
//! (ADR 0038). No decisions live here: timeouts, grace periods and job
//! statuses are the callers'. On other OSes this crate is empty,
//! so these names are plain text, not doc links.
//!
//! - `Job`: a Job Object. Processes assigned to it, and everything they
//!   start, can be terminated as one; optionally they die when the last
//!   handle to the job closes.
//! - `resume_process`: resume a child created with `CREATE_SUSPENDED`
//!   once it is in its job, so it can't start a child outside it.
//! - `send_ctrl_break`, `attach_console`, `on_ctrl`: console control
//!   events, the Windows counterpart of SIGTERM.
//! - `alive`: whether a process id refers to a running process.

#[cfg(windows)]
mod imp;
#[cfg(windows)]
pub use imp::*;
