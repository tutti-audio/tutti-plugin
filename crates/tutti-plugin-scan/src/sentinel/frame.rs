//! The frame the sentinel's records and a probe's result are written in.
//!
//! A frame is
//! `magic (4) | build id (8, little endian) | version (1) | length (4, little endian) | payload`,
//! the payload being the value in postcard. Postcard is not self-describing, so a frame names the
//! build that wrote it and a reader of another build refuses it ([`FrameError::BuildMismatch`])
//! instead of misreading it. The format stops at this crate and the probe built from it: nothing
//! here is stored in a cache. There is no checksum: the frames are written whole (a file is
//! replaced by renaming a synced one over it) and read by the build that wrote them.

use std::io;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::FrameError;

/// The frame's first four bytes.
pub(crate) const MAGIC: [u8; 4] = *b"tpw\0";

/// The frame layout this code writes and reads.
const VERSION: u8 = 1;

/// The build that wrote the frame: a hash of the sources of the crates whose records it holds
/// (`build.rs`).
const BUILD_ID: u64 = match u64::from_str_radix(env!("TUTTI_PLUGIN_SCAN_BUILD_ID"), 16) {
    Ok(id) => id,
    Err(_) => panic!("build.rs writes the build id as 16 hex digits"),
};

/// `value` in a frame.
///
/// Fails only for a value postcard cannot write, a path that is not UTF-8 say.
pub(crate) fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let payload = postcard::to_allocvec(value).map_err(io::Error::other)?;
    let length = u32::try_from(payload.len()).map_err(io::Error::other)?;
    let mut frame = Vec::with_capacity(payload.len() + 17);
    frame.extend_from_slice(&MAGIC);
    frame.extend_from_slice(&BUILD_ID.to_le_bytes());
    frame.push(VERSION);
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// The value in `frame`, which must be exactly one frame of this build.
pub(crate) fn decode<T: DeserializeOwned>(frame: &[u8]) -> Result<T, FrameError> {
    let (magic, rest) = frame
        .split_first_chunk::<4>()
        .ok_or(FrameError::Truncated)?;
    if *magic != MAGIC {
        return Err(FrameError::Corrupt);
    }
    let (build, rest) = rest.split_first_chunk::<8>().ok_or(FrameError::Truncated)?;
    let (version, rest) = rest.split_first().ok_or(FrameError::Truncated)?;
    if u64::from_le_bytes(*build) != BUILD_ID || *version != VERSION {
        return Err(FrameError::BuildMismatch);
    }
    let (length, payload) = rest.split_first_chunk::<4>().ok_or(FrameError::Truncated)?;
    let length = usize::try_from(u32::from_le_bytes(*length)).map_err(|_| FrameError::Corrupt)?;
    match payload.len().cmp(&length) {
        std::cmp::Ordering::Less => Err(FrameError::Truncated),
        std::cmp::Ordering::Greater => Err(FrameError::Corrupt),
        std::cmp::Ordering::Equal => postcard::from_bytes(payload).map_err(|_| FrameError::Corrupt),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::Duration;

    use tutti_plugin_db::{
        AttemptId, ClapId, ClassUid, Contents, Crash, FailureKind, FileStamp, Fingerprint, Format,
        Interruption, IoKind, MalformedKind, Note, Observation, PluginFile, PluginId, PluginRecord,
        SearchFolder, Timestamp,
    };

    use super::*;
    use crate::{Attempt, DescribeError, Task};

    fn ts(secs: i64) -> Timestamp {
        Timestamp { secs, nanos: 500 }
    }

    fn file() -> PluginFile {
        let path = PathBuf::from(if cfg!(windows) {
            r"C:\v\a.vst3"
        } else {
            "/v/a.vst3"
        });
        PluginFile {
            load_path: path.with_file_name("b.vst3"),
            format: Format::Vst3,
            folder: SearchFolder {
                path: path.parent().unwrap().to_owned(),
                group: 2,
                index: 3,
            },
            fingerprint: Fingerprint {
                scheme: 1,
                module: FileStamp {
                    size: 4096,
                    modified: Some(ts(7)),
                    changed: None,
                    identity: Some(u64::MAX),
                },
                companions: BTreeMap::from([(
                    "Info.plist".to_owned(),
                    FileStamp {
                        size: 1,
                        modified: None,
                        changed: Some(ts(-3)),
                        identity: None,
                    },
                )]),
            },
            path,
        }
    }

    fn attempt() -> Attempt {
        Attempt {
            id: AttemptId::from([0xab; 16]),
            task: Task::Describe(file()),
            started: ts(1_000),
            alone: true,
            limit: Duration::new(30, 7),
        }
    }

    fn plugin(id: PluginId) -> PluginRecord {
        PluginRecord {
            id,
            name: "naïve ✓".to_owned(),
            vendor: Some("v".to_owned()),
            version: None,
            url: Some("https://example.com".to_owned()),
            description: Some(String::new()),
            tags: vec!["Fx".to_owned(), "Reverb".to_owned()],
            replaces: Vec::new(),
        }
    }

    fn descriptions() -> Vec<Result<Contents, DescribeError>> {
        let observations = vec![Observation {
            attempt: AttemptId::from([1; 16]),
            at: ts(5),
            kind: FailureKind::TimedOut {
                limit: Duration::from_secs(15),
            },
            alone: false,
        }];
        let contents = Contents {
            plugins: vec![
                plugin(PluginId::Clap(
                    ClapId::new("com.example.a".to_owned()).unwrap(),
                )),
                plugin(PluginId::Vst3(ClassUid::from([9; 16]))),
            ],
            factory_flags: 0x18,
            notes: vec![
                Note::Suspect(observations),
                Note::UnloadHung {
                    attempt: AttemptId::from([2; 16]),
                },
                Note::UnloadCrashed {
                    attempt: AttemptId::from([3; 16]),
                },
                Note::Skipped {
                    index: 4,
                    kind: FailureKind::Malformed(MalformedKind::Descriptor),
                    message: "a descriptor that is not text".to_owned(),
                },
            ],
        };
        let mut all = vec![Ok(contents)];
        for kind in [
            FailureKind::Crashed(Crash::Signal(11)),
            FailureKind::Crashed(Crash::Exit(-1)),
            FailureKind::Crashed(Crash::Panic),
            FailureKind::Interrupted(Interruption::Signal(9)),
            FailureKind::Interrupted(Interruption::Unknown),
            FailureKind::Refused,
            FailureKind::SystemRefused,
            FailureKind::Malformed(MalformedKind::DuplicateId),
            FailureKind::Incompatible,
            FailureKind::Io(IoKind::PermissionDenied),
        ] {
            all.push(Err(DescribeError {
                kind,
                message: Some("because".to_owned()),
            }));
        }
        all
    }

    #[test]
    fn an_attempt_survives_the_frame() {
        let frame = encode(&attempt()).unwrap();
        assert_eq!(decode::<Attempt>(&frame), Ok(attempt()));
    }

    #[test]
    fn every_description_survives_the_frame() {
        for described in descriptions() {
            let frame = encode(&described).unwrap();
            assert_eq!(
                decode::<Result<Contents, DescribeError>>(&frame),
                Ok(described)
            );
        }
    }

    #[test]
    fn the_frame_starts_with_its_layout() {
        let frame = encode(&attempt()).unwrap();
        assert_eq!(&frame[..4], b"tpw\0");
        assert_eq!(frame[12], VERSION);
        let length = u32::from_le_bytes(frame[13..17].try_into().unwrap());
        assert_eq!(usize::try_from(length).unwrap(), frame.len() - 17);
    }

    #[test]
    fn a_frame_of_another_build_is_refused_not_read() {
        let mut frame = encode(&attempt()).unwrap();
        frame[4] ^= 1;
        assert_eq!(decode::<Attempt>(&frame), Err(FrameError::BuildMismatch));
        let mut frame = encode(&attempt()).unwrap();
        frame[12] = VERSION + 1;
        assert_eq!(decode::<Attempt>(&frame), Err(FrameError::BuildMismatch));
    }

    #[test]
    fn a_frame_that_ends_early_is_truncated_at_every_length() {
        let frame = encode(&attempt()).unwrap();
        for length in 0..frame.len() {
            assert_eq!(
                decode::<Attempt>(&frame[..length]),
                Err(FrameError::Truncated),
                "{length}"
            );
        }
    }

    #[test]
    fn what_is_not_a_frame_is_corrupt() {
        assert_eq!(
            decode::<Attempt>(b"not a frame at all"),
            Err(FrameError::Corrupt)
        );
        let mut longer = encode(&attempt()).unwrap();
        longer.push(0);
        assert_eq!(decode::<Attempt>(&longer), Err(FrameError::Corrupt));
        // A frame of this build whose payload is another record's.
        let frame = encode(&descriptions()[0]).unwrap();
        assert_eq!(decode::<Attempt>(&frame), Err(FrameError::Corrupt));
        // A payload that does not decode, in a frame that says how long it is.
        let mut garbled = encode(&attempt()).unwrap();
        garbled.splice(17.., [0xff; 3]);
        let length = u32::try_from(garbled.len() - 17).unwrap();
        garbled[13..17].copy_from_slice(&length.to_le_bytes());
        assert_eq!(decode::<Attempt>(&garbled), Err(FrameError::Corrupt));
    }

    #[test]
    fn a_path_that_postcard_cannot_write_is_an_error_not_a_panic() {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let mut bad = attempt();
            let mut file = file();
            file.path = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 0xff, 0xfe]));
            bad.task = Task::Describe(file);
            assert!(encode(&bad).is_err());
        }
    }
}
