//! The mounts connection: the host's requests to guest PID 1 on `ports::MOUNTS`, one frame each way.
//!
//! A frame is a kind byte at offset 0, then its fields in order: a choice is one byte, and text
//! is a little-endian `u16` length followed by that many bytes of UTF-8.

use std::fmt;

use crate::codec::{Cursor, put_text};

/// virtiofs's tag field is 36 bytes.
const MAX_TAG: usize = 36;
const MAX_NAME: usize = 255;
const MARK_DIGITS: usize = 32;

const MOUNT: u8 = 0;
const UNMOUNT: u8 = 1;
const VACATED: u8 = 2;

const DONE: u8 = 0;
const BUSY: u8 = 1;
const FAILED: u8 = 2;
const IN_DOUBT: u8 = 3;

/// The virtiofs tag the host exposed a folder under.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tag(String);

/// A folder's name under `/work`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FolderName(String);

/// The idle share's mark, fresh each boot.
#[derive(Clone, PartialEq, Eq)]
pub struct IdleMark(String);

/// Never prints the mark: a guest process that learns it could fake `Vacated`.
impl fmt::Debug for IdleMark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IdleMark(…)")
    }
}

impl Tag {
    /// # Errors
    /// Refuses text that is empty, over 36 bytes, or holds `/` or NUL, quoting it.
    pub fn new(text: String) -> Result<Self, String> {
        admit(
            text,
            tag_flaw,
            Self,
            "virtiofs tag",
            format_args!(
                "a tag is 1 to {MAX_TAG} bytes with no `/` and no NUL: a word the host and guest \
                 agree on, not a path"
            ),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FolderName {
    /// # Errors
    /// Refuses text that is not one path component of at most 255 bytes, quoting it.
    pub fn new(text: String) -> Result<Self, String> {
        admit(
            text,
            name_flaw,
            Self,
            "folder name",
            format_args!(
                "a folder name is one path component: 1 to {MAX_NAME} bytes of UTF-8, not `.` or \
                 `..`, with no `/` and no control character"
            ),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl IdleMark {
    /// # Errors
    /// Refuses text that is not 32 lowercase hexadecimal digits, quoting it.
    pub fn new(text: String) -> Result<Self, String> {
        admit(
            text,
            mark_flaw,
            Self,
            "idle mark",
            format_args!("the idle mark is {MARK_DIGITS} lowercase hexadecimal digits"),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn admit<T>(
    text: String,
    flaw: fn(&str) -> Option<String>,
    make: fn(String) -> T,
    what: &str,
    rule: fmt::Arguments<'_>,
) -> Result<T, String> {
    match flaw(&text) {
        None => Ok(make(text)),
        Some(flaw) => Err(format!("the {what} {text:?} {flaw}; {rule}")),
    }
}

fn tag_flaw(text: &str) -> Option<String> {
    if text.is_empty() {
        Some("is empty".to_owned())
    } else if text.len() > MAX_TAG {
        Some(format!("is {} bytes long", text.len()))
    } else if text.contains('/') {
        Some("contains `/`".to_owned())
    } else if text.contains('\0') {
        Some("contains NUL".to_owned())
    } else {
        None
    }
}

fn name_flaw(text: &str) -> Option<String> {
    if text.is_empty() {
        Some("is empty".to_owned())
    } else if matches!(text, "." | "..") {
        Some("names a directory step, not a folder".to_owned())
    } else if text.len() > MAX_NAME {
        Some(format!("is {} bytes long", text.len()))
    } else if text.contains('/') {
        Some("contains `/`".to_owned())
    } else {
        text.chars()
            .find(|c| c.is_control())
            .map(|c| format!("contains the control character {c:?}"))
    }
}

fn mark_flaw(text: &str) -> Option<String> {
    if text.len() == MARK_DIGITS {
        text.chars()
            .find(|c| !matches!(c, '0'..='9' | 'a'..='f'))
            .map(|c| format!("contains {c:?}"))
    } else {
        Some(format!("is {} bytes long", text.len()))
    }
}

/// What an unmount does to the commands under `ral-exec` — detached ones and
/// sessions' remnants — which may hold the folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Survivors {
    /// Leave them running; if they hold the folder, the reply is `Busy`.
    Spare,
    /// Stop every one of them, whether it holds the folder or not.
    Stop,
}

impl Survivors {
    const fn byte(self) -> u8 {
        match self {
            Self::Spare => 0,
            Self::Stop => 1,
        }
    }

    const fn of(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Spare),
            1 => Some(Self::Stop),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// With `idle` (VZ), the staged mount must not show the mark.
    Mount {
        tag: Tag,
        name: FolderName,
        read_only: bool,
        idle: Option<IdleMark>,
    },
    Unmount {
        name: FolderName,
        survivors: Survivors,
    },
    /// After a withdrawal (VZ): `tag` must no longer serve a folder.
    Vacated { tag: Tag, idle: IdleMark },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Done,
    /// Survivors may hold the folder; nothing changed.
    Busy(String),
    /// Nothing changed.
    Failed(String),
    /// The guest's state is unknown; PID 1 powers off after replying.
    InDoubt(String),
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut frame = Vec::new();
        match self {
            Self::Mount {
                tag,
                name,
                read_only,
                idle,
            } => {
                frame.push(MOUNT);
                put_text(&mut frame, tag.as_str());
                put_text(&mut frame, name.as_str());
                frame.push(u8::from(*read_only));
                frame.push(u8::from(idle.is_some()));
                if let Some(mark) = idle {
                    put_text(&mut frame, mark.as_str());
                }
            }
            Self::Unmount { name, survivors } => {
                frame.push(UNMOUNT);
                put_text(&mut frame, name.as_str());
                frame.push(survivors.byte());
            }
            Self::Vacated { tag, idle } => {
                frame.push(VACATED);
                put_text(&mut frame, tag.as_str());
                put_text(&mut frame, idle.as_str());
            }
        }
        frame
    }

    /// # Errors
    /// Refuses a malformed frame, naming the field and its byte offset.
    pub fn decode(frame: &[u8]) -> Result<Self, String> {
        let mut cursor = Cursor::new("mounts", "request", frame);
        let request = match cursor.byte("kind")? {
            MOUNT => Self::Mount {
                tag: cursor.typed("tag", Tag::new)?,
                name: cursor.typed("name", FolderName::new)?,
                read_only: cursor.flag("read_only")?,
                idle: cursor
                    .flag("idle")?
                    .then(|| cursor.typed("idle", IdleMark::new))
                    .transpose()?,
            },
            UNMOUNT => Self::Unmount {
                name: cursor.typed("name", FolderName::new)?,
                survivors: cursor.pick("survivors", "0 (Spare) or 1 (Stop)", Survivors::of)?,
            },
            VACATED => Self::Vacated {
                tag: cursor.typed("tag", Tag::new)?,
                idle: cursor.typed("idle", IdleMark::new)?,
            },
            other => {
                return Err(cursor.bad(
                    0,
                    "kind",
                    format_args!("is {other}, not 0 (Mount), 1 (Unmount) or 2 (Vacated)"),
                ));
            }
        };
        cursor.end(request)
    }
}

impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        let (kind, text) = match self {
            Self::Done => (DONE, None),
            Self::Busy(text) => (BUSY, Some(text)),
            Self::Failed(text) => (FAILED, Some(text)),
            Self::InDoubt(text) => (IN_DOUBT, Some(text)),
        };
        let mut frame = vec![kind];
        if let Some(text) = text {
            put_text(&mut frame, text);
        }
        frame
    }

    /// # Errors
    /// Refuses a malformed frame, naming the field and its byte offset.
    pub fn decode(frame: &[u8]) -> Result<Self, String> {
        let mut cursor = Cursor::new("mounts", "reply", frame);
        let reply = match cursor.byte("kind")? {
            DONE => Self::Done,
            BUSY => Self::Busy(cursor.text("text")?.to_owned()),
            FAILED => Self::Failed(cursor.text("text")?.to_owned()),
            IN_DOUBT => Self::InDoubt(cursor.text("text")?.to_owned()),
            other => {
                return Err(cursor.bad(
                    0,
                    "kind",
                    format_args!("is {other}, not 0 (Done), 1 (Busy), 2 (Failed) or 3 (InDoubt)"),
                ));
            }
        };
        cursor.end(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::MAX_TEXT;
    use crate::packet::LIMIT;

    fn tag(text: &str) -> Tag {
        Tag::new(text.to_owned()).unwrap()
    }

    fn name(text: &str) -> FolderName {
        FolderName::new(text.to_owned()).unwrap()
    }

    fn mark() -> IdleMark {
        IdleMark::new("0123456789abcdef0123456789abcdef".to_owned()).unwrap()
    }

    fn unmount() -> Request {
        Request::Unmount {
            name: name("ab"),
            survivors: Survivors::Stop,
        }
    }

    fn vacated() -> Request {
        Request::Vacated {
            tag: tag("s3"),
            idle: mark(),
        }
    }

    #[test]
    fn every_message_round_trips() {
        let mount = |read_only, idle| Request::Mount {
            tag: tag("s0"),
            name: name("Café notes"),
            read_only,
            idle,
        };
        let spare = Request::Unmount {
            name: name("ab"),
            survivors: Survivors::Spare,
        };
        for request in [
            mount(false, Some(mark())),
            mount(true, None),
            unmount(),
            spare,
            vacated(),
        ] {
            assert_eq!(Request::decode(&request.encode()), Ok(request));
        }
        for reply in [
            Reply::Done,
            Reply::Busy("x".repeat(MAX_TEXT)),
            Reply::Failed(String::new()),
            Reply::InDoubt("umount2(/work/project): EIO".to_owned()),
        ] {
            assert_eq!(Reply::decode(&reply.encode()), Ok(reply));
        }
    }

    #[test]
    fn the_frame_layout_is_a_kind_then_little_endian_lengths() {
        assert_eq!(unmount().encode(), [UNMOUNT, 2, 0, b'a', b'b', 1]);
        assert_eq!(Reply::Failed("x".to_owned()).encode(), [FAILED, 1, 0, b'x']);
    }

    #[test]
    fn the_largest_frames_fit_the_mtu() {
        let mount = Request::Mount {
            tag: tag(&"t".repeat(MAX_TAG)),
            name: name(&"n".repeat(MAX_NAME)),
            read_only: true,
            idle: Some(mark()),
        };
        let reply = Reply::InDoubt("x".repeat(10 * MAX_TEXT));
        for frame in [mount.encode(), reply.encode()] {
            assert!(frame.len() <= LIMIT, "{} bytes", frame.len());
        }
    }

    #[test]
    fn over_long_text_is_cut_at_a_character_boundary() {
        let text = "é".repeat(MAX_TEXT);
        let Ok(Reply::Failed(received)) = Reply::decode(&Reply::Failed(text.clone()).encode())
        else {
            panic!("an over-long reply must still encode and decode");
        };
        assert!(received.len() <= MAX_TEXT, "{} bytes", received.len());
        let kept = received.strip_suffix('…').expect("a cut is marked");
        assert!(text.starts_with(kept));
    }

    #[test]
    fn a_malformed_frame_is_refused_by_its_field_and_offset() {
        let mount = Request::Mount {
            tag: tag("s0"),
            name: name("ab"),
            read_only: false,
            idle: None,
        };
        let with = |request: &Request, at: usize, byte| {
            let mut frame = request.encode();
            frame[at] = byte;
            frame
        };
        for (frame, at, says) in [
            (vec![9], 0, "`kind` is 9"),
            (with(&unmount(), 5, 2), 5, "`survivors` is 2"),
            (with(&mount, 9, 2), 9, "`read_only` is 2"),
            (with(&mount, 10, 7), 10, "`idle` is 7"),
            (vec![VACATED, 3, 0, b'a', b'/', b'b'], 1, "`tag` is refused"),
        ] {
            let refusal = Request::decode(&frame).unwrap_err();
            let named = refusal.contains(&format!("byte {at}")) && refusal.contains(says);
            assert!(named, "{says}: {refusal}");
        }
        let [low, high] = u16::try_from(MAX_TEXT + 1).unwrap().to_le_bytes();
        for (frame, at, says) in [
            (vec![9], 0, "`kind` is 9"),
            (vec![], 0, "`kind`"),
            (
                [Reply::Done.encode(), vec![0]].concat(),
                1,
                "the frame is 2 bytes long",
            ),
            (vec![BUSY, 3, 0, b'o', b'k', 0xff], 5, "`text` is not UTF-8"),
            (vec![FAILED, low, high], 1, "over the 1024-byte limit"),
        ] {
            let refusal = Reply::decode(&frame).unwrap_err();
            let named = refusal.contains(&format!("byte {at}")) && refusal.contains(says);
            assert!(named, "{says}: {refusal}");
        }
        let whole = vacated().encode();
        for len in 1..whole.len() {
            let refusal = Request::decode(&whole[..len]).unwrap_err();
            assert!(refusal.contains("frame ends"), "{len}: {refusal}");
        }
    }

    #[test]
    fn a_name_that_is_no_plain_word_is_refused_by_its_rule() {
        type Checked = fn(String) -> Option<String>;
        const TAG: Checked = |text| Tag::new(text).err();
        const NAME: Checked = |text| FolderName::new(text).err();
        const MARK: Checked = |text| IdleMark::new(text).err();
        let upper = "0123456789ABCDEF0123456789abcdef";
        for (check, text, rule) in [
            (TAG, "", "is empty"),
            (TAG, &*"t".repeat(MAX_TAG + 1), "is 37 bytes long"),
            (TAG, "/work", "contains `/`"),
            (TAG, "s\0", "contains NUL"),
            (NAME, "", "is empty"),
            (NAME, ".", "directory step"),
            (NAME, "..", "directory step"),
            (NAME, &"n".repeat(MAX_NAME + 1), "is 256 bytes long"),
            (NAME, "a/b", "contains `/`"),
            (NAME, "a\0b", "control character '\\0'"),
            (NAME, "a\nb", "control character '\\n'"),
            (MARK, "abc", "is 3 bytes long"),
            (MARK, upper, "contains 'A'"),
        ] {
            let refusal = check(text.to_owned()).expect(rule);
            assert!(refusal.contains(&format!("{text:?}")), "{refusal}");
            assert!(refusal.contains(rule), "{refusal}");
        }
        assert_eq!(TAG("t".repeat(MAX_TAG)), None);
        assert_eq!(NAME("é".repeat(MAX_NAME / 2)), None);
    }
}
