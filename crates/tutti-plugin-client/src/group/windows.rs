//! A job object, ended with `TerminateJobObject`.

use std::any::Any;
use std::io;
use std::process::{Child, ChildStdin, Command, ExitStatus};

use process_wrap::std::{
    ChildWrapper, CommandWrap, CreationFlags, JobObject, JobObjectChild, JobObjectHandle,
    KillOnDrop,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub(crate) struct Leader(Box<dyn ChildWrapper>);

impl Leader {
    pub(crate) fn child(&self) -> &Child {
        self.0
            .try_inner_child()
            .expect("the wrappers are around std's child")
    }

    pub(crate) fn id(&self) -> u32 {
        self.0.id()
    }

    pub(crate) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.0.stdin().take()
    }
}

pub(crate) struct Group(JobObjectHandle);

impl Group {
    pub(crate) fn spawn(command: Command) -> io::Result<(Leader, Group)> {
        // `KillOnDrop` has the job end its processes when its last handle closes. `JobObject` comes last, so that its
        // child is the outermost one.
        let child = CommandWrap::from(command)
            .wrap(CreationFlags(CREATE_NO_WINDOW))
            .wrap(KillOnDrop)
            .wrap(JobObject)
            .spawn()?;
        let any: &dyn Any = &*child;
        let job = any
            .downcast_ref::<JobObjectChild>()
            .expect("the job is the last wrapper")
            .job_handle()
            .clone();
        Ok((Leader(child), Group(job)))
    }

    pub(crate) fn kill(&self) {
        // Fails only when the job has ended.
        let _ = self.0.terminate(1);
    }

    pub(crate) fn wait(&self, leader: &mut Leader) -> io::Result<ExitStatus> {
        // The server's own exit: the job's wait is also for what the server started, which is killed here instead.
        let status = leader.0.inner_mut().wait();
        self.kill();
        status
    }
}
