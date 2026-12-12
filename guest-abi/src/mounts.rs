//! The mounts wire: the host's requests to guest PID 1 on `ports::MOUNTS`, one frame each way.
//!
//! A frame is a kind byte at offset 0, then its fields in order: a choice is one byte, and text
//! is a little-endian `u16` length followed by that many bytes of UTF-8.

use std::fmt;

/// Local truncation is UTF-8-safe; received excess is refused.
pub const MAX_TEXT: usize = 1024;

const _: () = assert!(MAX_TEXT <= u16::MAX as usize);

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
pub struct Mark(String);

/// Never prints the mark: a guest process that learns it could fake `Vacated`.
impl fmt::Debug for Mark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Mark(…)")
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

impl Mark {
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
        idle: Option<Mark>,
    },
    Unmount {
        name: FolderName,
        survivors: Survivors,
    },
    /// After a withdrawal (VZ): `tag` must no longer serve a folder.
    Vacated { tag: Tag, idle: Mark },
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
        let mut cursor = Cursor::new("request", frame);
        let request = match cursor.byte("kind")? {
            MOUNT => Self::Mount {
                tag: cursor.typed("tag", Tag::new)?,
                name: cursor.typed("name", FolderName::new)?,
                read_only: cursor.flag("read_only")?,
                idle: cursor
                    .flag("idle")?
                    .then(|| cursor.typed("idle", Mark::new))
                    .transpose()?,
            },
            UNMOUNT => Self::Unmount {
                name: cursor.typed("name", FolderName::new)?,
                survivors: cursor.pick("survivors", "0 (Spare) or 1 (Stop)", Survivors::of)?,
            },
            VACATED => Self::Vacated {
                tag: cursor.typed("tag", Tag::new)?,
                idle: cursor.typed("idle", Mark::new)?,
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
        let mut cursor = Cursor::new("reply", frame);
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

/// Text over `MAX_TEXT` bytes is cut at a character boundary and marked with `…`.
fn put_text(frame: &mut Vec<u8>, text: &str) {
    const CUT: &str = "…";
    let (kept, cut) = if text.len() <= MAX_TEXT {
        (text, "")
    } else {
        (&text[..text.floor_char_boundary(MAX_TEXT - CUT.len())], CUT)
    };
    let len = u16::try_from(kept.len() + cut.len())
        .expect("kept text is at most MAX_TEXT bytes, which fits a u16");
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(kept.as_bytes());
    frame.extend_from_slice(cut.as_bytes());
}

/// Reads a frame front to back.
struct Cursor<'a> {
    what: &'static str,
    len: usize,
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    const fn new(what: &'static str, frame: &'a [u8]) -> Self {
        Self {
            what,
            len: frame.len(),
            rest: frame,
        }
    }

    const fn at(&self) -> usize {
        self.len - self.rest.len()
    }

    fn refuse(&self, at: usize, why: impl fmt::Display) -> String {
        format!("the mounts {} is malformed at byte {at}: {why}", self.what)
    }

    fn bad(&self, at: usize, field: &str, why: impl fmt::Display) -> String {
        self.refuse(at, format_args!("`{field}` {why}"))
    }

    fn short(&self, field: &str) -> String {
        self.bad(
            self.at(),
            field,
            format_args!("is cut short: the frame ends at byte {}", self.len),
        )
    }

    fn array<const N: usize>(&mut self, field: &str) -> Result<[u8; N], String> {
        let (head, rest) = self
            .rest
            .split_first_chunk::<N>()
            .ok_or_else(|| self.short(field))?;
        self.rest = rest;
        Ok(*head)
    }

    fn slice(&mut self, field: &str, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self
            .rest
            .split_at_checked(n)
            .ok_or_else(|| self.short(field))?;
        self.rest = rest;
        Ok(head)
    }

    fn byte(&mut self, field: &str) -> Result<u8, String> {
        self.array(field).map(|[byte]| byte)
    }

    fn pick<T>(
        &mut self,
        field: &str,
        known: &str,
        value: impl FnOnce(u8) -> Option<T>,
    ) -> Result<T, String> {
        let at = self.at();
        let byte = self.byte(field)?;
        value(byte).ok_or_else(|| self.bad(at, field, format_args!("is {byte}, not {known}")))
    }

    fn flag(&mut self, field: &str) -> Result<bool, String> {
        self.pick(field, "0 (no) or 1 (yes)", |byte| match byte {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        })
    }

    fn text(&mut self, field: &str) -> Result<&'a str, String> {
        let at = self.at();
        let len = usize::from(u16::from_le_bytes(self.array(field)?));
        if len > MAX_TEXT {
            return Err(self.bad(
                at,
                field,
                format_args!("declares {len} bytes of text, over the {MAX_TEXT}-byte limit"),
            ));
        }
        let start = self.at();
        let bytes = self.slice(field, len)?;
        str::from_utf8(bytes)
            .map_err(|err| self.bad(start + err.valid_up_to(), field, "is not UTF-8 from here"))
    }

    fn typed<T>(
        &mut self,
        field: &str,
        make: fn(String) -> Result<T, String>,
    ) -> Result<T, String> {
        let at = self.at();
        let text = self.text(field)?;
        make(text.to_owned()).map_err(|why| self.bad(at, field, format_args!("is refused: {why}")))
    }

    fn end<T>(self, value: T) -> Result<T, String> {
        if self.rest.is_empty() {
            Ok(value)
        } else {
            Err(self.refuse(
                self.at(),
                format_args!(
                    "a complete {} ends here, but the frame is {} bytes long",
                    self.what, self.len
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::MTU;

    fn tag(text: &str) -> Tag {
        Tag::new(text.to_owned()).unwrap()
    }

    fn name(text: &str) -> FolderName {
        FolderName::new(text.to_owned()).unwrap()
    }

    fn mark() -> Mark {
        Mark::new("0123456789abcdef0123456789abcdef".to_owned()).unwrap()
    }

    fn requests() -> [Request; 5] {
        [
            Request::Mount {
                tag: tag("s0"),
                name: name("project"),
                read_only: false,
                idle: Some(mark()),
            },
            Request::Mount {
                tag: tag("s7"),
                name: name("Café notes"),
                read_only: true,
                idle: None,
            },
            Request::Unmount {
                name: name("project"),
                survivors: Survivors::Spare,
            },
            Request::Unmount {
                name: name("project"),
                survivors: Survivors::Stop,
            },
            Request::Vacated {
                tag: tag("s3"),
                idle: mark(),
            },
        ]
    }

    fn replies() -> [Reply; 4] {
        [
            Reply::Done,
            Reply::Busy("pid 412: sleep 600".to_owned()),
            Reply::Failed(String::new()),
            Reply::InDoubt("umount2(/work/project): EIO".to_owned()),
        ]
    }

    #[test]
    fn every_request_round_trips() {
        for request in requests() {
            assert_eq!(Request::decode(&request.encode()), Ok(request));
        }
    }

    #[test]
    fn every_reply_round_trips() {
        for reply in replies() {
            assert_eq!(Reply::decode(&reply.encode()), Ok(reply));
        }
    }

    #[test]
    fn the_wire_layout_is_a_kind_then_little_endian_lengths() {
        let request = Request::Unmount {
            name: name("ab"),
            survivors: Survivors::Stop,
        };
        assert_eq!(request.encode(), [UNMOUNT, 2, 0, b'a', b'b', 1]);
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
        let vacated = Request::Vacated {
            tag: tag(&"t".repeat(MAX_TAG)),
            idle: mark(),
        };
        let unmount = Request::Unmount {
            name: name(&"n".repeat(MAX_NAME)),
            survivors: Survivors::Stop,
        };
        let long = "x".repeat(10 * MAX_TEXT);
        let frames = [mount.encode(), vacated.encode(), unmount.encode()]
            .into_iter()
            .chain(
                [Reply::Busy, Reply::Failed, Reply::InDoubt]
                    .map(|reply| reply(long.clone()).encode()),
            );
        for frame in frames {
            assert!(frame.len() <= MTU, "{} bytes", frame.len());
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
    fn text_of_exactly_max_text_is_kept_whole() {
        let reply = Reply::Busy("x".repeat(MAX_TEXT));
        assert_eq!(Reply::decode(&reply.encode()), Ok(reply));
    }

    #[test]
    fn bad_discriminants_are_refused_with_their_field_and_offset() {
        let kind = Request::decode(&[9]).unwrap_err();
        assert!(
            kind.contains("byte 0") && kind.contains("`kind` is 9"),
            "{kind}"
        );

        let kind = Reply::decode(&[9]).unwrap_err();
        assert!(
            kind.contains("byte 0") && kind.contains("`kind` is 9"),
            "{kind}"
        );

        let mut unmount = Request::Unmount {
            name: name("ab"),
            survivors: Survivors::Stop,
        }
        .encode();
        unmount[5] = 2;
        let survivors = Request::decode(&unmount).unwrap_err();
        assert!(
            survivors.contains("byte 5") && survivors.contains("`survivors` is 2"),
            "{survivors}"
        );

        let mut mount = Request::Mount {
            tag: tag("s0"),
            name: name("ab"),
            read_only: false,
            idle: None,
        }
        .encode();
        mount[9] = 2;
        let read_only = Request::decode(&mount).unwrap_err();
        assert!(
            read_only.contains("byte 9") && read_only.contains("`read_only` is 2"),
            "{read_only}"
        );
        mount[9] = 0;
        mount[10] = 7;
        let idle = Request::decode(&mount).unwrap_err();
        assert!(
            idle.contains("byte 10") && idle.contains("`idle` is 7"),
            "{idle}"
        );
    }

    #[test]
    fn short_input_is_refused() {
        let empty = Reply::decode(&[]).unwrap_err();
        assert!(
            empty.contains("byte 0") && empty.contains("`kind`"),
            "{empty}"
        );

        let frame = Request::Vacated {
            tag: tag("s3"),
            idle: mark(),
        }
        .encode();
        for len in 1..frame.len() {
            let err = Request::decode(&frame[..len]).unwrap_err();
            assert!(err.contains("frame ends"), "{len}: {err}");
        }
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut frame = Reply::Done.encode();
        frame.push(0);
        let err = Reply::decode(&frame).unwrap_err();
        assert!(
            err.contains("byte 1") && err.contains("the frame is 2 bytes long"),
            "{err}"
        );
    }

    #[test]
    fn invalid_utf8_is_refused_at_the_offending_byte() {
        let err = Reply::decode(&[BUSY, 3, 0, b'o', b'k', 0xff]).unwrap_err();
        assert!(
            err.contains("byte 5") && err.contains("`text` is not UTF-8"),
            "{err}"
        );
    }

    #[test]
    fn oversize_text_is_refused_before_it_is_read() {
        let len = u16::try_from(MAX_TEXT + 1).unwrap().to_le_bytes();
        let err = Reply::decode(&[FAILED, len[0], len[1]]).unwrap_err();
        assert!(
            err.contains("byte 1") && err.contains("over the 1024-byte limit"),
            "{err}"
        );
    }

    #[test]
    fn a_field_its_constructor_refuses_is_named_with_its_offset() {
        let err = Request::decode(&[VACATED, 3, 0, b'a', b'/', b'b']).unwrap_err();
        assert!(
            err.contains("byte 1") && err.contains("`tag` is refused") && err.contains("\"a/b\""),
            "{err}"
        );
    }

    #[test]
    fn tags_are_short_pathless_words() {
        assert!(Tag::new("t".repeat(MAX_TAG)).is_ok());
        for (text, rule) in [
            (String::new(), "is empty"),
            ("t".repeat(MAX_TAG + 1), "is 37 bytes long"),
            ("/work".to_owned(), "contains `/`"),
            ("s\0".to_owned(), "contains NUL"),
        ] {
            let err = Tag::new(text.clone()).unwrap_err();
            assert!(
                err.contains(&format!("{text:?}")) && err.contains(rule),
                "{err}"
            );
        }
    }

    #[test]
    fn folder_names_are_one_path_component() {
        assert!(FolderName::new("é".repeat(MAX_NAME / 2)).is_ok());
        for (text, rule) in [
            (String::new(), "is empty"),
            (".".to_owned(), "directory step"),
            ("..".to_owned(), "directory step"),
            ("n".repeat(MAX_NAME + 1), "is 256 bytes long"),
            ("a/b".to_owned(), "contains `/`"),
            ("a\0b".to_owned(), "control character '\\0'"),
            ("a\nb".to_owned(), "control character '\\n'"),
        ] {
            let err = FolderName::new(text.clone()).unwrap_err();
            assert!(
                err.contains(&format!("{text:?}")) && err.contains(rule),
                "{err}"
            );
        }
    }

    #[test]
    fn marks_are_32_lowercase_hex_digits() {
        for (text, rule) in [
            ("abc".to_owned(), "is 3 bytes long"),
            (
                "0123456789ABCDEF0123456789abcdef".to_owned(),
                "contains 'A'",
            ),
        ] {
            let err = Mark::new(text.clone()).unwrap_err();
            assert!(
                err.contains(&format!("{text:?}")) && err.contains(rule),
                "{err}"
            );
        }
    }
}
