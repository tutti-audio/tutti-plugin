//! The app's audio, asked of the client: the server's side of the exchanges a document was made with.
//!
//! A plugin's thread takes a free exchange, waiting for one while all are busy, asks, and waits with no deadline: the
//! wait ends with the client's answer, or when the client's end of the exchange is gone, which the channel's reader
//! makes so when the client process ends. A read longer than a reply is made in parts.

use std::panic::resume_unwind;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};

use tutti_ara::{
    AudioAccess, AudioBuffers, AudioReader, AudioSourceId, Error, ErrorKind, ReadError,
    ReaderFormat,
};
use tutti_ipc_channel::OwnedHandle;
use tutti_ipc_exchange::{DisconnectHandle, Requester};
use tutti_plugin_client::wire;
use tutti_plugin_client::wire::audio::{HEADER, Request, Tag, frame_bytes, layout, most_frames};
use tutti_units::FrameOffset;

use super::lock;

/// The exchanges of every document, for the thread that sees the client go.
#[derive(Clone, Default)]
pub(crate) struct Ends(Arc<Mutex<Watched>>);

#[derive(Default)]
struct Watched {
    gone: bool,
    ends: Vec<(DisconnectHandle, Weak<Exchanges>)>,
}

impl Ends {
    /// Ends every wait for an answer of the client's, now and from here on.
    pub(crate) fn end(&self) {
        let mut watched = lock(&self.0);
        watched.gone = true;
        for (end, _) in watched.ends.drain(..) {
            end.disconnect();
        }
    }

    fn watch(&self, end: DisconnectHandle, exchanges: Weak<Exchanges>) {
        let mut watched = lock(&self.0);
        watched.ends.retain(|(_, of)| of.strong_count() > 0);
        if watched.gone {
            end.disconnect();
        } else {
            watched.ends.push((end, exchanges));
        }
    }
}

/// One exchange and the room for a reply of it.
struct Exchange {
    requester: Requester,
    reply: Vec<u8>,
}

/// A document's exchanges, and its readers' numbers.
struct Exchanges {
    free: Mutex<Vec<Exchange>>,
    returned: Condvar,
    readers: AtomicU64,
}

/// An exchange one thread has taken; it goes back when dropped, also by a panic.
struct Taken<'a> {
    of: &'a Exchanges,
    exchange: Option<Exchange>,
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        if let Some(exchange) = self.exchange.take() {
            lock(&self.of.free).push(exchange);
            self.of.returned.notify_one();
        }
    }
}

/// What the client answered.
enum Said {
    /// Done, and this many bytes of the reply's data follow.
    Done(usize),
    Failed(ReadError),
    Panicked,
}

