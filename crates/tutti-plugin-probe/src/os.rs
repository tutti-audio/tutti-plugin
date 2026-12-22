//! The child's edge with the OS: a private descriptor for the watcher.

use std::fs::File;
use std::io;

/// A duplicate of standard input that nothing else can close.
pub(crate) fn private_stdin() -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        Ok(File::from(io::stdin().as_fd().try_clone_to_owned()?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        Ok(File::from(io::stdin().as_handle().try_clone_to_owned()?))
    }
}
