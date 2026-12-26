//! RealtimeKit, the Linux system service that gives a thread of an ordinary process real-time
//! priority, over D-Bus.
//!
//! The service has its own terms: it gives at most `MaxRealtimePriority`, and only to a process
//! whose `RLIMIT_RTTIME` is at most `RTTimeUSecMax`. Under that limit a real-time thread that runs
//! for that long without blocking has the kernel end the whole process.

use std::error::Error as StdError;
use std::fmt;
use std::time::Duration;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use zbus::Address;
use zbus::OwnedVariant;
use zbus::connection::Builder;

const SERVICE: &str = "org.freedesktop.RealtimeKit1";
const OBJECT: &str = "/org/freedesktop/RealtimeKit1";
const INTERFACE: &str = "org.freedesktop.RealtimeKit1";

/// How long the whole exchange with the service may take.
const WAIT: Duration = Duration::from_secs(1);

type Cause = Box<dyn StdError + Send + Sync>;

/// Why the thread has no real-time priority: what the system refused, and what kept RealtimeKit
/// from giving it.
#[derive(Debug)]
pub(crate) struct Error {
    system: thread_priority::Error,
    service: Cause,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the system refused it ({}), and RealtimeKit did not give it: {}",
            self.system, self.service
        )
    }
}

impl StdError for Error {}

/// Asks the service for the calling thread, at `priority` or as near below it as the service gives.
pub(super) fn ask(refused: thread_priority::Error, priority: u8) -> Result<(), Error> {
    request(Address::system(), priority).map_err(|service| Error {
        system: refused,
        service,
    })
}

/// The exchange over the bus at `address`, which waits [`WAIT`] at most.
fn request(address: zbus::Result<Address>, priority: u8) -> Result<(), Cause> {
    let address = address?;
    let thread = u64::try_from(rustix::thread::gettid().as_raw_nonzero().get())?;
    let exchange = async move {
        let bus = Builder::address(address).build().await?;
        let property = async |name: &str| {
            let reply = bus
                .call_method(
                    Some(SERVICE),
                    OBJECT,
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &(INTERFACE, name),
                )
                .await?;
            Ok::<_, Cause>(reply.body().deserialize::<OwnedVariant>()?)
        };
        let max_priority = i32::try_from(property("MaxRealtimePriority").await?)?;
        let max_time = i64::try_from(property("RTTimeUSecMax").await?)?;
        // Only now that the service is there: the limit cannot be raised again.
        let limit = lowered(getrlimit(Resource::Rttime), u64::try_from(max_time)?);
        setrlimit(Resource::Rttime, limit)?;
        let priority = u32::from(priority).min(u32::try_from(max_priority)?);
        bus.call_method(
            Some(SERVICE),
            OBJECT,
            Some(INTERFACE),
            "MakeThreadRealtime",
            &(thread, priority),
        )
        .await?;
        Ok::<_, Cause>(())
    };
    let runtime = zruntime::LocalRuntime::new()?;
    runtime.block_on(runtime.timeout(WAIT, exchange))?
}

/// `limit` with neither side above `max`, and neither one raised.
fn lowered(limit: Rlimit, max: u64) -> Rlimit {
    let lower = |side: Option<u64>| Some(side.map_or(max, |side| side.min(max)));
    Rlimit {
        current: lower(limit.current),
        maximum: lower(limit.maximum),
    }
}

#[cfg(test)]
#[path = "rtkit_tests.rs"]
mod tests;