impl Exchanges {
    fn take(&self) -> Taken<'_> {
        let mut free = lock(&self.free);
        loop {
            if let Some(exchange) = free.pop() {
                return Taken {
                    of: self,
                    exchange: Some(exchange),
                };
            }
            free = self
                .returned
                .wait(free)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Asks `request` and hands what came to `then`, with the reply's data.
    fn ask<R>(&self, request: &Request, then: impl FnOnce(Said, &[u8]) -> R) -> R {
        let mut taken = self.take();
        let Some(exchange) = taken.exchange.as_mut() else {
            return then(Said::Failed(gone()), &[]);
        };
        let answered = wire::encode("ara audio", request)
            .ok()
            .and_then(|request| exchange.requester.send(&request).ok())
            .and_then(|seq| exchange.requester.recv(seq, &mut exchange.reply).ok());
        let Some(len) = answered else {
            return then(Said::Failed(gone()), &[]);
        };
        // The client's lengths and tags are checked like any other number of its.
        let reply = exchange.reply.get(..len).unwrap_or_default();
        let (Some(header), Some(data)) = (reply.get(..HEADER), reply.get(HEADER..)) else {
            return then(Said::Failed(unreadable()), &[]);
        };
        let said = match header.first().copied().and_then(Tag::read) {
            Some(Tag::Done) => Said::Done(data.len()),
            Some(Tag::Failed) => {
                Said::Failed(wire::decode(data).unwrap_or_else(|_| unreadable()))
            }
            Some(Tag::Panicked) => Said::Panicked,
            None => Said::Failed(unreadable()),
        };
        then(said, data)
    }
}

fn gone() -> ReadError {
    ReadError::new("the app is gone")
}

fn unreadable() -> ReadError {
    ReadError::new("the app's answer cannot be read")
}

/// The app's panic goes on here, without the panic hook, so that `tutti-ara` does what it does with one in process:
/// counts it, and for a read lets the reader read no more.
fn panicked() -> ! {
    resume_unwind(Box::new("the app's audio access panicked"))
}

/// The app's audio access, over the exchanges of one document.
pub(super) struct AppAudio(Arc<Exchanges>);

/// Opens the client's ends of a document's exchanges: `handles` are those of `count` of them, one after another.
pub(super) fn open(count: u32, handles: Vec<OwnedHandle>, ends: &Ends) -> Result<AppAudio, Error> {
    let refused = |what: &str| {
        let what = format!("create the document controller: {what}");
        Error::new(ErrorKind::Io, what)
    };
    let count = count as usize;
    let each = handles.len().checked_div(count).unwrap_or(0);
    if each == 0 || handles.len() != each * count {
        return Err(refused("the handles are not those of the audio's exchanges"));
    }
    let mut handles = handles.into_iter();
    let mut free = Vec::with_capacity(count);
    let mut watch = Vec::with_capacity(count);
    for _ in 0..count {
        let layout = layout().map_err(|_| refused("no layout for the audio's exchange"))?;
        let theirs = handles.by_ref().take(each).collect();
        let requester = Requester::open_owned(theirs, layout)
            .map_err(|_| refused("an exchange for the audio cannot be opened"))?;
        watch.push(requester.disconnect_handle());
        free.push(Exchange {
            requester,
            reply: vec![0; layout.reply_len()],
        });
    }
    let exchanges = Arc::new(Exchanges {
        free: Mutex::new(free),
        returned: Condvar::new(),
        readers: AtomicU64::new(0),
    });
    for end in watch {
        ends.watch(end, Arc::downgrade(&exchanges));
    }
    Ok(AppAudio(exchanges))
}

impl AudioAccess for AppAudio {
    fn open(
        &self,
        source: AudioSourceId,
        format: ReaderFormat,
    ) -> Result<Box<dyn AudioReader>, ReadError> {
        let reader = self.0.readers.fetch_add(1, Ordering::Relaxed);
        let request = Request::Open {
            reader,
            source,
            format,
        };
        let opened = self.0.ask(&request, |said, _| match said {
            Said::Done(_) => Some(Ok(())),
            Said::Failed(error) => Some(Err(error)),
            Said::Panicked => None,
        });
        match opened {
            Some(opened) => opened.map(|()| {
                let reader = Remote {
                    exchanges: Arc::clone(&self.0),
                    reader,
                    format,
                };
                Box::new(reader) as Box<dyn AudioReader>
            }),
            None => panicked(),
        }
    }
}

/// A reader the client has, by its number. Dropping it waits until the client has dropped the app's.
struct Remote {
    exchanges: Arc<Exchanges>,
    reader: u64,
    format: ReaderFormat,
}

impl AudioReader for Remote {
    fn read(
        &mut self,
        position: FrameOffset,
        buffers: &mut AudioBuffers<'_>,
    ) -> Result<(), ReadError> {
        let (channels, is_64_bit) = (self.format.channels, self.format.is_64_bit);
        if buffers.channels() != channels as usize || buffers.is_64_bit() != is_64_bit {
            return Err(ReadError::new("a read that is not of the reader's shape"));
        }
        let most = most_frames(channels, is_64_bit).min(u32::MAX as usize);
        let frames = buffers.frames();
        let mut done = 0;
        // Once also for no frames, as the app's reader is called in process.
        loop {
            let part = (frames - done).min(most);
            let start = i64::try_from(done).unwrap_or(i64::MAX);
            let request = Request::Read {
                reader: self.reader,
                position: position.get().saturating_add(start),
                frames: part as u32,
            };
            let read = self.exchanges.ask(&request, |said, data| match said {
                Said::Done(len) if len == frame_bytes(channels, is_64_bit) * part => {
                    place(buffers, done, part, data);
                    Some(Ok(()))
                }
                Said::Done(_) => Some(Err(unreadable())),
                Said::Failed(error) => Some(Err(error)),
                Said::Panicked => None,
            });
            match read {
                Some(read) => read?,
                None => panicked(),
            }
            done += part;
            if done >= frames {
                return Ok(());
            }
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        let request = Request::Close {
            reader: self.reader,
        };
        // The client counts a panic in the drop; one that is gone has dropped its readers.
        self.exchanges.ask(&request, |_, _| ());
    }
}

/// Copies `part` frames of every channel out of `data`, planar, into `buffers` from frame `at`. A channel the plugin
/// gave no buffer for is left out.
fn place(buffers: &mut AudioBuffers<'_>, at: usize, part: usize, data: &[u8]) {
    for channel in 0..buffers.channels() {
        if buffers.is_64_bit() {
            let to = buffers
                .channel_f64(channel)
                .and_then(|to| to.get_mut(at..at + part));
            copy(to, data, channel, part);
        } else {
            let to = buffers
                .channel_f32(channel)
                .and_then(|to| to.get_mut(at..at + part));
            copy(to, data, channel, part);
        }
    }
}

fn copy<T: bytemuck::Pod>(to: Option<&mut [T]>, data: &[u8], channel: usize, part: usize) {
    let bytes = part * size_of::<T>();
    let from = data.get(channel * bytes..(channel + 1) * bytes);
    if let (Some(to), Some(from)) = (to, from) {
        bytemuck::cast_slice_mut::<T, u8>(to).copy_from_slice(from);
    }
}

#[cfg(test)]
mod tests;
