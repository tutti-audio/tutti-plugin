//! Audio workgroups on the systems that have none, with the items of macOS's `workgroup`.

use std::io;

#[derive(Clone, Copy)]
pub(crate) struct CurrentWorkgroup;

impl CurrentWorkgroup {
    pub(crate) fn new() -> CurrentWorkgroup {
        CurrentWorkgroup
    }

    pub(crate) fn set(&mut self, name: Option<&str>) -> io::Result<()> {
        match name {
            Some(_) => Err(io::ErrorKind::Unsupported.into()),
            None => Ok(()),
        }
    }
}

pub(crate) struct Membership;

impl Membership {
    pub(crate) fn new(_: CurrentWorkgroup) -> Membership {
        Membership
    }

    pub(crate) fn update(&mut self) {}
}
