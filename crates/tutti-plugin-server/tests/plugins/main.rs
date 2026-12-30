//! What an inactive plugin does, out of process, over the host's test plugin in both formats. The figures are those
//! the test plugin documents (`tutti_shared_plugin`).

#[path = "../support/mod.rs"]
mod support;

mod agreement;
mod calls;
mod close;
mod menu;
#[cfg(not(feature = "ara"))]
mod no_ara;
mod notices;
mod script;
mod values;
