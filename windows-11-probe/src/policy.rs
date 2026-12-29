//! The policy that `CreateProcessSecurityEnvironment` takes: a `FlatBuffer` with
//! the identifier `PSEC`. The field order is that of microsoft/mxc's
//! `external/windows-sdk/ProcessSecurityEnvironment.fbs` (MIT).

/// What a child may reach. A path covers everything beneath it, and the
/// longest path that covers a file decides.
#[derive(Clone, Default)]
pub struct Policy {
    pub write: Vec<String>,
    pub read: Vec<String>,
    pub deny: Vec<String>,
    /// Names may be listed, contents not read.
    pub list: Vec<String>,
    pub network: bool,
}

impl Policy {
    pub fn encode(&self) -> Vec<u8> {
        let paths = |paths: &[String]| {
            if paths.is_empty() {
                Field::Absent
            } else {
                Field::Offset
            }
        };
        // `list` came with version 1.1.
        let version = [1, 0, u8::from(!self.list.is_empty()), 0];
        let mut buffer = Buffer(b"\0\0\0\0PSEC".to_vec());

        let root = buffer.table(
            0,
            &[
                Field::Inline(&version),
                if self.network {
                    Field::Offset
                } else {
                    Field::Absent
                }, // capabilities
                Field::Absent, // disallow_win32k_system_calls
                Field::Absent, // ui_restrictions
                paths(&self.write),
                paths(&self.read),
                paths(&self.deny),
                Field::Offset, // network_policy
                paths(&self.list),
            ],
        );
        if self.network {
            buffer.string(root[1], "internetClient,privateNetworkClientServer");
        }
        for (slot, paths) in [
            (4, &self.write),
            (5, &self.read),
            (6, &self.deny),
            (8, &self.list),
        ] {
            if !paths.is_empty() {
                buffer.strings(root[slot], paths);
            }
        }
        let network = buffer.table(root[7], &[Field::Absent, Field::Offset]); // proxy, egress
        let allow: &[u8] = &[1];
        let default_action = if self.network {
            Field::Inline(allow)
        } else {
            Field::Absent
        };
        buffer.table(network[1], &[default_action]);
        buffer.align(8); // as a builder leaves it; one kind of verifier insists
        buffer.0
    }
}

enum Field<'a> {
    Absent,
    /// A scalar or struct, aligned to its own size.
    Inline(&'a [u8]),
    /// Points at a table, string or vector written later.
    Offset,
}

/// Written front to back: each object fills the offset slot that points at it.
struct Buffer(Vec<u8>);

impl Buffer {
    fn align(&mut self, to: usize) {
        self.0.resize(self.0.len().next_multiple_of(to), 0);
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Point `slot` at the end of the buffer, where its object now begins.
    fn land(&mut self, slot: usize) {
        self.put(slot, &size(self.0.len() - slot));
    }

    /// Write a table and return where each of its fields lies.
    fn table(&mut self, slot: usize, fields: &[Field<'_>]) -> Vec<usize> {
        let mut end = 4usize; // past the offset to the vtable
        let places: Vec<usize> = fields
            .iter()
            .map(|field| {
                let size = match field {
                    Field::Absent => return 0,
                    Field::Inline(bytes) => bytes.len(),
                    Field::Offset => 4,
                };
                let place = end.next_multiple_of(size);
                end = place + size;
                place
            })
            .collect();

        self.align(2);
        let vtable = self.0.len();
        for entry in [4 + 2 * fields.len(), end].iter().chain(&places) {
            self.0.extend_from_slice(&size(*entry)[..2]);
        }
        self.align(8);
        self.land(slot);
        let table = self.0.len();
        self.0.extend_from_slice(&size(table - vtable));
        self.0.resize(table + end, 0);
        for (field, place) in fields.iter().zip(&places) {
            if let Field::Inline(bytes) = field {
                self.put(table + place, bytes);
            }
        }
        places.iter().map(|place| table + place).collect()
    }

    fn string(&mut self, slot: usize, text: &str) {
        self.align(4);
        self.land(slot);
        self.0.extend_from_slice(&size(text.len()));
        self.0.extend_from_slice(text.as_bytes());
        self.0.push(0);
    }

    fn strings(&mut self, slot: usize, texts: &[String]) {
        self.align(4);
        self.land(slot);
        self.0.extend_from_slice(&size(texts.len()));
        let first = self.0.len();
        self.0.resize(first + 4 * texts.len(), 0);
        for (index, text) in texts.iter().enumerate() {
            self.string(first + 4 * index, text);
        }
    }
}

fn size(bytes: usize) -> [u8; 4] {
    u32::try_from(bytes)
        .expect("a policy is far smaller than 4 GiB")
        .to_le_bytes()
}
