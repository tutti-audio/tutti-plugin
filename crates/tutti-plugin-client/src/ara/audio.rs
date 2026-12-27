//! The app's audio, read for a document's plugins: threads of the client's own, each answering one
//! exchange in which the server asks.
//!
//! A thread ends when the server drops its end of the exchange (the document is gone there) or the
//! server process ends. It keeps no handle on the server.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread;

use tutti_ara::tutti_units::Samples;
use tutti_ara::{
    AudioAccess, AudioBuffers, AudioReader, Error, ErrorKind, ReadError, ReaderFormat,
};
use tutti_ipc_channel::OwnedHandle;
use tutti_ipc_exchange::{DisconnectHandle, Responder};
use tutti_rt_lock::Mutex;

use super::mailbox::Mailbox;
use crate::connection::Connection;
use tutti_plugin_wire::audio::{DATA, HEADER, REQUEST, Request, Tag, frame_bytes, layout};

/// The threads of a document that the server has not yet said it made: dropped, it ends them.
pub(super) struct Starting {
    stops: Vec<DisconnectHandle>,
}

impl Starting {
    /// The server has the exchanges: the threads end when it drops them.
    pub(super) fn started(mut self) {
        self.stops.clear();
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.stops.iter().for_each(DisconnectHandle::disconnect);
    }
}

/// Starts `threads` threads that answer for `access`. The handles are the server's ends of their
/// exchanges, to go with the request that makes the document.
pub(super) fn start(
    connection: &Connection,
    threads: usize,
    access: &Arc<dyn AudioAccess>,
    mailbox: &Arc<Mutex<Mailbox>>,
) -> Result<(Vec<OwnedHandle>, Starting), Error> {
    let failed = |what: &str| {
        let what = format!("create the document controller: {what}");
        Error::new(ErrorKind::Io, what)
    };
    let readers = Arc::default();
    let mut handles = Vec::new();
    let mut starting = Starting { stops: Vec::new() };
    for _ in 0..threads {
        let layout = layout().map_err(|_| failed("no layout for the audio's exchange"))?;
        let (responder, peer) =
            Responder::create(layout).map_err(|_| failed("no shared memory for the audio"))?;
        handles.extend(Vec::from(peer));
        let stop = responder.disconnect_handle();
        let alive = Arc::new(());
        connection.disconnect_at_exit(responder.disconnect_handle(), Arc::downgrade(&alive));
        let served = Served {
            access: Arc::clone(access),
            readers: Arc::clone(&readers),
            mailbox: Arc::clone(mailbox),
        };
        // Not joined: it ends by itself, and no drop waits for a read of the app's.
        thread::Builder::new()
            .name("tp-ara-audio".to_owned())
            .spawn(move || {
                served.serve(responder);
                drop(alive);
            })
            .map_err(|_| failed("no thread to read the audio"))?;
        starting.stops.push(stop);
    }
    Ok((handles, starting))
}

/// One reader of the app's.
struct Reader {
    reader: Box<dyn AudioReader>,
    format: ReaderFormat,
}

/// A document's readers, by the server's numbers, for all of its threads.
type Readers = Arc<Mutex<HashMap<u64, Arc<Mutex<Reader>>>>>;

/// What one thread answers with.
struct Served {
    access: Arc<dyn AudioAccess>,
    readers: Readers,
    mailbox: Arc<Mutex<Mailbox>>,
}

impl Served {
    /// Answers the requests of `responder` until the other end is gone.
    fn serve(&self, mut responder: Responder) {
        let mut request = [0; REQUEST];
        let mut reply = vec![0; HEADER + DATA];
        // Of `f64`, so that it is aligned for either width.
        let mut samples = vec![0.0_f64; DATA / size_of::<f64>()];
        while let Ok(received) = responder.recv(&mut request) {
            let asked = request.get(..received.len).unwrap_or_default();
            let len = self.answer(asked, &mut samples, &mut reply);
            // A server that is gone takes no reply, and the next receive says so.
            let _ = responder.reply(received.seq, reply.get(..len).unwrap_or_default());
        }
        // No plugin reads these any more. They are dropped with no lock taken.
        let left = std::mem::take(&mut *self.readers.lock());
        left.into_values().for_each(|reader| self.close(reader));
    }

    /// Does what `request` asks, writes the reply into `reply` and gives its length.
    fn answer(&self, request: &[u8], samples: &mut [f64], reply: &mut [u8]) -> usize {
        let Ok(request) = tutti_plugin_wire::decode::<Request>(request) else {
            return failed(reply, &ReadError::new("a request that cannot be read"));
        };
        match request {
            Request::Open {
                reader,
                source,
                format,
            } => self.open(reader, source, format, reply),
            Request::Read {
                reader,
                position,
                frames,
            } => self.read(reader, position, frames as usize, samples, reply),
            Request::Close { reader } => {
                let closed = self.readers.lock().remove(&reader);
                if let Some(closed) = closed {
                    self.close(closed);
                }
                tagged(reply, Tag::Done, 0)
            }
        }
    }

    fn open(
        &self,
        reader: u64,
        source: tutti_ara::AudioSourceId,
        format: ReaderFormat,
        reply: &mut [u8],
    ) -> usize {
        // A reader's channel count is a byte in ARA.
        if format.channels.count() > usize::from(u8::MAX) {
            return failed(reply, &ReadError::new("a reader of too many channels"));
        }
        let opened = catch_unwind(AssertUnwindSafe(|| self.access.open(source, format)));
        match opened {
            Ok(Ok(opened)) => {
                let opened = Reader {
                    reader: opened,
                    format,
                };
                let replaced = self
                    .readers
                    .lock()
                    .insert(reader, Arc::new(Mutex::new(opened)));
                if let Some(replaced) = replaced {
                    self.close(replaced);
                }
                tagged(reply, Tag::Done, 0)
            }
            Ok(Err(error)) => failed(reply, &error),
            Err(_) => tagged(reply, Tag::Panicked, 0),
        }
    }

    fn read(
        &self,
        reader: u64,
        position: i64,
        frames: usize,
        samples: &mut [f64],
        reply: &mut [u8],
    ) -> usize {
        let Some(found) = self.readers.lock().get(&reader).cloned() else {
            return failed(
                reply,
                &ReadError::new("a read of a reader that is not open"),
            );
        };
        let mut found = found.lock();
        let channels = found.format.channels;
        let is_64_bit = found.format.is_64_bit;
        let bytes = frame_bytes(channels, is_64_bit).checked_mul(frames);
        let Some(bytes) = bytes.filter(|&bytes| bytes <= DATA) else {
            return failed(reply, &ReadError::new("a read longer than a reply"));
        };
        let channels = channels.count();
        let buffers = if is_64_bit {
            AudioBuffers::from_f64(Samples::new(frames), planes(samples, channels, frames))
        } else {
            let samples: &mut [f32] = bytemuck::cast_slice_mut(samples);
            AudioBuffers::from_f32(Samples::new(frames), planes(samples, channels, frames))
        };
        let Ok(mut buffers) = buffers else {
            return failed(reply, &ReadError::new("a read with no buffers"));
        };
        let position = tutti_units::FrameOffset::new(position);
        let read = catch_unwind(AssertUnwindSafe(|| {
            found.reader.read(position, &mut buffers)
        }));
        drop(buffers);
        match read {
            Ok(Ok(())) => {
                let samples: &[u8] = bytemuck::cast_slice(samples);
                let data = reply.get_mut(HEADER..HEADER + bytes);
                if let (Some(data), Some(read)) = (data, samples.get(..bytes)) {
                    data.copy_from_slice(read);
                }
                tagged(reply, Tag::Done, bytes)
            }
            Ok(Err(error)) => failed(reply, &error),
            Err(_) => tagged(reply, Tag::Panicked, 0),
        }
    }

    /// Drops a reader; a panic of the app's in it is counted.
    fn close(&self, reader: Arc<Mutex<Reader>>) {
        if catch_unwind(AssertUnwindSafe(|| drop(reader))).is_err() {
            self.mailbox.lock().panics += 1;
        }
    }
}

/// `channels` buffers of `frames` samples, one after another in `samples`.
fn planes<T>(samples: &mut [T], channels: usize, frames: usize) -> impl Iterator<Item = &mut [T]> {
    let mut rest = samples;
    (0..channels).map(move |_| {
        let taken = std::mem::take(&mut rest);
        let (plane, after) = taken.split_at_mut(frames.min(taken.len()));
        rest = after;
        plane
    })
}

/// A reply that is `tag` and `len` bytes of data, already in place.
fn tagged(reply: &mut [u8], tag: Tag, len: usize) -> usize {
    if let Some(header) = reply.get_mut(..HEADER) {
        header.fill(0);
        if let Some(first) = header.first_mut() {
            *first = tag as u8;
        }
    }
    HEADER + len
}

/// A reply that says `error`, as far as a reply can.
fn failed(reply: &mut [u8], error: &ReadError) -> usize {
    let mut bytes = postcard::to_stdvec(error).unwrap_or_default();
    if bytes.len() > DATA {
        let short = ReadError::new("the app's error is longer than a reply");
        bytes = postcard::to_stdvec(&short).unwrap_or_default();
    }
    if let Some(data) = reply.get_mut(HEADER..HEADER + bytes.len()) {
        data.copy_from_slice(&bytes);
    }
    tagged(reply, Tag::Failed, bytes.len())
}

#[cfg(test)]
mod tests;
